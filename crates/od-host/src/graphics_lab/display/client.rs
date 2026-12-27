//! Executes the flat S10B guest client against the real lab bus and display.

use super::*;
use od_machine::graphics_lab::{
    GraphicsCompletion, GraphicsOperation, GraphicsSlotState, GraphicsStatus, GraphicsWork,
    GraphicsWorkKey,
};
use std::time::{Duration, Instant};

const CLIENT_RIP: u64 = 0x9000;
const INPUT_VERTICES: u64 = 0x20_000;
const INPUT_VERTEX_SHADER: u64 = 0x21_000;
const INPUT_PIXEL_SHADER: u64 = 0x22_000;
const MODE_WIDTH: u64 = 0x040;
const ACTION: u64 = 0x018;
const ACTION_SUBMIT: u32 = 2;
const ACTION_ACK: u32 = 3;
const OP_PRESENT: u32 = 7;
const STEP_LIMIT: u64 = 2_000_000;
const WALL_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(test)]
const CLEAR_RGBA: u32 = 0xff70_1919;
const DISPLAY_MODE: DisplayMode = DisplayMode {
    width: 800,
    height: 600,
    stride: 3200,
    format: od_machine::DISPLAY_FORMAT_BGRX8888,
};
#[cfg(test)]
const FRAME_GENERATION: u64 = 0x080;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::graphics_lab) enum ClientVariant {
    Standard,
    AlternateClearA,
    RedPixelB,
    ReversedVerticesB,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::graphics_lab) enum ClientError {
    InvalidScene(u32),
    StepLimit,
    WallTimeout,
    Memory(String),
    X86(String),
    GuestHalt(u32),
    MissingPresent,
    Backend(i32),
    StaleEpoch { expected: u32, actual: u32 },
    GraphicsResult { slot: u32, status: u32 },
    Display(String),
    DisplayChanged,
    FrameRead(String),
}

/// Compact evidence produced by a completed guest-controlled graphics path.
/// It intentionally does not retain a second copy of the 800x600 image.
#[derive(Debug)]
pub(in crate::graphics_lab) struct ClientReport {
    pub scene: u32,
    pub mode: DisplayMode,
    pub mode_revision: u64,
    pub frame: FrameInfo,
    pub epoch: u32,
    pub draw_fence: u32,
    pub present_fence: u32,
    pub event_value: u64,
    pub hlt_status: u32,
    pub steps: u64,
    /// Count of guest data reads and writes. REP MOVS contributes both accesses.
    pub memory_operations: u64,
    pub rep_continuations: u64,
    pub framebuffer_words: u64,
    pub ack_visible: bool,
    /// Values the guest placed in the queue registers before submitting work.
    pub guest_clear_rgba: Option<u32>,
    pub guest_input_submit_mask: u8,
    pub guest_draw_inputs: Option<[u32; 3]>,
    pub guest_draw_submits: u32,
    pub guest_draw_event: u64,
    pub guest_clear_event: u64,
}

#[derive(Clone, Copy)]
struct PresentSnapshot {
    mode: DisplayMode,
    revision: u64,
    generation: u64,
}

struct RunState {
    deadline: Instant,
    clock_start: Instant,
    clock_offset: Duration,
    step_limit: u64,
    submitted_at: Option<(GraphicsWorkKey, Instant)>,
    present_snapshot: Option<PresentSnapshot>,
    draw_fence: u32,
    present_key: Option<GraphicsWorkKey>,
    event_value: u64,
    steps: u64,
    memory_operations: u64,
    framebuffer_words: u64,
    next_image_address: Option<u64>,
    next_framebuffer_address: Option<u64>,
    pending_image_word: Option<u32>,
    rep_continuations: u64,
    guest_clear_rgba: Option<u32>,
    guest_input_submit_mask: u8,
    guest_draw_inputs: Option<[u32; 3]>,
    guest_draw_submits: u32,
    guest_draw_event: u64,
    guest_clear_event: u64,
    target_event: Option<u64>,
    guest_ack_id: Option<u32>,
    gate_required: bool,
    gate_called: bool,
    gate_mode_revision: Option<u64>,
}

/// Runs the checked-in guest client using the existing machine bus and Metal
/// backend. The caller owns readiness setup and the Metal context lifetime.
#[cfg(test)]
pub(in crate::graphics_lab) fn run(
    lab: &mut DisplayGraphicsLab,
    context: *mut super::super::MetalContext,
    scene: u32,
    clear: u32,
) -> Result<ClientReport, ClientError> {
    run_variant(lab, context, scene, clear, ClientVariant::Standard)
}

pub(in crate::graphics_lab) fn run_variant(
    lab: &mut DisplayGraphicsLab,
    context: *mut super::super::MetalContext,
    scene: u32,
    clear: u32,
    variant: ClientVariant,
) -> Result<ClientReport, ClientError> {
    let program = include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin");
    run_with_program(lab, scene, clear, program, variant, |work, submitted_at| {
        super::super::process_work(work, context, submitted_at).map_err(ClientError::Backend)
    })
}

pub(in crate::graphics_lab) fn run_variant_with_gate(
    lab: &mut DisplayGraphicsLab,
    context: *mut super::super::MetalContext,
    scene: u32,
    clear: u32,
    variant: ClientVariant,
    gate: &mut dyn FnMut(Instant) -> Result<(), ClientError>,
) -> Result<ClientReport, ClientError> {
    let program = include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin");
    run_with_hooks_and_gate(
        lab,
        scene,
        clear,
        program,
        STEP_LIMIT,
        variant,
        Some(gate),
        |_| {},
        |_, _| {},
        |_, work, submitted_at| {
            super::super::process_work(work, context, submitted_at).map_err(ClientError::Backend)
        },
    )
}

fn run_with_program<F>(
    lab: &mut DisplayGraphicsLab,
    scene: u32,
    clear: u32,
    program: &[u8],
    variant: ClientVariant,
    process: F,
) -> Result<ClientReport, ClientError>
where
    F: FnMut(
        &GraphicsWork,
        Instant,
    ) -> Result<(GraphicsCompletion, super::super::MetalFacts), ClientError>,
{
    run_with_program_limit(lab, scene, clear, program, STEP_LIMIT, variant, process)
}

fn run_with_program_limit<F>(
    lab: &mut DisplayGraphicsLab,
    scene: u32,
    clear: u32,
    program: &[u8],
    step_limit: u64,
    variant: ClientVariant,
    mut process: F,
) -> Result<ClientReport, ClientError>
where
    F: FnMut(
        &GraphicsWork,
        Instant,
    ) -> Result<(GraphicsCompletion, super::super::MetalFacts), ClientError>,
{
    run_with_hooks(
        lab,
        scene,
        clear,
        program,
        step_limit,
        variant,
        |_| {},
        |_, _| {},
        |_, work, submitted_at| process(work, submitted_at),
    )
}

fn run_with_hooks<F, P>(
    lab: &mut DisplayGraphicsLab,
    scene: u32,
    clear: u32,
    program: &[u8],
    step_limit: u64,
    variant: ClientVariant,
    prepare: P,
    after_guest_write: impl FnMut(&mut MachineBus, u64),
    process: F,
) -> Result<ClientReport, ClientError>
where
    F: FnMut(
        &mut DisplayGraphicsLab,
        &GraphicsWork,
        Instant,
    ) -> Result<(GraphicsCompletion, super::super::MetalFacts), ClientError>,
    P: FnOnce(&mut DisplayGraphicsLab),
{
    run_with_hooks_and_gate(
        lab,
        scene,
        clear,
        program,
        step_limit,
        variant,
        None,
        prepare,
        after_guest_write,
        process,
    )
}

fn run_with_hooks_and_gate<F, P>(
    lab: &mut DisplayGraphicsLab,
    scene: u32,
    clear: u32,
    program: &[u8],
    step_limit: u64,
    variant: ClientVariant,
    mut gate: Option<&mut dyn FnMut(Instant) -> Result<(), ClientError>>,
    prepare: P,
    mut after_guest_write: impl FnMut(&mut MachineBus, u64),
    mut process: F,
) -> Result<ClientReport, ClientError>
where
    F: FnMut(
        &mut DisplayGraphicsLab,
        &GraphicsWork,
        Instant,
    ) -> Result<(GraphicsCompletion, super::super::MetalFacts), ClientError>,
    P: FnOnce(&mut DisplayGraphicsLab),
{
    if !matches!(scene, 1 | 2) {
        return Err(ClientError::InvalidScene(scene));
    }
    if !matches!(
        (scene, variant),
        (1, ClientVariant::Standard | ClientVariant::AlternateClearA)
            | (
                2,
                ClientVariant::Standard
                    | ClientVariant::RedPixelB
                    | ClientVariant::ReversedVerticesB
            )
    ) {
        return Err(ClientError::InvalidScene(scene));
    }
    if scene == 2 {
        let mut vertices = [[0.0, 0.5, 0.0], [0.5, -0.5, 0.0], [-0.5, -0.5, 0.0]];
        if variant == ClientVariant::ReversedVerticesB {
            vertices.swap(1, 2);
        }
        write_ram(
            &mut lab.bus,
            INPUT_VERTICES,
            &super::super::shader::packed_vertices(vertices),
        )?;
        write_ram(
            &mut lab.bus,
            INPUT_VERTEX_SHADER,
            &super::super::shader::vertex_program(),
        )?;
        write_ram(
            &mut lab.bus,
            INPUT_PIXEL_SHADER,
            &super::super::shader::fragment_program(if variant == ClientVariant::RedPixelB {
                [1, 0, 0, 1]
            } else {
                [1, 1, 0, 1]
            }),
        )?;
    }
    write_ram(&mut lab.bus, CLIENT_RIP, program)?;
    prepare(lab);

    let mut cpu = LongModeState::default();
    cpu.rip = CLIENT_RIP;
    cpu.gpr[8] = u64::from(scene);
    cpu.gpr[9] = u64::from(clear);
    cpu.activity = Some(od_isa::CpuActivity::Running);
    cpu.sti_shadow = Some(od_isa::StiShadow::Clear);
    cpu.rflags &= !(1 << 10); // CLD is part of the agreed ring-0 Long64 entry state.
    let context = AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::Explicit,
    };
    let mut run = RunState {
        deadline: Instant::now() + WALL_TIMEOUT,
        clock_start: lab.clock_start,
        clock_offset: lab.clock_offset,
        step_limit,
        submitted_at: None,
        present_snapshot: None,
        draw_fence: 0,
        present_key: None,
        event_value: 0,
        steps: 0,
        memory_operations: 0,
        framebuffer_words: 0,
        next_image_address: None,
        next_framebuffer_address: None,
        pending_image_word: None,
        rep_continuations: 0,
        guest_clear_rgba: None,
        guest_input_submit_mask: 0,
        guest_draw_inputs: None,
        guest_draw_submits: 0,
        guest_draw_event: 0,
        guest_clear_event: 0,
        target_event: None,
        guest_ack_id: None,
        gate_required: gate.is_some(),
        gate_called: false,
        gate_mode_revision: None,
    };
    tick(&lab.graphics, run.clock_start, run.clock_offset)?;

    loop {
        if Instant::now() >= run.deadline {
            return Err(ClientError::WallTimeout);
        }
        if run.steps.saturating_add(run.memory_operations) >= run.step_limit {
            return Err(ClientError::StepLimit);
        }
        let (outcome, memory_operations) = {
            let mut memory_operations = 0;
            let mut memory = ClientMemory {
                bus: BusMemory(&mut lab.bus),
                display: &lab.display,
                graphics: &lab.graphics,
                run: &mut run,
                memory_operations: &mut memory_operations,
                after_guest_write: &mut after_guest_write,
            };
            let outcome = od_isa::execute::step(&mut cpu, &mut memory, context)
                .map_err(|error| ClientError::X86(format!("step failed: {error:?}")))?;
            let outcome = match outcome {
                od_isa::execute::StepOutcome::Unsupported { opcode: 0xf4 } => {
                    od_isa::execute::step_with_halt_profile(
                        &mut cpu,
                        &mut memory,
                        context,
                        &od_isa::HaltProfile::Long64V1,
                    )
                    .map_err(|error| ClientError::X86(format!("HLT step failed: {error:?}")))?
                }
                other => other,
            };
            (outcome, memory_operations)
        };
        run.steps += 1;
        run.memory_operations = run.memory_operations.saturating_add(memory_operations);
        if run.steps.saturating_add(run.memory_operations) > run.step_limit {
            return Err(ClientError::StepLimit);
        }
        match outcome {
            od_isa::execute::StepOutcome::Advanced | od_isa::execute::StepOutcome::Branched => {
                if cpu.activity == Some(od_isa::CpuActivity::Halted) {
                    let hlt_status = cpu.gpr[0] as u32;
                    if hlt_status != 0 {
                        return Err(ClientError::GuestHalt(hlt_status));
                    }
                    return finish(lab, scene, hlt_status, run);
                }
            }
            od_isa::execute::StepOutcome::RepIterationBudgetExhausted => {
                run.rep_continuations += 1;
                if let Some(key) = run.present_key {
                    let actual = read_reg(&mut lab.bus, LAB_BASE + 0x0c)?;
                    if actual != key.epoch {
                        return Err(ClientError::StaleEpoch {
                            expected: key.epoch,
                            actual,
                        });
                    }
                }
            }
            od_isa::execute::StepOutcome::Halted => {
                let hlt_status = cpu.gpr[0] as u32;
                if hlt_status != 0 {
                    return Err(ClientError::GuestHalt(hlt_status));
                }
                return finish(lab, scene, hlt_status, run);
            }
            other => return Err(ClientError::X86(format!("guest stopped with {other:?}"))),
        }

        if run.gate_required && run.target_event.is_some() && !run.gate_called {
            if run.guest_ack_id.is_some() {
                validate_target_ack(lab, &mut run)?;
                if Instant::now() >= run.deadline {
                    return Err(ClientError::WallTimeout);
                }
                let callback = gate
                    .as_deref_mut()
                    .ok_or_else(|| ClientError::Display("target ACK gate is missing".into()))?;
                callback(run.deadline)?;
                run.gate_called = true;
                if Instant::now() >= run.deadline {
                    return Err(ClientError::WallTimeout);
                }
                validate_target_ack(lab, &mut run)?;
            }
        }

        if let Some(work) = lab.graphics.take_work() {
            let (key, submitted_at) = run
                .submitted_at
                .take()
                .ok_or_else(|| ClientError::Display("work had no SUBMIT timestamp".into()))?;
            if key != work.key {
                return Err(ClientError::Display(
                    "SUBMIT key changed before take_work".into(),
                ));
            }
            tick(&lab.graphics, run.clock_start, run.clock_offset)?;
            let (completion, facts) = process(lab, &work, submitted_at)?;
            tick(&lab.graphics, run.clock_start, run.clock_offset)?;
            if work.key.fence == 0 {
                return Err(ClientError::Display("guest submitted fence zero".into()));
            }
            match work.operation {
                GraphicsOperation::Target { .. } => {
                    if run.gate_required && completion.status == GraphicsStatus::Ok {
                        require_metal_completion("TARGET", &facts, work.key.fence)?;
                        if work.key.fence != 1 {
                            return Err(ClientError::Display(
                                "guest TARGET fence was not 1".into(),
                            ));
                        }
                        run.target_event = Some(facts.event_value);
                    }
                }
                GraphicsOperation::Clear { .. } => {
                    if run.gate_required && completion.status == GraphicsStatus::Ok {
                        if !run.gate_called {
                            return Err(ClientError::Display(
                                "guest CLEAR completed before target ACK gate".into(),
                            ));
                        }
                        require_metal_completion("CLEAR", &facts, work.key.fence)?;
                        if work.key.fence != 2 {
                            return Err(ClientError::Display("guest CLEAR fence was not 2".into()));
                        }
                        run.guest_clear_event = facts.event_value;
                    }
                }
                GraphicsOperation::Draw { .. } => {
                    if completion.status == GraphicsStatus::Ok {
                        require_metal_completion("DRAW", &facts, work.key.fence)?;
                        run.guest_draw_event = facts.event_value;
                    }
                    run.draw_fence = work.key.fence;
                }
                GraphicsOperation::Present { .. } => {
                    run.present_key = Some(work.key);
                    run.event_value = facts.event_value;
                    if completion.status == GraphicsStatus::Ok {
                        run.framebuffer_words = 0;
                        run.next_image_address = Some(LAB_BASE + IMAGE_BASE);
                        run.next_framebuffer_address = Some(od_machine::DISPLAY_FRAMEBUFFER_BASE);
                        run.pending_image_word = None;
                    }
                }
                _ => {}
            }
            if !lab.graphics.complete(work.key, completion) {
                if let Some(key) = run.present_key {
                    let actual = read_reg(&mut lab.bus, LAB_BASE + 0x0c)?;
                    if actual != key.epoch {
                        return Err(ClientError::StaleEpoch {
                            expected: key.epoch,
                            actual,
                        });
                    }
                }
                return Err(ClientError::Display(
                    "work completion was stale or timed out before publication".into(),
                ));
            }
        }
    }
}

fn finish(
    lab: &mut DisplayGraphicsLab,
    scene: u32,
    hlt_status: u32,
    run: RunState,
) -> Result<ClientReport, ClientError> {
    if Instant::now() >= run.deadline {
        return Err(ClientError::WallTimeout);
    }
    if run.gate_required && (!run.gate_called || run.guest_clear_event != 2) {
        return Err(ClientError::Display(
            "gated guest path did not complete TARGET ACK and CLEAR".into(),
        ));
    }
    let present_key = run.present_key.ok_or(ClientError::MissingPresent)?;
    let snapshot = run.present_snapshot.ok_or(ClientError::MissingPresent)?;
    let epoch = read_reg(&mut lab.bus, LAB_BASE + 0x0c)?;
    if epoch != present_key.epoch {
        return Err(ClientError::Display(
            "graphics epoch changed after PRESENT".into(),
        ));
    }
    let expected_last = if scene == 1 { 4 } else { 11 };
    if read_reg(&mut lab.bus, LAB_BASE + 0x20)? != 0
        || read_reg(&mut lab.bus, LAB_BASE + 0x24)? != 0
        || read_reg(&mut lab.bus, LAB_BASE + 0x28)? != GraphicsStatus::Ok as u32
        || read_reg(&mut lab.bus, LAB_BASE + 0x30)? != expected_last
    {
        return Err(ClientError::GraphicsResult {
            slot: read_reg(&mut lab.bus, LAB_BASE + 0x20)?,
            status: read_reg(&mut lab.bus, LAB_BASE + 0x28)?,
        });
    }
    let mode = lab.display.current_mode();
    let mode_revision = lab.display.mode_change_count();
    if mode != snapshot.mode || mode_revision != snapshot.revision {
        return Err(ClientError::DisplayChanged);
    }
    let expected_generation = snapshot
        .generation
        .checked_add(1)
        .ok_or(ClientError::DisplayChanged)?;
    if mode != DISPLAY_MODE || lab.display.frame_generation() != expected_generation {
        return Err(ClientError::DisplayChanged);
    }
    let last_image_word = read_reg(
        &mut lab.bus,
        LAB_BASE + IMAGE_BASE + u64::from(mode.frame_bytes() - 4),
    )?;
    let first_image_word = read_reg(&mut lab.bus, LAB_BASE + IMAGE_BASE)?;
    if first_image_word != 0 || last_image_word != 0 {
        return Err(ClientError::Display(
            "IMAGE remained visible after guest ACK".into(),
        ));
    }
    let mut output = vec![0; mode.frame_bytes() as usize];
    let frame = lab
        .display
        .read_frame_into(&lab.bus, &mut output)
        .map_err(|error| ClientError::FrameRead(format!("{error:?}")))?;
    if frame.generation != expected_generation
        || frame.mode != mode
        || frame.mode_change_count != mode_revision
    {
        return Err(ClientError::DisplayChanged);
    }
    Ok(ClientReport {
        scene,
        epoch,
        draw_fence: run.draw_fence,
        present_fence: present_key.fence,
        event_value: run.event_value,
        frame,
        mode,
        mode_revision,
        steps: run.steps,
        memory_operations: run.memory_operations,
        framebuffer_words: run.framebuffer_words,
        rep_continuations: run.rep_continuations,
        hlt_status,
        ack_visible: true,
        guest_clear_rgba: run.guest_clear_rgba,
        guest_input_submit_mask: run.guest_input_submit_mask,
        guest_draw_inputs: run.guest_draw_inputs,
        guest_draw_submits: run.guest_draw_submits,
        guest_draw_event: run.guest_draw_event,
        guest_clear_event: run.guest_clear_event,
    })
}

fn validate_target_ack(
    lab: &mut DisplayGraphicsLab,
    run: &mut RunState,
) -> Result<(), ClientError> {
    let epoch = read_reg(&mut lab.bus, LAB_BASE + 0x0c)?;
    let expected = read_reg(&mut lab.bus, LAB_BASE + 0x14)?;
    let state = read_reg(&mut lab.bus, LAB_BASE + 0x08)?;
    let slot = read_reg(&mut lab.bus, LAB_BASE + 0x20)?;
    let result = read_reg(&mut lab.bus, LAB_BASE + 0x1c)?;
    let last = read_reg(&mut lab.bus, LAB_BASE + 0x30)?;
    let ack_id = read_reg(&mut lab.bus, LAB_BASE + 0x34)?;
    let revision = lab.display.mode_change_count();
    let mode = lab.display.current_mode();
    let generation = lab.display.frame_generation();
    if run.target_event != Some(1)
        || epoch != 1
        || expected != 1
        || state != od_machine::graphics_lab::GraphicsState::Ready as u32
        || slot != GraphicsSlotState::Empty as u32
        || result != GraphicsStatus::Ok as u32
        || last != 1
        || ack_id != 1
        || run.guest_ack_id != Some(1)
        || mode != DISPLAY_MODE
        || generation != 0
        || run
            .gate_mode_revision
            .is_some_and(|previous| previous != revision)
    {
        return Err(ClientError::Display(format!(
            "guest TARGET ACK state mismatch: epoch={epoch} expected={expected} state={state} slot={slot} result={result} last={last} ack_id={ack_id} revision={revision} generation={generation}"
        )));
    }
    run.gate_mode_revision = Some(revision);
    Ok(())
}

struct ClientMemory<'a> {
    bus: BusMemory<'a>,
    display: &'a DisplayHandle,
    graphics: &'a GraphicsHandle,
    run: &'a mut RunState,
    memory_operations: &'a mut u64,
    after_guest_write: &'a mut dyn FnMut(&mut MachineBus, u64),
}

impl GuestMemory for ClientMemory<'_> {
    fn fetch(&mut self, address: u64, _context: AccessContext) -> Result<u8, MemoryError> {
        self.bus
            .read_width(address, AccessWidth::Byte)
            .map(|value| value as u8)
    }

    fn read(
        &mut self,
        address: u64,
        _context: AccessContext,
        destination: &mut [u8],
    ) -> Result<(), MemoryError> {
        let width = super::access_width(destination.len())?;
        *self.memory_operations = self.memory_operations.saturating_add(1);
        let value = self.bus.read_width(address, width)?;
        let image_start = LAB_BASE + IMAGE_BASE;
        let image_end = LAB_BASE + LAB_SIZE;
        if address >= image_start && address < image_end {
            if destination.len() != 4
                || self.run.next_image_address != Some(address)
                || self.run.pending_image_word.is_some()
            {
                return Err(MemoryError::Backend(
                    "guest IMAGE copy is not a sequential dword read".into(),
                ));
            }
            self.run.pending_image_word = Some(value as u32);
        }
        destination.copy_from_slice(&value.to_le_bytes()[..destination.len()]);
        Ok(())
    }

    fn write(
        &mut self,
        address: u64,
        context: AccessContext,
        source: &[u8],
    ) -> Result<(), MemoryError> {
        super::access_width(source.len())?;
        *self.memory_operations = self.memory_operations.saturating_add(1);
        if address == LAB_BASE + ACTION && source.len() == 4 {
            let action = u32::from_le_bytes(source.try_into().unwrap());
            if action != ACTION_SUBMIT && action != ACTION_ACK {
                return self.bus.write(address, context, source);
            }
            if action == ACTION_SUBMIT
                && self.run.gate_required
                && self.run.target_event.is_some()
                && !self.run.gate_called
            {
                return Err(MemoryError::Backend(
                    "guest submitted work before TARGET ACK gate".into(),
                ));
            }
            let epoch = self.bus.read_width(LAB_BASE + 0x0c, AccessWidth::Dword)? as u32;
            let operation = if action == ACTION_SUBMIT {
                self.bus.read_width(LAB_BASE + 0x44, AccessWidth::Dword)? as u32
            } else {
                0
            };
            let fence = if action == ACTION_SUBMIT {
                self.bus.read_width(LAB_BASE + 0x40, AccessWidth::Dword)? as u32
            } else {
                0
            };
            if action == ACTION_SUBMIT {
                let args = [
                    self.bus.read_width(LAB_BASE + 0x4c, AccessWidth::Dword)? as u32,
                    self.bus.read_width(LAB_BASE + 0x50, AccessWidth::Dword)? as u32,
                    self.bus.read_width(LAB_BASE + 0x54, AccessWidth::Dword)? as u32,
                ];
                match operation {
                    2 => self.run.guest_input_submit_mask |= 1,
                    3 => self.run.guest_input_submit_mask |= 2,
                    4 => self.run.guest_input_submit_mask |= 4,
                    5 => self.run.guest_clear_rgba = Some(args[0]),
                    6 => {
                        self.run.guest_draw_inputs = Some(args);
                        self.run.guest_draw_submits += 1;
                    }
                    _ => {}
                }
            }
            if action == ACTION_SUBMIT && operation == OP_PRESENT {
                self.run.present_snapshot = Some(PresentSnapshot {
                    mode: self.display.current_mode(),
                    revision: self.display.mode_change_count(),
                    generation: self.display.frame_generation(),
                });
                self.run.present_key = None;
                if fence == 0
                    || self.display.current_mode().width
                        != self
                            .bus
                            .read_width(DISPLAY_BASE + MODE_WIDTH, AccessWidth::Dword)?
                            as u32
                {
                    return Err(MemoryError::Backend(
                        "guest PRESENT mode is not committed".into(),
                    ));
                }
            }
            tick(self.graphics, self.run.clock_start, self.run.clock_offset)
                .map_err(memory_error)?;
            if action == ACTION_SUBMIT {
                let submitted_at = Instant::now();
                self.run.submitted_at = Some((
                    GraphicsWorkKey {
                        instance_id: self.graphics.instance_id(),
                        epoch,
                        fence,
                    },
                    submitted_at,
                ));
            }
        }
        if address == DISPLAY_BASE + 0x080 && source.len() == 4 {
            tick(self.graphics, self.run.clock_start, self.run.clock_offset)
                .map_err(memory_error)?;
            let snapshot = self.run.present_snapshot.ok_or_else(|| {
                MemoryError::Backend("display doorbell has no successful PRESENT".into())
            })?;
            let present_key = self.run.present_key.ok_or_else(|| {
                MemoryError::Backend("display doorbell has no completed PRESENT".into())
            })?;
            if self.display.current_mode() != snapshot.mode
                || self.display.mode_change_count() != snapshot.revision
                || self.display.frame_generation() != snapshot.generation
                || self.bus.read_width(LAB_BASE + 0x0c, AccessWidth::Dword)? as u32
                    != present_key.epoch
                || self.bus.read_width(LAB_BASE + 0x20, AccessWidth::Dword)? as u32
                    != GraphicsSlotState::Done as u32
                || self.bus.read_width(LAB_BASE + 0x24, AccessWidth::Dword)? as u32
                    != present_key.fence
                || self.bus.read_width(LAB_BASE + 0x28, AccessWidth::Dword)? as u32
                    != GraphicsStatus::Ok as u32
                || self.bus.read_width(LAB_BASE + 0x30, AccessWidth::Dword)? as u32
                    != present_key.fence
                || self.run.framebuffer_words
                    != u64::from(snapshot.mode.width) * u64::from(snapshot.mode.height)
                || self.run.pending_image_word.is_some()
                || self.run.next_image_address
                    != Some(LAB_BASE + IMAGE_BASE + snapshot.mode.frame_bytes())
                || self.run.next_framebuffer_address
                    != Some(od_machine::DISPLAY_FRAMEBUFFER_BASE + snapshot.mode.frame_bytes())
            {
                return Err(MemoryError::Backend(
                    "display mode, PRESENT, or framebuffer copy changed before doorbell".into(),
                ));
            }
        }
        if address >= od_machine::DISPLAY_FRAMEBUFFER_BASE
            && address
                < od_machine::DISPLAY_FRAMEBUFFER_BASE + od_machine::DISPLAY_FRAMEBUFFER_BYTES
        {
            if source.len() != 4
                || self.run.next_framebuffer_address != Some(address)
                || self.run.pending_image_word
                    != Some(u32::from_le_bytes(source.try_into().unwrap()))
            {
                return Err(MemoryError::Backend(
                    "guest framebuffer copy is shifted or lacks its IMAGE dword".into(),
                ));
            }
        }
        self.bus.write(address, context, source)?;
        if self.run.gate_required && address == LAB_BASE + ACTION && source.len() == 4 {
            let action = u32::from_le_bytes(source.try_into().unwrap());
            if action == ACTION_ACK {
                self.run.guest_ack_id =
                    Some(self.bus.read_width(LAB_BASE + 0x34, AccessWidth::Dword)? as u32);
            }
        }
        if address >= od_machine::DISPLAY_FRAMEBUFFER_BASE
            && address
                < od_machine::DISPLAY_FRAMEBUFFER_BASE + od_machine::DISPLAY_FRAMEBUFFER_BYTES
        {
            self.run.framebuffer_words += 1;
            self.run.next_framebuffer_address = Some(address + 4);
            self.run.next_image_address = self.run.next_image_address.map(|next| next + 4);
            self.run.pending_image_word = None;
        }
        (self.after_guest_write)(self.bus.0, address);
        Ok(())
    }

    fn mfence(&mut self, _context: AccessContext) -> Result<(), MemoryError> {
        self.bus.mfence(_context)
    }
}

fn tick(
    graphics: &GraphicsHandle,
    clock_start: Instant,
    clock_offset: Duration,
) -> Result<(), ClientError> {
    graphics
        .tick_to(
            clock_start
                .elapsed()
                .saturating_add(clock_offset)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
        )
        .map_err(|error| ClientError::Display(format!("graphics clock: {error:?}")))
}

fn require_metal_completion(
    operation: &str,
    facts: &super::super::MetalFacts,
    fence: u32,
) -> Result<(), ClientError> {
    if facts.operation_status == 0
        && facts.completion_status == 0
        && facts.event_value == u64::from(fence)
    {
        return Ok(());
    }
    Err(ClientError::Display(format!(
        "guest {operation} reported success without Metal completion: operation_status={} completion_status={} event={} fence={fence}",
        facts.operation_status, facts.completion_status, facts.event_value,
    )))
}

fn memory_error(error: ClientError) -> MemoryError {
    MemoryError::Backend(format!("{error:?}"))
}

fn read_reg(bus: &mut MachineBus, address: u64) -> Result<u32, ClientError> {
    bus.read_physical(GuestPhysicalAddress::new(address), AccessWidth::Dword)
        .map(|value| value as u32)
        .map_err(|error| ClientError::Memory(format!("register read failed: {error:?}")))
}

pub(super) fn write_ram(bus: &mut MachineBus, gpa: u64, bytes: &[u8]) -> Result<(), ClientError> {
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        bus.write_physical(
            GuestPhysicalAddress::new(gpa + (index * 4) as u64),
            AccessWidth::Dword,
            u64::from(u32::from_le_bytes(word)),
            |_| {},
        )
        .map_err(|error| ClientError::Memory(format!("RAM write failed: {error:?}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NativeMetal(*mut super::super::super::MetalContext);

    impl NativeMetal {
        fn new() -> Self {
            let mut context = std::ptr::null_mut();
            assert_eq!(
                unsafe { super::super::super::od_graphics_lab_metal_create(&mut context) },
                0
            );
            Self(context)
        }

        fn ptr(&self) -> *mut super::super::super::MetalContext {
            self.0
        }
    }

    impl Drop for NativeMetal {
        fn drop(&mut self) {
            unsafe { super::super::super::od_graphics_lab_metal_destroy(self.0) };
        }
    }

    fn metal_context() -> NativeMetal {
        NativeMetal::new()
    }

    fn read_display(lab: &mut DisplayGraphicsLab) -> Vec<u8> {
        let mut pixels = vec![0; DISPLAY_MODE.frame_bytes() as usize];
        lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
        pixels
    }

    fn read_guest_ram(lab: &mut DisplayGraphicsLab, address: u64, length: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(length);
        for offset in (0..length).step_by(4) {
            let value = lab
                .bus
                .read_physical(
                    GuestPhysicalAddress::new(address + offset as u64),
                    AccessWidth::Dword,
                )
                .unwrap() as u32;
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.truncate(length);
        bytes
    }

    #[test]
    fn nonzero_guest_hlt_is_an_error_from_real_x86_execution() {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let error = run_with_program(
            &mut lab,
            1,
            CLEAR_RGBA,
            &[0xb8, 7, 0, 0, 0, 0xf4], // mov eax,7; hlt
            ClientVariant::Standard,
            |_, _| Err(ClientError::Backend(-1)),
        )
        .unwrap_err();
        assert_eq!(error, ClientError::GuestHalt(7));
    }

    #[test]
    fn a_guest_loop_stops_at_the_shared_instruction_budget() {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let error = run_with_program_limit(
            &mut lab,
            1,
            CLEAR_RGBA,
            &[0xeb, 0xfe], // jmp $; every call to step counts toward the limit
            128,
            ClientVariant::Standard,
            |_, _| Err(ClientError::Backend(-1)),
        )
        .unwrap_err();
        assert_eq!(error, ClientError::StepLimit);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn guest_scene_a_and_second_clear_publish_exact_full_frames() {
        for (clear, expected_fence) in [(CLEAR_RGBA, 3), (0xffe4_a721, 3)] {
            let context = metal_context();
            {
                let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
                lab.graphics.set_backend_ready(true);
                let report = run(&mut lab, context.ptr(), 1, clear).unwrap();
                assert_eq!(report.scene, 1);
                assert_eq!(report.epoch, 1);
                assert_eq!(report.draw_fence, 0);
                assert_eq!(report.present_fence, expected_fence);
                assert_eq!(report.event_value, u64::from(expected_fence));
                assert_eq!(report.frame.generation, 1);
                assert_eq!(report.mode, DISPLAY_MODE);
                assert_eq!(report.mode_revision, report.frame.mode_change_count);
                assert_eq!(report.hlt_status, 0);
                assert!(report.ack_visible);
                assert!(report.steps > 0);
                assert!(report.memory_operations >= 480_000);
                assert!(report.rep_continuations > 0);
                assert_eq!(report.framebuffer_words, 480_000);
                assert_eq!(
                    read_display(&mut lab),
                    super::super::super::expected_bgrx(800, 600, clear).unwrap()
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gated_guest_ack_runs_once_before_clear_and_reports_real_clear_event() {
        let context = metal_context();
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        lab.graphics.set_backend_ready(true);
        let mut calls = 0;
        let report = run_variant_with_gate(
            &mut lab,
            context.ptr(),
            1,
            CLEAR_RGBA,
            ClientVariant::Standard,
            &mut |deadline| {
                calls += 1;
                assert!(deadline > Instant::now());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(report.guest_clear_event, 2);
        assert_eq!(report.present_fence, 3);
        assert_eq!(report.frame.generation, 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gated_client_rejects_uncompleted_target_before_ack_or_publication() {
        let context = metal_context();
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        lab.graphics.set_backend_ready(true);
        let mut calls = 0;
        let error = run_with_hooks_and_gate(
            &mut lab,
            1,
            CLEAR_RGBA,
            include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
            STEP_LIMIT,
            ClientVariant::Standard,
            Some(&mut |_: Instant| {
                calls += 1;
                Ok(())
            }),
            |_| {},
            |_, _| {},
            |_, work, submitted_at| {
                if matches!(work.operation, GraphicsOperation::Target { .. }) {
                    Ok((
                        GraphicsCompletion::ok(),
                        crate::graphics_lab::MetalFacts::default(),
                    ))
                } else {
                    crate::graphics_lab::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                }
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, ClientError::Display(message) if message.contains("TARGET reported success without Metal completion"))
        );
        assert_eq!(calls, 0);
        assert_eq!(lab.display.frame_generation(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gated_client_rejects_wrong_guest_ack_without_calling_gate() {
        let context = metal_context();
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        lab.graphics.set_backend_ready(true);
        let mut calls = 0;
        let error = run_with_hooks_and_gate(
            &mut lab,
            1,
            CLEAR_RGBA,
            include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
            STEP_LIMIT,
            ClientVariant::Standard,
            Some(&mut |_: Instant| {
                calls += 1;
                Ok(())
            }),
            |_| {},
            |bus, address| {
                if address == LAB_BASE + 0x34 && read_reg(bus, LAB_BASE + 0x34).unwrap() == 1 {
                    write_reg(bus, LAB_BASE + 0x34, 2);
                }
            },
            |_, work, submitted_at| {
                crate::graphics_lab::process_work(work, context.ptr(), submitted_at)
                    .map_err(ClientError::Backend)
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, ClientError::Display(message) if message.contains("ACK state mismatch"))
        );
        assert_eq!(calls, 0);
        assert_eq!(lab.display.frame_generation(), 0);
        assert_eq!(
            read_reg(&mut lab.bus, LAB_BASE + 0x20).unwrap(),
            GraphicsSlotState::Done as u32
        );
        assert_eq!(
            read_reg(&mut lab.bus, LAB_BASE + 0x1c).unwrap(),
            GraphicsStatus::BadId as u32
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gated_client_rejects_uncompleted_clear_before_present() {
        let context = metal_context();
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        lab.graphics.set_backend_ready(true);
        let mut calls = 0;
        let error = run_with_hooks_and_gate(
            &mut lab,
            1,
            CLEAR_RGBA,
            include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
            STEP_LIMIT,
            ClientVariant::Standard,
            Some(&mut |_: Instant| {
                calls += 1;
                Ok(())
            }),
            |_| {},
            |_, _| {},
            |_, work, submitted_at| {
                if matches!(work.operation, GraphicsOperation::Clear { .. }) {
                    Ok((
                        GraphicsCompletion::ok(),
                        crate::graphics_lab::MetalFacts::default(),
                    ))
                } else {
                    crate::graphics_lab::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                }
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, ClientError::Display(message) if message.contains("CLEAR reported success without Metal completion"))
        );
        assert_eq!(calls, 1);
        assert_eq!(lab.display.frame_generation(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn guest_scene_b_matches_the_complete_integer_frame_oracle() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let report = run(&mut lab, context.ptr(), 2, CLEAR_RGBA).unwrap();
            assert_eq!(report.scene, 2);
            assert_eq!(report.epoch, 1);
            assert_eq!(report.draw_fence, 6);
            assert_eq!(report.present_fence, 7);
            assert_eq!(report.event_value, 7);
            assert_eq!(report.frame.generation, 1);
            assert_eq!(report.mode, DISPLAY_MODE);
            assert_eq!(report.mode_revision, report.frame.mode_change_count);
            assert_eq!(report.hlt_status, 0);
            assert!(report.ack_visible);
            assert!(report.steps > 0);
            assert!(report.memory_operations >= 480_000);
            assert!(report.rep_continuations > 0);
            assert_eq!(report.framebuffer_words, 480_000);
            let (expected, covered) = super::super::super::triangle::integer_oracle(
                [[400, 150], [600, 450], [200, 450]],
                true,
                [255, 255, 0, 255],
                [25, 25, 112, 255],
            );
            assert_eq!(covered, 60_000);
            super::super::super::triangle::assert_frame(&read_display(&mut lab), &expected);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn x86_variant_selectors_supply_exact_guest_inputs_and_draw_frames() {
        let standard_vertices = [[0.0, 0.5, 0.0], [0.5, -0.5, 0.0], [-0.5, -0.5, 0.0]];
        let reversed_vertices = [
            standard_vertices[0],
            standard_vertices[2],
            standard_vertices[1],
        ];
        for (scene, clear, variant) in [
            (1, 0xffd0_7a28, ClientVariant::AlternateClearA),
            (2, CLEAR_RGBA, ClientVariant::RedPixelB),
            (2, CLEAR_RGBA, ClientVariant::ReversedVerticesB),
        ] {
            let context = metal_context();
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let expected_vertices = if variant == ClientVariant::ReversedVerticesB {
                reversed_vertices
            } else {
                standard_vertices
            };
            let expected_vertex_bytes =
                super::super::super::shader::packed_vertices(expected_vertices);
            let expected_pixel_bytes = super::super::super::shader::fragment_program(
                if variant == ClientVariant::RedPixelB {
                    [1, 0, 0, 1]
                } else {
                    [1, 1, 0, 1]
                },
            );
            let report = run_with_hooks(
                &mut lab,
                scene,
                clear,
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
                STEP_LIMIT,
                variant,
                |lab| {
                    if scene == 2 {
                        assert_eq!(
                            read_guest_ram(lab, INPUT_VERTICES, expected_vertex_bytes.len()),
                            expected_vertex_bytes,
                            "variant vertices are in guest RAM before x86 starts"
                        );
                        assert_eq!(
                            read_guest_ram(
                                lab,
                                INPUT_VERTEX_SHADER,
                                super::super::super::shader::vertex_program().len()
                            ),
                            super::super::super::shader::vertex_program(),
                        );
                        assert_eq!(
                            read_guest_ram(lab, INPUT_PIXEL_SHADER, expected_pixel_bytes.len()),
                            expected_pixel_bytes,
                            "variant PS is in guest RAM before x86 starts"
                        );
                    }
                },
                |_, _| {},
                |_, work, submitted_at| {
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap();
            assert_eq!(report.scene, scene);
            assert_eq!(report.guest_clear_rgba, Some(clear));
            assert_eq!(report.epoch, 1);
            assert_eq!(report.present_fence, if scene == 1 { 3 } else { 7 });
            assert_eq!(report.draw_fence, if scene == 1 { 0 } else { 6 });
            assert_eq!(
                report.guest_input_submit_mask,
                if scene == 1 { 0 } else { 7 }
            );
            assert_eq!(report.guest_draw_submits, u32::from(scene == 2));
            assert_eq!(report.guest_draw_inputs, (scene == 2).then_some([3, 4, 5]));
            assert_eq!(report.guest_draw_event, if scene == 2 { 6 } else { 0 });
            assert_eq!(report.hlt_status, 0);
            assert_eq!(report.frame.generation, 1);

            let expected_frame = match variant {
                ClientVariant::AlternateClearA => {
                    super::super::super::expected_bgrx(800, 600, clear).unwrap()
                }
                ClientVariant::RedPixelB | ClientVariant::ReversedVerticesB => {
                    let (frame, covered) = super::super::super::triangle::integer_oracle(
                        if variant == ClientVariant::ReversedVerticesB {
                            [[400, 150], [200, 450], [600, 450]]
                        } else {
                            [[400, 150], [600, 450], [200, 450]]
                        },
                        true,
                        if variant == ClientVariant::RedPixelB {
                            [255, 0, 0, 255]
                        } else {
                            [255, 255, 0, 255]
                        },
                        [25, 25, 112, 255],
                    );
                    assert_eq!(
                        covered,
                        if variant == ClientVariant::RedPixelB {
                            60_000
                        } else {
                            0
                        }
                    );
                    frame
                }
                ClientVariant::Standard => unreachable!(),
            };
            super::super::super::triangle::assert_frame(&read_display(&mut lab), &expected_frame);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reversed_guest_draw_without_metal_completion_cannot_reach_present() {
        let context = metal_context();
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        lab.graphics.set_backend_ready(true);
        let error = run_with_hooks(
            &mut lab,
            2,
            CLEAR_RGBA,
            include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
            STEP_LIMIT,
            ClientVariant::ReversedVerticesB,
            |_| {},
            |_, _| {},
            |_, work, submitted_at| {
                if matches!(work.operation, GraphicsOperation::Draw { .. }) {
                    Ok((
                        GraphicsCompletion::ok(),
                        crate::graphics_lab::MetalFacts::default(),
                    ))
                } else {
                    crate::graphics_lab::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                }
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, ClientError::Display(message) if message.contains("guest DRAW reported success without Metal completion"))
        );
        assert_eq!(lab.display.frame_generation(), 0);
        assert_eq!(
            read_reg(&mut lab.bus, LAB_BASE + 0x20).unwrap(),
            GraphicsSlotState::Pending as u32
        );
        // LAST advances when DRAW 6 is accepted, even while its slot is pending.
        assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30).unwrap(), 6);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn malformed_guest_shader_is_reported_by_the_real_backend() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let error = run_with_hooks(
                &mut lab,
                2,
                CLEAR_RGBA,
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
                STEP_LIMIT,
                ClientVariant::Standard,
                |lab| {
                    let mut malformed = super::super::super::shader::fragment_program([1, 1, 0, 1]);
                    let first_instruction =
                        u32::from_le_bytes(malformed[8..12].try_into().unwrap());
                    malformed[8..12]
                        .copy_from_slice(&(first_instruction & !(0x7f << 24)).to_le_bytes());
                    write_ram(&mut lab.bus, INPUT_PIXEL_SHADER, &malformed).unwrap();
                },
                |_, _| {},
                |_, work, submitted_at| {
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap_err();
            assert_eq!(
                error,
                ClientError::GuestHalt(0x200 + GraphicsStatus::Malformed as u32)
            );
            assert_eq!(lab.display.frame_generation(), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x20).unwrap(), 0);
            assert_eq!(read_reg(&mut lab.bus, LAB_BASE + 0x30).unwrap(), 5);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mode_change_during_guest_present_copy_prevents_publication() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let error = run_with_hooks(
                &mut lab,
                1,
                CLEAR_RGBA,
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
                STEP_LIMIT,
                ClientVariant::Standard,
                |_| {},
                |_, _| {},
                |lab, work, submitted_at| {
                    if matches!(work.operation, GraphicsOperation::Present { .. }) {
                        lab.set_mode(DisplayMode {
                            width: 640,
                            height: 480,
                            stride: 2560,
                            ..DISPLAY_MODE
                        })
                        .unwrap();
                    }
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap_err();
            assert_eq!(error, ClientError::GuestHalt(0x302));
            assert_eq!(lab.display.frame_generation(), 0);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn same_mode_revision_change_before_guest_doorbell_is_rejected() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let error = run_with_hooks(
                &mut lab,
                1,
                CLEAR_RGBA,
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
                STEP_LIMIT,
                ClientVariant::Standard,
                |_| {},
                {
                    let mut framebuffer_writes = 0;
                    move |bus, address| {
                        if address >= od_machine::DISPLAY_FRAMEBUFFER_BASE
                            && address
                                < od_machine::DISPLAY_FRAMEBUFFER_BASE
                                    + od_machine::DISPLAY_FRAMEBUFFER_BYTES
                        {
                            framebuffer_writes += 1;
                            if framebuffer_writes == 1024 {
                                write_reg(bus, DISPLAY_BASE + MODE_WIDTH, DISPLAY_MODE.width);
                                write_reg(bus, DISPLAY_BASE + 0x044, DISPLAY_MODE.height);
                                write_reg(bus, DISPLAY_BASE + 0x048, DISPLAY_MODE.format);
                                write_reg(bus, DISPLAY_BASE + 0x04c, 1);
                            }
                        }
                    }
                },
                |_, work, submitted_at| {
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap_err();
            assert!(matches!(error, ClientError::X86(_)));
            assert_eq!(lab.display.frame_generation(), 0);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn shifted_guest_framebuffer_start_is_rejected_before_the_doorbell() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let mut program =
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin")
                    .to_vec();
            let base = (od_machine::DISPLAY_FRAMEBUFFER_BASE as u32).to_le_bytes();
            let offset = program
                .windows(5)
                .position(|bytes| bytes[0] == 0xbf && bytes[1..] == base)
                .expect("fixture has a mov edi, DISPLAY_FRAMEBUFFER_BASE");
            program[offset + 1..offset + 5].copy_from_slice(
                &((od_machine::DISPLAY_FRAMEBUFFER_BASE as u32) + 4).to_le_bytes(),
            );
            let error = run_with_hooks(
                &mut lab,
                1,
                CLEAR_RGBA,
                &program,
                STEP_LIMIT,
                ClientVariant::Standard,
                |_| {},
                |_, _| {},
                |_, work, submitted_at| {
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap_err();
            assert!(matches!(error, ClientError::X86(_)));
            assert_eq!(lab.display.frame_generation(), 0);
            assert_eq!(
                read_reg(&mut lab.bus, DISPLAY_BASE + FRAME_GENERATION).unwrap(),
                0
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn epoch_reset_during_guest_present_is_not_reported_as_success() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let error = run_with_hooks(
                &mut lab,
                1,
                CLEAR_RGBA,
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
                STEP_LIMIT,
                ClientVariant::Standard,
                |_| {},
                |_, _| {},
                |lab, work, submitted_at| {
                    if matches!(work.operation, GraphicsOperation::Present { .. }) {
                        lab.graphics.external_reset();
                    }
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap_err();
            assert!(
                matches!(error, ClientError::StaleEpoch { expected: 1, actual } if actual != 1)
            );
            assert_eq!(lab.display.frame_generation(), 0);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn external_epoch_reset_after_1024_copy_words_prevents_display_publication() {
        let context = metal_context();
        {
            let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
            lab.graphics.set_backend_ready(true);
            let reset_handle = lab.graphics.clone();
            let mut copied_words = 0u64;
            let error = run_with_hooks(
                &mut lab,
                1,
                CLEAR_RGBA,
                include_bytes!("../../../../../tests/fixtures/guest/stage10/graphics_probe.bin"),
                STEP_LIMIT,
                ClientVariant::Standard,
                |_| {},
                |_, address| {
                    if address >= od_machine::DISPLAY_FRAMEBUFFER_BASE
                        && address
                            < od_machine::DISPLAY_FRAMEBUFFER_BASE
                                + od_machine::DISPLAY_FRAMEBUFFER_BYTES
                    {
                        copied_words += 1;
                        if copied_words == 1024 {
                            reset_handle.external_reset();
                        }
                    }
                },
                |_, work, submitted_at| {
                    super::super::super::process_work(work, context.ptr(), submitted_at)
                        .map_err(ClientError::Backend)
                },
            )
            .unwrap_err();
            assert_eq!(copied_words, 1024);
            assert!(
                matches!(error, ClientError::StaleEpoch { expected: 1, actual } if actual != 1)
            );
            assert_eq!(lab.display.frame_generation(), 0);
        }
    }
}

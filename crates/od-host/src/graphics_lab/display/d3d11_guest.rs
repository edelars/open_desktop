//! Bounded execution of the pinned x64 D3D11 guest used by the S10B lab.

use super::*;
use od_machine::graphics_lab::{GraphicsCompletion, GraphicsWork};
use std::time::{Duration, Instant};

const IMAGE_LOAD_GPA: u64 = 0x10_0000;
const GUEST_STACK: u64 = 0x7f_ffd8;
const VERTICES_GPA: u64 = 0x20_000;
const VERTEX_SHADER_GPA: u64 = 0x21_000;
const PIXEL_SHADER_GPA: u64 = 0x22_000;
const PCI_RECOVERY_CONTROL_GPA: u64 = 0x23_000;
#[cfg(test)]
const REPLACEMENT_VERTICES_GPA: u64 = 0x24_000;
#[cfg(test)]
const REPLACEMENT_PIXEL_SHADER_GPA: u64 = 0x25_000;
const SCRATCH_GPA: u64 = 0x30_0000;
#[cfg(test)]
const PCI_IMAGE_OFFSET: u64 = 0x20_0000;
const DISPLAY_BASE: u64 = od_machine::DISPLAY_REGISTERS_BASE;
const DISPLAY_FRAME_GENERATION: u64 = 0x080;
const STEP_LIMIT: u64 = 60_000_000;
const WALL_LIMIT: Duration = Duration::from_secs(300);
const MODE: DisplayMode = DisplayMode {
    width: 800,
    height: 600,
    stride: 3200,
    format: od_machine::DISPLAY_FORMAT_BGRX8888,
};

#[derive(Clone, Copy)]
enum GuestRunMode {
    Normal,
    InjectStale,
    RecoverAfterReset,
    #[cfg(test)]
    ReplaceInputs,
    #[cfg(test)]
    InjectStaleImage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::graphics_lab) enum WorkKind {
    Target,
    Clear,
    Present,
    Destroy,
    Vertices,
    VertexShader,
    PixelShader,
    Draw,
    DestroyInput,
    Reset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::graphics_lab) struct WorkResult {
    pub fence: u32,
    pub kind: WorkKind,
    pub status: u32,
    pub event_value: u64,
    #[cfg(test)]
    pub resources: [u32; 4],
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::graphics_lab) struct PciAccess {
    pub address: u64,
    pub width: u8,
    pub value: u32,
    pub is_write: bool,
}

#[cfg(test)]
#[derive(Default)]
pub(in crate::graphics_lab) struct GuestObservations {
    pub queue_action_writes: Vec<(u64, u32)>,
    pub rep_image_copy: Option<(u64, u64)>,
    pub rep_image_prefix_matches: bool,
    pub image_read_words: u64,
    pub image_read_sequence_ok: bool,
}

pub(in crate::graphics_lab) struct GuestReport {
    pub lab: DisplayGraphicsLab,
    pub mode: DisplayMode,
    pub mode_revision: u64,
    pub frame: Option<FrameInfo>,
    pub frame_generation: u64,
    pub hlt_status: u32,
    pub steps: u64,
    pub work: Vec<WorkResult>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub frames: Vec<(u64, Vec<u8>)>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub scratch_frames: Vec<(u64, Vec<u8>)>,
    pub display_doorbells: u32,
    pub reset_epoch: u32,
    pub present_epoch: u32,
    pub draw_fence: u32,
    pub present_fence: u32,
    pub event_value: u64,
    #[cfg(test)]
    pub queue_base: u64,
    #[cfg(test)]
    pub queue_action_addresses: Vec<u64>,
    #[cfg(test)]
    pub observations: GuestObservations,
    #[cfg(test)]
    pub pci_accesses: Vec<PciAccess>,
    pub stale_present_rejected: bool,
}

struct MetalOwner(*mut super::super::MetalContext);
impl Drop for MetalOwner {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { super::super::od_graphics_lab_metal_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

struct Run<'a> {
    lab: &'a mut DisplayGraphicsLab,
    metal: &'a mut MetalOwner,
    steps: u64,
    work: Vec<WorkResult>,
    frames: Vec<(u64, Vec<u8>)>,
    scratch_frames: Vec<(u64, Vec<u8>)>,
    doorbells: u32,
    reset_epoch: u32,
    inject_stale: bool,
    observe_frames: bool,
    last_draw_fence: u32,
    last_present_fence: u32,
    last_present_event: u64,
    present_epoch: u32,
    queue_base: u64,
    #[cfg(test)]
    queue_action_addresses: Vec<u64>,
    #[cfg(test)]
    inject_stale_image: bool,
    #[cfg(test)]
    observations: GuestObservations,
    #[cfg(test)]
    pci_accesses: Vec<PciAccess>,
    old_present: Option<(
        od_machine::graphics_lab::GraphicsWorkKey,
        GraphicsCompletion,
    )>,
    recover_after_reset: bool,
    stale_present_rejected: bool,
}

struct GuestMemory<'a, 'b>(&'a mut Run<'b>);

pub(in crate::graphics_lab) fn execute(
    image: &[u8],
    inject_stale: bool,
    observe_frames: bool,
) -> Result<GuestReport, String> {
    execute_pci(
        image,
        inject_stale,
        observe_frames,
        od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
        true,
    )
}

pub(in crate::graphics_lab) fn execute_pci(
    image: &[u8],
    inject_stale: bool,
    observe_frames: bool,
    initial_bar: u32,
    pci_present: bool,
) -> Result<GuestReport, String> {
    execute_pci_mode(
        image,
        if inject_stale {
            GuestRunMode::InjectStale
        } else {
            GuestRunMode::Normal
        },
        observe_frames,
        initial_bar,
        pci_present,
        [1, 1, 0, 1],
    )
}

pub(in crate::graphics_lab) fn execute_pci_recovery(
    image: &[u8],
    initial_bar: u32,
    pixel: [u8; 4],
    observe_frames: bool,
) -> Result<GuestReport, String> {
    execute_pci_mode(
        image,
        GuestRunMode::RecoverAfterReset,
        observe_frames,
        initial_bar,
        true,
        pixel,
    )
}

#[cfg(test)]
pub(in crate::graphics_lab) fn execute_pci_reset_during_image_copy(
    image: &[u8],
    initial_bar: u32,
) -> Result<GuestReport, String> {
    execute_pci_mode(
        image,
        GuestRunMode::InjectStaleImage,
        false,
        initial_bar,
        true,
        [1, 1, 0, 1],
    )
}

#[cfg(test)]
pub(in crate::graphics_lab) fn execute_pci_replace_inputs(
    image: &[u8],
    initial_bar: u32,
) -> Result<GuestReport, String> {
    execute_pci_mode(
        image,
        GuestRunMode::ReplaceInputs,
        true,
        initial_bar,
        true,
        [1, 1, 0, 1],
    )
}

fn execute_pci_mode(
    image: &[u8],
    mode: GuestRunMode,
    observe_frames: bool,
    initial_bar: u32,
    pci_present: bool,
    pixel: [u8; 4],
) -> Result<GuestReport, String> {
    if image.len() < 8 || image.len() > 1024 * 1024 {
        return Err(format!(
            "guest image size {} is outside 8..=1 MiB",
            image.len()
        ));
    }
    let entry = u32::from_le_bytes(image[..4].try_into().map_err(|_| "missing entry word")?) as u64;
    if !(IMAGE_LOAD_GPA..IMAGE_LOAD_GPA + image.len() as u64).contains(&entry) {
        return Err(format!(
            "guest entry {entry:#x} is outside the loaded image"
        ));
    }

    let mut context = std::ptr::null_mut();
    let status = unsafe { super::super::od_graphics_lab_metal_create(&mut context) };
    if status != 0 || context.is_null() {
        return Err(format!("create Metal context failed: {status}"));
    }
    let mut metal = MetalOwner(context);
    let mut lab =
        DisplayGraphicsLab::new_programmable_pci(8 * 1024 * 1024, initial_bar, pci_present)
            .map_err(|error| format!("create graphics lab: {error:?}"))?;
    lab.graphics.set_backend_ready(true);
    write_ram(&mut lab.bus, IMAGE_LOAD_GPA, image)?;
    let vertices = super::super::shader::packed_vertices([
        [0.0, 0.5, 0.0],
        [0.5, -0.5, 0.0],
        [-0.5, -0.5, 0.0],
    ]);
    let vertex_program = super::super::shader::vertex_program();
    let pixel_program = super::super::shader::fragment_program(pixel);
    write_ram(&mut lab.bus, VERTICES_GPA, &vertices)?;
    write_ram(&mut lab.bus, VERTEX_SHADER_GPA, &vertex_program)?;
    write_ram(&mut lab.bus, PIXEL_SHADER_GPA, &pixel_program)?;
    if matches!(mode, GuestRunMode::RecoverAfterReset) {
        write_ram(&mut lab.bus, PCI_RECOVERY_CONTROL_GPA, &1u32.to_le_bytes())?;
    }
    #[cfg(test)]
    if matches!(mode, GuestRunMode::InjectStaleImage) {
        let tail = MODE.frame_bytes() as usize - 16;
        write_ram(&mut lab.bus, SCRATCH_GPA + tail as u64, &[0xa5; 16])?;
    }
    #[cfg(test)]
    if matches!(mode, GuestRunMode::ReplaceInputs) {
        let replacement_vertices = super::super::shader::packed_vertices([
            [0.25, 0.5, 0.0],
            [0.75, -0.5, 0.0],
            [-0.25, -0.5, 0.0],
        ]);
        let replacement_pixel_program = super::super::shader::fragment_program([0, 1, 0, 1]);
        if replacement_vertices.len() != vertices.len()
            || replacement_pixel_program.len() != pixel_program.len()
        {
            return Err("replacement DDI inputs must match original lengths".into());
        }
        write_ram(
            &mut lab.bus,
            REPLACEMENT_VERTICES_GPA,
            &replacement_vertices,
        )?;
        write_ram(
            &mut lab.bus,
            REPLACEMENT_PIXEL_SHADER_GPA,
            &replacement_pixel_program,
        )?;
        write_ram(&mut lab.bus, PCI_RECOVERY_CONTROL_GPA, &2u32.to_le_bytes())?;
    }

    let mut run = Run {
        lab: &mut lab,
        metal: &mut metal,
        steps: 0,
        work: Vec::new(),
        frames: Vec::new(),
        scratch_frames: Vec::new(),
        doorbells: 0,
        reset_epoch: 0,
        inject_stale: matches!(
            mode,
            GuestRunMode::InjectStale | GuestRunMode::RecoverAfterReset
        ),
        observe_frames,
        last_draw_fence: 0,
        last_present_fence: 0,
        last_present_event: 0,
        present_epoch: 0,
        queue_base: u64::from(initial_bar),
        #[cfg(test)]
        queue_action_addresses: Vec::new(),
        #[cfg(test)]
        inject_stale_image: matches!(mode, GuestRunMode::InjectStaleImage),
        #[cfg(test)]
        observations: GuestObservations {
            image_read_sequence_ok: true,
            ..GuestObservations::default()
        },
        #[cfg(test)]
        pci_accesses: Vec::new(),
        old_present: None,
        recover_after_reset: matches!(mode, GuestRunMode::RecoverAfterReset),
        stale_present_rejected: false,
    };
    let mut cpu = LongModeState::default();
    cpu.rip = entry;
    cpu.gpr[4] = GUEST_STACK;
    cpu.activity = Some(od_isa::CpuActivity::Running);
    cpu.sti_shadow = Some(od_isa::StiShadow::Clear);
    cpu.rflags &= !(1 << 10);
    cpu.sse = Some(od_isa::state::SseState {
        xmm: [[0; 16]; 16],
        ymm_hi: [[0; 16]; 16],
        mxcsr: 0x1f80,
    });
    cpu.x87 = Some(od_isa::state::X87State::fixture_seed());
    let access = AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::Explicit,
    };
    let deadline = Instant::now() + WALL_LIMIT;
    let hlt_status = loop {
        if Instant::now() >= deadline {
            return Err(step_error(&mut run, cpu.rip, &cpu, "guest wall timeout"));
        }
        if run.steps >= STEP_LIMIT {
            return Err(step_error(&mut run, cpu.rip, &cpu, "guest step limit"));
        }
        let rip = cpu.rip;
        let outcome = {
            let mut memory = GuestMemory(&mut run);
            match od_isa::execute::step(&mut cpu, &mut memory, access) {
                Ok(od_isa::execute::StepOutcome::Unsupported { opcode: 0xf4 }) => {
                    od_isa::execute::step_with_halt_profile(
                        &mut cpu,
                        &mut memory,
                        access,
                        &od_isa::HaltProfile::Long64V1,
                    )
                }
                other => other,
            }
        };
        run.steps += 1;
        match outcome {
            Ok(od_isa::execute::StepOutcome::Halted)
            | Ok(od_isa::execute::StepOutcome::Advanced)
                if cpu.activity == Some(od_isa::CpuActivity::Halted) =>
            {
                break cpu.gpr[0] as u32;
            }
            Ok(od_isa::execute::StepOutcome::Advanced | od_isa::execute::StepOutcome::Branched) => {
            }
            Ok(od_isa::execute::StepOutcome::RepIterationBudgetExhausted) => {
                #[cfg(test)]
                if run.inject_stale_image && run.observations.rep_image_copy.is_none() {
                    let image_base = run.queue_base + PCI_IMAGE_OFFSET;
                    let image_end = image_base + MODE.frame_bytes();
                    let scratch_end = SCRATCH_GPA + MODE.frame_bytes();
                    if (image_base..image_end).contains(&cpu.gpr[6])
                        && (SCRATCH_GPA..scratch_end).contains(&cpu.gpr[7])
                    {
                        let source_offset = cpu.gpr[6] - image_base;
                        let scratch_offset = cpu.gpr[7] - SCRATCH_GPA;
                        if source_offset == 0
                            || source_offset != scratch_offset
                            || source_offset % 4 != 0
                        {
                            return Err(step_error(
                                &mut run,
                                rip,
                                &cpu,
                                "REP IMAGE-to-scratch cursors diverged",
                            ));
                        }
                        let source_first = read_reg(&mut run.lab.bus, image_base)?;
                        let scratch_first = read_reg(&mut run.lab.bus, SCRATCH_GPA)?;
                        run.observations.rep_image_prefix_matches =
                            source_first != 0 && source_first == scratch_first;
                        run.observations.rep_image_copy = Some((cpu.gpr[6], cpu.gpr[7]));
                        run.reset_epoch = reset_backend(&mut run)?;
                    }
                }
                if run.inject_stale
                    && run.reset_epoch == 0
                    && run.frames.is_empty()
                    && (od_machine::DISPLAY_FRAMEBUFFER_BASE
                        ..od_machine::DISPLAY_FRAMEBUFFER_BASE
                            + od_machine::DISPLAY_FRAMEBUFFER_BYTES)
                        .contains(&cpu.gpr[7])
                {
                    run.reset_epoch = reset_backend(&mut run)?;
                }
            }
            Ok(other) => {
                return Err(step_error(
                    &mut run,
                    rip,
                    &cpu,
                    &format!("guest outcome {other:?}"),
                ));
            }
            Err(error) => {
                return Err(step_error(
                    &mut run,
                    rip,
                    &cpu,
                    &format!("guest step: {error:?}"),
                ));
            }
        }
    };

    if hlt_status == 0 && cpu.activity != Some(od_isa::CpuActivity::Halted) {
        return Err("guest stopped without HLT".into());
    }
    let steps = run.steps;
    let work = std::mem::take(&mut run.work);
    let frames = std::mem::take(&mut run.frames);
    let scratch_frames = std::mem::take(&mut run.scratch_frames);
    let doorbells = run.doorbells;
    let reset_epoch = run.reset_epoch;
    let draw_fence = run.last_draw_fence;
    let present_fence = run.last_present_fence;
    let event_value = run.last_present_event;
    let present_epoch = run.present_epoch;
    #[cfg(test)]
    let queue_base = run.queue_base;
    #[cfg(test)]
    let queue_action_addresses = std::mem::take(&mut run.queue_action_addresses);
    #[cfg(test)]
    let observations = std::mem::take(&mut run.observations);
    #[cfg(test)]
    let pci_accesses = std::mem::take(&mut run.pci_accesses);
    let stale_present_rejected = run.stale_present_rejected;
    drop(run);
    let mode = lab.display.current_mode();
    let mode_revision = lab.display.mode_change_count();
    let frame_generation = lab.display.frame_generation();
    let frame = if frame_generation == 0 {
        None
    } else {
        let mut pixels = vec![0; MODE.frame_bytes() as usize];
        let frame = lab
            .display
            .read_frame_into(&lab.bus, &mut pixels)
            .map_err(|error| format!("read final framebuffer: {error:?}"))?;
        if observe_frames && frames.last().is_some_and(|(_, last)| last != &pixels) {
            return Err("final framebuffer differs from guest publication".into());
        }
        Some(frame)
    };
    Ok(GuestReport {
        lab,
        mode,
        mode_revision,
        frame,
        frame_generation,
        hlt_status,
        steps,
        work,
        frames,
        scratch_frames,
        display_doorbells: doorbells,
        reset_epoch,
        present_epoch,
        draw_fence,
        present_fence,
        event_value,
        #[cfg(test)]
        queue_base,
        #[cfg(test)]
        queue_action_addresses,
        #[cfg(test)]
        observations,
        #[cfg(test)]
        pci_accesses,
        stale_present_rejected,
    })
}

impl od_isa::GuestMemory for GuestMemory<'_, '_> {
    fn fetch(&mut self, address: u64, _context: AccessContext) -> Result<u8, MemoryError> {
        self.0
            .lab
            .bus
            .read_physical(GuestPhysicalAddress::new(address), AccessWidth::Byte)
            .map(|value| value as u8)
            .map_err(|error| MemoryError::Backend(format!("fetch {address:#x}: {error:?}")))
    }

    fn read(
        &mut self,
        address: u64,
        _context: AccessContext,
        output: &mut [u8],
    ) -> Result<(), MemoryError> {
        if output.len() == 16 {
            check_ram_vector(address, output.len() as u64)?;
            for half in 0..2 {
                let value = self
                    .0
                    .lab
                    .bus
                    .read_physical(
                        GuestPhysicalAddress::new(address + (half * 8) as u64),
                        AccessWidth::Qword,
                    )
                    .map_err(|error| {
                        MemoryError::Backend(format!("xmm read {address:#x}: {error:?}"))
                    })?;
                output[half * 8..half * 8 + 8].copy_from_slice(&value.to_le_bytes());
            }
            return Ok(());
        }
        let width = access_width(output.len())?;
        let value = self
            .0
            .lab
            .bus
            .read_physical(GuestPhysicalAddress::new(address), width)
            .map_err(|error| MemoryError::Backend(format!("read {address:#x}: {error:?}")))?;
        #[cfg(test)]
        {
            record_pci_access(self.0, address, width, value as u32, false);
            record_image_read(self.0, address, width);
        }
        output.copy_from_slice(&value.to_le_bytes()[..output.len()]);
        Ok(())
    }

    fn write(
        &mut self,
        address: u64,
        _context: AccessContext,
        input: &[u8],
    ) -> Result<(), MemoryError> {
        if input.len() == 16 {
            check_ram_vector(address, input.len() as u64)?;
            for half in 0..2 {
                let chunk: [u8; 8] = input[half * 8..half * 8 + 8]
                    .try_into()
                    .map_err(|_| MemoryError::Backend("malformed XMM write".into()))?;
                let value = u64::from_le_bytes(chunk);
                self.0
                    .lab
                    .bus
                    .write_physical(
                        GuestPhysicalAddress::new(address + (half * 8) as u64),
                        AccessWidth::Qword,
                        value,
                        |_| {},
                    )
                    .map_err(|error| {
                        MemoryError::Backend(format!("xmm write {address:#x}: {error:?}"))
                    })?;
            }
            return Ok(());
        }
        let queue_action = queue_action_base(address);
        let action_time = if queue_action.is_some() && input == 2u32.to_le_bytes() {
            tick_lab_clock(self.0.lab).map_err(MemoryError::Backend)?;
            Some(Instant::now())
        } else {
            if queue_action.is_some() && input == 4u32.to_le_bytes() {
                tick_lab_clock(self.0.lab).map_err(MemoryError::Backend)?;
            }
            None
        };
        let width = access_width(input.len())?;
        let mut bytes = [0; 8];
        bytes[..input.len()].copy_from_slice(input);
        self.0
            .lab
            .bus
            .write_physical(
                GuestPhysicalAddress::new(address),
                width,
                u64::from_le_bytes(bytes),
                |_| {},
            )
            .map_err(|error| MemoryError::Backend(format!("write {address:#x}: {error:?}")))?;
        #[cfg(test)]
        {
            record_pci_access(
                self.0,
                address,
                width,
                u64::from_le_bytes(bytes) as u32,
                true,
            );
            if queue_action.is_some() && input.len() == 4 {
                self.0.observations.queue_action_writes.push((
                    address,
                    u32::from_le_bytes(input.try_into().expect("DWORD action")),
                ));
            }
        }
        if address == DISPLAY_BASE + DISPLAY_FRAME_GENERATION && input.len() == 4 {
            self.0.doorbells += 1;
            if self.0.observe_frames {
                let mut pixels = vec![0; MODE.frame_bytes() as usize];
                let frame = self
                    .0
                    .lab
                    .display
                    .read_frame_into(&self.0.lab.bus, &mut pixels)
                    .map_err(|error| {
                        MemoryError::Backend(format!("read framebuffer: {error:?}"))
                    })?;
                let mut scratch = vec![0; pixels.len()];
                for (index, chunk) in scratch.chunks_exact_mut(4).enumerate() {
                    let value = self
                        .0
                        .lab
                        .bus
                        .read_physical(
                            GuestPhysicalAddress::new(SCRATCH_GPA + index as u64 * 4),
                            AccessWidth::Dword,
                        )
                        .map_err(|error| {
                            MemoryError::Backend(format!("read scratch: {error:?}"))
                        })?;
                    chunk.copy_from_slice(&(value as u32).to_le_bytes());
                }
                self.0.frames.push((frame.generation, pixels));
                self.0.scratch_frames.push((frame.generation, scratch));
            }
        }
        if queue_action.is_some() && input.len() == 4 {
            if let Some(work) = self.0.lab.graphics.take_work() {
                self.0.queue_base = queue_action.expect("queue action was identified");
                #[cfg(test)]
                if input == 2u32.to_le_bytes() {
                    self.0.queue_action_addresses.push(address);
                }
                let started = action_time.unwrap_or_else(Instant::now);
                finish_work(self.0, work, started).map_err(MemoryError::Backend)?;
            }
        }
        Ok(())
    }

    fn mfence(&mut self, _context: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

fn finish_work(run: &mut Run<'_>, work: GraphicsWork, submitted_at: Instant) -> Result<(), String> {
    let kind = kind(&work.operation);
    if kind == WorkKind::Present && work.key.epoch == 2 && work.key.fence == 6 {
        let (stale_key, stale_completion) = run
            .old_present
            .take()
            .ok_or("old PRESENT completion was not captured before recovery")?;
        if stale_key.epoch != 1 || stale_key.fence != 6 {
            return Err("captured stale PRESENT key does not name epoch 1 fence 6".into());
        }
        run.stale_present_rejected = !run.lab.graphics.complete(stale_key, stale_completion);
        if !run.stale_present_rejected {
            return Err("stale epoch 1 PRESENT completion was accepted".into());
        }
    }
    let (status, event_value) = if kind == WorkKind::Reset {
        finish_reset_work(run, &work, reset_metal)?
    } else {
        tick_lab_clock(run.lab)?;
        if read_reg(&mut run.lab.bus, run.queue_base + 0x20)? == 2 {
            let status = read_reg(&mut run.lab.bus, run.queue_base + 0x28)?;
            if status != GraphicsStatus::Timeout as u32 {
                return Err(format!(
                    "unexpected completed graphics status {status} for fence {}",
                    work.key.fence
                ));
            }
            run.work.push(WorkResult {
                fence: work.key.fence,
                kind,
                status,
                event_value: 0,
                #[cfg(test)]
                resources: resource_ids(&work.operation),
            });
            return Ok(());
        }
        let (completion, facts) = super::super::process_work(&work, run.metal.0, submitted_at)
            .map_err(|status| format!("Metal work {:?} failed: {status}", kind))?;
        if run.recover_after_reset
            && kind == WorkKind::Present
            && work.key.epoch == 1
            && work.key.fence == 6
        {
            run.old_present = Some((work.key, completion.clone()));
        }
        tick_lab_clock(run.lab)?;
        if read_reg(&mut run.lab.bus, run.queue_base + 0x20)? != 1 {
            return Err(format!(
                "graphics slot changed before completion for fence {}",
                work.key.fence
            ));
        }
        if !run.lab.graphics.complete(work.key, completion) {
            return Err(format!(
                "graphics completion was rejected for fence {}",
                work.key.fence
            ));
        }
        let status = read_reg(&mut run.lab.bus, run.queue_base + 0x28)?;
        if kind == WorkKind::Draw {
            run.last_draw_fence = work.key.fence;
        }
        if kind == WorkKind::Present {
            run.last_present_fence = work.key.fence;
            run.last_present_event = facts.event_value;
            run.present_epoch = work.key.epoch;
        }
        (status, facts.event_value)
    };
    run.work.push(WorkResult {
        fence: work.key.fence,
        kind,
        status,
        event_value,
        #[cfg(test)]
        resources: resource_ids(&work.operation),
    });
    Ok(())
}

fn finish_reset_work(
    run: &mut Run<'_>,
    work: &GraphicsWork,
    recreate_backend: impl FnOnce(&mut Run<'_>) -> Result<(), String>,
) -> Result<(u32, u64), String> {
    tick_lab_clock(run.lab)?;
    ensure_reset_pending(run, work.key.epoch)?;

    recreate_backend(run)?;

    // Backend recreation is part of RESET's deadline. Tick again before
    // acknowledging it so a slow recreation cannot revive a disabled queue.
    tick_lab_clock(run.lab)?;
    ensure_reset_pending(run, work.key.epoch)?;
    run.lab.graphics.set_backend_ready(true);
    if !run
        .lab
        .graphics
        .complete(work.key, GraphicsCompletion::ok())
    {
        return Err(format!(
            "graphics RESET completion rejected for epoch {}",
            work.key.epoch
        ));
    }
    run.reset_epoch = read_reg(&mut run.lab.bus, run.queue_base + 0x0c)?;
    Ok((read_reg(&mut run.lab.bus, run.queue_base + 0x28)?, 0))
}

fn ensure_reset_pending(run: &mut Run<'_>, expected_epoch: u32) -> Result<(), String> {
    let epoch = read_reg(&mut run.lab.bus, run.queue_base + 0x0c)?;
    let state = read_reg(&mut run.lab.bus, run.queue_base + 0x08)?;
    if epoch != expected_epoch || state != od_machine::graphics_lab::GraphicsState::Resetting as u32
    {
        let status = read_reg(&mut run.lab.bus, run.queue_base + 0x28)?;
        return Err(format!(
            "graphics RESET epoch {expected_epoch} expired before completion: current_epoch={epoch} state={state} status={status}"
        ));
    }
    Ok(())
}

fn reset_backend(run: &mut Run<'_>) -> Result<u32, String> {
    tick_lab_clock(run.lab)?;
    let old = read_reg(&mut run.lab.bus, run.queue_base + 0x0c)?;
    run.lab.graphics.external_reset();
    let new = read_reg(&mut run.lab.bus, run.queue_base + 0x0c)?;
    if old == new {
        return Err("external graphics reset did not advance epoch".into());
    }
    let work = run
        .lab
        .graphics
        .take_work()
        .ok_or("external reset did not queue backend work")?;
    if kind(&work.operation) != WorkKind::Reset {
        return Err("external reset queued non-reset work".into());
    }
    run.reset_epoch = new;
    finish_work(run, work, Instant::now())?;
    Ok(new)
}

fn reset_metal(run: &mut Run<'_>) -> Result<(), String> {
    unsafe { super::super::od_graphics_lab_metal_destroy(run.metal.0) };
    run.metal.0 = std::ptr::null_mut();
    let mut replacement = std::ptr::null_mut();
    let status = unsafe { super::super::od_graphics_lab_metal_create(&mut replacement) };
    if status != 0 || replacement.is_null() {
        return Err(format!("Metal reset recreate failed: {status}"));
    }
    run.metal.0 = replacement;
    Ok(())
}

fn tick_lab_clock(lab: &mut DisplayGraphicsLab) -> Result<(), String> {
    let elapsed = lab.clock_start.elapsed().saturating_add(lab.clock_offset);
    lab.graphics
        .tick_to(elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
        .map_err(|status| format!("graphics clock tick failed: {status:?}"))
}

fn queue_action_base(address: u64) -> Option<u64> {
    [
        od_machine::graphics_lab::LAB_BASE,
        od_machine::graphics_lab::pci::DEFAULT_BAR,
    ]
    .into_iter()
    .find(|base| address == base + 0x18)
}

#[cfg(test)]
fn record_image_read(run: &mut Run<'_>, address: u64, width: AccessWidth) {
    let image_base = run.queue_base + PCI_IMAGE_OFFSET;
    let image_bytes = MODE.frame_bytes();
    if !(image_base..image_base + image_bytes).contains(&address) {
        return;
    }
    let word_offset = run.observations.image_read_words % (image_bytes / 4);
    if width != AccessWidth::Dword || address != image_base + word_offset * 4 {
        run.observations.image_read_sequence_ok = false;
    } else {
        run.observations.image_read_words += 1;
    }
}

#[cfg(test)]
fn record_pci_access(
    run: &mut Run<'_>,
    address: u64,
    width: AccessWidth,
    value: u32,
    is_write: bool,
) {
    let ecam = od_machine::PCI_ECAM_BASE..od_machine::PCI_ECAM_BASE + od_machine::PCI_ECAM_BYTES;
    if ecam.contains(&address) {
        run.pci_accesses.push(PciAccess {
            address,
            width: width.bytes(),
            value,
            is_write,
        });
    }
}

fn read_reg(bus: &mut MachineBus, address: u64) -> Result<u32, String> {
    bus.read_physical(GuestPhysicalAddress::new(address), AccessWidth::Dword)
        .map(|value| value as u32)
        .map_err(|error| format!("read MMIO {address:#x}: {error:?}"))
}

fn kind(operation: &GraphicsOperation) -> WorkKind {
    match operation {
        GraphicsOperation::Target { .. } => WorkKind::Target,
        GraphicsOperation::Clear { .. } => WorkKind::Clear,
        GraphicsOperation::Present { .. } => WorkKind::Present,
        GraphicsOperation::Destroy { .. } => WorkKind::Destroy,
        GraphicsOperation::Vertices { .. } => WorkKind::Vertices,
        GraphicsOperation::VertexShader { .. } => WorkKind::VertexShader,
        GraphicsOperation::PixelShader { .. } => WorkKind::PixelShader,
        GraphicsOperation::Draw { .. } => WorkKind::Draw,
        GraphicsOperation::DestroyInput { .. } => WorkKind::DestroyInput,
        GraphicsOperation::Reset => WorkKind::Reset,
    }
}

#[cfg(test)]
fn resource_ids(operation: &GraphicsOperation) -> [u32; 4] {
    use od_machine::graphics_lab::GraphicsOperation;
    match operation {
        GraphicsOperation::Draw {
            object,
            vertices,
            vertex_shader,
            pixel_shader,
        } => [*object, *vertices, *vertex_shader, *pixel_shader],
        GraphicsOperation::Target { object, .. }
        | GraphicsOperation::Clear { object, .. }
        | GraphicsOperation::Present { object, .. }
        | GraphicsOperation::Destroy { object }
        | GraphicsOperation::Vertices { object, .. }
        | GraphicsOperation::VertexShader { object, .. }
        | GraphicsOperation::PixelShader { object, .. }
        | GraphicsOperation::DestroyInput { object, .. } => [*object, 0, 0, 0],
        GraphicsOperation::Reset => [0; 4],
    }
}

fn access_width(length: usize) -> Result<AccessWidth, MemoryError> {
    match length {
        1 => Ok(AccessWidth::Byte),
        2 => Ok(AccessWidth::Word),
        4 => Ok(AccessWidth::Dword),
        8 => Ok(AccessWidth::Qword),
        _ => Err(MemoryError::Backend(format!(
            "unsupported memory access length {length}"
        ))),
    }
}

fn check_ram_vector(address: u64, bytes: u64) -> Result<(), MemoryError> {
    let end = address
        .checked_add(bytes)
        .ok_or_else(|| MemoryError::Backend("vector address overflow".into()))?;
    if end > 8 * 1024 * 1024 {
        return Err(MemoryError::Backend(format!(
            "vector access outside lab RAM at {address:#x}"
        )));
    }
    Ok(())
}

fn write_ram(bus: &mut MachineBus, address: u64, bytes: &[u8]) -> Result<(), String> {
    for (offset, byte) in bytes.iter().copied().enumerate() {
        bus.write_physical(
            GuestPhysicalAddress::new(address + offset as u64),
            AccessWidth::Byte,
            u64::from(byte),
            |_| {},
        )
        .map_err(|error| format!("initialize guest RAM: {error:?}"))?;
    }
    Ok(())
}

fn step_error(run: &mut Run<'_>, rip: u64, cpu: &LongModeState, detail: &str) -> String {
    let mut bytes = [0; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = run
            .lab
            .bus
            .read_physical(
                GuestPhysicalAddress::new(rip.saturating_add(index as u64)),
                AccessWidth::Byte,
            )
            .unwrap_or(0) as u8;
    }
    format!(
        "{detail} at RIP={rip:#x} bytes={bytes:02x?} EAX={:#x} steps={}",
        cpu.gpr[0] as u32, run.steps
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_run() -> (DisplayGraphicsLab, MetalOwner) {
        let mut context = std::ptr::null_mut();
        let status = unsafe { super::super::super::od_graphics_lab_metal_create(&mut context) };
        assert_eq!(status, 0);
        assert!(!context.is_null());
        let lab = DisplayGraphicsLab::new_programmable(8 * 1024 * 1024).unwrap();
        lab.graphics.set_backend_ready(true);
        (lab, MetalOwner(context))
    }

    #[test]
    fn reset_timeout_is_checked_before_and_after_backend_recreation() {
        // A late work item is rejected before Metal is touched.
        let (mut lab, mut metal) = test_run();
        tick_lab_clock(&mut lab).unwrap();
        lab.graphics.external_reset();
        let reset = lab.graphics.take_work().unwrap();
        assert_eq!(kind(&reset.operation), WorkKind::Reset);
        lab.clock_offset += Duration::from_millis(2_001);
        let mut recreated = false;
        let mut run = Run {
            lab: &mut lab,
            metal: &mut metal,
            steps: 0,
            work: Vec::new(),
            frames: Vec::new(),
            scratch_frames: Vec::new(),
            doorbells: 0,
            reset_epoch: reset.key.epoch,
            inject_stale: false,
            observe_frames: false,
            last_draw_fence: 0,
            last_present_fence: 0,
            last_present_event: 0,
            present_epoch: 0,
            queue_base: LAB_BASE,
            queue_action_addresses: Vec::new(),
            inject_stale_image: false,
            observations: GuestObservations::default(),
            pci_accesses: Vec::new(),
            old_present: None,
            recover_after_reset: false,
            stale_present_rejected: false,
        };
        let result = finish_reset_work(&mut run, &reset, |run| {
            recreated = true;
            reset_metal(run)
        });
        assert!(result.is_err());
        assert!(!recreated);
        assert_eq!(
            read_reg(&mut run.lab.bus, run.queue_base + 0x08).unwrap(),
            od_machine::graphics_lab::GraphicsState::Disabled as u32
        );
        drop(run);

        // A reset that expires during real Metal recreation must also stay
        // disabled and must not be completed successfully.
        let (mut lab, mut metal) = test_run();
        tick_lab_clock(&mut lab).unwrap();
        lab.graphics.external_reset();
        let reset = lab.graphics.take_work().unwrap();
        let mut run = Run {
            lab: &mut lab,
            metal: &mut metal,
            steps: 0,
            work: Vec::new(),
            frames: Vec::new(),
            scratch_frames: Vec::new(),
            doorbells: 0,
            reset_epoch: reset.key.epoch,
            inject_stale: false,
            observe_frames: false,
            last_draw_fence: 0,
            last_present_fence: 0,
            last_present_event: 0,
            present_epoch: 0,
            queue_base: LAB_BASE,
            queue_action_addresses: Vec::new(),
            inject_stale_image: false,
            observations: GuestObservations::default(),
            pci_accesses: Vec::new(),
            old_present: None,
            recover_after_reset: false,
            stale_present_rejected: false,
        };
        let result = finish_reset_work(&mut run, &reset, |run| {
            reset_metal(run)?;
            run.lab.clock_offset += Duration::from_millis(2_001);
            Ok(())
        });
        assert!(result.unwrap_err().contains("expired before completion"));
        assert_eq!(
            read_reg(&mut run.lab.bus, run.queue_base + 0x08).unwrap(),
            od_machine::graphics_lab::GraphicsState::Disabled as u32
        );
        assert_eq!(
            read_reg(&mut run.lab.bus, run.queue_base + 0x2c).unwrap(),
            GraphicsStatus::DeviceLost as u32
        );
        assert!(run.work.is_empty());
    }

    #[test]
    fn initializes_guest_ram_with_every_short_tail_length() {
        let mut lab = DisplayGraphicsLab::new_programmable(8 * 1024 * 1024).unwrap();
        for tail_len in 1..=7usize {
            let address = 0x1000 + (tail_len as u64) * 16;
            let source = (0..tail_len)
                .map(|index| (tail_len * 17 + index) as u8)
                .collect::<Vec<_>>();
            write_ram(&mut lab.bus, address, &source).unwrap();
            let mut actual = vec![0; tail_len];
            for (offset, byte) in actual.iter_mut().enumerate() {
                *byte = lab
                    .bus
                    .read_physical(
                        GuestPhysicalAddress::new(address + offset as u64),
                        AccessWidth::Byte,
                    )
                    .unwrap() as u8;
            }
            assert_eq!(actual, source);
        }
    }
}

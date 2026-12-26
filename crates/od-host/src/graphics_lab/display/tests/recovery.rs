//! S10B-07 recovery checks: one real Metal context per independent display lab.

use super::lifetime::{Probe, Snapshot};
use super::*;
use od_machine::graphics_lab::{
    GraphicsCompletion, GraphicsOperation, GraphicsSlotState, GraphicsState, GraphicsStatus,
    GraphicsWork, GraphicsWorkKey,
};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

const B_MODE: DisplayMode = DisplayMode {
    width: 800,
    height: 600,
    stride: 3200,
    format: od_machine::DISPLAY_FORMAT_BGRX8888,
};
const RESET_ACTION: u32 = 4;
const RESET_TIMEOUT_MS: u64 = 2_000;
const RECOVERY_GUEST_RIP: u64 = 0x9000;
const RECOVERY_GUEST_STEP_LIMIT: u64 = 200_000;
const RECOVERY_GUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GuestAccess {
    write: bool,
    offset: u64,
    value: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GuestQueueAction {
    action: u32,
    epoch: u32,
    state: u32,
    result: u32,
    slot: u32,
    fence: u32,
    status: u32,
    fault: u32,
    last: u32,
}

#[derive(Debug)]
struct RecoveryGuestTrace {
    accesses: Vec<GuestAccess>,
    actions: Vec<GuestQueueAction>,
    reset_started_ms: Option<u64>,
    reset_key: Option<GraphicsWorkKey>,
    reset_completed: bool,
    steps: u64,
    hlt_status: u32,
    saw_resetting_read: bool,
    saw_off_read: bool,
    saw_disabled_read: bool,
    saw_epoch_2_read: bool,
}

struct RecoveryGuestMemory<'a> {
    bus: super::super::BusMemory<'a>,
    accesses: &'a mut Vec<GuestAccess>,
}

impl od_isa::GuestMemory for RecoveryGuestMemory<'_> {
    fn fetch(
        &mut self,
        address: u64,
        context: od_isa::AccessContext,
    ) -> Result<u8, od_isa::MemoryError> {
        od_isa::GuestMemory::fetch(&mut self.bus, address, context)
    }

    fn read(
        &mut self,
        address: u64,
        context: od_isa::AccessContext,
        destination: &mut [u8],
    ) -> Result<(), od_isa::MemoryError> {
        od_isa::GuestMemory::read(&mut self.bus, address, context, destination)?;
        if address >= LAB_BASE && address < LAB_BASE + LAB_SIZE && destination.len() == 4 {
            self.accesses.push(GuestAccess {
                write: false,
                offset: address - LAB_BASE,
                value: u32::from_le_bytes(destination.try_into().unwrap()),
            });
        }
        Ok(())
    }

    fn write(
        &mut self,
        address: u64,
        context: od_isa::AccessContext,
        source: &[u8],
    ) -> Result<(), od_isa::MemoryError> {
        if address >= LAB_BASE && address < LAB_BASE + LAB_SIZE && source.len() == 4 {
            let offset = address - LAB_BASE;
            let value = u32::from_le_bytes(source.try_into().unwrap());
            self.accesses.push(GuestAccess {
                write: true,
                offset,
                value,
            });
        }
        od_isa::GuestMemory::write(&mut self.bus, address, context, source)
    }

    fn mfence(&mut self, context: od_isa::AccessContext) -> Result<(), od_isa::MemoryError> {
        od_isa::GuestMemory::mfence(&mut self.bus, context)
    }
}

fn recovery_guest_queue_action(lab: &mut DisplayGraphicsLab, action: u32) -> GuestQueueAction {
    GuestQueueAction {
        action,
        epoch: super::read_reg(&mut lab.bus, LAB_BASE + 0x0c),
        state: super::read_reg(&mut lab.bus, LAB_BASE + 0x08),
        result: super::read_reg(&mut lab.bus, LAB_BASE + 0x1c),
        slot: super::read_reg(&mut lab.bus, LAB_BASE + 0x20),
        fence: super::read_reg(&mut lab.bus, LAB_BASE + 0x24),
        status: super::read_reg(&mut lab.bus, LAB_BASE + 0x28),
        fault: super::read_reg(&mut lab.bus, LAB_BASE + 0x2c),
        last: super::read_reg(&mut lab.bus, LAB_BASE + 0x30),
    }
}

fn assert_guest_queue_action(
    actual: GuestQueueAction,
    action: u32,
    epoch: u32,
    state: GraphicsState,
    result: GraphicsStatus,
    slot: u32,
    fence: u32,
    status: GraphicsStatus,
    fault: GraphicsStatus,
    last: u32,
) {
    assert_eq!(
        actual,
        GuestQueueAction {
            action,
            epoch,
            state: state as u32,
            result: result as u32,
            slot,
            fence,
            status: status as u32,
            fault: fault as u32,
            last,
        }
    );
}

fn run_recovery_guest(
    owner: &mut RecoveryOwner,
    loss_state: u32,
    reset_failure_site: u32,
    mut after_action: impl FnMut(&mut DisplayGraphicsLab, &GuestQueueAction),
) -> RecoveryGuestTrace {
    assert!(loss_state <= 2);
    let program =
        include_bytes!("../../../../../../tests/fixtures/guest/stage10/graphics_recovery.bin");
    super::super::client::write_ram(&mut owner.lab.bus, RECOVERY_GUEST_RIP, program)
        .unwrap_or_else(|error| panic!("recovery guest RAM load failed: {error:?}"));

    let mut cpu = od_isa::LongModeState::default();
    cpu.rip = RECOVERY_GUEST_RIP;
    cpu.gpr[8] = u64::from(loss_state);
    cpu.activity = Some(od_isa::CpuActivity::Running);
    cpu.sti_shadow = Some(od_isa::StiShadow::Clear);
    cpu.rflags &= !(1 << 10);
    let access_context = od_isa::AccessContext {
        mode: od_isa::InstructionMode::Long64,
        privilege: od_isa::PrivilegeLevel::Ring0,
        origin: od_isa::AccessOrigin::Explicit,
    };
    let deadline = Instant::now() + RECOVERY_GUEST_TIMEOUT;
    let mut trace = RecoveryGuestTrace {
        accesses: Vec::new(),
        actions: Vec::new(),
        reset_started_ms: None,
        reset_key: None,
        reset_completed: false,
        steps: 0,
        hlt_status: 0,
        saw_resetting_read: false,
        saw_off_read: false,
        saw_disabled_read: false,
        saw_epoch_2_read: false,
    };
    let mut reset_work = None;

    loop {
        if Instant::now() >= deadline {
            panic!("recovery guest exceeded its wall timeout: {trace:?}");
        }
        assert!(trace.steps < RECOVERY_GUEST_STEP_LIMIT, "{trace:?}");
        owner.lab.graphics.tick_to(elapsed_ms(&owner.lab)).unwrap();
        let before_access = trace.accesses.len();
        let outcome = {
            let mut memory = RecoveryGuestMemory {
                bus: super::super::BusMemory(&mut owner.lab.bus),
                accesses: &mut trace.accesses,
            };
            let outcome = od_isa::execute::step(&mut cpu, &mut memory, access_context)
                .expect("recovery guest x86 step");
            match outcome {
                od_isa::execute::StepOutcome::Unsupported { opcode: 0xf4 } => {
                    od_isa::execute::step_with_halt_profile(
                        &mut cpu,
                        &mut memory,
                        access_context,
                        &od_isa::HaltProfile::Long64V1,
                    )
                    .expect("recovery guest HLT")
                }
                other => other,
            }
        };
        trace.steps += 1;

        let new_accesses = &trace.accesses[before_access..];
        if let Some(action) = new_accesses
            .iter()
            .find(|access| access.write && access.offset == 0x18)
        {
            let snapshot = recovery_guest_queue_action(&mut owner.lab, action.value);
            trace.actions.push(snapshot);
            after_action(&mut owner.lab, &snapshot);
            if action.value == RESET_ACTION
                && trace.actions.last().is_some_and(|entry| {
                    entry.state == GraphicsState::Resetting as u32
                        && entry.result == GraphicsStatus::Ok as u32
                })
            {
                trace.reset_started_ms = Some(elapsed_ms(&owner.lab));
            }
        }
        if new_accesses.iter().any(|access| {
            !access.write
                && access.offset == 0x08
                && access.value == GraphicsState::Resetting as u32
        }) {
            trace.saw_resetting_read = true;
        }
        if new_accesses.iter().any(|access| {
            !access.write && access.offset == 0x08 && access.value == GraphicsState::Off as u32
        }) {
            trace.saw_off_read = true;
        }
        if new_accesses.iter().any(|access| {
            !access.write && access.offset == 0x08 && access.value == GraphicsState::Disabled as u32
        }) {
            trace.saw_disabled_read = true;
        }
        if new_accesses
            .iter()
            .any(|access| !access.write && access.offset == 0x0c && access.value == 2)
        {
            trace.saw_epoch_2_read = true;
        }

        if let Some(work) = owner.lab.graphics.take_work() {
            assert!(reset_work.is_none(), "recovery guest issued duplicate work");
            assert!(matches!(work.operation, GraphicsOperation::Reset));
            assert_eq!(work.key.fence, 0);
            trace.reset_key = Some(work.key);
            reset_work = Some(work);
        }
        if reset_work.is_some() && trace.saw_resetting_read {
            let work = reset_work.take().unwrap();
            if reset_failure_site == 0 {
                assert!(owner.wait_and_finish_reset(&work));
            } else {
                let deadline = Instant::now() + Duration::from_millis(RESET_TIMEOUT_MS);
                while Instant::now() < deadline
                    && super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08)
                        == GraphicsState::Resetting as u32
                {
                    let _ =
                        owner.finish_reset_at_with_failure(&work, elapsed_ms, reset_failure_site);
                    if super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08)
                        == GraphicsState::Disabled as u32
                    {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(
                    super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
                    GraphicsState::Disabled as u32
                );
            }
            trace.reset_completed = true;
        }

        match outcome {
            od_isa::execute::StepOutcome::Advanced | od_isa::execute::StepOutcome::Branched => {
                if cpu.activity == Some(od_isa::CpuActivity::Halted) {
                    trace.hlt_status = cpu.gpr[0] as u32;
                    break;
                }
            }
            od_isa::execute::StepOutcome::Halted => {
                trace.hlt_status = cpu.gpr[0] as u32;
                break;
            }
            od_isa::execute::StepOutcome::RepIterationBudgetExhausted => {}
            other => panic!("recovery guest stopped with {other:?}"),
        }
    }
    assert!(reset_work.is_none(), "guest halted before RESET retired");
    trace
}

type NativeContext = super::super::super::MetalContext;

unsafe extern "C" {
    fn od_graphics_lab_metal_retired(context: *const NativeContext) -> i32;
    fn od_graphics_lab_metal_event_value_for_test(context: *const NativeContext) -> u64;
    fn od_graphics_lab_metal_suppress_next_completion_notification_for_test(
        context: *mut NativeContext,
        timeout_ms: u32,
    );
    fn od_graphics_lab_metal_suppress_next_event_notification_for_test(
        context: *mut NativeContext,
        timeout_ms: u32,
    );
    fn od_graphics_lab_metal_hold_retirement_for_test(context: *mut NativeContext, hold: u32);
    fn od_graphics_lab_metal_fail_next_command_for_test(context: *mut NativeContext);
}

struct Context(*mut NativeContext, Probe);

impl Context {
    fn new() -> Self {
        match Self::try_new(0) {
            Ok(context) => context,
            Err((status, _probe)) => panic!("Metal context creation failed: {status}"),
        }
    }

    fn try_new(failure_site: u32) -> Result<Self, (i32, Probe)> {
        let probe = Probe::new();
        let mut context = ptr::null_mut();
        let status = probe.create_context(failure_site, &mut context);
        if status != 0 || context.is_null() {
            assert!(
                context.is_null(),
                "failed context creation must clear out pointer"
            );
            return Err((status, probe));
        }
        assert_eq!(unsafe { od_graphics_lab_metal_retired(context) }, 1);
        assert_eq!(
            unsafe { od_graphics_lab_metal_event_value_for_test(context) },
            0
        );
        Ok(Self(context, probe))
    }

    fn retired(&self) -> bool {
        unsafe { od_graphics_lab_metal_retired(self.0) == 1 }
    }

    fn event_value(&self) -> u64 {
        unsafe { od_graphics_lab_metal_event_value_for_test(self.0) }
    }

    fn suppress_completion(&self, timeout_ms: u32) {
        unsafe {
            od_graphics_lab_metal_suppress_next_completion_notification_for_test(self.0, timeout_ms)
        }
    }

    fn suppress_event(&self, timeout_ms: u32) {
        unsafe {
            od_graphics_lab_metal_suppress_next_event_notification_for_test(self.0, timeout_ms)
        }
    }

    fn hold_retirement(&self, hold: bool) {
        unsafe { od_graphics_lab_metal_hold_retirement_for_test(self.0, u32::from(hold)) }
    }

    fn fail_next_command(&self) {
        unsafe { od_graphics_lab_metal_fail_next_command_for_test(self.0) }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { super::super::super::od_graphics_lab_metal_destroy(self.0) };
    }
}

fn assert_probe_released(label: &str, snapshot: Snapshot) {
    assert_eq!(
        snapshot.created, snapshot.released,
        "{label}: resource counts"
    );
    assert_eq!(snapshot.alive, 0, "{label}: live Metal handles");
    assert_eq!(snapshot.created[0], 1, "{label}: context was observed");
    assert_eq!(snapshot.released[0], 1, "{label}: context was released");
    assert_eq!(
        snapshot.commits, snapshot.callbacks,
        "{label}: callbacks retired"
    );
    eprintln!(
        "probe {label}: created={:?} released={:?} seen={:#x} alive={:#x} commits={} callbacks={}",
        snapshot.created,
        snapshot.released,
        snapshot.seen,
        snapshot.alive,
        snapshot.commits,
        snapshot.callbacks,
    );
}

struct RecoveryOwner {
    lab: DisplayGraphicsLab,
    context: Option<Context>,
    created_contexts: u32,
    retired_probes: Vec<Probe>,
}

impl RecoveryOwner {
    fn new() -> Self {
        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        lab.set_mode(B_MODE).unwrap();
        let context = Context::new();
        super::open(&mut lab);
        Self {
            lab,
            context: Some(context),
            created_contexts: 1,
            retired_probes: Vec::new(),
        }
    }

    fn from_guest_open_lab(lab: DisplayGraphicsLab) -> Self {
        let context = Context::new();
        lab.graphics.set_backend_ready(true);
        Self {
            lab,
            context: Some(context),
            created_contexts: 1,
            retired_probes: Vec::new(),
        }
    }

    fn context(&self) -> &Context {
        self.context.as_ref().unwrap()
    }

    fn finish_reset_at(
        &mut self,
        reset: &GraphicsWork,
        now_ms: impl Fn(&DisplayGraphicsLab) -> u64,
    ) -> bool {
        self.finish_reset_at_with_failure(reset, now_ms, 0)
    }

    fn finish_reset_at_with_failure(
        &mut self,
        reset: &GraphicsWork,
        now_ms: impl Fn(&DisplayGraphicsLab) -> u64,
        failure_site: u32,
    ) -> bool {
        self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Resetting as u32
            || !self.context().retired()
        {
            return false;
        }
        self.retired_probes.push(self.context().1.clone());
        drop(self.context.take());
        let context = match Context::try_new(failure_site) {
            Ok(context) => context,
            Err((status, probe)) => {
                self.retired_probes.push(probe);
                self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
                if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08)
                    != GraphicsState::Resetting as u32
                {
                    return false;
                }
                assert_eq!(
                    status, 3,
                    "failed context allocation returns ODMetalAllocation"
                );
                assert!(self.lab.graphics.complete(
                    reset.key,
                    GraphicsCompletion::failed(GraphicsStatus::NoMemory),
                ));
                return false;
            }
        };
        self.created_contexts += 1;
        self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Resetting as u32 {
            self.retired_probes.push(context.1.clone());
            drop(context);
            return false;
        }
        assert_eq!(context.event_value(), 0, "a new epoch gets a fresh event");
        self.context = Some(context);
        self.lab.graphics.set_backend_ready(true);
        self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Resetting as u32 {
            self.retired_probes.push(self.context().1.clone());
            drop(self.context.take());
            return false;
        }
        assert!(
            self.lab
                .graphics
                .complete(reset.key, GraphicsCompletion::ok())
        );
        true
    }

    fn release_disabled_context_if_retired(&mut self) -> bool {
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Disabled as u32 {
            return false;
        }
        let Some(context) = self.context.as_ref() else {
            return false;
        };
        if !context.retired() {
            return false;
        }
        self.retired_probes.push(self.context().1.clone());
        drop(self.context.take());
        true
    }

    fn assert_retired_probes(&mut self, label: &str) {
        for (index, probe) in self.retired_probes.drain(..).enumerate() {
            let snapshot = probe.wait_released();
            assert_probe_released(&format!("{label} context {index}"), snapshot);
            eprintln!(
                "queue {label}: state={} epoch={} result={} slot={} fence={} status={} fault={} last={}",
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x0c),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x1c),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x20),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x24),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x28),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x2c),
                super::read_reg(&mut self.lab.bus, LAB_BASE + 0x30),
            );
        }
    }

    fn wait_and_finish_reset(&mut self, reset: &GraphicsWork) -> bool {
        let deadline = Instant::now() + Duration::from_millis(RESET_TIMEOUT_MS);
        while Instant::now() < deadline {
            self.lab.graphics.tick_to(elapsed_ms(&self.lab)).unwrap();
            if self.finish_reset_at(reset, elapsed_ms) {
                return true;
            }
            if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) == GraphicsState::Disabled as u32
            {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        self.lab.graphics.tick_to(elapsed_ms(&self.lab)).unwrap();
        false
    }

    fn finish_reset_after_cpu_delay(
        &mut self,
        reset: &GraphicsWork,
        start_ms: u64,
        delay_ms: u64,
    ) -> bool {
        let now = start_ms + delay_ms;
        advance_virtual_clock(&mut self.lab, now);
        self.finish_reset_at(reset, |_| now)
    }
}

fn elapsed_ms(lab: &DisplayGraphicsLab) -> u64 {
    lab.clock_start
        .elapsed()
        .saturating_add(lab.clock_offset)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn advance_virtual_clock(lab: &mut DisplayGraphicsLab, target_ms: u64) {
    let real_elapsed = lab.clock_start.elapsed();
    let desired_offset = Duration::from_millis(target_ms).saturating_sub(real_elapsed);
    lab.clock_offset = desired_offset;
    lab.graphics.tick_to(target_ms).unwrap();
}

fn begin_reset(lab: &mut DisplayGraphicsLab) -> (GraphicsWork, u64) {
    let epoch = super::read_reg(&mut lab.bus, LAB_BASE + 0x0c);
    let now = elapsed_ms(lab);
    lab.graphics.tick_to(now).unwrap();
    super::write_queue(lab, 0x14, epoch);
    super::write_queue(lab, 0x18, RESET_ACTION);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x08),
        GraphicsState::Resetting as u32
    );
    let work = lab.graphics.take_work().expect("RESET has backend work");
    assert!(matches!(work.operation, GraphicsOperation::Reset));
    assert_eq!(work.key.fence, 0);
    (work, now)
}

fn submit_finish_ack(
    lab: &mut DisplayGraphicsLab,
    context: &Context,
    fence: u32,
    operation: u32,
    object: u32,
    a: u32,
    b: u32,
) -> super::super::super::MetalFacts {
    let work = super::submit_work(lab, fence, operation, object, a, b);
    let facts = super::finish_on_metal(lab, &work, context.0);
    super::assert_completed(lab, fence, GraphicsStatus::Ok);
    super::ack(lab, fence);
    facts
}

fn publish_a(lab: &mut DisplayGraphicsLab, context: &Context, start_fence: u32) {
    submit_finish_ack(lab, context, start_fence, 1, 1, B_MODE.width, B_MODE.height);
    submit_finish_ack(lab, context, start_fence + 1, 5, 1, 0xff70_1919, 0);
    let present = super::submit_work(lab, start_fence + 2, 7, 1, 0, 0);
    let facts = super::finish_on_metal(lab, &present, context.0);
    assert_eq!(facts.event_value, u64::from(start_fence + 2));
    let frame = lab
        .publish_present(&present, B_MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, lab.display.frame_generation());
    assert_frame_color(lab, frame.generation, 0xff70_1919);
    super::ack(lab, start_fence + 2);
}

fn prepare_b(lab: &mut DisplayGraphicsLab, context: &Context, first_fence: u32) {
    let vertices = super::super::super::shader::packed_vertices([
        [0.0, 0.5, 0.0],
        [0.5, -0.5, 0.0],
        [-0.5, -0.5, 0.0],
    ]);
    let vertex_tokens = super::super::super::shader::vertex_program();
    let pixel_tokens = super::super::super::shader::fragment_program([1, 1, 0, 1]);
    for (index, operation, gpa, bytes) in [
        (0, 2, 0x20_000, vertices.as_slice()),
        (1, 3, 0x21_000, vertex_tokens.as_slice()),
        (2, 4, 0x22_000, pixel_tokens.as_slice()),
    ] {
        let fence = first_fence + index;
        let object = fence;
        super::write_ram(&mut lab.bus, gpa, bytes);
        let work = super::submit_input_work(lab, fence, operation, object, gpa, bytes, [0; 3]);
        super::finish_on_metal(lab, &work, context.0);
        super::assert_completed(lab, fence, GraphicsStatus::Ok);
        super::ack(lab, fence);
    }
    let draw_fence = first_fence + 3;
    super::write_submit_full(
        lab,
        draw_fence,
        6,
        1,
        [first_fence, first_fence + 1, first_fence + 2],
        0,
        0,
    );
    let draw = super::submit_prepared_work(lab);
    let facts = super::finish_on_metal(lab, &draw, context.0);
    assert_eq!(facts.event_value, u64::from(draw_fence));
    super::assert_completed(lab, draw_fence, GraphicsStatus::Ok);
    super::ack(lab, draw_fence);
}

fn publish_b(lab: &mut DisplayGraphicsLab, context: &Context, fence: u32) {
    let present = super::submit_work(lab, fence, 7, 1, 0, 0);
    let facts = super::finish_on_metal(lab, &present, context.0);
    assert_eq!(facts.event_value, u64::from(fence));
    let frame = lab
        .publish_present(&present, B_MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, lab.display.frame_generation());
    assert_frame_b(lab, frame.generation);
    super::ack(lab, fence);
}

fn assert_frame_b(lab: &mut DisplayGraphicsLab, generation: u64) {
    let (expected, covered) = super::super::super::triangle::integer_oracle(
        [[400, 150], [600, 450], [200, 450]],
        true,
        [255, 255, 0, 255],
        [25, 25, 112, 255],
    );
    assert_eq!(covered, 60_000);
    let mut pixels = vec![0; B_MODE.frame_bytes() as usize];
    let frame = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(frame.generation, generation);
    super::super::super::triangle::assert_frame(&pixels, &expected);
}

fn assert_frame_color(lab: &mut DisplayGraphicsLab, generation: u64, rgba: u32) {
    let expected = super::super::super::expected_bgrx(B_MODE.width, B_MODE.height, rgba).unwrap();
    let mut pixels = vec![0; B_MODE.frame_bytes() as usize];
    let frame = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(frame.generation, generation);
    super::super::super::triangle::assert_frame(&pixels, &expected);
}

fn publish_ordinary_display_frame(
    lab: &mut DisplayGraphicsLab,
    raw_bgrx: u32,
    expected_rgba: u32,
    mode_revision: u64,
    generation: u64,
) {
    for offset in (0..B_MODE.frame_bytes()).step_by(4) {
        super::write_reg(
            &mut lab.bus,
            od_machine::DISPLAY_FRAMEBUFFER_BASE + offset,
            raw_bgrx,
        );
    }
    super::write_reg(
        &mut lab.bus,
        super::super::DISPLAY_BASE + super::super::DISPLAY_FRAME_GENERATION,
        1,
    );
    assert_eq!(lab.display.current_mode(), B_MODE);
    assert_eq!(lab.display.mode_change_count(), mode_revision);
    assert_eq!(lab.display.frame_generation(), generation);
    assert_eq!(
        (super::read_reg(
            &mut lab.bus,
            super::super::DISPLAY_BASE + super::super::DISPLAY_STATUS
        ) >> 16)
            & 0xff,
        0
    );
    assert_frame_color(lab, generation, expected_rgba);
}

fn assert_guest_frame(lab: &mut DisplayGraphicsLab, scene: u32, generation: u64, clear: u32) {
    if scene == 1 {
        assert_frame_color(lab, generation, clear);
    } else {
        let background = clear.to_le_bytes();
        let (expected, covered) = super::super::super::triangle::integer_oracle(
            [[400, 150], [600, 450], [200, 450]],
            true,
            [255, 255, 0, 255],
            background,
        );
        assert_eq!(covered, 60_000);
        let mut pixels = vec![0; B_MODE.frame_bytes() as usize];
        let frame = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
        assert_eq!(frame.generation, generation);
        super::super::super::triangle::assert_frame(&pixels, &expected);
    }
}

fn prepare_target_and_clear(
    lab: &mut DisplayGraphicsLab,
    context: &Context,
    first_fence: u32,
    clear: u32,
) {
    for (fence, operation, object, a, b) in [
        (first_fence, 1, first_fence, B_MODE.width, B_MODE.height),
        (first_fence + 1, 5, first_fence, clear, 0),
    ] {
        let work = super::submit_work(lab, fence, operation, object, a, b);
        super::finish_on_metal(lab, &work, context.0);
        super::assert_completed(lab, fence, GraphicsStatus::Ok);
        super::ack(lab, fence);
    }
}

fn guest_run(owner: &mut RecoveryOwner, scene: u32, clear: u32) -> super::client::ClientReport {
    let context = owner.context().0;
    super::client::run(&mut owner.lab, context, scene, clear)
        .unwrap_or_else(|error| panic!("guest scene {scene} failed: {error:?}"))
}

fn assert_queue(
    lab: &mut DisplayGraphicsLab,
    result: GraphicsStatus,
    state: GraphicsState,
    slot: u32,
    fence: u32,
    status: GraphicsStatus,
    fault: GraphicsStatus,
    last: u32,
) {
    for (offset, expected) in [
        (0x1c, result as u32),
        (0x08, state as u32),
        (0x20, slot),
        (0x24, fence),
        (0x28, status as u32),
        (0x2c, fault as u32),
        (0x30, last),
    ] {
        assert_eq!(
            super::read_reg(&mut lab.bus, LAB_BASE + offset),
            expected,
            "register {offset:#x}"
        );
    }
}

fn assert_disabled_queue(lab: &mut DisplayGraphicsLab, epoch: u32, result: GraphicsStatus) {
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x0c), epoch);
    assert_queue(
        lab,
        result,
        GraphicsState::Disabled,
        0,
        0,
        GraphicsStatus::Ok,
        GraphicsStatus::DeviceLost,
        0,
    );
}

fn read_image(lab: &mut DisplayGraphicsLab, byte_len: usize) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(byte_len);
    for offset in (0..byte_len).step_by(4) {
        pixels.extend_from_slice(
            &super::read_reg(&mut lab.bus, LAB_BASE + IMAGE_BASE + offset as u64).to_le_bytes(),
        );
    }
    pixels
}

fn run_signal_loss_case(scene: u32, loss_state: u32) {
    run_signal_loss_case_with_reset_failure(scene, loss_state, 0);
}

fn run_signal_loss_case_with_reset_failure(scene: u32, loss_state: u32, reset_failure_site: u32) {
    const FIRST_CLEAR: u32 = 0xff70_1919;
    const INTERMEDIATE_CLEAR: u32 = 0xffa7_21e4;
    const REPEAT_CLEAR: u32 = 0xffd0_7a28;

    let lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let mut owner = RecoveryOwner::from_guest_open_lab(lab);
    let first = guest_run(&mut owner, scene, FIRST_CLEAR);
    assert_eq!(
        (first.epoch, first.mode_revision, first.frame.generation),
        (1, 1, 1)
    );
    assert_eq!(first.scene, scene);
    assert_eq!(first.event_value, u64::from(first.present_fence));
    assert_eq!(owner.context().event_value(), first.event_value);
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Ready as u32
    );
    assert_guest_frame(&mut owner.lab, scene, 1, FIRST_CLEAR);

    let last = super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x30);
    assert_eq!(last, if scene == 1 { 4 } else { 11 });
    let first_fence = last.checked_add(1).expect("queue fence has room");
    prepare_target_and_clear(
        &mut owner.lab,
        owner.context.as_ref().unwrap(),
        first_fence,
        INTERMEDIATE_CLEAR,
    );
    let present_fence = first_fence + 2;
    let pending = (loss_state != 0)
        .then(|| super::submit_work(&mut owner.lab, present_fence, 7, first_fence, 0, 0));

    if loss_state == 2 {
        let pixels =
            super::super::super::expected_bgrx(B_MODE.width, B_MODE.height, INTERMEDIATE_CLEAR)
                .unwrap();
        let context = owner.context().0;
        let facts = super::finish_on_metal(&mut owner.lab, pending.as_ref().unwrap(), context);
        super::assert_completed(&mut owner.lab, present_fence, GraphicsStatus::Ok);
        assert_eq!(facts.event_value, u64::from(present_fence));
        assert_eq!(pixels.len(), B_MODE.frame_bytes() as usize);
        assert_eq!(super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x20), 2);
        assert_eq!(read_image(&mut owner.lab, pixels.len()), pixels);
    }

    owner.lab.graphics.signal_loss();
    let (expected_slot, expected_fence, expected_status) = match loss_state {
        0 => (0, 0, GraphicsStatus::Ok),
        1 => (2, present_fence, GraphicsStatus::DeviceLost),
        _ => (2, present_fence, GraphicsStatus::Ok),
    };
    assert_queue(
        &mut owner.lab,
        GraphicsStatus::Ok,
        GraphicsState::Lost,
        expected_slot,
        expected_fence,
        expected_status,
        GraphicsStatus::DeviceLost,
        if loss_state == 0 {
            first_fence + 1
        } else {
            present_fence
        },
    );
    assert_eq!(owner.lab.display.frame_generation(), 1);
    assert_guest_frame(&mut owner.lab, scene, 1, FIRST_CLEAR);
    if loss_state == 1 {
        assert!(
            !owner
                .lab
                .graphics
                .complete(pending.as_ref().unwrap().key, GraphicsCompletion::ok())
        );
    }

    let lost_last = if scene == 1 {
        if loss_state == 0 { 6 } else { 7 }
    } else if loss_state == 0 {
        13
    } else {
        14
    };
    let mut saw_done_image_before_guest_ack = false;
    let trace = run_recovery_guest(&mut owner, loss_state, reset_failure_site, |lab, action| {
        if loss_state == 2
            && action.action == RESET_ACTION
            && action.result == GraphicsStatus::Busy as u32
        {
            let expected =
                super::super::super::expected_bgrx(B_MODE.width, B_MODE.height, INTERMEDIATE_CLEAR)
                    .unwrap();
            assert_eq!(read_image(lab, expected.len()), expected);
            saw_done_image_before_guest_ack = true;
        }
        if loss_state == 2 && action.action == 3 {
            assert!(
                read_image(lab, B_MODE.frame_bytes() as usize)
                    .into_iter()
                    .all(|byte| byte == 0)
            );
        }
    });
    assert_eq!(
        trace.hlt_status,
        if reset_failure_site == 0 { 0 } else { 0x564 },
        "guest recovery HLT"
    );
    assert!(trace.saw_resetting_read, "guest did not observe RESETTING");
    if reset_failure_site == 0 {
        assert!(
            trace.saw_off_read && trace.saw_epoch_2_read,
            "guest did not observe OFF/EPOCH=2"
        );
        assert!(!trace.saw_disabled_read);
    } else {
        assert!(
            trace.saw_disabled_read && trace.saw_epoch_2_read,
            "guest did not observe DISABLED/EPOCH=2"
        );
        assert!(!trace.saw_off_read);
    }
    assert!(trace.reset_completed);
    assert_eq!(trace.actions.len(), if loss_state == 0 { 3 } else { 5 });
    let reset_actions: Vec<_> = trace
        .accesses
        .iter()
        .enumerate()
        .filter(|(_, access)| access.write && access.offset == 0x18 && access.value == RESET_ACTION)
        .collect();
    assert_eq!(reset_actions.len(), if loss_state == 0 { 2 } else { 3 });
    for (index, (action_index, _)) in reset_actions.iter().enumerate() {
        let expected_epoch = if index == 0 { 0 } else { 1 };
        let expect = trace.accesses[..*action_index]
            .iter()
            .rfind(|access| access.write && access.offset == 0x14)
            .expect("guest writes EXPECT before every RESET");
        assert_eq!(expect.value, expected_epoch, "RESET #{index} EXPECT");
    }
    assert_guest_queue_action(
        trace.actions[0],
        RESET_ACTION,
        1,
        GraphicsState::Lost,
        GraphicsStatus::StaleEpoch,
        expected_slot,
        expected_fence,
        expected_status,
        GraphicsStatus::DeviceLost,
        lost_last,
    );
    if loss_state != 0 {
        assert_guest_queue_action(
            trace.actions[1],
            RESET_ACTION,
            1,
            GraphicsState::Lost,
            GraphicsStatus::Busy,
            GraphicsSlotState::Done as u32,
            present_fence,
            expected_status,
            GraphicsStatus::DeviceLost,
            lost_last,
        );
        assert_guest_queue_action(
            trace.actions[2],
            3,
            1,
            GraphicsState::Lost,
            GraphicsStatus::Ok,
            GraphicsSlotState::Empty as u32,
            0,
            GraphicsStatus::Ok,
            GraphicsStatus::DeviceLost,
            lost_last,
        );
        let ack_action = trace
            .accesses
            .iter()
            .position(|access| access.write && access.offset == 0x18 && access.value == 3)
            .unwrap();
        let ack_id = trace
            .accesses
            .iter()
            .position(|access| {
                access.write && access.offset == 0x34 && access.value == present_fence
            })
            .unwrap();
        let fence_read = trace.accesses[..ack_action]
            .iter()
            .rposition(|access| {
                !access.write && access.offset == 0x24 && access.value == present_fence
            })
            .unwrap();
        assert!(fence_read < ack_id && ack_id < ack_action);
    }
    let submit_action = trace
        .accesses
        .iter()
        .position(|access| access.write && access.offset == 0x18 && access.value == 2)
        .unwrap();
    let submit_writes = &trace.accesses[..submit_action];
    assert!(
        submit_writes.iter().any(|access| {
            access.write && access.offset == 0x40 && access.value == lost_last + 1
        })
    );
    assert!(
        submit_writes
            .iter()
            .any(|access| access.write && access.offset == 0x44 && access.value == 7)
    );
    assert!(
        submit_writes
            .iter()
            .any(|access| { access.write && access.offset == 0x48 && access.value == first_fence })
    );
    let submit = trace.actions[trace.actions.len() - 2];
    assert_guest_queue_action(
        submit,
        2,
        1,
        GraphicsState::Lost,
        GraphicsStatus::DeviceLost,
        GraphicsSlotState::Empty as u32,
        0,
        GraphicsStatus::Ok,
        GraphicsStatus::DeviceLost,
        lost_last,
    );
    if loss_state == 2 {
        assert!(saw_done_image_before_guest_ack);
    }
    let reset = *trace.actions.last().unwrap();
    assert_guest_queue_action(
        reset,
        RESET_ACTION,
        2,
        GraphicsState::Resetting,
        GraphicsStatus::Ok,
        GraphicsSlotState::Empty as u32,
        0,
        GraphicsStatus::Ok,
        GraphicsStatus::Ok,
        0,
    );
    let reset_started_ms = trace.reset_started_ms.unwrap();
    assert!(elapsed_ms(&owner.lab) >= reset_started_ms);
    if reset_failure_site == 0 {
        assert_eq!(owner.created_contexts, 2);
        assert_eq!(owner.context().event_value(), 0);
    } else {
        assert_eq!(owner.created_contexts, 1);
        assert!(owner.context.is_none());
    }
    owner.assert_retired_probes("guest signal-loss reset");
    assert_eq!(trace.reset_key.unwrap().fence, 0);
    assert_eq!(super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x0c), 2);
    if reset_failure_site == 0 {
        assert_queue(
            &mut owner.lab,
            GraphicsStatus::Ok,
            GraphicsState::Off,
            GraphicsSlotState::Empty as u32,
            0,
            GraphicsStatus::Ok,
            GraphicsStatus::Ok,
            0,
        );
    } else {
        assert_disabled_queue(&mut owner.lab, 2, GraphicsStatus::Ok);
    }
    assert_eq!(owner.lab.display.frame_generation(), 1);
    assert_guest_frame(&mut owner.lab, scene, 1, FIRST_CLEAR);
    if let Some(pending) = pending {
        assert!(
            !owner
                .lab
                .graphics
                .complete(pending.key, GraphicsCompletion::ok())
        );
    }

    super::write_submit_full(
        &mut owner.lab,
        1,
        1,
        1,
        [B_MODE.width, B_MODE.height, 0],
        0,
        0,
    );
    super::write_queue(&mut owner.lab, 0x14, 1);
    super::write_queue(&mut owner.lab, 0x18, 2);
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x1c),
        GraphicsStatus::StaleEpoch as u32
    );
    if reset_failure_site == 0 {
        assert_eq!(
            super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
            GraphicsState::Off as u32
        );
    } else {
        assert_disabled_queue(&mut owner.lab, 2, GraphicsStatus::StaleEpoch);
        assert_guest_frame(&mut owner.lab, scene, 1, FIRST_CLEAR);
        eprintln!(
            "guest recovery disabled scene={scene} loss={loss_state} status={} epoch=2 generation=1 contexts={}",
            trace.hlt_status, owner.created_contexts,
        );
        return;
    }
    let second = guest_run(&mut owner, scene, REPEAT_CLEAR);
    assert_eq!(
        (second.epoch, second.mode_revision, second.frame.generation),
        (2, 2, 2)
    );
    assert_eq!(second.draw_fence, first.draw_fence);
    assert_eq!(second.present_fence, first.present_fence);
    assert_eq!(second.event_value, u64::from(second.present_fence));
    assert!(elapsed_ms(&owner.lab) >= reset_started_ms);
    assert_guest_frame(&mut owner.lab, scene, 2, REPEAT_CLEAR);
    eprintln!(
        "guest recovery scene={scene} loss={loss_state} steps={} actions={:?} reset_epoch={} final_epoch=2 frame_gen={}",
        trace.steps,
        trace
            .actions
            .iter()
            .map(|action| action.action)
            .collect::<Vec<_>>(),
        trace.reset_key.unwrap().epoch,
        second.frame.generation,
    );
}

#[test]
fn guest_recovery_reports_disabled_when_reset_context_creation_fails() {
    run_signal_loss_case_with_reset_failure(2, 0, 5);
}

fn wait_event_value(context: &Context, value: u64) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while context.event_value() < value && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(context.event_value(), value);
}

fn wait_context_retired(context: &Context) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !context.retired() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    assert!(context.retired());
}

#[test]
fn guest_client_recovers_after_signal_loss_at_empty_pending_and_done() {
    for scene in [1, 2] {
        for loss_state in [0, 1, 2] {
            run_signal_loss_case(scene, loss_state);
        }
    }
}

#[test]
fn lost_commit_retires_before_recreate_and_keeps_other_machine_live() {
    let mut first = RecoveryOwner::new();
    let mut second = RecoveryOwner::new();
    assert_eq!(first.created_contexts, 1);
    assert_eq!(second.created_contexts, 1);
    publish_a(&mut first.lab, first.context.as_ref().unwrap(), 1);
    publish_a(&mut second.lab, second.context.as_ref().unwrap(), 1);
    prepare_b(&mut second.lab, second.context.as_ref().unwrap(), 4);
    publish_b(&mut second.lab, second.context.as_ref().unwrap(), 8);

    prepare_b(&mut first.lab, first.context.as_ref().unwrap(), 4);
    publish_b(&mut first.lab, first.context.as_ref().unwrap(), 8);
    first.context().suppress_completion(50);
    let lost = super::submit_work(&mut first.lab, 9, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut first.lab, &lost, first.context.as_ref().unwrap().0);
    assert_eq!(facts.operation_status, 5); // injected notification timeout after commit
    super::assert_completed(&mut first.lab, 9, GraphicsStatus::Timeout);
    super::ack(&mut first.lab, 9);
    wait_event_value(first.context.as_ref().unwrap(), 9);
    wait_context_retired(first.context.as_ref().unwrap());
    assert_frame_b(&mut first.lab, 2);
    assert!(
        !first
            .lab
            .graphics
            .complete(lost.key, GraphicsCompletion::ok())
    );

    let (reset, _) = begin_reset(&mut first.lab);
    first.lab.graphics.external_reset();
    assert!(first.wait_and_finish_reset(&reset));
    assert_eq!(first.created_contexts, 2);
    assert_eq!(first.context().event_value(), 0);
    first.assert_retired_probes("two-machine recovery");
    assert_frame_b(&mut first.lab, 2);

    super::open(&mut first.lab);
    publish_a(&mut first.lab, first.context.as_ref().unwrap(), 1);
    prepare_b(&mut first.lab, first.context.as_ref().unwrap(), 4);
    publish_b(&mut first.lab, first.context.as_ref().unwrap(), 8);
    let new_present = super::submit_work(&mut first.lab, 9, 7, 1, 0, 0);
    assert_eq!(new_present.key.fence, lost.key.fence);
    assert_ne!(new_present.key.epoch, lost.key.epoch);
    assert!(
        !first
            .lab
            .graphics
            .complete(lost.key, GraphicsCompletion::ok())
    );
    let facts = super::finish_on_metal(
        &mut first.lab,
        &new_present,
        first.context.as_ref().unwrap().0,
    );
    assert_eq!(facts.event_value, 9);
    assert_eq!(super::read_reg(&mut first.lab.bus, LAB_BASE + 0x28), 0);
    assert_eq!(super::read_reg(&mut first.lab.bus, LAB_BASE + 0x20), 2);
    assert_frame_b(&mut first.lab, 4); // prior generation remains visible until PRESENT
    let frame = first
        .lab
        .publish_present(&new_present, B_MODE, first.lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 5);
    assert_frame_b(&mut first.lab, 5);
    assert!(
        !first
            .lab
            .graphics
            .complete(lost.key, GraphicsCompletion::ok())
    );
    super::ack(&mut first.lab, 9);

    let first_current_probe = first.context().1.clone();
    drop(first);
    assert_probe_released(
        "first machine final context",
        first_current_probe.wait_released(),
    );
    assert_eq!(second.created_contexts, 1);
    super::write_submit_full(&mut second.lab, 9, 6, 1, [4, 5, 6], 0, 0);
    let repeat_draw = super::submit_prepared_work(&mut second.lab);
    let facts = super::finish_on_metal(
        &mut second.lab,
        &repeat_draw,
        second.context.as_ref().unwrap().0,
    );
    assert_eq!(facts.event_value, 9);
    super::assert_completed(&mut second.lab, 9, GraphicsStatus::Ok);
    super::ack(&mut second.lab, 9);
    publish_b(&mut second.lab, second.context.as_ref().unwrap(), 10);
    assert_eq!(second.created_contexts, 1);
    let neighbor_snapshot = second.context().1.snapshot();
    assert_eq!(neighbor_snapshot.created[0], 1);
    assert_eq!(neighbor_snapshot.released[0], 0);
}

#[test]
fn committed_command_failure_retires_and_recovers_guest_frame_without_publication() {
    const FIRST_CLEAR: u32 = 0xff70_1919;
    const INTERMEDIATE_CLEAR: u32 = 0xffa7_21e4;
    const RECOVERED_CLEAR: u32 = 0xffd0_7a28;

    let lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let mut owner = RecoveryOwner::from_guest_open_lab(lab);
    let first = guest_run(&mut owner, 1, FIRST_CLEAR);
    assert_eq!((first.epoch, first.frame.generation), (1, 1));
    assert_guest_frame(&mut owner.lab, 1, 1, FIRST_CLEAR);

    let first_fence = super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x30) + 1;
    assert_eq!(first_fence, 5);
    prepare_target_and_clear(
        &mut owner.lab,
        owner.context.as_ref().unwrap(),
        first_fence,
        INTERMEDIATE_CLEAR,
    );
    let present_fence = first_fence + 2;
    let failed_present = super::submit_work(&mut owner.lab, present_fence, 7, first_fence, 0, 0);
    owner.context().fail_next_command();
    let facts = super::finish_on_metal(
        &mut owner.lab,
        &failed_present,
        owner.context.as_ref().unwrap().0,
    );
    assert_eq!(facts.operation_status, 6); // ODMetalCommandFailed after a real commit
    assert_eq!(facts.completion_status, -1);
    assert!(facts.event_value >= u64::from(present_fence));
    wait_event_value(owner.context.as_ref().unwrap(), u64::from(present_fence));
    wait_context_retired(owner.context.as_ref().unwrap());
    super::assert_completed(&mut owner.lab, present_fence, GraphicsStatus::DeviceLost);
    assert_queue(
        &mut owner.lab,
        GraphicsStatus::Ok,
        GraphicsState::Lost,
        2,
        present_fence,
        GraphicsStatus::DeviceLost,
        GraphicsStatus::DeviceLost,
        present_fence,
    );
    assert_eq!(owner.lab.display.frame_generation(), 1);
    assert_guest_frame(&mut owner.lab, 1, 1, FIRST_CLEAR);
    assert!(
        read_image(&mut owner.lab, B_MODE.frame_bytes() as usize)
            .into_iter()
            .all(|byte| byte == 0)
    );
    assert!(
        !owner
            .lab
            .graphics
            .complete(failed_present.key, GraphicsCompletion::ok())
    );

    super::ack(&mut owner.lab, present_fence);
    assert_queue(
        &mut owner.lab,
        GraphicsStatus::Ok,
        GraphicsState::Lost,
        0,
        0,
        GraphicsStatus::Ok,
        GraphicsStatus::DeviceLost,
        present_fence,
    );
    assert!(
        !owner
            .lab
            .graphics
            .complete(failed_present.key, GraphicsCompletion::ok())
    );
    let (reset, _) = begin_reset(&mut owner.lab);
    assert!(owner.wait_and_finish_reset(&reset));
    assert_eq!(owner.created_contexts, 2);
    assert_eq!(owner.context().event_value(), 0);
    owner.assert_retired_probes("command failure reset");
    assert!(
        !owner
            .lab
            .graphics
            .complete(failed_present.key, GraphicsCompletion::ok())
    );

    let recovered = guest_run(&mut owner, 1, RECOVERED_CLEAR);
    assert_eq!((recovered.epoch, recovered.frame.generation), (2, 2));
    assert_eq!(recovered.present_fence, first.present_fence);
    assert_eq!(recovered.event_value, u64::from(recovered.present_fence));
    assert_guest_frame(&mut owner.lab, 1, 2, RECOVERED_CLEAR);
}

fn event_suppression_and_reset_deadline_scenario(ordinary_display: bool) {
    let mut owner = RecoveryOwner::new();
    publish_a(&mut owner.lab, owner.context.as_ref().unwrap(), 1);
    owner.context().suppress_event(50);
    let lost = super::submit_work(&mut owner.lab, 4, 5, 1, 0xffe4_a721, 0);
    let facts = super::finish_on_metal(&mut owner.lab, &lost, owner.context.as_ref().unwrap().0);
    assert_eq!(facts.operation_status, 5);
    wait_event_value(owner.context.as_ref().unwrap(), 4);
    wait_context_retired(owner.context.as_ref().unwrap());
    super::ack(&mut owner.lab, 4);

    let (reset, start_ms) = begin_reset(&mut owner.lab);
    let old_context = owner.context.as_ref().unwrap().0;
    owner.context().hold_retirement(true);
    owner.lab.graphics.external_reset();
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Resetting as u32
    );
    assert!(!owner.finish_reset_after_cpu_delay(&reset, start_ms, RESET_TIMEOUT_MS - 1));
    assert_eq!(owner.context.as_ref().unwrap().0, old_context);
    assert_eq!(owner.context().event_value(), 4);
    assert_eq!(owner.created_contexts, 1);
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Resetting as u32
    );
    owner.context().hold_retirement(false);
    assert!(owner.finish_reset_after_cpu_delay(&reset, start_ms, RESET_TIMEOUT_MS - 1));
    assert_eq!(owner.created_contexts, 2);
    assert_eq!(owner.context().event_value(), 0);
    owner.assert_retired_probes("1999 ms reset");
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Off as u32
    );

    super::open(&mut owner.lab);
    submit_finish_ack(
        &mut owner.lab,
        owner.context.as_ref().unwrap(),
        1,
        1,
        1,
        B_MODE.width,
        B_MODE.height,
    );
    assert_eq!(owner.context().event_value(), 1);
    let target_probe = owner.context().1.snapshot();
    assert_eq!(
        target_probe.created[4], 1,
        "one TARGET creates one retirement ticket"
    );
    assert_eq!(target_probe.commits, 1);
    assert_eq!(target_probe.callbacks, 1);
    wait_context_retired(owner.context.as_ref().unwrap());
    owner.context().hold_retirement(true);
    let held_context = owner.context.as_ref().unwrap().0;
    let held_snapshot = owner.context().1.snapshot();
    assert_eq!(held_snapshot.created[0], 1);
    assert_eq!(held_snapshot.released[0], 0);
    assert_eq!(
        held_snapshot.alive & 1,
        1,
        "held TARGET texture is retained"
    );
    let frame_before_disabled_reset = owner.lab.display.frame_generation();
    let (disabled_reset, disabled_start) = begin_reset(&mut owner.lab);
    owner.lab.graphics.external_reset(); // must not restart the 2000 ms timer
    assert!(!owner.finish_reset_after_cpu_delay(
        &disabled_reset,
        disabled_start,
        RESET_TIMEOUT_MS - 1
    ));
    assert_eq!(owner.context.as_ref().unwrap().0, held_context);
    assert_eq!(owner.context().event_value(), 1);
    assert_eq!(owner.created_contexts, 2);
    let held_after_1999 = owner.context().1.snapshot();
    assert_eq!(held_after_1999.created, held_snapshot.created);
    assert_eq!(held_after_1999.commits, held_snapshot.commits);
    assert_eq!(held_after_1999.seen, held_snapshot.seen);
    assert_eq!(held_after_1999.released[0], 0);
    assert_eq!(held_after_1999.released[4], 0);
    assert_eq!(
        held_after_1999.alive & 1,
        1,
        "held TARGET texture remains live"
    );
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Resetting as u32
    );
    owner.lab.graphics.external_reset();
    assert!(!owner.finish_reset_after_cpu_delay(&disabled_reset, disabled_start, RESET_TIMEOUT_MS));
    let disabled_epoch = super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x0c);
    assert_eq!(disabled_epoch, 3);
    assert_disabled_queue(&mut owner.lab, disabled_epoch, GraphicsStatus::Ok);
    let mode_revision = owner.lab.display.mode_change_count();
    const SECOND_DISPLAY_RGBA: u32 = 0xff32_78d4;
    if ordinary_display {
        assert_frame_color(&mut owner.lab, frame_before_disabled_reset, 0xff70_1919);
        assert_eq!(owner.lab.display.current_mode(), B_MODE);
        let before = owner.context().1.snapshot();
        const SECOND_DISPLAY_RAW_BGRX: u32 = 0x00d4_7832;
        publish_ordinary_display_frame(
            &mut owner.lab,
            SECOND_DISPLAY_RAW_BGRX,
            SECOND_DISPLAY_RGBA,
            mode_revision,
            2,
        );
        let after = owner.context().1.snapshot();
        assert_eq!(after.commits, before.commits);
        assert_eq!(after.callbacks, before.callbacks);
        assert_eq!(after.created, before.created);
        assert_eq!(owner.context().event_value(), 1);
        eprintln!(
            "disabled ordinary display: epoch={disabled_epoch} generation=2 revision={mode_revision} rgba={SECOND_DISPLAY_RGBA:#010x} metal_commits={}",
            before.commits,
        );
    }
    assert!(!owner.release_disabled_context_if_retired());
    owner.context().hold_retirement(false);
    assert!(!owner.finish_reset_after_cpu_delay(&disabled_reset, disabled_start, RESET_TIMEOUT_MS));
    assert!(
        !owner
            .lab
            .graphics
            .complete(disabled_reset.key, GraphicsCompletion::ok())
    );
    assert_eq!(owner.context.as_ref().unwrap().0, held_context);
    assert_eq!(owner.context().event_value(), 1);
    assert_eq!(owner.created_contexts, 2);
    let held_after_2000 = owner.context().1.snapshot();
    assert_eq!(held_after_2000.created, held_snapshot.created);
    assert_eq!(held_after_2000.commits, held_snapshot.commits);
    assert_eq!(held_after_2000.seen, held_snapshot.seen);
    assert_eq!(held_after_2000.released[0], 0);
    assert_eq!(held_after_2000.released[4], 0);
    assert_eq!(
        held_after_2000.alive & 1,
        1,
        "held TARGET texture remains live"
    );
    wait_context_retired(owner.context());
    assert!(owner.release_disabled_context_if_retired());
    assert!(!owner.release_disabled_context_if_retired());
    owner.assert_retired_probes("disabled after retirement");
    assert!(owner.context.is_none());
    owner.lab.graphics.external_reset();
    assert_disabled_queue(&mut owner.lab, disabled_epoch, GraphicsStatus::Ok);
    assert_eq!(owner.created_contexts, 2);
    assert!(
        !owner
            .lab
            .graphics
            .complete(disabled_reset.key, GraphicsCompletion::ok())
    );
    if ordinary_display {
        assert_eq!(owner.lab.display.frame_generation(), 2);
        assert_frame_color(&mut owner.lab, 2, SECOND_DISPLAY_RGBA);
        const THIRD_DISPLAY_RAW_BGRX: u32 = 0x002b_51c4;
        const THIRD_DISPLAY_RGBA: u32 = 0xffc4_512b;
        publish_ordinary_display_frame(
            &mut owner.lab,
            THIRD_DISPLAY_RAW_BGRX,
            THIRD_DISPLAY_RGBA,
            mode_revision,
            3,
        );
        assert!(owner.context.is_none());
        assert_eq!(owner.created_contexts, 2);
        assert_disabled_queue(&mut owner.lab, disabled_epoch, GraphicsStatus::Ok);
        eprintln!(
            "disabled ordinary display after retirement: epoch={disabled_epoch} generation=3 rgba={THIRD_DISPLAY_RGBA:#010x} contexts={}",
            owner.created_contexts,
        );
    } else {
        assert_eq!(
            owner.lab.display.frame_generation(),
            frame_before_disabled_reset
        );
        assert_frame_color(&mut owner.lab, 1, 0xff70_1919);
    }
}

#[test]
fn event_suppression_and_reset_deadline_do_not_create_after_disabled() {
    event_suppression_and_reset_deadline_scenario(false);
}

#[test]
fn ordinary_display_remains_available_while_acceleration_is_disabled() {
    event_suppression_and_reset_deadline_scenario(true);
}

#[test]
fn reset_context_recreation_allocation_failure_disables_only_acceleration() {
    const FIRST_CLEAR: u32 = 0xff70_1919;
    const DISPLAY_RAW_BGRX: u32 = 0x00d4_7832;
    const DISPLAY_RGBA: u32 = 0xff32_78d4;

    let mut owner = RecoveryOwner::new();
    publish_a(&mut owner.lab, owner.context.as_ref().unwrap(), 1);
    assert_frame_color(&mut owner.lab, 1, FIRST_CLEAR);
    wait_context_retired(owner.context());
    let revision = owner.lab.display.mode_change_count();
    let (reset, start_ms) = begin_reset(&mut owner.lab);

    assert!(!owner.finish_reset_at_with_failure(&reset, |_| start_ms + 1, 5));
    assert!(owner.context.is_none());
    assert_eq!(owner.created_contexts, 1);
    assert_eq!(owner.retired_probes.len(), 2);
    assert_disabled_queue(&mut owner.lab, 2, GraphicsStatus::Ok);
    let partial_probe = owner.retired_probes.last().unwrap().clone();
    let partial = partial_probe.snapshot();
    assert_eq!(partial.created[0], 1);
    assert_eq!(partial.created[4], 0, "partial context issued no ticket");
    assert_eq!(partial.commits, 0, "partial context sent no Metal work");
    assert_eq!(partial.callbacks, 0);
    assert_frame_color(&mut owner.lab, 1, FIRST_CLEAR);

    owner.assert_retired_probes("reset context allocation failure");

    assert!(
        !owner
            .lab
            .graphics
            .complete(reset.key, GraphicsCompletion::ok())
    );
    owner.lab.graphics.external_reset();
    assert!(owner.lab.graphics.take_work().is_none());
    assert!(owner.context.is_none());
    assert_eq!(owner.created_contexts, 1);
    assert_disabled_queue(&mut owner.lab, 2, GraphicsStatus::Ok);

    super::write_queue(&mut owner.lab, 0x10, od_machine::graphics_lab::VERSION);
    super::write_queue(&mut owner.lab, 0x14, 2);
    super::write_queue(&mut owner.lab, 0x18, 1);
    assert!(owner.lab.graphics.take_work().is_none());
    assert_disabled_queue(&mut owner.lab, 2, GraphicsStatus::DeviceLost);

    assert_frame_color(&mut owner.lab, 1, FIRST_CLEAR);
    publish_ordinary_display_frame(&mut owner.lab, DISPLAY_RAW_BGRX, DISPLAY_RGBA, revision, 2);
    assert_eq!(owner.created_contexts, 1);
    assert!(owner.context.is_none());
    assert_disabled_queue(&mut owner.lab, 2, GraphicsStatus::DeviceLost);
    eprintln!(
        "reset recreate allocation failure: status=3 epoch=2 state=Disabled generation=2 rgba={DISPLAY_RGBA:#010x} contexts={}",
        owner.created_contexts,
    );
}

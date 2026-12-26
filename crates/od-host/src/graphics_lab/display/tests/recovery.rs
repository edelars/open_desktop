//! S10B-07 recovery checks: one real Metal context per independent display lab.

use super::*;
use od_machine::graphics_lab::{
    GraphicsCompletion, GraphicsOperation, GraphicsState, GraphicsStatus, GraphicsWork,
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
}

struct Context(*mut NativeContext);

impl Context {
    fn new() -> Self {
        let mut context = ptr::null_mut();
        assert_eq!(
            unsafe { super::super::super::od_graphics_lab_metal_create(&mut context) },
            0
        );
        assert!(!context.is_null());
        assert_eq!(unsafe { od_graphics_lab_metal_retired(context) }, 1);
        assert_eq!(
            unsafe { od_graphics_lab_metal_event_value_for_test(context) },
            0
        );
        Self(context)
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
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { super::super::super::od_graphics_lab_metal_destroy(self.0) };
    }
}

struct RecoveryOwner {
    lab: DisplayGraphicsLab,
    context: Option<Context>,
    created_contexts: u32,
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
        self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Resetting as u32
            || !self.context().retired()
        {
            return false;
        }
        drop(self.context.take());
        let context = Context::new();
        self.created_contexts += 1;
        self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Resetting as u32 {
            drop(context);
            return false;
        }
        assert_eq!(context.event_value(), 0, "a new epoch gets a fresh event");
        self.context = Some(context);
        self.lab.graphics.set_backend_ready(true);
        self.lab.graphics.tick_to(now_ms(&self.lab)).unwrap();
        if super::read_reg(&mut self.lab.bus, LAB_BASE + 0x08) != GraphicsState::Resetting as u32 {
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

    drop(first);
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
}

#[test]
fn event_suppression_and_reset_deadline_do_not_create_after_disabled() {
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
    wait_context_retired(owner.context.as_ref().unwrap());
    owner.context().hold_retirement(true);
    let held_context = owner.context.as_ref().unwrap().0;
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
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Resetting as u32
    );
    owner.lab.graphics.external_reset();
    assert!(!owner.finish_reset_after_cpu_delay(&disabled_reset, disabled_start, RESET_TIMEOUT_MS));
    assert_eq!(
        super::read_reg(&mut owner.lab.bus, LAB_BASE + 0x08),
        GraphicsState::Disabled as u32
    );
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
    assert_frame_color(&mut owner.lab, 1, 0xff70_1919);
}

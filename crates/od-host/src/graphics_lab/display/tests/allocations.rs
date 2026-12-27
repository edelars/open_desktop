//! Real Metal allocation refusal checks after the guest SUBMIT has been accepted.

use super::lifetime::Probe;
use super::*;
use od_machine::graphics_lab::{GraphicsState, GraphicsStatus};
use std::ptr;

const MODE: DisplayMode = DisplayMode {
    width: 800,
    height: 600,
    stride: 3200,
    format: od_machine::DISPLAY_FORMAT_BGRX8888,
};

type NativeContext = super::super::super::MetalContext;

unsafe extern "C" {
    fn od_graphics_lab_metal_create_failing_for_test(
        out_context: *mut *mut NativeContext,
        failure_site: u32,
    ) -> i32;
    fn od_graphics_lab_metal_fail_next_preparation_for_test(context: *mut NativeContext, site: u32);
    fn od_graphics_lab_metal_fail_next_command_buffer_for_test(context: *mut NativeContext);
    fn od_graphics_lab_metal_fail_next_present_staging_allocation_for_test(
        context: *mut NativeContext,
    );
    fn od_graphics_lab_metal_fail_next_vertices_allocation_for_test(context: *mut NativeContext);
    fn od_graphics_lab_metal_event_value_for_test(context: *const NativeContext) -> u64;
}

struct Context(*mut NativeContext, Probe);

impl Context {
    fn new() -> Self {
        let probe = Probe::new();
        let mut context = ptr::null_mut();
        assert_eq!(probe.create_context(0, &mut context), 0);
        assert!(!context.is_null());
        Self(context, probe)
    }

    fn fail_next_present_staging(&self) {
        unsafe { od_graphics_lab_metal_fail_next_present_staging_allocation_for_test(self.0) };
    }

    fn fail_next_vertices(&self) {
        unsafe { od_graphics_lab_metal_fail_next_vertices_allocation_for_test(self.0) };
    }

    fn fail_next_command_buffer(&self) {
        unsafe { od_graphics_lab_metal_fail_next_command_buffer_for_test(self.0) };
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { super::super::super::od_graphics_lab_metal_destroy(self.0) };
    }
}

fn fail_preparation(context: &Context, site: u32) {
    unsafe { od_graphics_lab_metal_fail_next_preparation_for_test(context.0, site) };
}

mod preparation;
mod submission;

fn publish_first_frame(lab: &mut DisplayGraphicsLab, context: &Context) -> Vec<u8> {
    lab.set_mode(MODE).unwrap();
    super::open(lab);
    let target = super::submit_work(lab, 1, 1, 1, MODE.width, MODE.height);
    let facts = super::finish_on_metal(lab, &target, context.0);
    assert_eq!(facts.operation_status, 0);
    super::assert_completed(lab, 1, GraphicsStatus::Ok);
    super::ack(lab, 1);

    let clear = super::submit_work(lab, 2, 5, 1, 0xff70_1919, 0);
    super::finish_on_metal(lab, &clear, context.0);
    super::assert_completed(lab, 2, GraphicsStatus::Ok);
    super::ack(lab, 2);

    let present = super::submit_work(lab, 3, 7, 1, 0, 0);
    let facts = super::finish_on_metal(lab, &present, context.0);
    assert_eq!(facts.event_value, 3);
    super::assert_completed(lab, 3, GraphicsStatus::Ok);
    let revision = lab.display.mode_change_count();
    let frame = lab.publish_present(&present, MODE, revision).unwrap();
    assert_eq!(frame.generation, 1);
    super::ack(lab, 3);

    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, frame.generation);
    pixels
}

fn assert_no_memory_and_busy(
    lab: &mut DisplayGraphicsLab,
    fence: u32,
    opcode: u32,
    object: u32,
    args: [u32; 3],
    gpa: u64,
    bytes: u32,
) {
    super::assert_completed(lab, fence, GraphicsStatus::NoMemory);
    super::write_submit_full(lab, fence + 1, opcode, object, args, gpa, bytes);
    super::write_queue(lab, 0x14, 1);
    super::write_queue(lab, 0x18, 2);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x1c),
        GraphicsStatus::Busy as u32
    );
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x24), fence);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x28),
        GraphicsStatus::NoMemory as u32
    );
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x30), fence);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x08),
        GraphicsState::Ready as u32
    );
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x2c),
        GraphicsStatus::Ok as u32
    );
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x20), 2);
}

#[test]
fn context_creation_allocation_sites_return_allocation_and_clear_output() {
    for failure_site in 1..=5 {
        let mut context = ptr::dangling_mut::<NativeContext>();
        let status =
            unsafe { od_graphics_lab_metal_create_failing_for_test(&mut context, failure_site) };
        assert_eq!(status, 3, "context allocation site {failure_site}");
        assert!(
            context.is_null(),
            "context allocation site {failure_site} left output set"
        );
    }
    let context = Context::new();
    drop(context);
}

#[test]
fn target_command_buffer_failure_is_acknowledged_then_retry_is_zeroed() {
    let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
    let context = Context::new();
    lab.set_mode(MODE).unwrap();
    super::open(&mut lab);
    let original_generation = lab.display.frame_generation();
    context.fail_next_command_buffer();

    let mut other_lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
    let other_context = Context::new();
    other_lab.set_mode(MODE).unwrap();
    super::open(&mut other_lab);
    let other_target = super::submit_work(&mut other_lab, 1, 1, 1, MODE.width, MODE.height);
    let other_facts = super::finish_on_metal(&mut other_lab, &other_target, other_context.0);
    assert_eq!(
        other_facts.operation_status, 0,
        "another context is unaffected"
    );
    super::assert_completed(&mut other_lab, 1, GraphicsStatus::Ok);
    super::ack(&mut other_lab, 1);

    let failed = super::submit_work(&mut lab, 1, 1, 1, MODE.width, MODE.height);
    let facts = super::finish_on_metal(&mut lab, &failed, context.0);
    assert_eq!(facts.operation_status, 3);
    assert_eq!(facts.event_value, 0);
    assert_eq!(
        unsafe { od_graphics_lab_metal_event_value_for_test(context.0) },
        0
    );
    assert_no_memory_and_busy(&mut lab, 1, 1, 2, [MODE.width, MODE.height, 0], 0, 0);
    assert_eq!(lab.display.frame_generation(), original_generation);
    super::ack(&mut lab, 1);

    let retry = super::submit_work(&mut lab, 2, 1, 2, MODE.width, MODE.height);
    let facts = super::finish_on_metal(&mut lab, &retry, context.0);
    assert_eq!(facts.operation_status, 0);
    assert_eq!(facts.event_value, 2);
    super::assert_completed(&mut lab, 2, GraphicsStatus::Ok);
    super::ack(&mut lab, 2);

    let present = super::submit_work(&mut lab, 3, 7, 2, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &present, context.0);
    assert_eq!(facts.event_value, 3);
    super::assert_completed(&mut lab, 3, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 1);
    let mut pixels = vec![0xff; MODE.frame_bytes() as usize];
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, 1);
    assert!(
        pixels.iter().all(|byte| *byte == 0),
        "successful retry TARGET must be cleared"
    );
    super::ack(&mut lab, 3);
}

#[test]
fn clear_command_buffer_failure_preserves_texture_then_retry_changes_pixels() {
    let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
    let context = Context::new();
    let old_pixels = publish_first_frame(&mut lab, &context);
    let old_generation = lab.display.frame_generation();
    let old_event = unsafe { od_graphics_lab_metal_event_value_for_test(context.0) };
    context.fail_next_command_buffer();

    let failed = super::submit_work(&mut lab, 4, 5, 1, 0xff123456, 0);
    let facts = super::finish_on_metal(&mut lab, &failed, context.0);
    assert_eq!(facts.operation_status, 3);
    assert_eq!(facts.event_value, old_event);
    assert_eq!(
        unsafe { od_graphics_lab_metal_event_value_for_test(context.0) },
        old_event
    );
    assert_no_memory_and_busy(&mut lab, 4, 7, 1, [0; 3], 0, 0);
    assert_eq!(lab.display.frame_generation(), old_generation);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, old_generation);
    assert_eq!(pixels, old_pixels);
    super::ack(&mut lab, 4);

    let present = super::submit_work(&mut lab, 5, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &present, context.0);
    assert_eq!(facts.event_value, 5);
    super::assert_completed(&mut lab, 5, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, old_generation + 1);
    pixels.fill(0);
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, frame.generation);
    assert_eq!(
        pixels, old_pixels,
        "failed CLEAR left the previous texture unchanged"
    );
    super::ack(&mut lab, 5);

    let clear = super::submit_work(&mut lab, 6, 5, 1, 0xff123456, 0);
    let facts = super::finish_on_metal(&mut lab, &clear, context.0);
    assert_eq!(facts.operation_status, 0);
    assert_eq!(facts.event_value, 6);
    super::assert_completed(&mut lab, 6, GraphicsStatus::Ok);
    super::ack(&mut lab, 6);
    let updated = super::submit_work(&mut lab, 7, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &updated, context.0);
    assert_eq!(facts.event_value, 7);
    super::assert_completed(&mut lab, 7, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&updated, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, old_generation + 2);
    pixels.fill(0);
    lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    let expected = super::super::super::expected_bgrx(MODE.width, MODE.height, 0xff123456).unwrap();
    assert_eq!(pixels, expected);
    super::ack(&mut lab, 7);
}

#[test]
fn present_staging_allocation_failure_preserves_published_display_and_can_retry() {
    let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
    let context = Context::new();
    let old_pixels = publish_first_frame(&mut lab, &context);
    let old_generation = lab.display.frame_generation();
    let old_event = 3;
    context.fail_next_present_staging();

    let failed = super::submit_work(&mut lab, 4, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &failed, context.0);
    assert_eq!(
        facts.operation_status, 3,
        "Metal staging allocation refusal"
    );
    assert_eq!(facts.completion_status, -1);
    assert_eq!(
        facts.event_value, old_event,
        "failed allocation cannot signal a new event"
    );
    assert_no_memory_and_busy(&mut lab, 4, 7, 1, [0; 3], 0, 0);
    assert_eq!(lab.display.frame_generation(), old_generation);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, old_generation);
    assert_eq!(pixels, old_pixels);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x20_0000),
        0,
        "ACKed IMAGE stays hidden"
    );
    super::ack(&mut lab, 4);
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);

    let retry = super::submit_work(&mut lab, 5, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &retry, context.0);
    assert_eq!(facts.event_value, 5);
    super::assert_completed(&mut lab, 5, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&retry, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 2);
    let expected =
        super::super::super::expected_bgrx(MODE.width, MODE.height, 0xff70_1919).unwrap();
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, 2);
    assert_eq!(pixels, old_pixels);
    assert_eq!(pixels, expected);
    super::ack(&mut lab, 5);
    pixels.fill(0);
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, 2);
    assert_eq!(pixels, expected);
}

#[test]
fn vertices_allocation_failure_is_context_local_and_does_not_create_resource() {
    let mut failed_lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let failed_context = Context::new();
    failed_lab.set_mode(MODE).unwrap();
    super::open(&mut failed_lab);
    let target = super::submit_work(&mut failed_lab, 1, 1, 1, MODE.width, MODE.height);
    super::finish_on_metal(&mut failed_lab, &target, failed_context.0);
    super::assert_completed(&mut failed_lab, 1, GraphicsStatus::Ok);
    super::ack(&mut failed_lab, 1);

    let mut other_lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let other_context = Context::new();
    super::open(&mut other_lab);
    let vertices = super::super::super::shader::packed_vertices([
        [0.0, 0.5, 0.0],
        [0.5, -0.5, 0.0],
        [-0.5, -0.5, 0.0],
    ]);

    failed_context.fail_next_vertices();
    let other_work = super::submit_input_work(&mut other_lab, 1, 2, 1, 0x20_000, &vertices, [0; 3]);
    let other_facts = super::finish_on_metal(&mut other_lab, &other_work, other_context.0);
    assert_eq!(
        other_facts.operation_status, 0,
        "another context is unaffected"
    );
    super::assert_completed(&mut other_lab, 1, GraphicsStatus::Ok);
    super::ack(&mut other_lab, 1);

    let failed_work =
        super::submit_input_work(&mut failed_lab, 2, 2, 2, 0x20_000, &vertices, [0; 3]);
    super::finish_on_metal(&mut failed_lab, &failed_work, failed_context.0);
    assert_no_memory_and_busy(
        &mut failed_lab,
        2,
        2,
        3,
        [0; 3],
        0x20_000,
        vertices.len() as u32,
    );
    assert_eq!(
        unsafe { od_graphics_lab_metal_event_value_for_test(failed_context.0) },
        1
    );
    super::ack(&mut failed_lab, 2);

    let clear = super::submit_work(&mut failed_lab, 3, 5, 1, 0xff70_1919, 0);
    let clear_facts = super::finish_on_metal(&mut failed_lab, &clear, failed_context.0);
    assert_eq!(
        clear_facts.operation_status, 0,
        "the original target remains live"
    );
    super::assert_completed(&mut failed_lab, 3, GraphicsStatus::Ok);
    super::ack(&mut failed_lab, 3);

    let retry = super::submit_input_work(&mut failed_lab, 4, 2, 4, 0x20_000, &vertices, [0; 3]);
    let retry_facts = super::finish_on_metal(&mut failed_lab, &retry, failed_context.0);
    assert_eq!(retry_facts.operation_status, 0);
    super::assert_completed(&mut failed_lab, 4, GraphicsStatus::Ok);
    super::ack(&mut failed_lab, 4);
}

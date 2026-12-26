//! Guest queue failures during real Metal shader and pipeline preparation.

use super::*;
use crate::graphics_lab::{shader, triangle};
use od_machine::graphics_lab::{GraphicsState, GraphicsStatus};

fn event(context: &Context) -> u64 {
    unsafe { super::od_graphics_lab_metal_event_value_for_test(context.0) }
}

fn assert_failed(
    lab: &mut DisplayGraphicsLab,
    context: &Context,
    fence: u32,
    status: GraphicsStatus,
    event_value: u64,
) {
    super::assert_completed(lab, fence, status);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x08),
        GraphicsState::Ready as u32
    );
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x2c),
        GraphicsStatus::Ok as u32
    );
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x24), fence);
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x30), fence);
    assert_eq!(
        event(context),
        event_value,
        "preparation failure does not signal Metal event"
    );
    super::write_submit_full(lab, fence + 1, 7, 1, [0; 3], 0, 0);
    super::write_queue(lab, 0x14, 1);
    super::write_queue(lab, 0x18, 2);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x1c),
        GraphicsStatus::Busy as u32
    );
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x24), fence);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x28),
        status as u32
    );
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x30), fence);
}

fn assert_released(context: Context, expected_created: [u32; 5]) {
    let probe = context.1.clone();
    drop(context);
    let snapshot = probe.wait_released();
    assert_eq!(
        snapshot.created, snapshot.released,
        "project allocations released"
    );
    assert_eq!(snapshot.alive, 0, "SDK weak observations all cleared");
    assert_eq!(snapshot.created, expected_created);
    assert_eq!(snapshot.commits, expected_created[4]);
    assert_eq!(snapshot.callbacks, expected_created[4]);
    eprintln!("preparation probe released: {snapshot:?}");
}

fn input(
    lab: &mut DisplayGraphicsLab,
    context: &Context,
    fence: u32,
    op: u32,
    gpa: u64,
    bytes: &[u8],
) {
    super::write_ram(&mut lab.bus, gpa, bytes);
    let work = super::submit_input_work(lab, fence, op, fence, gpa, bytes, [0; 3]);
    let _facts = super::finish_on_metal(lab, &work, context.0);
}

fn create_vertices(lab: &mut DisplayGraphicsLab, context: &Context, fence: u32) {
    let bytes = shader::packed_vertices([[0.0, 0.5, 0.0], [0.5, -0.5, 0.0], [-0.5, -0.5, 0.0]]);
    input(lab, context, fence, 2, 0x20_000, &bytes);
    super::assert_completed(lab, fence, GraphicsStatus::Ok);
    super::ack(lab, fence);
}

fn prepare_other_shader(lab: &mut DisplayGraphicsLab, context: &Context, fence: u32, stage: u32) {
    let (op, gpa, bytes) = if stage == 3 {
        (3, 0x21_000, shader::vertex_program())
    } else {
        (4, 0x22_000, shader::fragment_program([1, 1, 0, 1]))
    };
    input(lab, context, fence, op, gpa, &bytes);
    assert_eq!(event(context), 3);
    super::assert_completed(lab, fence, GraphicsStatus::Ok);
    super::ack(lab, fence);
}

fn destroy_input(lab: &mut DisplayGraphicsLab, context: &Context, fence: u32, object: u32) {
    let work = super::submit_work(lab, fence, 8, object, 0, 0);
    let facts = super::finish_on_metal(lab, &work, context.0);
    assert_eq!(facts.operation_status, 0);
    assert_eq!(event(context), 3, "DESTROY does not signal a GPU event");
    super::assert_completed(lab, fence, GraphicsStatus::Ok);
    super::ack(lab, fence);
}

fn assert_b_frame(lab: &mut DisplayGraphicsLab, generation: u64) {
    let (expected, covered) = triangle::integer_oracle(
        [[400, 150], [600, 450], [200, 450]],
        true,
        [255, 255, 0, 255],
        [25, 25, 112, 255],
    );
    assert_eq!(covered, 60_000);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    let frame = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(frame.generation, generation);
    triangle::assert_frame(&pixels, &expected);
}

fn draw_and_publish(
    lab: &mut DisplayGraphicsLab,
    context: &Context,
    draw_fence: u32,
    inputs: [u32; 3],
) {
    super::write_submit_full(lab, draw_fence, 6, 1, inputs, 0, 0);
    let draw = super::submit_prepared_work(lab);
    let facts = super::finish_on_metal(lab, &draw, context.0);
    assert_eq!(facts.event_value, u64::from(draw_fence));
    super::assert_completed(lab, draw_fence, GraphicsStatus::Ok);
    super::ack(lab, draw_fence);
    let present_fence = draw_fence + 1;
    let present = super::submit_work(lab, present_fence, 7, 1, 0, 0);
    let facts = super::finish_on_metal(lab, &present, context.0);
    assert_eq!(facts.event_value, u64::from(present_fence));
    super::assert_completed(lab, present_fence, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 2);
    assert_b_frame(lab, 2);
    super::ack(lab, present_fence);
}

fn shader_failure(stage: u32, site: u32) {
    let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let context = Context::new();
    let previous = super::publish_first_frame(&mut lab, &context);
    assert_eq!(event(&context), 3);
    create_vertices(&mut lab, &context, 4);

    let shader_fence = if stage == 3 { 5 } else { 6 };
    if stage == 4 {
        prepare_other_shader(&mut lab, &context, 5, 3);
    }
    let (op, gpa, bytes) = if stage == 3 {
        (3, 0x21_000, shader::vertex_program())
    } else {
        (4, 0x22_000, shader::fragment_program([1, 1, 0, 1]))
    };
    super::fail_preparation(&context, site);
    if stage == 3 && site == 5 {
        let invalid_msl = [0xff];
        assert_eq!(
            unsafe {
                crate::graphics_lab::od_graphics_lab_metal_create_shader(
                    context.0,
                    0xfeed,
                    stage,
                    bytes.as_ptr(),
                    bytes.len(),
                    invalid_msl.as_ptr(),
                    invalid_msl.len(),
                )
            },
            8,
            "invalid MSL fails before the shader-entry allocation site"
        );
    }
    let expected_status = if site == 9 {
        GraphicsStatus::Compile
    } else {
        GraphicsStatus::NoMemory
    };
    input(&mut lab, &context, shader_fence, op, gpa, &bytes);
    assert_failed(&mut lab, &context, shader_fence, expected_status, 3);
    assert_eq!(lab.display.frame_generation(), 1);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(
        pixels, previous,
        "failed shader preparation preserves the frame"
    );
    super::ack(&mut lab, shader_fence);

    let retry_fence = shader_fence + 1;
    input(&mut lab, &context, retry_fence, op, gpa, &bytes);
    assert_eq!(event(&context), 3);
    super::assert_completed(&mut lab, retry_fence, GraphicsStatus::Ok);
    super::ack(&mut lab, retry_fence);

    let other_fence = retry_fence + 1;
    if stage == 3 {
        prepare_other_shader(&mut lab, &context, other_fence, 4);
    } else {
        // The VS for this path was already prepared before the failed PS.
        assert_eq!(other_fence, 8);
    }
    let draw_fence = other_fence + u32::from(stage == 3);
    let inputs = if stage == 3 {
        [4, retry_fence, other_fence]
    } else {
        [4, 5, retry_fence]
    };
    draw_and_publish(&mut lab, &context, draw_fence, inputs);
    assert_eq!(lab.display.frame_generation(), 2);
    assert_eq!(
        lab.display
            .read_frame_into(&lab.bus, &mut pixels)
            .unwrap()
            .generation,
        2
    );
    assert_released(context, [1, 1, 1, 1, 5]);
}

#[test]
fn shader_allocation_and_compile_failures_retry_from_guest_queue() {
    for stage in [3, 4] {
        for site in [1, 2, 3, 4, 5, 9] {
            shader_failure(stage, site);
        }
    }
}

#[test]
fn shader_entry_failure_survives_cache_hit_and_invalid_msl_until_new_key() {
    let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let context = Context::new();
    let previous = super::publish_first_frame(&mut lab, &context);
    create_vertices(&mut lab, &context, 4);
    prepare_other_shader(&mut lab, &context, 5, 3);
    let original_tokens = shader::fragment_program([1, 1, 0, 1]);
    input(&mut lab, &context, 6, 4, 0x22_000, &original_tokens);
    super::assert_completed(&mut lab, 6, GraphicsStatus::Ok);
    super::ack(&mut lab, 6);
    destroy_input(&mut lab, &context, 7, 6);

    super::fail_preparation(&context, 5);
    let invalid_msl = [0xff];
    assert_eq!(
        unsafe {
            crate::graphics_lab::od_graphics_lab_metal_create_shader(
                context.0,
                0xbeef,
                4,
                original_tokens.as_ptr(),
                original_tokens.len(),
                invalid_msl.as_ptr(),
                invalid_msl.len(),
            )
        },
        8,
        "invalid MSL returns COMPILE before the shader-entry allocation"
    );

    input(&mut lab, &context, 8, 4, 0x22_000, &original_tokens);
    assert_eq!(event(&context), 3);
    super::assert_completed(&mut lab, 8, GraphicsStatus::Ok);
    super::ack(&mut lab, 8);
    destroy_input(&mut lab, &context, 9, 8);

    let changed_tokens = shader::fragment_program([1, 0, 0, 1]);
    input(&mut lab, &context, 10, 4, 0x22_000, &changed_tokens);
    assert_failed(&mut lab, &context, 10, GraphicsStatus::NoMemory, 3);
    super::ack(&mut lab, 10);
    input(&mut lab, &context, 11, 4, 0x22_000, &changed_tokens);
    super::assert_completed(&mut lab, 11, GraphicsStatus::Ok);
    super::ack(&mut lab, 11);
    assert_eq!(lab.display.frame_generation(), 1);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(pixels, previous);
    assert_released(context, [1, 1, 2, 0, 3]);
}

#[test]
fn accepted_shader_allocation_refusal_can_be_recreated_destroyed_and_rebound() {
    let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let context = Context::new();
    let _previous = super::publish_first_frame(&mut lab, &context);
    create_vertices(&mut lab, &context, 4);
    prepare_other_shader(&mut lab, &context, 5, 3);

    let fragment = shader::fragment_program([1, 1, 0, 1]);
    super::fail_preparation(&context, 1);
    input(&mut lab, &context, 6, 4, 0x22_000, &fragment);
    assert_failed(&mut lab, &context, 6, GraphicsStatus::NoMemory, 3);
    super::ack(&mut lab, 6);

    input(&mut lab, &context, 7, 4, 0x22_000, &fragment);
    super::assert_completed(&mut lab, 7, GraphicsStatus::Ok);
    super::ack(&mut lab, 7);
    destroy_input(&mut lab, &context, 8, 7);

    super::write_submit_full(&mut lab, 9, 6, 1, [4, 5, 7], 0, 0);
    super::write_queue(&mut lab, 0x14, 1);
    super::write_queue(&mut lab, 0x18, 2);
    assert_eq!(
        super::read_reg(&mut lab.bus, LAB_BASE + 0x1c),
        GraphicsStatus::BadObject as u32,
        "destroyed shader ID cannot bind to DRAW"
    );

    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x24), 0);
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x30), 8);
    input(&mut lab, &context, 9, 4, 0x22_000, &fragment);
    super::assert_completed(&mut lab, 9, GraphicsStatus::Ok);
    super::ack(&mut lab, 9);
    draw_and_publish(&mut lab, &context, 10, [4, 5, 9]);

    assert_released(context, [1, 1, 1, 1, 5]);
}

fn pipeline_failure(site: u32) {
    let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let context = Context::new();
    let previous = super::publish_first_frame(&mut lab, &context);
    create_vertices(&mut lab, &context, 4);
    super::fail_preparation(&context, site); // shader prep must not consume pipeline sites
    prepare_other_shader(&mut lab, &context, 5, 3);
    prepare_other_shader(&mut lab, &context, 6, 4);

    let failed_fence = 7;
    super::write_submit_full(&mut lab, failed_fence, 6, 1, [4, 5, 6], 0, 0);
    let work = super::submit_prepared_work(&mut lab);
    let before_event = event(&context);
    let facts = super::finish_on_metal(&mut lab, &work, context.0);
    let expected_status = if site == 10 {
        GraphicsStatus::Compile
    } else {
        GraphicsStatus::NoMemory
    };
    assert_eq!(facts.operation_status, if site == 10 { 8 } else { 3 });
    assert_eq!(facts.completion_status, -1);
    assert_failed(
        &mut lab,
        &context,
        failed_fence,
        expected_status,
        before_event,
    );
    assert_eq!(lab.display.frame_generation(), 1);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(
        pixels, previous,
        "failed DRAW preparation preserves the frame"
    );
    super::ack(&mut lab, failed_fence);

    let retry_fence = 8;
    super::write_submit_full(&mut lab, retry_fence, 6, 1, [4, 5, 6], 0, 0);
    let retry = super::submit_prepared_work(&mut lab);
    let facts = super::finish_on_metal(&mut lab, &retry, context.0);
    assert_eq!(facts.event_value, u64::from(retry_fence));
    super::assert_completed(&mut lab, retry_fence, GraphicsStatus::Ok);
    super::ack(&mut lab, retry_fence);
    let present = super::submit_work(&mut lab, 9, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &present, context.0);
    assert_eq!(facts.event_value, 9);
    super::assert_completed(&mut lab, 9, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 2);
    assert_b_frame(&mut lab, 2);
    super::ack(&mut lab, 9);
    assert_released(context, [1, 1, 1, 1, 5]);
}

#[test]
fn pipeline_allocation_and_compile_failures_survive_shader_preparation() {
    for site in [6, 7, 8, 10, 12] {
        pipeline_failure(site);
    }
}

#[test]
fn draw_and_present_command_buffer_failures_are_retryable() {
    let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
    let context = Context::new();
    let previous = super::publish_first_frame(&mut lab, &context);
    create_vertices(&mut lab, &context, 4);
    prepare_other_shader(&mut lab, &context, 5, 3);
    prepare_other_shader(&mut lab, &context, 6, 4);
    let old_event = event(&context);

    context.fail_next_command_buffer();
    super::write_submit_full(&mut lab, 7, 6, 1, [4, 5, 6], 0, 0);
    let failed_draw = super::submit_prepared_work(&mut lab);
    let facts = super::finish_on_metal(&mut lab, &failed_draw, context.0);
    assert_eq!(facts.operation_status, 3);
    assert_failed(&mut lab, &context, 7, GraphicsStatus::NoMemory, old_event);
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    assert_eq!(lab.display.frame_generation(), 1);
    lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(pixels, previous, "failed DRAW preserves the original frame");
    super::ack(&mut lab, 7);

    super::write_submit_full(&mut lab, 8, 6, 1, [4, 5, 6], 0, 0);
    let draw = super::submit_prepared_work(&mut lab);
    let facts = super::finish_on_metal(&mut lab, &draw, context.0);
    assert_eq!(facts.event_value, 8);
    super::assert_completed(&mut lab, 8, GraphicsStatus::Ok);
    super::ack(&mut lab, 8);

    context.fail_next_command_buffer();
    let failed_present = super::submit_work(&mut lab, 9, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &failed_present, context.0);
    assert_eq!(facts.operation_status, 3);
    assert_failed(&mut lab, &context, 9, GraphicsStatus::NoMemory, 8);
    assert_eq!(lab.display.frame_generation(), 1);
    lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(
        pixels, previous,
        "failed PRESENT preserves the original frame"
    );
    super::ack(&mut lab, 9);

    let present = super::submit_work(&mut lab, 10, 7, 1, 0, 0);
    let facts = super::finish_on_metal(&mut lab, &present, context.0);
    assert_eq!(facts.event_value, 10);
    super::assert_completed(&mut lab, 10, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 2);
    assert_b_frame(&mut lab, frame.generation);
    super::ack(&mut lab, 10);
    assert_released(context, [1, 1, 1, 1, 5]);
}

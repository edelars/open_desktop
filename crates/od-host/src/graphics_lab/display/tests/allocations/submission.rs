//! Real Metal allocation refusal checks at command submission preparation sites.

use super::*;
use od_machine::graphics_lab::GraphicsStatus;

fn assert_published_frame(lab: &mut DisplayGraphicsLab, generation: u64, expected: &[u8]) {
    let mut pixels = vec![0; MODE.frame_bytes() as usize];
    let read = lab.display.read_frame_into(&lab.bus, &mut pixels).unwrap();
    assert_eq!(read.generation, generation);
    assert_eq!(pixels, expected);
}

#[test]
fn target_preparation_refusals_are_acknowledged_and_retry_on_real_metal() {
    for site in [11, 12, 13, 14, 15] {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let context = Context::new();
        let probe = context.1.clone();
        let old_pixels = publish_first_frame(&mut lab, &context);
        let old_generation = lab.display.frame_generation();

        let destroy = super::super::submit_work(&mut lab, 4, 8, 1, 0, 0);
        let facts = super::super::finish_on_metal(&mut lab, &destroy, context.0);
        assert_eq!(facts.operation_status, 0, "site {site}: destroy old TARGET");
        super::super::assert_completed(&mut lab, 4, GraphicsStatus::Ok);
        super::super::ack(&mut lab, 4);
        let old_event = unsafe { od_graphics_lab_metal_event_value_for_test(context.0) };
        assert_eq!(old_event, 3, "site {site}: setup event value");

        fail_preparation(&context, site);
        let failed = super::super::submit_work(&mut lab, 5, 1, 5, MODE.width, MODE.height);
        let facts = super::super::finish_on_metal(&mut lab, &failed, context.0);
        assert_eq!(facts.operation_status, 3, "site {site}: operation status");
        assert_eq!(facts.completion_status, -1, "site {site}: no signal");
        assert_eq!(facts.event_value, old_event, "site {site}: facts event");
        assert_eq!(
            unsafe { od_graphics_lab_metal_event_value_for_test(context.0) },
            old_event,
            "site {site}: event must remain unchanged"
        );
        super::assert_no_memory_and_busy(&mut lab, 5, 1, 6, [MODE.width, MODE.height, 0], 0, 0);
        assert_eq!(lab.display.frame_generation(), old_generation);
        assert_published_frame(&mut lab, old_generation, &old_pixels);
        super::super::ack(&mut lab, 5);
        assert_eq!(super::super::read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);

        let retry = super::super::submit_work(&mut lab, 6, 1, 6, MODE.width, MODE.height);
        let facts = super::super::finish_on_metal(&mut lab, &retry, context.0);
        assert_eq!(facts.operation_status, 0, "site {site}: TARGET retry");
        assert_eq!(facts.event_value, 6, "site {site}: retry event");
        super::super::assert_completed(&mut lab, 6, GraphicsStatus::Ok);
        super::super::ack(&mut lab, 6);

        let present = super::super::submit_work(&mut lab, 7, 7, 6, 0, 0);
        let facts = super::super::finish_on_metal(&mut lab, &present, context.0);
        assert_eq!(facts.operation_status, 0, "site {site}: PRESENT retry");
        assert_eq!(facts.event_value, 7, "site {site}: PRESENT event");
        super::super::assert_completed(&mut lab, 7, GraphicsStatus::Ok);
        let frame = lab
            .publish_present(&present, MODE, lab.display.mode_change_count())
            .unwrap();
        assert_eq!(frame.generation, old_generation + 1);
        let cleared = vec![0; MODE.frame_bytes() as usize];
        assert_published_frame(&mut lab, frame.generation, &cleared);
        super::super::ack(&mut lab, 7);

        drop(context);
        drop(lab);
        let released = probe.wait_released();
        assert_eq!(
            released.created, released.released,
            "site {site}: leaked object"
        );
        assert_eq!(released.alive, 0, "site {site}: live object remains");
        assert_eq!(
            released.commits, released.callbacks,
            "site {site}: callback"
        );
        assert_eq!(released.commits, 5, "site {site}: expected commits");
    }
}

#[test]
fn clear_render_pass_descriptor_refusal_preserves_surface_and_retries() {
    let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
    let context = Context::new();
    let probe = context.1.clone();
    let old_pixels = publish_first_frame(&mut lab, &context);
    let old_generation = lab.display.frame_generation();
    let old_event = unsafe { od_graphics_lab_metal_event_value_for_test(context.0) };

    fail_preparation(&context, 12);
    let failed = super::super::submit_work(&mut lab, 4, 5, 1, 0xff123456, 0);
    let facts = super::super::finish_on_metal(&mut lab, &failed, context.0);
    assert_eq!(facts.operation_status, 3);
    assert_eq!(facts.completion_status, -1);
    assert_eq!(facts.event_value, old_event);
    assert_eq!(
        unsafe { od_graphics_lab_metal_event_value_for_test(context.0) },
        old_event
    );
    super::assert_no_memory_and_busy(&mut lab, 4, 5, 1, [0xff123456, 0, 0], 0, 0);
    assert_eq!(lab.display.frame_generation(), old_generation);
    assert_published_frame(&mut lab, old_generation, &old_pixels);
    super::super::ack(&mut lab, 4);

    let unchanged_present = super::super::submit_work(&mut lab, 5, 7, 1, 0, 0);
    let facts = super::super::finish_on_metal(&mut lab, &unchanged_present, context.0);
    assert_eq!(facts.operation_status, 0);
    assert_eq!(facts.event_value, 5);
    super::super::assert_completed(&mut lab, 5, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&unchanged_present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, old_generation + 1);
    assert_published_frame(&mut lab, frame.generation, &old_pixels);
    super::super::ack(&mut lab, 5);

    let retry = super::super::submit_work(&mut lab, 6, 5, 1, 0xff123456, 0);
    let facts = super::super::finish_on_metal(&mut lab, &retry, context.0);
    assert_eq!(facts.operation_status, 0);
    assert_eq!(facts.event_value, 6);
    super::super::assert_completed(&mut lab, 6, GraphicsStatus::Ok);
    super::super::ack(&mut lab, 6);

    let updated = super::super::submit_work(&mut lab, 7, 7, 1, 0, 0);
    let facts = super::super::finish_on_metal(&mut lab, &updated, context.0);
    assert_eq!(facts.operation_status, 0);
    assert_eq!(facts.event_value, 7);
    super::super::assert_completed(&mut lab, 7, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&updated, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, old_generation + 2);
    let expected =
        super::super::super::super::expected_bgrx(MODE.width, MODE.height, 0xff123456).unwrap();
    assert_published_frame(&mut lab, frame.generation, &expected);
    super::super::ack(&mut lab, 7);

    drop(context);
    drop(lab);
    let released = probe.wait_released();
    assert_eq!(released.created, released.released);
    assert_eq!(released.alive, 0);
    assert_eq!(released.commits, released.callbacks);
    assert_eq!(released.commits, 6);
}

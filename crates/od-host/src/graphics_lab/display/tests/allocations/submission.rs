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
fn refused_target_can_be_created_destroyed_and_replaced_with_a_new_id() {
    let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
    let context = Context::new();
    let probe = context.1.clone();
    lab.set_mode(MODE).unwrap();
    super::super::open(&mut lab);

    fail_preparation(&context, 11);
    let refused = super::super::submit_work(&mut lab, 1, 1, 1, MODE.width, MODE.height);
    let facts = super::super::finish_on_metal(&mut lab, &refused, context.0);
    assert_eq!(facts.operation_status, 3);
    super::assert_no_memory_and_busy(&mut lab, 1, 1, 1, [MODE.width, MODE.height, 0], 0, 0);
    super::super::ack(&mut lab, 1);

    let created = super::super::submit_work(&mut lab, 2, 1, 2, MODE.width, MODE.height);
    let facts = super::super::finish_on_metal(&mut lab, &created, context.0);
    assert_eq!(facts.operation_status, 0);
    super::super::assert_completed(&mut lab, 2, GraphicsStatus::Ok);
    super::super::ack(&mut lab, 2);

    let destroy = super::super::submit_work(&mut lab, 3, 8, 2, 0, 0);
    let facts = super::super::finish_on_metal(&mut lab, &destroy, context.0);
    assert_eq!(facts.operation_status, 0);
    super::super::assert_completed(&mut lab, 3, GraphicsStatus::Ok);
    super::super::ack(&mut lab, 3);
    assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);

    super::super::write_submit_full(&mut lab, 4, 5, 2, [0xff12_3456, 0, 0], 0, 0);
    super::super::write_queue(&mut lab, 0x14, 1);
    super::super::write_queue(&mut lab, 0x18, 2);
    assert_eq!(
        super::super::read_reg(&mut lab.bus, LAB_BASE + 0x1c),
        GraphicsStatus::BadObject as u32,
        "destroyed target ID cannot bind to CLEAR"
    );
    assert_eq!(super::super::read_reg(&mut lab.bus, LAB_BASE + 0x20), 0);
    assert_eq!(super::super::read_reg(&mut lab.bus, LAB_BASE + 0x24), 0);
    assert_eq!(super::super::read_reg(&mut lab.bus, LAB_BASE + 0x30), 3);

    let replacement = super::super::submit_work(&mut lab, 4, 1, 4, MODE.width, MODE.height);
    let facts = super::super::finish_on_metal(&mut lab, &replacement, context.0);
    assert_eq!(facts.operation_status, 0);
    super::super::assert_completed(&mut lab, 4, GraphicsStatus::Ok);
    super::super::ack(&mut lab, 4);
    let clear = super::super::submit_work(&mut lab, 5, 5, 4, 0xff12_3456, 0);
    let facts = super::super::finish_on_metal(&mut lab, &clear, context.0);
    assert_eq!(facts.operation_status, 0);
    super::super::assert_completed(&mut lab, 5, GraphicsStatus::Ok);
    super::super::ack(&mut lab, 5);
    let present = super::super::submit_work(&mut lab, 6, 7, 4, 0, 0);
    let facts = super::super::finish_on_metal(&mut lab, &present, context.0);
    assert_eq!(facts.operation_status, 0);
    super::super::assert_completed(&mut lab, 6, GraphicsStatus::Ok);
    let frame = lab
        .publish_present(&present, MODE, lab.display.mode_change_count())
        .unwrap();
    assert_eq!(frame.generation, 1);
    let expected =
        super::super::super::super::expected_bgrx(MODE.width, MODE.height, 0xff12_3456).unwrap();
    assert_published_frame(&mut lab, frame.generation, &expected);
    super::super::ack(&mut lab, 6);

    drop(context);
    drop(lab);
    let released = probe.wait_released();
    assert_eq!(released.created, released.released);
    assert_eq!(released.alive, 0);
    assert_eq!(released.commits, released.callbacks);
}

#[test]
fn late_present_preparation_refusals_release_staging_and_retry_exact_frame() {
    for site in [13, 14, 15] {
        let mut lab = DisplayGraphicsLab::new(0x10_0000).unwrap();
        let context = Context::new();
        let probe = context.1.clone();
        let old_pixels = publish_first_frame(&mut lab, &context);
        let old_generation = lab.display.frame_generation();
        let changed = super::super::submit_work(&mut lab, 4, 5, 1, 0xff12_3456, 0);
        let facts = super::super::finish_on_metal(&mut lab, &changed, context.0);
        assert_eq!(
            facts.operation_status, 0,
            "site {site}: prepare changed frame"
        );
        super::super::assert_completed(&mut lab, 4, GraphicsStatus::Ok);
        super::super::ack(&mut lab, 4);
        let wait_for_quiescence = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let snapshot = probe.snapshot();
                if snapshot.alive & 0b1100 == 0 && snapshot.commits == snapshot.callbacks {
                    break snapshot;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "site {site}: temporary Metal objects did not quiesce: {snapshot:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let before = wait_for_quiescence();

        fail_preparation(&context, site);
        let failed = super::super::submit_work(&mut lab, 5, 7, 1, 0, 0);
        let facts = super::super::finish_on_metal(&mut lab, &failed, context.0);
        assert_eq!(facts.operation_status, 3, "site {site}: allocation refusal");
        assert_eq!(facts.completion_status, -1, "site {site}: no completion");
        assert_eq!(facts.event_value, 4, "site {site}: event unchanged");
        super::assert_no_memory_and_busy(&mut lab, 5, 7, 1, [0; 3], 0, 0);
        assert_eq!(lab.display.frame_generation(), old_generation);
        assert_published_frame(&mut lab, old_generation, &old_pixels);
        assert_eq!(super::read_reg(&mut lab.bus, LAB_BASE + 0x20_0000), 0);
        super::super::ack(&mut lab, 5);

        let after_failure = wait_for_quiescence();
        assert_eq!(
            after_failure.commits, before.commits,
            "site {site}: no commit"
        );
        assert_eq!(
            after_failure.callbacks, before.callbacks,
            "site {site}: no callback"
        );
        assert_eq!(
            after_failure.sdk[2],
            before.sdk[2] + 1,
            "site {site}: staging observed"
        );
        assert_eq!(
            after_failure.sdk[3],
            before.sdk[3] + 1,
            "site {site}: command buffer observed"
        );

        let retry = super::super::submit_work(&mut lab, 6, 7, 1, 0, 0);
        let facts = super::super::finish_on_metal(&mut lab, &retry, context.0);
        assert_eq!(facts.operation_status, 0, "site {site}: retry");
        super::super::assert_completed(&mut lab, 6, GraphicsStatus::Ok);
        let frame = lab
            .publish_present(&retry, MODE, lab.display.mode_change_count())
            .unwrap();
        assert_eq!(frame.generation, old_generation + 1);
        let expected =
            super::super::super::super::expected_bgrx(MODE.width, MODE.height, 0xff12_3456)
                .unwrap();
        assert_ne!(expected, old_pixels);
        assert_published_frame(&mut lab, frame.generation, &expected);
        super::super::ack(&mut lab, 6);

        drop(context);
        drop(lab);
        let released = probe.wait_released();
        assert_eq!(released.created, released.released, "site {site}: leak");
        assert_eq!(released.alive, 0, "site {site}: live SDK object");
        assert_eq!(
            released.commits, released.callbacks,
            "site {site}: callback"
        );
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

use super::super::d3d11_guest::{self, WorkKind};
use std::fs;
use std::path::PathBuf;

const STALE_STATUS: u32 = 0xd311_0007;

#[test]
#[ignore = "macOS-only end-to-end x64 guest D3D11 DDI test; requires OD_D3D11_X64_IMAGE and Metal"]
#[cfg(target_os = "macos")]
fn x64_guest_d3d11_ddi_draws_on_metal() {
    let path = PathBuf::from(
        std::env::var_os("OD_D3D11_X64_IMAGE")
            .expect("OD_D3D11_X64_IMAGE must name od3d11_guest.bin"),
    );
    assert!(
        path.is_absolute(),
        "OD_D3D11_X64_IMAGE must be absolute: {}",
        path.display()
    );
    let image = fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let expected = expected_frames();

    let pass = d3d11_guest::execute(&image, false, true)
        .unwrap_or_else(|error| panic!("positive guest execution failed: {error}"));
    assert_eq!(
        pass.hlt_status,
        0,
        "positive status={:#010x} work={:?} fences={:?} steps={} generation={} doorbells={}",
        pass.hlt_status,
        pass.work,
        pass.work.iter().map(|work| work.fence).collect::<Vec<_>>(),
        pass.steps,
        pass.frame_generation,
        pass.display_doorbells
    );
    assert_eq!(pass.mode.width, 800);
    assert_eq!(pass.mode.height, 600);
    assert_eq!(pass.mode.stride, 3200);
    assert_eq!(pass.mode.format, od_machine::DISPLAY_FORMAT_BGRX8888);
    assert_eq!(pass.mode_revision, 1);
    assert_eq!(pass.present_epoch, 1);
    let frame = pass
        .frame
        .as_ref()
        .expect("successful guest must publish a frame");
    assert_eq!(frame.generation, 2);
    assert_eq!(frame.mode_change_count, 1);
    assert_eq!(pass.display_doorbells, 2);
    assert_eq!(pass.draw_fence, 7);
    assert_eq!(pass.present_fence, 8);
    assert_eq!(pass.event_value, 8);
    assert_eq!(pass.reset_epoch, 2);
    assert_eq!(pass.work.len(), 13);
    for (index, expected_kind) in [
        WorkKind::Target,
        WorkKind::Vertices,
        WorkKind::VertexShader,
        WorkKind::PixelShader,
        WorkKind::Clear,
        WorkKind::Present,
        WorkKind::Draw,
        WorkKind::Present,
        WorkKind::Destroy,
        WorkKind::DestroyInput,
        WorkKind::DestroyInput,
        WorkKind::DestroyInput,
        WorkKind::Reset,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(pass.work[index].kind, expected_kind);
        assert_eq!(pass.work[index].status, 0);
        if index < 12 {
            assert_eq!(pass.work[index].fence, index as u32 + 1);
        }
        if matches!(
            expected_kind,
            WorkKind::Target | WorkKind::Clear | WorkKind::Draw | WorkKind::Present
        ) {
            assert_eq!(
                pass.work[index].event_value,
                u64::from(pass.work[index].fence)
            );
        }
    }
    assert_eq!(pass.frames.len(), 2);
    assert_eq!(pass.scratch_frames.len(), 2);
    for index in 0..2 {
        assert_eq!(pass.frames[index].0, index as u64 + 1);
        assert_eq!(pass.scratch_frames[index].0, index as u64 + 1);
        assert_pixels_equal(&pass.frames[index].1, &expected[index]);
        assert_pixels_equal(&pass.scratch_frames[index].1, &expected[index]);
    }
    let mut final_pixels = vec![0; expected[1].len()];
    let final_frame = pass
        .lab
        .display
        .read_frame_into(&pass.lab.bus, &mut final_pixels)
        .expect("final framebuffer must remain readable after guest RESET");
    assert_eq!(final_frame.generation, 2);
    assert_eq!(final_frame.mode_change_count, 1);
    assert_pixels_equal(&final_pixels, &expected[1]);
    eprintln!(
        "x64 guest positive: steps={} fences={:?}",
        pass.steps,
        pass.work.iter().map(|work| work.fence).collect::<Vec<_>>()
    );

    let stale = d3d11_guest::execute(&image, true, false)
        .unwrap_or_else(|error| panic!("stale guest execution failed: {error}"));
    assert_eq!(
        stale.hlt_status,
        STALE_STATUS,
        "stale status={:#010x} work={:?} fences={:?} steps={} generation={} doorbells={}",
        stale.hlt_status,
        stale.work,
        stale.work.iter().map(|work| work.fence).collect::<Vec<_>>(),
        stale.steps,
        stale.frame_generation,
        stale.display_doorbells
    );
    assert_eq!(stale.mode.width, 800);
    assert_eq!(stale.mode.height, 600);
    assert_eq!(stale.mode.stride, 3200);
    assert_eq!(stale.mode.format, od_machine::DISPLAY_FORMAT_BGRX8888);
    assert_eq!(stale.mode_revision, 1);
    assert_eq!(stale.present_epoch, 1);
    assert_eq!(stale.present_fence, 6);
    assert_eq!(stale.event_value, 6);
    assert_eq!(stale.reset_epoch, 2);
    assert_eq!(stale.frame_generation, 0);
    assert!(stale.frame.is_none());
    assert_eq!(stale.display_doorbells, 0);
    assert!(stale.frames.is_empty());
    assert_eq!(stale.work.len(), 7);
    assert_eq!(
        stale.work.iter().map(|work| work.kind).collect::<Vec<_>>(),
        vec![
            WorkKind::Target,
            WorkKind::Vertices,
            WorkKind::VertexShader,
            WorkKind::PixelShader,
            WorkKind::Clear,
            WorkKind::Present,
            WorkKind::Reset,
        ]
    );
    for (index, work) in stale.work.iter().enumerate() {
        assert_eq!(work.status, 0);
        if index < 6 {
            assert_eq!(work.fence, index as u32 + 1);
        } else {
            assert_eq!(work.fence, 0);
        }
        if matches!(
            work.kind,
            WorkKind::Target | WorkKind::Clear | WorkKind::Present
        ) {
            assert_eq!(work.event_value, u64::from(work.fence));
        }
    }
    assert!(stale.scratch_frames.is_empty());
}

fn expected_frames() -> [Vec<u8>; 2] {
    let clear = super::super::super::expected_bgrx(800, 600, 0xff70_1919).unwrap();
    let (triangle, covered) = super::super::super::triangle::integer_oracle(
        [[400, 150], [600, 450], [200, 450]],
        true,
        [255, 255, 0, 255],
        [25, 25, 112, 255],
    );
    assert_eq!(covered, 60_000);
    [clear, triangle]
}

fn assert_pixels_equal(actual: &[u8], expected: &[u8]) {
    if let Some((offset, (actual_byte, expected_byte))) = actual
        .iter()
        .zip(expected)
        .enumerate()
        .find(|(_, (actual, expected))| actual != expected)
    {
        panic!("pixel byte {offset}: actual={actual_byte:#04x} expected={expected_byte:#04x}");
    }
    assert_eq!(actual.len(), expected.len());
}

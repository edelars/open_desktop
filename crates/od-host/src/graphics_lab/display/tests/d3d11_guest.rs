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
    assert_eq!(pass.queue_base, od_machine::graphics_lab::pci::DEFAULT_BAR);
    assert_eq!(pass.queue_action_addresses.len(), 12);
    assert!(
        pass.queue_action_addresses
            .iter()
            .all(|address| *address == pass.queue_base + 0x18)
    );
    assert_pci_lifecycle(&pass.pci_accesses, pass.queue_base as u32);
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

    let lower_bar = d3d11_guest::execute_pci(
        &image,
        false,
        true,
        od_machine::graphics_lab::LAB_BASE as u32,
        true,
    )
    .unwrap_or_else(|error| panic!("lower BAR guest execution failed: {error}"));
    assert_eq!(lower_bar.hlt_status, 0);
    assert_eq!(lower_bar.queue_base, od_machine::graphics_lab::LAB_BASE);
    assert_eq!(lower_bar.queue_action_addresses.len(), 12);
    assert!(
        lower_bar
            .queue_action_addresses
            .iter()
            .all(|address| *address == lower_bar.queue_base + 0x18)
    );
    assert_pci_lifecycle(&lower_bar.pci_accesses, lower_bar.queue_base as u32);
    assert_eq!(lower_bar.frames, pass.frames);

    for invalid_bar in [0xFCC0_0000, 0] {
        let bad_bar = d3d11_guest::execute_pci(&image, false, true, invalid_bar, true)
            .unwrap_or_else(|error| {
                panic!("bad BAR preflight did not return guest report: {error}")
            });
        assert_eq!(bad_bar.hlt_status, 0xd311_000b);
        assert_eq!(bad_bar.mode.width, 0);
        assert_eq!(bad_bar.mode_revision, 0);
        assert_eq!(bad_bar.frame_generation, 0);
        assert_eq!(bad_bar.display_doorbells, 0);
        assert!(bad_bar.work.is_empty());
        assert!(bad_bar.queue_action_addresses.is_empty());
        assert_preflight_rejected(&bad_bar.pci_accesses, Some(invalid_bar));
    }

    let absent = d3d11_guest::execute_pci(
        &image,
        false,
        true,
        od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
        false,
    )
    .unwrap_or_else(|error| panic!("absent PCI preflight did not return guest report: {error}"));
    assert_eq!(absent.hlt_status, 0xd311_000b);
    assert_eq!(absent.mode_revision, 0);
    assert_eq!(absent.frame_generation, 0);
    assert_eq!(absent.display_doorbells, 0);
    assert!(absent.work.is_empty());
    assert!(absent.queue_action_addresses.is_empty());
    assert_preflight_rejected(&absent.pci_accesses, None);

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
    assert_eq!(stale.queue_base, od_machine::graphics_lab::pci::DEFAULT_BAR);
    assert!(
        stale
            .queue_action_addresses
            .iter()
            .all(|address| *address == stale.queue_base + 0x18)
    );
    assert_pci_lifecycle(&stale.pci_accesses, stale.queue_base as u32);

    let recovered = d3d11_guest::execute_pci_recovery(
        &image,
        od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
        [1, 1, 0, 1],
        true,
    )
    .unwrap_or_else(|error| panic!("recovery guest execution failed: {error}"));
    assert_eq!(
        recovered.hlt_status,
        0,
        "recovery status={:#010x} work={:?} fences={:?} steps={} generation={} doorbells={}",
        recovered.hlt_status,
        recovered.work,
        recovered
            .work
            .iter()
            .map(|work| work.fence)
            .collect::<Vec<_>>(),
        recovered.steps,
        recovered.frame_generation,
        recovered.display_doorbells
    );
    assert!(recovered.stale_present_rejected);
    assert_eq!(recovered.mode.width, 800);
    assert_eq!(recovered.mode.height, 600);
    assert_eq!(recovered.mode.stride, 3200);
    assert_eq!(recovered.mode.format, od_machine::DISPLAY_FORMAT_BGRX8888);
    assert_eq!(recovered.mode_revision, 1);
    assert_eq!(recovered.present_epoch, 2);
    assert_eq!(recovered.present_fence, 8);
    assert_eq!(recovered.event_value, 8);
    assert_eq!(recovered.reset_epoch, 3);
    assert_eq!(recovered.frame_generation, 2);
    assert_eq!(recovered.display_doorbells, 2);
    assert_eq!(
        recovered.queue_base,
        od_machine::graphics_lab::pci::DEFAULT_BAR
    );
    assert_eq!(recovered.queue_action_addresses.len(), 18);
    assert!(
        recovered
            .queue_action_addresses
            .iter()
            .all(|address| *address == recovered.queue_base + 0x18)
    );
    assert_eq!(recovered.work.len(), 20);
    assert_eq!(recovered.work[..7], stale.work[..]);
    assert_eq!(recovered.work[7..], pass.work[..]);
    assert_eq!(recovered.frames.len(), 2);
    assert_eq!(recovered.scratch_frames.len(), 2);
    for index in 0..2 {
        assert_eq!(recovered.frames[index].0, index as u64 + 1);
        assert_eq!(recovered.scratch_frames[index].0, index as u64 + 1);
        assert_pixels_equal(&recovered.frames[index].1, &expected[index]);
        assert_pixels_equal(&recovered.scratch_frames[index].1, &expected[index]);
    }
    assert_pci_lifecycle(
        &recovered.pci_accesses,
        od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
    );
    eprintln!(
        "x64 guest PCI recovery: steps={} fences={:?}",
        recovered.steps,
        recovered
            .work
            .iter()
            .map(|work| work.fence)
            .collect::<Vec<_>>()
    );
}

fn assert_pci_lifecycle(accesses: &[d3d11_guest::PciAccess], bar: u32) {
    let function =
        od_machine::PCI_ECAM_BASE + (u64::from(od_machine::graphics_lab::pci::SLOT) << 15);
    let expected = [
        (false, 0x00, 0x0002_4f44),
        (false, 0x08, 0x0302_0001),
        (false, 0x0c, 0),
        (false, 0x04, 0),
        (false, 0x10, bar),
        (true, 0x10, u32::MAX),
        (false, 0x10, 0xffc0_0000),
        (true, 0x10, bar),
        (false, 0x10, bar),
        (true, 0x04, 6),
        (false, 0x04, 6),
        (true, 0x04, 0),
        (false, 0x04, 0),
    ];
    let actual = accesses
        .iter()
        .map(|access| {
            assert_eq!(
                access.width, 4,
                "all PCI config accesses must be dword-sized"
            );
            (
                access.is_write,
                (access.address - function) as u16,
                access.value,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

fn assert_preflight_rejected(accesses: &[d3d11_guest::PciAccess], initial_bar: Option<u32>) {
    let function =
        od_machine::PCI_ECAM_BASE + (u64::from(od_machine::graphics_lab::pci::SLOT) << 15);
    let expected = if let Some(bar) = initial_bar {
        vec![
            (false, 0x00, 0x0002_4f44),
            (false, 0x08, 0x0302_0001),
            (false, 0x0c, 0),
            (false, 0x04, 0),
            (false, 0x10, bar),
        ]
    } else {
        vec![(false, 0x00, u32::MAX)]
    };
    let actual = accesses
        .iter()
        .map(|access| {
            assert_eq!(
                access.width, 4,
                "all PCI config accesses must be dword-sized"
            );
            assert!(!access.is_write, "preflight must not write PCI config");
            (
                access.is_write,
                (access.address - function) as u16,
                access.value,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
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

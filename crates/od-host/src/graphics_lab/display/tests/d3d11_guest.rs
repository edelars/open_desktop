use super::super::d3d11_guest::{self, WorkKind};
use std::fs;
use std::path::PathBuf;

const STALE_STATUS: u32 = 0xd311_0007;

#[test]
#[ignore = "macOS-only end-to-end x64 guest D3D11 DDI test; requires OD_D3D11_X64_IMAGE and Metal"]
#[cfg(target_os = "macos")]
fn x64_guest_d3d11_ddi_draws_on_metal() {
    let image = x64_guest_image();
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

#[test]
#[ignore = "macOS-only end-to-end x64 DDI immutable-resource replacement test; requires OD_D3D11_X64_IMAGE and Metal"]
#[cfg(target_os = "macos")]
fn x64_guest_d3d11_ddi_replaces_inputs_on_metal() {
    let image = x64_guest_image();
    let expected = expected_replacement_frames();
    let run = d3d11_guest::execute_pci_replace_inputs(
        &image,
        od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
    )
    .unwrap_or_else(|error| panic!("replacement guest execution failed: {error}"));

    assert_eq!(run.hlt_status, 0, "replacement work={:?}", run.work);
    assert!(!run.stale_present_rejected);
    assert_eq!(run.mode.width, 800);
    assert_eq!(run.mode.height, 600);
    assert_eq!(run.mode.stride, 3200);
    assert_eq!(run.mode.format, od_machine::DISPLAY_FORMAT_BGRX8888);
    assert_eq!(run.mode_revision, 1);
    assert_eq!(run.reset_epoch, 2);
    assert_eq!(run.present_epoch, 1);
    assert_eq!(run.draw_fence, 17);
    assert_eq!(run.present_fence, 18);
    assert_eq!(run.event_value, 18);
    assert_eq!(run.frame_generation, 4);
    assert_eq!(run.display_doorbells, 4);
    assert_eq!(run.queue_base, od_machine::graphics_lab::pci::DEFAULT_BAR);
    assert_eq!(run.queue_action_addresses.len(), 22);
    assert!(
        run.queue_action_addresses
            .iter()
            .all(|address| *address == run.queue_base + 0x18)
    );
    assert_pci_lifecycle(&run.pci_accesses, run.queue_base as u32);

    let kinds = [
        WorkKind::Target,
        WorkKind::Vertices,
        WorkKind::VertexShader,
        WorkKind::PixelShader,
        WorkKind::Clear,
        WorkKind::Present,
        WorkKind::Draw,
        WorkKind::Present,
        WorkKind::Clear,
        WorkKind::Draw,
        WorkKind::Present,
        WorkKind::DestroyInput,
        WorkKind::DestroyInput,
        WorkKind::Vertices,
        WorkKind::PixelShader,
        WorkKind::Clear,
        WorkKind::Draw,
        WorkKind::Present,
        WorkKind::Destroy,
        WorkKind::DestroyInput,
        WorkKind::DestroyInput,
        WorkKind::DestroyInput,
        WorkKind::Reset,
    ];
    assert_eq!(run.work.len(), kinds.len());
    for (index, (work, kind)) in run.work.iter().zip(kinds).enumerate() {
        let fence = if kind == WorkKind::Reset {
            0
        } else {
            index as u32 + 1
        };
        assert_eq!(work.kind, kind, "work index {index}");
        assert_eq!(work.fence, fence, "work index {index}");
        assert_eq!(work.status, 0, "work index {index}");
        let event = match kind {
            WorkKind::Target | WorkKind::Clear | WorkKind::Draw | WorkKind::Present => {
                u64::from(fence)
            }
            WorkKind::Destroy => 18, // CPU cleanup reports the last signaled Metal event.
            WorkKind::Vertices
            | WorkKind::VertexShader
            | WorkKind::PixelShader
            | WorkKind::DestroyInput
            | WorkKind::Reset => 0,
        };
        assert_eq!(work.event_value, event, "work index {index}");
    }
    let target = run.work[0].resources[0];
    let vertices = run.work[1].resources[0];
    let vertex_shader = run.work[2].resources[0];
    let pixel_shader = run.work[3].resources[0];
    let replacement_vertices = run.work[13].resources[0];
    let replacement_pixel_shader = run.work[14].resources[0];
    assert_ne!(vertices, replacement_vertices);
    assert_ne!(pixel_shader, replacement_pixel_shader);
    assert_eq!(
        run.work[6].resources,
        [target, vertices, vertex_shader, pixel_shader]
    );
    assert_eq!(
        run.work[9].resources,
        [target, vertices, vertex_shader, pixel_shader]
    );
    assert_eq!(
        run.work[16].resources,
        [
            target,
            replacement_vertices,
            vertex_shader,
            replacement_pixel_shader
        ]
    );
    for index in [4, 5, 8, 10, 15, 17] {
        assert_eq!(
            run.work[index].resources[0], target,
            "target at work {index}"
        );
    }
    assert_eq!(run.work[11].resources[0], vertices);
    assert_eq!(run.work[12].resources[0], pixel_shader);
    assert_eq!(run.work[18].resources[0], target);
    assert_eq!(run.work[19].resources[0], replacement_vertices);
    assert_eq!(run.work[20].resources[0], vertex_shader);
    assert_eq!(run.work[21].resources[0], replacement_pixel_shader);
    assert_eq!(run.work[22].resources, [0; 4]);

    assert_eq!(run.frames.len(), 4);
    assert_eq!(run.scratch_frames.len(), 4);
    assert!(run.observations.image_read_sequence_ok);
    assert_eq!(run.observations.image_read_words, 1_920_000);
    for (index, oracle) in expected.iter().enumerate() {
        assert_eq!(run.frames[index].0, index as u64 + 1);
        assert_eq!(run.scratch_frames[index].0, index as u64 + 1);
        assert_pixels_equal(&run.frames[index].1, oracle);
        assert_pixels_equal(&run.scratch_frames[index].1, oracle);
    }
    let mut final_pixels = vec![0; expected[3].len()];
    let final_frame = run
        .lab
        .display
        .read_frame_into(&run.lab.bus, &mut final_pixels)
        .expect("final framebuffer remains readable after device destruction");
    assert_eq!(final_frame.generation, 4);
    assert_eq!(final_frame.mode_change_count, 1);
    assert_eq!(run.frame.as_ref().unwrap().generation, 4);
    assert_pixels_equal(&final_pixels, &expected[3]);
    eprintln!(
        "x64 guest immutable inputs: steps={} fences={:?}",
        run.steps,
        run.work.iter().map(|work| work.fence).collect::<Vec<_>>()
    );
}

#[test]
#[ignore = "macOS-only end-to-end x64 REP IMAGE reset test; requires OD_D3D11_X64_IMAGE and Metal"]
#[cfg(target_os = "macos")]
fn x64_guest_d3d11_ddi_reset_mid_image_copy_stops_before_ack_on_metal() {
    let image = x64_guest_image();
    let mut run = d3d11_guest::execute_pci_reset_during_image_copy(
        &image,
        od_machine::graphics_lab::pci::DEFAULT_BAR as u32,
    )
    .unwrap_or_else(|error| panic!("IMAGE reset guest execution failed: {error}"));

    assert_eq!(run.hlt_status, 0xd311_0104, "work={:?}", run.work);
    assert_eq!(run.reset_epoch, 2);
    assert_eq!(run.present_epoch, 1);
    assert_eq!(run.present_fence, 6);
    assert_eq!(run.event_value, 6);
    assert_eq!(run.display_doorbells, 0);
    assert_eq!(run.mode_revision, 1);
    assert_eq!(run.frame_generation, 0);
    assert!(run.frame.is_none());
    assert!(run.frames.is_empty());
    assert!(run.scratch_frames.is_empty());
    assert_eq!(run.queue_base, od_machine::graphics_lab::pci::DEFAULT_BAR);
    assert_pci_lifecycle(&run.pci_accesses, run.queue_base as u32);
    assert_eq!(run.queue_action_addresses.len(), 6);
    assert!(
        run.queue_action_addresses
            .iter()
            .all(|address| *address == run.queue_base + 0x18)
    );

    let (source, destination) = run
        .observations
        .rep_image_copy
        .expect("reset injection captured REP IMAGE-to-scratch cursors");
    let image_base = run.queue_base + 0x20_0000;
    let image_offset = source - image_base;
    let scratch_offset = destination - 0x30_0000;
    assert!(image_offset > 0);
    assert_eq!(image_offset, scratch_offset);
    assert_eq!(image_offset % 4, 0);
    assert!(run.observations.rep_image_prefix_matches);
    assert!(run.observations.image_read_sequence_ok);
    assert_eq!(run.observations.image_read_words, 480_000);

    let kinds = [
        WorkKind::Target,
        WorkKind::Vertices,
        WorkKind::VertexShader,
        WorkKind::PixelShader,
        WorkKind::Clear,
        WorkKind::Present,
        WorkKind::Reset,
    ];
    assert_eq!(run.work.len(), kinds.len());
    for (index, (work, kind)) in run.work.iter().zip(kinds).enumerate() {
        let fence = if kind == WorkKind::Reset {
            0
        } else {
            index as u32 + 1
        };
        assert_eq!(work.kind, kind, "work index {index}");
        assert_eq!(work.fence, fence, "work index {index}");
        assert_eq!(work.status, 0, "work index {index}");
        let event = match kind {
            WorkKind::Target | WorkKind::Clear | WorkKind::Present => u64::from(fence),
            WorkKind::Reset => 0,
            WorkKind::Vertices
            | WorkKind::VertexShader
            | WorkKind::PixelShader
            | WorkKind::Draw
            | WorkKind::Destroy
            | WorkKind::DestroyInput => 0,
        };
        assert_eq!(work.event_value, event, "work index {index}");
    }
    let last_submit = run
        .observations
        .queue_action_writes
        .iter()
        .rposition(|(_, action)| *action == 2)
        .expect("the PRESENT submit must be recorded");
    assert_eq!(
        last_submit + 1,
        run.observations.queue_action_writes.len(),
        "cancelled PRESENT was ACKed",
    );
    assert!(
        run.observations.queue_action_writes[..last_submit]
            .iter()
            .any(|(_, action)| *action == 3)
    );

    for offset in (0..800 * 600 * 4).step_by(4) {
        let value = run
            .lab
            .bus
            .read_physical(
                od_machine::GuestPhysicalAddress::new(0x30_0000 + offset as u64),
                od_machine::AccessWidth::Dword,
            )
            .expect("read scratch after stale stop");
        assert_eq!(value, 0, "scratch offset {offset:#x}");
    }
    eprintln!(
        "x64 guest REP IMAGE reset: source={source:#x} destination={destination:#x} bytes={image_offset} reads={}",
        run.observations.image_read_words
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

#[cfg(target_os = "macos")]
fn x64_guest_image() -> Vec<u8> {
    let path = PathBuf::from(
        std::env::var_os("OD_D3D11_X64_IMAGE")
            .expect("OD_D3D11_X64_IMAGE must name od3d11_guest.bin"),
    );
    assert!(
        path.is_absolute(),
        "OD_D3D11_X64_IMAGE must be absolute: {}",
        path.display()
    );
    fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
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

fn expected_replacement_frames() -> [Vec<u8>; 4] {
    let [clear, triangle] = expected_frames();
    let (shifted_green, covered) = super::super::super::triangle::integer_oracle(
        [[500, 150], [700, 450], [300, 450]],
        true,
        [0, 255, 0, 255],
        [25, 25, 112, 255],
    );
    assert_eq!(covered, 60_000);
    [clear, triangle.clone(), triangle, shifted_green]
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

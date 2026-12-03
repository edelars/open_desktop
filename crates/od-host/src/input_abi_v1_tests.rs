use super::*;
use od_machine::{FIRMWARE_IMAGE_BYTES, FIRMWARE_LINK_BASE};

fn image() -> Vec<u8> {
    let mut image = vec![0u8; FIRMWARE_IMAGE_BYTES];
    image[..8].copy_from_slice(b"ODFWIMG1");
    image[0x08..0x0c].copy_from_slice(&1u32.to_le_bytes());
    image[0x0c..0x10].copy_from_slice(&0x40u32.to_le_bytes());
    image[0x10..0x18].copy_from_slice(&(FIRMWARE_IMAGE_BYTES as u64).to_le_bytes());
    image[0x18..0x20].copy_from_slice(&FIRMWARE_LINK_BASE.to_le_bytes());
    image[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
    image[0x28..0x2a].copy_from_slice(&1u16.to_le_bytes());
    image[0x40] = 0xf4;
    let checksum = crc32(&image);
    image[0x30..0x34].copy_from_slice(&checksum.to_le_bytes());
    image
}

fn display_probe_image() -> Vec<u8> {
    let trimmed =
        include_bytes!("../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img");
    let mut image = vec![0u8; FIRMWARE_IMAGE_BYTES];
    image[..trimmed.len()].copy_from_slice(trimmed);
    image
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn config(flags: u32) -> MachineConfigV1 {
    MachineConfigV1 {
        abi_version: ABI_VERSION,
        struct_size: MACHINE_CONFIG_SIZE as u32,
        flags,
        reserved: 0,
    }
}

fn create(flags: u32) -> u64 {
    let image = image();
    let config = config(flags);
    let mut machine = 0;
    // SAFETY: fixture image/config and output are valid for the duration of the call.
    let status =
        unsafe { od_input_machine_create_v1(image.as_ptr(), image.len(), &config, &mut machine) };
    assert_eq!(status, STATUS_OK);
    assert_ne!(machine, 0);
    machine
}

fn event(kind: u32) -> EventV1 {
    EventV1 {
        abi_version: ABI_VERSION,
        struct_size: EVENT_SIZE as u32,
        kind,
        ..EventV1::default()
    }
}

#[test]
fn exported_abi_creates_runs_queries_binds_and_destroys_one_owner() {
    assert_eq!(od_input_abi_version(), ABI_VERSION);
    assert_eq!(
        od_input_abi_capabilities(),
        CAP_HID_EVENT_QUEUE | CAP_DISPLAY_FRAME_COPY
    );
    let machine = create(MACHINE_FLAG_XHCI);
    let mut display = DisplayInfoV1 {
        abi_version: ABI_VERSION,
        struct_size: DISPLAY_INFO_SIZE as u32,
        ..DisplayInfoV1::default()
    };
    // SAFETY: valid output struct.
    assert_eq!(
        unsafe { od_input_machine_display_v1(machine, &mut display) },
        STATUS_OK
    );
    assert_eq!(display.flags & DISPLAY_FLAG_ACTIVE, 0);
    let mut no_frame = [0xa5u8; 16];
    let unchanged_no_frame = no_frame;
    let mut no_frame_info = display;
    assert_eq!(
        unsafe {
            od_input_machine_read_frame_v1(
                machine,
                no_frame.as_mut_ptr(),
                no_frame.len(),
                &mut no_frame_info,
            )
        },
        STATUS_STALE_EVENT
    );
    assert_eq!(no_frame, unchanged_no_frame);
    assert_eq!(no_frame_info.abi_version, display.abi_version);
    assert_eq!(no_frame_info.struct_size, display.struct_size);
    assert_eq!(no_frame_info.flags, display.flags);

    let mut endpoint = 0;
    // SAFETY: valid output slot.
    assert_eq!(
        unsafe { od_input_bind_v1(machine, &mut endpoint) },
        STATUS_OK
    );
    let mut info = EndpointInfoV1 {
        abi_version: ABI_VERSION,
        struct_size: ENDPOINT_INFO_SIZE as u32,
        ..EndpointInfoV1::default()
    };
    // SAFETY: valid output struct.
    assert_eq!(
        unsafe { od_input_endpoint_get_info_v1(endpoint, &mut info) },
        STATUS_OK
    );
    assert_eq!(info.flags & 1, 1);

    let key = EventV1 {
        kind: 1,
        usage_page: 7,
        usage: 4,
        value: 1,
        ..event(1)
    };
    // SAFETY: valid immutable event.
    assert_eq!(unsafe { od_input_submit_v1(endpoint, &key) }, STATUS_OK);
    let wheel = EventV1 {
        kind: 2,
        wheel: 1,
        ..event(2)
    };
    // SAFETY: valid wheel-only motion does not require an active display mode.
    assert_eq!(unsafe { od_input_submit_v1(endpoint, &wheel) }, STATUS_OK);
    let pan = EventV1 {
        kind: 2,
        pan: 1,
        ..event(2)
    };
    // SAFETY: valid but unsupported pan is rejected atomically.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &pan) },
        STATUS_UNSUPPORTED_EVENT
    );
    let focus_lost = event(4);
    // SAFETY: valid focus-loss event.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &focus_lost) },
        STATUS_OK
    );

    let mut result = RunResultV1 {
        abi_version: ABI_VERSION,
        struct_size: RUN_RESULT_SIZE as u32,
        ..RunResultV1::default()
    };
    // SAFETY: valid output struct.
    assert_eq!(
        unsafe { od_input_machine_run_v1(machine, 8, &mut result) },
        STATUS_OK
    );
    assert_eq!(result.outcome, RUN_HALTED);
    assert_eq!(result.retired, 1);
    // SAFETY: same valid output struct.
    assert_eq!(
        unsafe { od_input_machine_display_v1(machine, &mut display) },
        STATUS_OK
    );
    // SAFETY: valid endpoint token.
    assert_eq!(od_input_unbind_v1(endpoint), STATUS_OK);
    assert_eq!(od_input_unbind_v1(endpoint), STATUS_INVALID_HANDLE);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_INVALID_HANDLE);
}

#[test]
fn exported_frame_copy_reads_the_same_owner_frame_atomically() {
    assert_eq!(
        od_input_abi_capabilities(),
        CAP_HID_EVENT_QUEUE | CAP_DISPLAY_FRAME_COPY
    );
    let image = display_probe_image();
    let config = config(MACHINE_FLAG_XHCI);
    let mut machine = 0;
    assert_eq!(
        unsafe { od_input_machine_create_v1(image.as_ptr(), image.len(), &config, &mut machine) },
        STATUS_OK
    );
    let mut run = RunResultV1 {
        abi_version: ABI_VERSION,
        struct_size: RUN_RESULT_SIZE as u32,
        ..RunResultV1::default()
    };
    assert_eq!(
        unsafe { od_input_machine_run_v1(machine, 51_966, &mut run) },
        STATUS_OK
    );
    assert_eq!(run.outcome, RUN_HALTED);
    assert_eq!(run.retired, 25_983);

    let mut short = vec![0xa5u8; 12_287];
    let before_short = short.clone();
    let mut info = DisplayInfoV1 {
        abi_version: ABI_VERSION,
        struct_size: DISPLAY_INFO_SIZE as u32,
        width: 0xfeed,
        ..DisplayInfoV1::default()
    };
    assert_eq!(
        unsafe {
            od_input_machine_read_frame_v1(machine, short.as_mut_ptr(), short.len(), &mut info)
        },
        STATUS_INVALID_ARGUMENT
    );
    assert_eq!(short, before_short);
    assert_eq!(info.width, 0xfeed);

    let expected = include_bytes!("../../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw");
    assert_eq!(expected.len(), 12_288);
    let mut frame = vec![0u8; expected.len()];
    let mut info = DisplayInfoV1 {
        abi_version: ABI_VERSION,
        struct_size: DISPLAY_INFO_SIZE as u32,
        ..DisplayInfoV1::default()
    };
    assert_eq!(
        unsafe {
            od_input_machine_read_frame_v1(machine, frame.as_mut_ptr(), frame.len(), &mut info)
        },
        STATUS_OK
    );
    assert_eq!(frame.as_slice(), expected);
    assert_eq!(info.flags, DISPLAY_FLAG_ACTIVE);
    assert_eq!(
        (info.width, info.height, info.stride, info.format),
        (64, 48, 256, 1)
    );
    assert_eq!(info.mode_epoch, 1);
    assert_eq!(info.frame_generation, 1);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
}

#[test]
fn exported_abi_reports_absent_device_and_rejects_cross_domain_tokens() {
    let machine = create(0);
    let mut endpoint = 0;
    // SAFETY: valid output slot.
    assert_eq!(
        unsafe { od_input_bind_v1(machine, &mut endpoint) },
        STATUS_OK
    );
    let mut info = EndpointInfoV1 {
        abi_version: ABI_VERSION,
        struct_size: ENDPOINT_INFO_SIZE as u32,
        ..EndpointInfoV1::default()
    };
    // SAFETY: valid output struct.
    assert_eq!(
        unsafe { od_input_endpoint_get_info_v1(endpoint, &mut info) },
        STATUS_OK
    );
    assert_eq!(info.flags & 1, 0);
    let key = EventV1 {
        kind: 1,
        usage_page: 7,
        usage: 4,
        value: 1,
        ..event(1)
    };
    // SAFETY: valid event; endpoint has no HID device.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &key) },
        STATUS_DEVICE_NOT_PRESENT
    );
    assert_eq!(od_input_machine_destroy_v1(endpoint), STATUS_INVALID_HANDLE);
    // SAFETY: token is a machine token, not an endpoint token.
    assert_eq!(
        unsafe { od_input_endpoint_get_info_v1(machine, &mut info) },
        STATUS_INVALID_HANDLE
    );
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
}

#[test]
fn exported_abi_rejects_inactive_and_stale_epochs_and_preserves_queue_on_full() {
    let machine = create(MACHINE_FLAG_XHCI);
    let mut endpoint = 0;
    // SAFETY: valid output slot.
    assert_eq!(
        unsafe { od_input_bind_v1(machine, &mut endpoint) },
        STATUS_OK
    );
    let mut absolute = event(2);
    absolute.flags = 1;
    absolute.mode_epoch = 0;
    absolute.abs_x = 1;
    // SAFETY: valid event.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &absolute) },
        STATUS_STALE_EVENT
    );
    let down = EventV1 {
        kind: 3,
        usage_page: 9,
        usage: 1,
        value: 1,
        ..event(3)
    };
    // SAFETY: valid event; active display is absent.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &down) },
        STATUS_STALE_EVENT
    );

    let key = EventV1 {
        kind: 1,
        usage_page: 7,
        usage: 4,
        value: 1,
        ..event(1)
    };
    for _ in 0..256 {
        // SAFETY: valid event.
        assert_eq!(unsafe { od_input_submit_v1(endpoint, &key) }, STATUS_OK);
    }
    // SAFETY: valid event, bounded queue is full.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &key) },
        STATUS_QUEUE_FULL
    );
    assert_eq!(od_input_unbind_v1(endpoint), STATUS_QUEUE_FULL);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
}

#[test]
fn exported_abi_checks_headers_reserved_fields_and_stale_handles() {
    let machine = create(MACHINE_FLAG_XHCI);
    let mut bad = RunResultV1 {
        abi_version: ABI_VERSION,
        struct_size: RUN_RESULT_SIZE as u32,
        reserved: 1,
        ..RunResultV1::default()
    };
    // SAFETY: valid output storage with an invalid reserved field.
    assert_eq!(
        unsafe { od_input_machine_run_v1(machine, 1, &mut bad) },
        STATUS_INVALID_ARGUMENT
    );
    bad.reserved = 0;
    bad.abi_version += 1;
    // SAFETY: valid output storage with a mismatched version.
    assert_eq!(
        unsafe { od_input_machine_run_v1(machine, 1, &mut bad) },
        STATUS_ABI_MISMATCH
    );
    let image = image();
    let mut bad_config = config(0);
    bad_config.abi_version += 1;
    let mut out_machine = 0;
    // SAFETY: valid fixture and pointers; config deliberately has a wrong ABI version.
    assert_eq!(
        unsafe {
            od_input_machine_create_v1(image.as_ptr(), image.len(), &bad_config, &mut out_machine)
        },
        STATUS_ABI_MISMATCH
    );
    assert_eq!(out_machine, 0);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_INVALID_HANDLE);
}

#[test]
fn exported_abi_checks_input_headers_before_reading_payload_and_validates_pan_shape() {
    #[repr(align(8))]
    struct EventHeader([u32; 2]);
    #[repr(align(4))]
    struct ConfigHeader([u32; 2]);

    let bad_event_header = EventHeader([ABI_VERSION + 1, EVENT_SIZE as u32]);
    // SAFETY: the ABI must read only the two-word header before rejecting this
    // deliberately header-only buffer.
    assert_eq!(
        unsafe {
            od_input_submit_v1(
                1,
                (&bad_event_header as *const EventHeader).cast::<EventV1>(),
            )
        },
        STATUS_ABI_MISMATCH
    );
    assert_eq!(bad_event_header.0, [ABI_VERSION + 1, EVENT_SIZE as u32]);

    let image = image();
    let bad_config_header = ConfigHeader([ABI_VERSION + 1, MACHINE_CONFIG_SIZE as u32]);
    let mut machine = 0;
    // SAFETY: the ABI must reject the header before reading config payload.
    assert_eq!(
        unsafe {
            od_input_machine_create_v1(
                image.as_ptr(),
                image.len(),
                (&bad_config_header as *const ConfigHeader).cast::<MachineConfigV1>(),
                &mut machine,
            )
        },
        STATUS_ABI_MISMATCH
    );
    assert_eq!(machine, 0);
    assert_eq!(
        bad_config_header.0,
        [ABI_VERSION + 1, MACHINE_CONFIG_SIZE as u32]
    );

    // Establish a real endpoint, then test malformed content after a valid header.
    let machine = create(MACHINE_FLAG_XHCI);
    let mut endpoint = 0;
    // SAFETY: valid output slot.
    assert_eq!(
        unsafe { od_input_bind_v1(machine, &mut endpoint) },
        STATUS_OK
    );
    let mut invalid_pan = EventV1 {
        kind: 2,
        flags: 1,
        mode_epoch: 1,
        abs_x: 40000,
        pan: 1,
        ..EventV1::default()
    };
    invalid_pan.abi_version = ABI_VERSION;
    invalid_pan.struct_size = EVENT_SIZE as u32;
    // SAFETY: full event is initialized; malformed coordinate must take
    // INVALID_ARGUMENT precedence over unsupported pan.
    assert_eq!(
        unsafe { od_input_submit_v1(endpoint, &invalid_pan) },
        STATUS_INVALID_ARGUMENT
    );
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
}

#[test]
fn exported_abi_enforces_creator_thread_affinity() {
    let machine = create(MACHINE_FLAG_XHCI);
    let status = std::thread::spawn(move || {
        let mut result = RunResultV1 {
            abi_version: ABI_VERSION,
            struct_size: RUN_RESULT_SIZE as u32,
            ..RunResultV1::default()
        };
        // SAFETY: valid output struct; this call intentionally uses a non-owner thread.
        unsafe { od_input_machine_run_v1(machine, 1, &mut result) }
    })
    .join()
    .expect("test thread should not panic");
    assert_eq!(status, STATUS_BUSY);
    assert_eq!(od_input_machine_destroy_v1(machine), STATUS_OK);
}

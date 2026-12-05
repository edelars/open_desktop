use super::*;
use crate::input_adapter::{
    INPUT_BATCH_CAPACITY, InputAdapter, InputBatch, WHEEL_LIMIT_PER_RECORD,
};
use od_machine::{
    AccessWidth, DISPLAY_FRAMEBUFFER_BASE, DISPLAY_REGISTERS_BASE, FIRMWARE_IMAGE_BYTES,
    FIRMWARE_LINK_BASE, GuestPhysicalAddress, InputEvent, XhciConfig,
};
use std::collections::VecDeque;
use std::sync::Arc;

fn firmware_image(code: &[u8]) -> Vec<u8> {
    let mut image = vec![0; FIRMWARE_IMAGE_BYTES];
    image[..8].copy_from_slice(b"ODFWIMG1");
    image[0x08..0x0C].copy_from_slice(&1u32.to_le_bytes());
    image[0x0C..0x10].copy_from_slice(&0x40u32.to_le_bytes());
    image[0x10..0x18].copy_from_slice(&(FIRMWARE_IMAGE_BYTES as u64).to_le_bytes());
    image[0x18..0x20].copy_from_slice(&FIRMWARE_LINK_BASE.to_le_bytes());
    image[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
    image[0x28..0x2A].copy_from_slice(&1u16.to_le_bytes());
    image[0x40..0x40 + code.len()].copy_from_slice(code);
    let crc = crc32(&image);
    image[0x30..0x34].copy_from_slice(&crc.to_le_bytes());
    image
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn xhci_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        pci_ecam: true,
        xhci: Some(XhciConfig::default()),
        ..FirmwareBoardConfig::default()
    }
}

fn set_mode(board: &mut LoadedFirmwareBoard, width: u32, height: u32) {
    for (offset, value) in [(0x40, width), (0x44, height), (0x48, 1), (0x4C, 1)] {
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE + offset),
                AccessWidth::Dword,
                u64::from(value),
                |_| {},
            )
            .unwrap();
    }
    for index in 0..(width * height) {
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(DISPLAY_FRAMEBUFFER_BASE + u64::from(index) * 4),
                AccessWidth::Dword,
                u64::from(0xFF00_0000u32 | index),
                |_| {},
            )
            .unwrap();
    }
    board
        .bus_mut()
        .write_physical(
            GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE + 0x80),
            AccessWidth::Dword,
            1,
            |_| {},
        )
        .unwrap();
}

fn bit(bits: &[u64; 4], usage: u8) -> bool {
    bits[usize::from(usage) / 64] & (1u64 << (usage % 64)) != 0
}

#[test]
fn owner_run_display_and_input_share_one_loaded_board_and_submit_does_not_run_guest() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    let endpoint = registry.bind_input(machine).unwrap();

    let owner = registry.owner(machine).unwrap();
    let owner = lock(&owner);
    let board_address = std::ptr::from_ref(&owner.board);
    let initial_rip = owner.board.state().rip;
    drop(owner);

    let initial_display = registry.display_snapshot(machine).unwrap();
    assert_eq!(initial_display.mode, DisplayMode::NONE);
    assert!(
        registry
            .input_endpoint_info(endpoint)
            .unwrap()
            .device_present
    );
    assert_eq!(
        registry.submit_input(
            endpoint,
            FirmwareInputRecord::Key {
                usage: 0x04,
                pressed: true
            }
        ),
        Ok(())
    );
    let owner = registry.owner(machine).unwrap();
    let owner = lock(&owner);
    assert_eq!(std::ptr::from_ref(&owner.board), board_address);
    assert_eq!(
        owner.board.state().rip,
        initial_rip,
        "submit never runs guest"
    );
    drop(owner);

    let report = registry.run_boot(machine, 16).unwrap();
    assert_eq!(report.retired, 1);
    {
        let owner = registry.owner(machine).unwrap();
        let owner = lock(&owner);
        assert_eq!(std::ptr::from_ref(&owner.board), board_address);
        assert_ne!(owner.board.state().rip, initial_rip);
    }
    assert_eq!(registry.display_snapshot(machine).unwrap().generation, 0);
}

#[test]
fn missing_xhci_is_reported_without_mutating_the_owner_queue() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &FirmwareBoardConfig::default())
        .unwrap();
    let endpoint = registry.bind_input(machine).unwrap();
    let info = registry.input_endpoint_info(endpoint).unwrap();
    assert!(!info.device_present);
    assert_eq!(
        registry.submit_input(
            endpoint,
            FirmwareInputRecord::Key {
                usage: 0x04,
                pressed: true
            }
        ),
        Err(FirmwareInputError::DeviceAbsent)
    );
    let owner = registry.owner(machine).unwrap();
    assert!(lock(&owner).input.batches.is_empty());
}

#[test]
fn absent_xhci_bind_unbind_cycles_do_not_accumulate_noop_batches() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &FirmwareBoardConfig::default())
        .unwrap();
    for _ in 0..INPUT_BATCH_CAPACITY + 8 {
        let endpoint = registry.bind_input(machine).unwrap();
        assert_eq!(registry.unbind_input(endpoint), Ok(()));
    }
    let owner = registry.owner(machine).unwrap();
    let owner = lock(&owner);
    assert!(owner.input.batches.is_empty());
    assert_eq!(owner.input.accepted_keys, [0; 4]);
    assert_eq!(owner.input.accepted_buttons, 0);
}

#[test]
fn registry_owner_operations_reject_a_different_thread() {
    let registry = Arc::new(FirmwareMachineRegistry::default());
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    let endpoint = registry.bind_input(machine).unwrap();
    let other_registry = Arc::clone(&registry);
    let other_thread = std::thread::spawn(move || {
        (
            other_registry.display_snapshot(machine),
            other_registry.input_endpoint_info(endpoint),
            other_registry.run_boot(machine, 1),
        )
    });
    let (display, endpoint_info, run) = other_thread.join().unwrap();
    assert!(matches!(
        display,
        Err(FirmwareOwnerError::Input(FirmwareInputError::Busy))
    ));
    assert_eq!(endpoint_info, Err(FirmwareInputError::Busy));
    assert!(matches!(
        run,
        Err(FirmwareOwnerError::Input(FirmwareInputError::Busy))
    ));
    assert!(registry.display_snapshot(machine).is_ok());
}

#[test]
fn queue_full_is_atomic_and_preserves_fifo_and_accepted_held_state() {
    let mut queue = InputAdapter::default();
    for _ in 0..INPUT_BATCH_CAPACITY {
        queue
            .enqueue(
                FirmwareInputRecord::Key {
                    usage: 0x04,
                    pressed: true,
                },
                false,
                0,
            )
            .unwrap();
    }
    let before_keys = queue.accepted_keys;
    let before_len = queue.batches.len();
    assert_eq!(
        queue.enqueue(FirmwareInputRecord::FocusLost, false, 0,),
        Err(FirmwareInputError::QueueFull)
    );
    assert_eq!(queue.accepted_keys, before_keys);
    assert_eq!(queue.batches.len(), before_len);
    assert!(matches!(
        queue.batches.front(),
        Some(InputBatch::Key {
            usage: 0x04,
            pressed: true
        })
    ));
    assert!(matches!(
        queue.batches.back(),
        Some(InputBatch::Key {
            usage: 0x04,
            pressed: true
        })
    ));
}

#[test]
fn stale_epoch_and_button_down_without_current_accepted_position_are_rejected() {
    let mut queue = InputAdapter::default();
    assert_eq!(
        queue.enqueue(
            FirmwareInputRecord::PointerMotion {
                absolute: Some(AbsolutePointerV1 {
                    mode_epoch: 7,
                    x: 0,
                    y: 32767
                }),
                wheel: 0,
                pan: 0,
            },
            true,
            8,
        ),
        Err(FirmwareInputError::StaleEvent)
    );
    assert_eq!(queue.batches.len(), 0);
    assert_eq!(
        queue.enqueue(
            FirmwareInputRecord::Button {
                button: 1,
                pressed: true,
                mode_epoch: Some(8),
            },
            true,
            8,
        ),
        Err(FirmwareInputError::StaleEvent)
    );
    assert_eq!(queue.accepted_buttons, 0);
    assert_eq!(queue.batches.len(), 0);
}

#[test]
fn stale_button_down_cannot_reappear_in_a_new_epoch_full_mask() {
    let mut queue = InputAdapter::default();
    for record in [
        FirmwareInputRecord::PointerMotion {
            absolute: Some(AbsolutePointerV1 {
                mode_epoch: 10,
                x: 20,
                y: 30,
            }),
            wheel: 0,
            pan: 0,
        },
        FirmwareInputRecord::Button {
            button: 1,
            pressed: true,
            mode_epoch: Some(10),
        },
        FirmwareInputRecord::PointerMotion {
            absolute: Some(AbsolutePointerV1 {
                mode_epoch: 11,
                x: 40,
                y: 50,
            }),
            wheel: 0,
            pan: 0,
        },
        FirmwareInputRecord::Button {
            button: 2,
            pressed: true,
            mode_epoch: Some(11),
        },
    ] {
        queue
            .enqueue(
                record,
                true,
                match record {
                    FirmwareInputRecord::PointerMotion {
                        absolute: Some(p), ..
                    } => p.mode_epoch,
                    FirmwareInputRecord::Button {
                        mode_epoch: Some(epoch),
                        ..
                    } => epoch,
                    _ => unreachable!(),
                },
            )
            .unwrap();
    }
    let mut events = Vec::new();
    queue.service_at(true, 11, |batch| {
        events.extend_from_slice(batch);
        Ok(())
    });
    let masks = events
        .iter()
        .filter_map(|event| match event {
            InputEvent::Buttons { mask } => Some(*mask),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(masks, [2], "stale button 1 is not revived by button 2");
    assert_eq!(queue.materialized_buttons, 2);
}

#[test]
fn int32_wheel_extremes_drain_in_bounded_i8_chunks_and_retain_residual() {
    for wheel in [i32::MAX, i32::MIN] {
        let mut queue = InputAdapter::default();
        queue
            .enqueue(
                FirmwareInputRecord::PointerMotion {
                    absolute: None,
                    wheel,
                    pan: 0,
                },
                false,
                0,
            )
            .unwrap();
        let mut events = Vec::new();
        queue.service_at(false, 0, |batch| {
            events.extend_from_slice(batch);
            Ok(())
        });
        assert_eq!(events.len(), 1, "one wheel chunk per batch per safe point");
        let deltas = events.iter().map(|event| match event {
            InputEvent::Wheel { delta } => *delta,
            _ => panic!("wheel batch emitted a non-wheel event"),
        });
        let sum = deltas.fold(0i64, |sum, delta| {
            assert!((-127..=127).contains(&delta));
            sum + i64::from(delta)
        });
        let expected_chunk = if wheel > 0 { 127 } else { -127 };
        assert_eq!(sum, i64::from(expected_chunk));
        // The record carries at most the per-record limit; the rest is saturated at the door.
        let accepted = wheel.clamp(-WHEEL_LIMIT_PER_RECORD, WHEEL_LIMIT_PER_RECORD);
        let residual = match queue.batches.front() {
            Some(InputBatch::Motion { wheel_residual, .. }) => *wheel_residual,
            _ => panic!("large wheel delta must remain at the FIFO head"),
        };
        assert_eq!(i64::from(accepted) - sum, residual);
        assert!(residual.signum() == i64::from(wheel).signum());
        let mut next_events = Vec::new();
        queue.service_at(false, 0, |batch| {
            next_events.extend_from_slice(batch);
            Ok(())
        });
        assert_eq!(
            next_events.len(),
            1,
            "the residual advances at the next safe point"
        );
        assert_eq!(
            next_events[0],
            InputEvent::Wheel {
                delta: expected_chunk
            }
        );
    }
}

#[test]
fn focus_lost_snapshots_accepted_state_and_releases_materialized_state_atomically() {
    let mut queue = InputAdapter::default();
    queue
        .enqueue(
            FirmwareInputRecord::Key {
                usage: 0x04,
                pressed: true,
            },
            false,
            0,
        )
        .unwrap();
    queue
        .enqueue(
            FirmwareInputRecord::PointerMotion {
                absolute: Some(AbsolutePointerV1 {
                    mode_epoch: 1,
                    x: 1,
                    y: 2,
                }),
                wheel: 0,
                pan: 0,
            },
            true,
            1,
        )
        .unwrap();
    queue
        .enqueue(
            FirmwareInputRecord::Button {
                button: 1,
                pressed: true,
                mode_epoch: Some(1),
            },
            true,
            1,
        )
        .unwrap();
    queue
        .enqueue(FirmwareInputRecord::FocusLost, false, 1)
        .unwrap();
    assert!(!bit(&queue.accepted_keys, 0x04));
    assert_eq!(queue.accepted_buttons, 0);
    let mut events = Vec::new();
    queue.service_at(true, 1, |batch| {
        events.extend_from_slice(batch);
        Ok(())
    });
    assert!(events.contains(&InputEvent::Key {
        usage: 0x04,
        pressed: false
    }));
    assert!(events.contains(&InputEvent::Buttons { mask: 0 }));
    assert_eq!(queue.materialized_keys, [0; 4]);
    assert_eq!(queue.materialized_buttons, 0);
    assert!(queue.batches.is_empty());
}

#[test]
fn unbind_full_queue_keeps_endpoint_live_and_destroy_fences_all_tokens() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    let endpoint = registry.bind_input(machine).unwrap();
    {
        let owner = registry.owner(machine).unwrap();
        let mut owner = lock(&owner);
        owner.input.batches = VecDeque::from(vec![
            InputBatch::Key {
                usage: 0x04,
                pressed: true
            };
            INPUT_BATCH_CAPACITY
        ]);
        owner.input.accepted_keys = [1 << 4, 0, 0, 0];
    }
    assert_eq!(
        registry.unbind_input(endpoint),
        Err(FirmwareInputError::QueueFull)
    );
    assert!(registry.input_endpoint_info(endpoint).is_ok());

    let other = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    let other_endpoint = registry.bind_input(other).unwrap();
    registry.destroy_firmware_machine(other).unwrap();
    assert!(matches!(
        registry.display_snapshot(other),
        Err(FirmwareOwnerError::Input(FirmwareInputError::InvalidHandle))
    ));
    assert_eq!(
        registry.input_endpoint_info(other_endpoint),
        Err(FirmwareInputError::InvalidHandle)
    );
    assert_eq!(
        registry.submit_input(other_endpoint, FirmwareInputRecord::FocusLost),
        Err(FirmwareInputError::InvalidHandle)
    );
    assert_eq!(
        registry.unbind_input(other_endpoint),
        Err(FirmwareInputError::InvalidHandle)
    );
}

#[test]
fn display_frame_reads_and_epoch_snapshot_use_the_owner_board() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    {
        let owner = registry.owner(machine).unwrap();
        let mut owner = lock(&owner);
        set_mode(&mut owner.board, 2, 2);
    }
    let snapshot = registry.display_snapshot(machine).unwrap();
    assert_eq!((snapshot.mode.width, snapshot.mode.height), (2, 2));
    assert_eq!(snapshot.generation, 1);
    assert_eq!(snapshot.mode_epoch, 1);
    let mut frame = [0u8; 16];
    let info = registry
        .read_display_frame_into(machine, &mut frame)
        .unwrap();
    assert_eq!(info.generation, snapshot.generation);
    assert_eq!(frame.len(), 16);
}

#[test]
fn endpoint_info_reports_zero_epoch_when_display_is_inactive_after_reset() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    let endpoint = registry.bind_input(machine).unwrap();
    {
        let owner = registry.owner(machine).unwrap();
        let mut owner = lock(&owner);
        set_mode(&mut owner.board, 2, 2);
    }
    assert_eq!(
        registry.input_endpoint_info(endpoint).unwrap().mode_epoch,
        1
    );
    {
        let owner = registry.owner(machine).unwrap();
        let owner = lock(&owner);
        owner.board.display().reset();
    }
    let info = registry.input_endpoint_info(endpoint).unwrap();
    assert!(!info.display_mode_active);
    assert_eq!(info.mode_epoch, 0);
}

#[test]
fn adapter_counters_add_the_device_side_numbers_of_the_loaded_board() {
    let registry = FirmwareMachineRegistry::default();
    let machine = registry
        .create_firmware_machine(&firmware_image(&[0xF4]), &xhci_config())
        .unwrap();
    let endpoint = registry.bind_input(machine).unwrap();
    registry
        .submit_input(
            endpoint,
            FirmwareInputRecord::Key {
                usage: 0x04,
                pressed: true,
            },
        )
        .unwrap();
    let owner = registry.owner(machine).unwrap();
    let owner = lock(&owner);
    let counters = owner.input.counters(owner.board.hid_devices().as_ref());
    assert_eq!(
        (counters.accepted, counters.coalesced, counters.dropped),
        (1, 0, 0)
    );
}

//! The audio controller on the firmware board (S11-42 wiring): the opt-in option, memory map,
//! handoff, PCI function, registers, the run loop that services the command rings, board reset.

use super::*;
use crate::audio_hda::{HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES, HDA_PCI_SLOT};
use crate::{BusAccessError, HDA_CODEC_VENDOR_DEVICE_ID};

const CORB: u64 = 0x0200_0000;
const RIRB: u64 = 0x0200_1000;

fn audio_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        pci_ecam: true,
        audio: true,
        ..reference_config()
    }
}

fn board_without_audio_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        audio: false,
        ..audio_config()
    }
}

fn loaded(config: &FirmwareBoardConfig) -> LoadedFirmwareBoard {
    load_firmware_image(&test_image(&[0xf4], &[]), config).unwrap()
}

fn cfg(register: u64) -> GuestPhysicalAddress {
    GuestPhysicalAddress::new(PCI_ECAM_DESCRIPTOR.base + (u64::from(HDA_PCI_SLOT) << 15) + register)
}

fn bar(offset: u64) -> GuestPhysicalAddress {
    GuestPhysicalAddress::new(HDA_PCI_BAR_BASE + offset)
}

fn read(board: &mut LoadedFirmwareBoard, address: GuestPhysicalAddress) -> u64 {
    board
        .bus_mut()
        .read_physical(address, AccessWidth::Dword)
        .unwrap()
}

fn write(board: &mut LoadedFirmwareBoard, address: GuestPhysicalAddress, value: u64) {
    board
        .bus_mut()
        .write_physical(address, AccessWidth::Dword, value, |_| {})
        .unwrap();
}

fn put(board: &mut LoadedFirmwareBoard, address: u64, bytes: &[u8]) {
    board
        .bus_mut()
        .write_flat_bytes(GuestPhysicalAddress::new(address), bytes, |_| {})
        .unwrap();
}

fn get(board: &mut LoadedFirmwareBoard, address: u64, len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    board
        .bus_mut()
        .read_flat_bytes(GuestPhysicalAddress::new(address), &mut bytes)
        .unwrap();
    bytes
}

/// Decoding and bus mastering on, out of reset, CORB and RIRB running with one command queued
/// at entry 1 (Get Parameter Vendor ID of the root), CORBWP not written yet.
fn program_command_rings(board: &mut LoadedFirmwareBoard) {
    write(board, cfg(4), 0x6);
    write(board, bar(0x08), 1);
    write(board, bar(0x40), CORB);
    write(board, bar(0x44), 0);
    write(board, bar(0x50), RIRB);
    write(board, bar(0x54), 0);
    // RIRBCTL: DMA on; CORBCTL: run.
    write(board, bar(0x5C), 0x2);
    write(board, bar(0x4C), 0x2);
    put(board, CORB + 4, &0x000F_0000u32.to_le_bytes());
}

#[test]
fn the_default_board_has_no_audio() {
    assert!(!FirmwareBoardConfig::default().audio);
}

#[test]
fn audio_needs_the_pci_configuration_device() {
    let config = FirmwareBoardConfig {
        pci_ecam: false,
        ..audio_config()
    };
    assert_eq!(
        firmware_handoff_block(&config).unwrap_err(),
        FirmwareBoardError::Config("audio needs pci_ecam")
    );
}

#[test]
fn audio_is_refused_with_the_linux_profile_until_its_loops_serve_it() {
    let config = FirmwareBoardConfig {
        linux_profile: true,
        acpi_pm: true,
        acpi_tables: true,
        ..audio_config()
    };
    assert_eq!(
        firmware_handoff_block(&config).unwrap_err(),
        FirmwareBoardError::Config(
            "audio is served by the firmware profile only (no linux_profile)"
        )
    );
}

#[test]
fn without_audio_the_board_has_no_window_function_or_handle() {
    let config = board_without_audio_config();
    let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
    assert!(
        layout
            .map
            .regions()
            .iter()
            .all(|region| region.range.start().get() != HDA_PCI_BAR_BASE)
    );
    let mut board = loaded(&config);
    assert!(board.audio().is_none());
    assert_eq!(read(&mut board, cfg(0)), 0xFFFF_FFFF);
    assert!(matches!(
        board.bus_mut().read_physical(bar(0), AccessWidth::Dword),
        Err(BusAccessError::UnmappedPhysical(_))
    ));
}

#[test]
fn audio_changes_only_the_region_table_of_the_handoff_and_not_the_acpi_manifest() {
    let without = board_without_audio_config();
    let with = audio_config();
    let handoff = |config: &FirmwareBoardConfig| firmware_handoff_block(config).unwrap();
    let (block_without, block_with) = (handoff(&without), handoff(&with));
    let count = configured_board_devices(&without).len();
    assert_eq!(configured_board_devices(&with).len(), count);
    for index in 0..count {
        assert_eq!(
            device_entry(&block_with, index),
            device_entry(&block_without, index),
            "device entry {index}"
        );
    }
    assert_eq!(
        with.acpi_manifest_hash().unwrap(),
        without.acpi_manifest_hash().unwrap()
    );
    assert_eq!(le_u16(&block_with, 0x0a), le_u16(&block_without, 0x0a));
    let (regions_without, regions_with) = (regions_of(&block_without), regions_of(&block_with));
    assert_eq!(regions_with.len(), regions_without.len() + 1);
    let window: Vec<_> = regions_with
        .iter()
        .filter(|region| le_u64(region, 8).unwrap() == HDA_PCI_BAR_BASE)
        .collect();
    assert_eq!(window.len(), 1);
    assert_eq!(le_u32(window[0], 0).unwrap(), REGION_MMIO);
    assert_eq!(le_u64(window[0], 16).unwrap(), HDA_PCI_BAR_BYTES);
    assert_eq!(le_u32(window[0], 24).unwrap(), NO_OWNER);
}

#[test]
fn audio_the_nic_and_the_xhci_share_a_board_with_disjoint_windows() {
    let config = FirmwareBoardConfig {
        xhci: Some(crate::XhciConfig::default()),
        nic: Some(crate::NicConfig {
            mac: [0x02, 0x4F, 0x44, 0x00, 0x00, 0x10],
        }),
        ..audio_config()
    };
    let without = FirmwareLayout::for_config(
        &FirmwareBoardConfig {
            audio: false,
            ..config.clone()
        },
        HANDOFF_MINOR_SECURE_BOOT,
    )
    .unwrap();
    let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
    let end = HDA_PCI_BAR_BASE + HDA_PCI_BAR_BYTES;
    for region in layout.map.regions() {
        if region.range.start().get() == HDA_PCI_BAR_BASE {
            assert_eq!(region.kind, MemoryRegionKind::Mmio);
            assert_eq!(region.range.len(), HDA_PCI_BAR_BYTES);
            continue;
        }
        let (start, len) = (region.range.start().get(), region.range.len());
        assert!(
            start + len <= HDA_PCI_BAR_BASE || start >= end,
            "{start:#x}+{len:#x} overlaps the audio window"
        );
    }
    // The window lies in the 2 MiB block of the display registers and ECAM: no new page table.
    assert_eq!(layout.table_pages, without.table_pages);
    let mut board = loaded(&config);
    assert!(board.audio().is_some() && board.nic().is_some() && board.xhci().is_some());
    assert_eq!(read(&mut board, cfg(0)), 0x2668_8086);
}

#[test]
fn the_function_is_read_through_ecam_with_the_contract_identity_class_and_bar() {
    let mut board = loaded(&audio_config());
    assert_eq!(read(&mut board, cfg(0)), 0x2668_8086, "8086:2668");
    assert_eq!(
        read(&mut board, cfg(8)),
        0x0403_0001,
        "class 040300, revision 1"
    );
    assert_eq!(
        read(&mut board, cfg(0x10)),
        HDA_PCI_BAR_BASE | 0x4,
        "64-bit BAR0"
    );
    assert_eq!(read(&mut board, cfg(0x14)), 0);
    assert_eq!(read(&mut board, cfg(0x3C)) & 0xFF00, 0x0100, "INTA");
    for slot in [6u64, 8] {
        assert_eq!(
            read(
                &mut board,
                GuestPhysicalAddress::new(PCI_ECAM_DESCRIPTOR.base + (slot << 15))
            ),
            0xFFFF_FFFF,
            "slot {slot} stays empty"
        );
    }
}

#[test]
fn the_registers_decode_after_the_driver_sets_mse() {
    let mut board = loaded(&audio_config());
    assert_eq!(read(&mut board, bar(0)), 0xFFFF_FFFF, "decode is off");
    write(&mut board, cfg(4), 0x2);
    assert_eq!(read(&mut board, bar(0)), 0x0100_1001, "GCAP, VMIN, VMAJ");
}

#[test]
fn service_runs_the_command_rings_and_a_register_write_wakes_the_loop() {
    let mut board = loaded(&audio_config());
    program_command_rings(&mut board);
    let audio = board.audio().unwrap();
    audio.service(board.bus_mut(), |_| {});
    assert!(!audio.wakeup_pending());
    write(&mut board, bar(0x48), 1);
    assert!(audio.wakeup_pending(), "a CORBWP write ends the quantum");
    audio.service(board.bus_mut(), |_| {});
    assert!(!audio.wakeup_pending());
    assert_eq!(
        get(&mut board, RIRB + 8, 4),
        HDA_CODEC_VENDOR_DEVICE_ID.to_le_bytes()
    );
}

#[test]
fn the_firmware_run_loop_answers_what_the_guest_queues_with_its_corbwp_write() {
    // The guest only advances CORBWP (mov edi, BAR+0x48; mov word [rdi], 1; hlt): the rings are
    // programmed by the host, as a firmware driver would do before.
    let corbwp = (HDA_PCI_BAR_BASE + 0x48) as u32;
    let mut code = vec![0xBF];
    code.extend(corbwp.to_le_bytes());
    code.extend([0x66, 0xC7, 0x07, 1, 0, 0xF4]);
    let mut board = load_firmware_image(&test_image(&code, &[]), &audio_config()).unwrap();
    program_command_rings(&mut board);
    let report = board.run_boot(1000).unwrap();
    assert!(
        matches!(report.exit, PagedProbeExit::Halted),
        "{:?}",
        report.exit
    );
    assert_eq!(
        get(&mut board, RIRB + 8, 4),
        HDA_CODEC_VENDOR_DEVICE_ID.to_le_bytes()
    );
    assert_eq!(read(&mut board, bar(0x58)) & 0xFF, 1, "RIRBWP");
}

#[test]
fn board_reset_returns_the_controller_and_its_pci_function_to_the_power_on_state() {
    let mut board = loaded(&audio_config());
    program_command_rings(&mut board);
    write(&mut board, bar(0x20), 0x8000_0000);
    board.platform_reset(PlatformResetKind::Warm).unwrap();
    assert_eq!(read(&mut board, cfg(4)) & 0xFFFF, 0);
    assert_eq!(read(&mut board, cfg(0x10)), HDA_PCI_BAR_BASE | 0x4);
    assert_eq!(read(&mut board, bar(0)), 0xFFFF_FFFF);
    write(&mut board, cfg(4), 0x6);
    for (register, name) in [(0x08, "GCTL"), (0x20, "INTCTL"), (0x40, "CORBLBASE")] {
        assert_eq!(read(&mut board, bar(register)), 0, "{name}");
    }
    assert!(!board.audio().unwrap().wakeup_pending());
}

#[test]
fn firmware_code_reaches_the_bar_registers_through_the_exact_window() {
    // mov edi, BAR; mov eax, [rdi] (GCAP, VMIN, VMAJ); mov [0x0300_0000], eax; hlt. Command.MSE
    // is set by the host, as the firmware driver would do through PCI first.
    let mut code = vec![0xBF];
    code.extend((HDA_PCI_BAR_BASE as u32).to_le_bytes());
    code.extend([0x8B, 0x07, 0x89, 0x04, 0x25, 0, 0, 0, 0x03, 0xF4]);
    let mut board = load_firmware_image(&test_image(&code, &[]), &audio_config()).unwrap();
    write(&mut board, cfg(4), 0x2);
    let report = board.run_boot(1000).unwrap();
    assert!(
        matches!(report.exit, PagedProbeExit::Halted),
        "{:?}",
        report.exit
    );
    assert_eq!(
        get(&mut board, 0x0300_0000, 4),
        0x0100_1001u32.to_le_bytes()
    );
}

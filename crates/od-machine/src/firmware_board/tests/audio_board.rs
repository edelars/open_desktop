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

/// ISSUE-702: the OS profile of a ROM board (`linux_profile`, the unified loop) takes the
/// controller; the parallel loops, which do not service it, refuse the board.
#[test]
fn audio_is_accepted_with_the_linux_profile_on_a_rom_board() {
    let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_audio_config()).unwrap();
    assert!(board.audio().is_some());
    assert_eq!(read(&mut board, cfg(0)), 0x2668_8086);
    board.set_execution_mode(crate::ExecutionMode::Parallel);
    board.enable_clock_owner().unwrap();
    assert_eq!(
        board.thread_parts().err(),
        Some(FirmwareBoardError::Config(
            "thread_parts: the xHCI, NIC and audio functions are not serviced by the parallel loops"
        ))
    );
}

fn linux_audio_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        audio: true,
        ..linux_config()
    }
}

const BDL_GPA: u64 = 0x0200_0000;
const BUFFER_GPA: u64 = 0x0210_0000;
/// 4 800 bytes of 48 kHz 16-bit stereo: entry 0 ends 25 ms after RUN.
const ENTRY_BYTES: u32 = 4800;
const IOC_NS: u64 = 25_000_000;

fn bar_write(board: &mut LoadedFirmwareBoard, offset: u64, width: AccessWidth, value: u64) {
    board
        .bus_mut()
        .write_physical(bar(offset), width, value, |_| {})
        .unwrap();
}

/// Host-side driver set-up, as `snd_hda_intel` does it: decoding and bus mastering, out of reset,
/// a two-entry BDL (IOC on entry 0 only), the 48 kHz format, stream tag 1, GIE and the stream 0
/// interrupt, then RUN with IOCE. No codec path: the stream plays silence, position and IOC run.
fn start_ioc_stream(board: &mut LoadedFirmwareBoard) {
    start_stream_of(board, ENTRY_BYTES);
}

fn start_stream_of(board: &mut LoadedFirmwareBoard, entry_bytes: u32) {
    write(board, cfg(4), 0x6);
    write(board, bar(0x08), 1);
    for (index, ioc) in [(0u64, true), (1, false)] {
        let mut entry = [0u8; 16];
        entry[0..8].copy_from_slice(&(BUFFER_GPA + index * u64::from(entry_bytes)).to_le_bytes());
        entry[8..12].copy_from_slice(&entry_bytes.to_le_bytes());
        entry[12] = u8::from(ioc);
        put(board, BDL_GPA + index * 16, &entry);
    }
    write(board, bar(0x98), BDL_GPA);
    write(board, bar(0x9C), 0);
    write(board, bar(0x88), u64::from(2 * entry_bytes));
    bar_write(board, 0x8C, AccessWidth::Word, 1);
    bar_write(board, 0x92, AccessWidth::Word, 0x0011);
    bar_write(board, 0x82, AccessWidth::Byte, 1 << 4);
    write(board, bar(0x20), 0x8000_0001);
    // SD0CTL: RUN | IOCE.
    bar_write(board, 0x80, AccessWidth::Byte, 0x06);
}

/// The guest: software-enable the Local APIC, route INTIN19 (IOREGSEL 0x36) to vector 0x61 as a
/// level-triggered, active-low input (`redirection_low`), `sti; hlt`. The handler at 0x100 marks
/// R8, clears SD0STS.BCIS (write 1 to clear), writes EOI and halts at IF = 0.
fn audio_wake_rom(redirection_low: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let mut rom = vec![
        0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0,       // mov rax, 0xfee00000
        0xC7, 0x80, 0xF0, 0x00, 0x00, 0x00, 0xFF, 0x01, 0, 0, // mov dword [rax+0xf0], 0x1ff
        0x48, 0xBB, 0x00, 0x00, 0xC0, 0xFE, 0, 0, 0, 0,       // mov rbx, 0xfec00000
        0xC7, 0x03, 0x36, 0, 0, 0,                            // mov dword [rbx], 0x36
        0xC7, 0x43, 0x10,                                     // mov dword [rbx+0x10], imm32
    ];
    rom.extend_from_slice(&redirection_low.to_le_bytes());
    rom.extend_from_slice(&[0xFB, 0xF4]); // sti; hlt
    rom.resize(0x100, 0x90);
    #[rustfmt::skip]
    rom.extend_from_slice(&[
        0x41, 0xB8, 0x01, 0, 0, 0,                            // mov r8d, 1
        0xB9, 0x83, 0xC0, 0x00, 0xFC,                         // mov ecx, 0xfc00c083 (SD0STS)
        0xC6, 0x01, 0x04,                                     // mov byte [rcx], 4 (BCIS)
        0xC7, 0x80, 0xB0, 0x00, 0x00, 0x00, 0, 0, 0, 0,       // mov dword [rax+0xb0], 0 (EOI)
        0xF4,                                                 // hlt (IF = 0)
    ]);
    rom
}

/// ISSUE-702, end to end on the assembled board: the Windows guest of the unified loop halts at
/// IF = 1; the IOC completion of entry 0 is its wake (`HdaIoapicIrqSource::wake_ns`), the board
/// skips the idle time, services the controller (BCIS, INTA), the line reaches INTIN19 and the
/// Local APIC, and vector 0x61 is delivered through the guest IDT at the completion time.
#[test]
fn an_ioc_completion_wakes_the_halted_cpu_through_intin19_and_the_local_apic() {
    let (mut board, run) = windows_idt_run(
        &linux_audio_config(),
        &audio_wake_rom(0xA061),
        0x100,
        0x61,
        1_000,
        start_ioc_stream,
    );
    assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
    assert_eq!(
        board.state().gpr[Register::R8 as usize],
        1,
        "the handler ran"
    );
    assert_eq!(run.interrupts.irqs_delivered, 1, "{run:?}");
    assert_eq!(run.interrupts.halt_wakes, 1, "{run:?}");
    let now = board.clock().now_ns();
    assert!(
        (IOC_NS..IOC_NS + 1_000_000).contains(&now),
        "woken at the completion of entry 0: {now} ns"
    );
    // The handler took the completion: BCIS clear, the line low, nothing left in the LAPIC.
    let sts = board
        .bus_mut()
        .read_physical(bar(0x83), AccessWidth::Byte)
        .unwrap();
    assert_eq!(sts & 0x04, 0);
    assert_eq!(board.lapic.pending(), None);
    let counters = board.audio().unwrap().counters();
    assert!(counters.blocks_without_sink >= 2, "{counters:?}");
}

/// The same run with INTIN19 masked: no route, so no wake and no vector; the CPU stays halted at
/// IF = 1 and the clock never reaches the completion.
#[test]
fn a_masked_intin19_leaves_the_cpu_halted_without_a_vector() {
    let (board, run) = windows_idt_run(
        &linux_audio_config(),
        &audio_wake_rom(0x1_A061),
        0x100,
        0x61,
        1_000,
        start_ioc_stream,
    );
    assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
    assert_eq!(board.state().gpr[Register::R8 as usize], 0);
    assert_eq!(run.interrupts.irqs_delivered, 0, "{run:?}");
    assert_eq!(run.interrupts.halt_wakes, 0, "{run:?}");
    assert!(board.clock().now_ns() < IOC_NS);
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

/// ISSUE-702: the stream event cuts the quantum of a running CPU. A 48-byte entry 0 completes
/// 250 us after RUN; the guest spins at IF = 1 in a 1 000 000-iteration loop (two instructions,
/// 2 ns per iteration) without touching a device, so only the source's deadline
/// (`next_deadline_ns`, the end of the IOC entry) can end the quantum there: the handler sees
/// RCX near 1 000 000 - 125 000, not 0.
#[test]
fn a_stream_event_cuts_the_quantum_of_a_spinning_cpu() {
    let mut rom = audio_wake_rom(0xA061);
    // Replace `sti; hlt` with `sti; mov ecx, 1000000; L: dec ecx; jnz L; hlt`.
    let at = rom.windows(2).position(|w| w == [0xFB, 0xF4]).unwrap();
    #[rustfmt::skip]
    let body = [
        0xFB,                         // sti
        0xB9, 0x40, 0x42, 0x0F, 0x00, // mov ecx, 1000000
        0xFF, 0xC9,                   // L: dec ecx
        0x75, 0xFC,                   // jnz L
        0xF4,                         // hlt
    ];
    rom[at..at + body.len()].copy_from_slice(&body);
    // The handler also copies RCX into R9 before it clobbers ECX.
    rom.splice(0x100..0x100, [0x49, 0x89, 0xC9]); // mov r9, rcx
    let (board, run) = windows_idt_run(
        &linux_audio_config(),
        &rom,
        0x100,
        0x61,
        3_000_000,
        |board| start_stream_of(board, 48),
    );
    assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
    assert_eq!(
        board.state().gpr[Register::R8 as usize],
        1,
        "the handler ran"
    );
    assert_eq!(run.interrupts.irqs_delivered, 1, "{run:?}");
    assert_eq!(run.interrupts.halt_wakes, 0, "{run:?}");
    let rcx = board.state().gpr[Register::R9 as usize];
    assert!(
        (860_000..890_000).contains(&rcx),
        "delivered at the completion, not after the loop: rcx = {rcx}"
    );
}

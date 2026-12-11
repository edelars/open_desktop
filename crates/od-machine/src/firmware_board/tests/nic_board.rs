//! The NIC on the firmware board (S11-32 wiring): configuration, memory map, handoff, PCI
//! function, registers, the run loop that services the rings, board reset.

use super::*;
use crate::bus::NicPioMappingStatus;
use crate::nic_e1000::{NIC_PCI_BAR_BASE, NIC_PCI_BAR_BYTES, NIC_PCI_IO_BAR_BASE, NIC_PCI_SLOT};
use crate::{BusAccessError, Dropped, NetBackend, NetCounters, NicConfig, PortAddress};
use std::sync::{Arc, Mutex};

const GUEST_MAC: [u8; 6] = [0x02, 0x4F, 0x44, 0x00, 0x00, 0x10];
const TX_RING: u64 = 0x0200_0000;
const TX_BUFFER: u64 = 0x0200_2000;
const RX_RING: u64 = 0x0200_4000;
const RX_BUFFER: u64 = 0x0200_6000;

fn nic_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        pci_ecam: true,
        nic: Some(NicConfig { mac: GUEST_MAC }),
        ..reference_config()
    }
}

fn board_without_nic_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        nic: None,
        ..nic_config()
    }
}

fn loaded(config: &FirmwareBoardConfig) -> LoadedFirmwareBoard {
    load_firmware_image(&test_image(&[0xf4], &[]), config).unwrap()
}

fn cfg(register: u64) -> GuestPhysicalAddress {
    GuestPhysicalAddress::new(PCI_ECAM_DESCRIPTOR.base + (u64::from(NIC_PCI_SLOT) << 15) + register)
}

fn bar(offset: u64) -> GuestPhysicalAddress {
    GuestPhysicalAddress::new(NIC_PCI_BAR_BASE + offset)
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

fn service(board: &mut LoadedFirmwareBoard) {
    let nic = board.nic().unwrap();
    nic.service(board.bus_mut(), |_| {});
}

#[derive(Default)]
struct Wire {
    sent: Vec<Vec<u8>>,
    to_guest: Vec<Vec<u8>>,
    resets: u32,
}

#[derive(Clone, Default)]
struct WireBackend(Arc<Mutex<Wire>>);

impl NetBackend for WireBackend {
    fn transmit(&mut self, frame: &[u8]) -> Result<(), Dropped> {
        self.0.lock().unwrap().sent.push(frame.to_vec());
        Ok(())
    }

    fn poll_receive(&mut self, buf: &mut [u8]) -> Option<usize> {
        let mut wire = self.0.lock().unwrap();
        if wire.to_guest.is_empty() {
            return None;
        }
        let frame = wire.to_guest.remove(0);
        buf[..frame.len()].copy_from_slice(&frame);
        Some(frame.len())
    }

    fn counters(&self) -> NetCounters {
        NetCounters::default()
    }

    fn reset(&mut self) {
        self.0.lock().unwrap().resets += 1;
    }
}

/// A frame of 60 bytes from the gateway MAC to `destination`.
fn frame_to(destination: [u8; 6]) -> Vec<u8> {
    let mut frame = vec![0xA5u8; 60];
    frame[0..6].copy_from_slice(&destination);
    frame[6..12].copy_from_slice(&crate::NIC_GATEWAY_MAC);
    frame
}

/// Memory decoding and bus mastering on, the transmit ring (8 descriptors) and the receive ring
/// (8 descriptors, 2 KiB buffers, the first at [`RX_BUFFER`]) programmed, as a driver would.
fn program_rings(board: &mut LoadedFirmwareBoard) {
    write(board, cfg(4), 0x6);
    write(board, bar(0x3800), TX_RING);
    write(board, bar(0x3804), 0);
    write(board, bar(0x3808), 8 * 16);
    write(board, bar(0x3810), 0);
    write(board, bar(0x3818), 0);
    write(board, bar(0x0400), 1 << 1);
    for index in 0..8u64 {
        let mut descriptor = [0u8; 16];
        descriptor[0..8].copy_from_slice(&(RX_BUFFER + index * 0x1000).to_le_bytes());
        put(board, RX_RING + index * 16, &descriptor);
    }
    write(board, bar(0x2800), RX_RING);
    write(board, bar(0x2804), 0);
    write(board, bar(0x2808), 8 * 16);
    write(board, bar(0x2810), 0);
    write(board, bar(0x2818), 7);
    // EN, BAM, SECRC.
    write(board, bar(0x0100), (1 << 1) | (1 << 15) | (1 << 26));
}

/// One transmit descriptor at index 0 for the frame at [`TX_BUFFER`]: EOP, RS.
fn queue_frame(board: &mut LoadedFirmwareBoard, frame: &[u8]) {
    put(board, TX_BUFFER, frame);
    let mut descriptor = [0u8; 16];
    descriptor[0..8].copy_from_slice(&TX_BUFFER.to_le_bytes());
    descriptor[8..10].copy_from_slice(&(frame.len() as u16).to_le_bytes());
    descriptor[11] = 0b1001;
    put(board, TX_RING, &descriptor);
}

// ---------------------------------------------------------------- configuration, map, handoff

#[test]
fn the_default_board_has_no_nic() {
    assert_eq!(FirmwareBoardConfig::default().nic, None);
}

#[test]
fn nic_io_bar_is_opt_in_and_relocation_collision_preserves_com1() {
    let mut board = loaded(&nic_config());
    let nic_port = PortAddress::new(NIC_PCI_IO_BAR_BASE as u16);
    assert_eq!(
        board.bus_mut().read_port(nic_port, AccessWidth::Dword),
        Err(BusAccessError::UnmappedPort(nic_port)),
        "Command.IO starts clear"
    );

    write(&mut board, cfg(4), 1);
    board.apply_pending_nic_pci_update();
    assert_eq!(
        board.bus_mut().read_port(nic_port, AccessWidth::Dword),
        Ok(0)
    );
    assert_eq!(
        board.bus_mut().nic_pio_mapping_status(),
        NicPioMappingStatus::Enabled
    );

    write(
        &mut board,
        cfg(0x18),
        u64::from(UartPortSpec::COM1.base_port),
    );
    board.apply_pending_nic_pci_update();
    assert_eq!(
        board.bus_mut().nic_pio_mapping_status(),
        NicPioMappingStatus::Conflict
    );
    assert_eq!(
        board.bus_mut().read_port(
            PortAddress::new(UartPortSpec::COM1.base_port),
            AccessWidth::Byte
        ),
        Ok(0),
        "the existing COM1 device continues to own its ports"
    );
    assert_eq!(
        board.bus_mut().read_port(nic_port, AccessWidth::Dword),
        Err(BusAccessError::UnmappedPort(nic_port)),
        "the old NIC alias is removed after BAR relocation"
    );

    let mut no_nic = loaded(&board_without_nic_config());
    assert_eq!(
        no_nic.bus_mut().read_port(nic_port, AccessWidth::Dword),
        Err(BusAccessError::UnmappedPort(nic_port)),
        "the default board has no NIC PIO binding"
    );
}

#[test]
fn nic_needs_the_pci_configuration_device() {
    let config = FirmwareBoardConfig {
        pci_ecam: false,
        ..nic_config()
    };
    assert_eq!(
        firmware_handoff_block(&config).unwrap_err(),
        FirmwareBoardError::Config("nic needs pci_ecam")
    );
}

fn linux_nic_config() -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        nic: Some(NicConfig { mac: GUEST_MAC }),
        ..linux_config()
    }
}

/// ISSUE-702: the OS profile of a ROM board (`linux_profile`, the unified loop) takes the NIC.
#[test]
fn nic_is_accepted_with_the_linux_profile_on_a_rom_board() {
    let board = load_firmware_image(&minor2_image(&[0xf4]), &linux_nic_config()).unwrap();
    assert!(board.nic().is_some());
}

/// ISSUE-702, end to end on the assembled board: the Windows guest of the unified loop routes
/// INTIN18 (IOREGSEL 0x34) to vector 0x62 (level, active low), unmasks TXDW in IMS and sets it
/// through ICS; the register write ends the quantum, the NIC source samples INTA at the next
/// boundary, the line reaches INTIN18 and the Local APIC, and the vector is delivered through the
/// guest IDT right after `sti` (the handler sees RCX near the start of the spin loop). The
/// handler reads ICR (read to clear: the line drops), writes EOI and halts at IF = 0.
#[test]
fn an_ics_cause_reaches_the_guest_through_intin18_and_the_local_apic() {
    #[rustfmt::skip]
    let mut rom = vec![
        0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0,       // mov rax, 0xfee00000
        0xC7, 0x80, 0xF0, 0x00, 0x00, 0x00, 0xFF, 0x01, 0, 0, // mov dword [rax+0xf0], 0x1ff
        0x48, 0xBB, 0x00, 0x00, 0xC0, 0xFE, 0, 0, 0, 0,       // mov rbx, 0xfec00000
        0xC7, 0x03, 0x34, 0, 0, 0,                            // mov dword [rbx], 0x34
        0xC7, 0x43, 0x10, 0x62, 0xA0, 0, 0,                   // mov dword [rbx+0x10], 0xa062
        0xB9, 0xD0, 0x00, 0x02, 0xFC,                         // mov ecx, 0xfc0200d0 (IMS)
        0xC7, 0x01, 0x01, 0, 0, 0,                            // mov dword [rcx], 1 (TXDW)
        0xC7, 0x41, 0xF8, 0x01, 0, 0, 0,                      // mov dword [rcx-8], 1 (ICS)
        0xFB,                                                 // sti
        0xB9, 0xE8, 0x03, 0, 0,                               // mov ecx, 1000
        0xFF, 0xC9,                                           // L: dec ecx
        0x75, 0xFC,                                           // jnz L
        0xF4,                                                 // hlt
    ];
    rom.resize(0x100, 0x90);
    #[rustfmt::skip]
    rom.extend_from_slice(&[
        0x49, 0x89, 0xC9,                                     // mov r9, rcx
        0x41, 0xB8, 0x01, 0, 0, 0,                            // mov r8d, 1
        0xBA, 0xC0, 0x00, 0x02, 0xFC,                         // mov edx, 0xfc0200c0 (ICR)
        0x8B, 0x12,                                           // mov edx, [rdx]
        0xC7, 0x80, 0xB0, 0x00, 0x00, 0x00, 0, 0, 0, 0,       // mov dword [rax+0xb0], 0 (EOI)
        0xF4,                                                 // hlt (IF = 0)
    ]);
    let (board, run) = windows_idt_run(&linux_nic_config(), &rom, 0x100, 0x62, 10_000, |board| {
        board
            .bus_mut()
            .write_physical(cfg(4), AccessWidth::Dword, 0x6, |_| {})
            .unwrap();
    });
    assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
    assert_eq!(
        board.state().gpr[Register::R8 as usize],
        1,
        "the handler ran"
    );
    assert_eq!(run.interrupts.irqs_delivered, 1, "{run:?}");
    let rcx = board.state().gpr[Register::R9 as usize];
    assert!(
        rcx >= 995,
        "delivered right after sti, not after the loop: rcx = {rcx}"
    );
    // The handler read the cause: the line is low, nothing waits in the LAPIC.
    assert_eq!(board.state().gpr[Register::Rdx as usize], 1, "ICR = TXDW");
    assert!(!board.nic().unwrap().sample_pci_interrupts());
    assert_eq!(board.lapic.pending(), None);
}

#[test]
fn a_gateway_group_or_zero_mac_refuses_the_board() {
    for mac in [crate::NIC_GATEWAY_MAC, [0x01, 0, 0x5E, 0, 0, 1], [0; 6]] {
        let config = FirmwareBoardConfig {
            nic: Some(NicConfig { mac }),
            ..nic_config()
        };
        assert!(
            matches!(
                firmware_handoff_block(&config),
                Err(FirmwareBoardError::Config(_))
            ),
            "{mac:02x?}"
        );
    }
}

#[test]
fn without_nic_the_board_has_no_window_function_or_handle() {
    let config = board_without_nic_config();
    let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
    assert!(
        layout
            .map
            .regions()
            .iter()
            .all(|region| region.range.start().get() != NIC_PCI_BAR_BASE)
    );
    let mut board = loaded(&config);
    assert!(board.nic().is_none());
    assert_eq!(read(&mut board, cfg(0)), 0xFFFF_FFFF);
    assert!(matches!(
        board.bus_mut().read_physical(bar(0), AccessWidth::Dword),
        Err(BusAccessError::UnmappedPhysical(_))
    ));
}

#[test]
fn the_nic_changes_only_the_region_table_of_the_handoff_and_not_the_acpi_manifest() {
    let without = board_without_nic_config();
    let with = nic_config();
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
    assert_eq!(
        le_u16(&block_with, 0x0a),
        le_u16(&block_without, 0x0a),
        "version_minor"
    );
    let (regions_without, regions_with) = (regions_of(&block_without), regions_of(&block_with));
    assert_eq!(regions_with.len(), regions_without.len() + 1);
    let window: Vec<_> = regions_with
        .iter()
        .filter(|region| le_u64(region, 8).unwrap() == NIC_PCI_BAR_BASE)
        .collect();
    assert_eq!(window.len(), 1);
    assert_eq!(le_u32(window[0], 0).unwrap(), REGION_MMIO);
    assert_eq!(le_u64(window[0], 16).unwrap(), NIC_PCI_BAR_BYTES);
    assert_eq!(le_u32(window[0], 24).unwrap(), NO_OWNER);
}

#[test]
fn the_nic_and_the_xhci_can_share_a_board_with_disjoint_windows() {
    let config = FirmwareBoardConfig {
        xhci: Some(crate::XhciConfig::default()),
        ..nic_config()
    };
    let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
    let without =
        FirmwareLayout::for_config(&board_without_nic_config(), HANDOFF_MINOR_SECURE_BOOT).unwrap();
    let window = layout
        .map
        .regions()
        .iter()
        .find(|region| region.range.start().get() == NIC_PCI_BAR_BASE)
        .expect("the BAR window is in the map");
    assert_eq!(window.kind, MemoryRegionKind::Mmio);
    assert_eq!(window.range.len(), NIC_PCI_BAR_BYTES);
    let end = NIC_PCI_BAR_BASE + NIC_PCI_BAR_BYTES;
    for region in layout.map.regions() {
        if region.range.start().get() == NIC_PCI_BAR_BASE {
            continue;
        }
        let (start, len) = (region.range.start().get(), region.range.len());
        assert!(
            start + len <= NIC_PCI_BAR_BASE || start >= end,
            "{start:#x}+{len:#x} overlaps the NIC window"
        );
    }
    // The window lies in the 2 MiB block of the display registers and ECAM: no new page table.
    assert_eq!(layout.table_pages, without.table_pages);
    let mut board = loaded(&config);
    assert!(board.nic().is_some() && board.xhci().is_some());
    assert_eq!(read(&mut board, cfg(0)), 0x100E_8086);
}

// ---------------------------------------------------------------- PCI function and registers

#[test]
fn the_function_is_read_through_ecam_with_the_contract_identity_class_and_bar() {
    let mut board = loaded(&nic_config());
    assert_eq!(read(&mut board, cfg(0)), 0x100E_8086, "8086:100E");
    assert_eq!(read(&mut board, cfg(8)) >> 8, 0x02_00_00, "class: Ethernet");
    assert_eq!(
        read(&mut board, cfg(0x10)),
        NIC_PCI_BAR_BASE,
        "32-bit memory BAR0"
    );
    assert_eq!(read(&mut board, cfg(0x3C)) & 0xFF00, 0x0100, "INTA");
    // The slots around it stay empty.
    for slot in [3u64, 7] {
        assert_eq!(
            read(
                &mut board,
                GuestPhysicalAddress::new(PCI_ECAM_DESCRIPTOR.base + (slot << 15))
            ),
            0xFFFF_FFFF
        );
    }
}

#[test]
fn the_registers_decode_after_the_driver_sets_mse() {
    let mut board = loaded(&nic_config());
    assert_eq!(read(&mut board, bar(0x8)), 0xFFFF_FFFF, "decode is off");
    write(&mut board, cfg(4), 0x6);
    let status = read(&mut board, bar(0x8));
    assert_eq!(status & 3, 3, "full duplex, link up");
    // The first receive address pair holds the MAC from the configuration.
    assert_eq!(read(&mut board, bar(0x5400)), 0x0044_4F02);
    assert_eq!(read(&mut board, bar(0x5404)), 0x8000_1000);
}

#[test]
fn a_guest_register_write_wakes_the_loop_until_the_next_service() {
    let mut board = loaded(&nic_config());
    let nic = board.nic().unwrap();
    assert!(!nic.wakeup_pending());
    write(&mut board, cfg(4), 0x6);
    write(&mut board, bar(0x3818), 0);
    assert!(nic.wakeup_pending(), "a tail write ends the quantum");
    service(&mut board);
    assert!(!nic.wakeup_pending());
}

// ---------------------------------------------------------------- run loop and reset

#[test]
fn service_moves_frames_both_ways_between_the_rings_and_the_backend() {
    let mut board = loaded(&nic_config());
    let wire = WireBackend::default();
    board
        .nic()
        .unwrap()
        .attach_backend(Box::new(wire.clone()))
        .unwrap();
    program_rings(&mut board);
    let outbound = frame_to(crate::NIC_GATEWAY_MAC);
    queue_frame(&mut board, &outbound);
    write(&mut board, bar(0x3818), 1);
    let inbound = frame_to(GUEST_MAC);
    wire.0.lock().unwrap().to_guest.push(inbound.clone());
    service(&mut board);
    assert_eq!(wire.0.lock().unwrap().sent, vec![outbound]);
    assert_eq!(get(&mut board, TX_RING + 12, 1), [1], "TX descriptor done");
    assert_eq!(get(&mut board, RX_BUFFER, 60), inbound);
    assert_eq!(get(&mut board, RX_RING + 12, 1), [0b111], "DD, EOP, IXSM");
    assert_eq!(read(&mut board, bar(0x2810)), 1, "RDH");
    // ICR: TXDW, TXQE and RXT0 are pending; the line is up only once unmasked.
    let nic = board.nic().unwrap();
    assert!(!nic.sample_pci_interrupts());
    write(&mut board, bar(0xD0), 1 << 7);
    assert!(nic.sample_pci_interrupts());
}

#[test]
fn the_firmware_run_loop_transmits_what_the_guest_rings_with_its_tail_write() {
    // The guest only advances TDT (mov edi, BAR+0x3818; mov dword [rdi], 1; hlt): the rings are
    // programmed by the host, as a firmware driver would do before.
    let tail = (NIC_PCI_BAR_BASE + 0x3818) as u32;
    let mut code = vec![0xBF];
    code.extend(tail.to_le_bytes());
    code.extend([0xC7, 0x07, 1, 0, 0, 0, 0xF4]);
    let mut board = load_firmware_image(&test_image(&code, &[]), &nic_config()).unwrap();
    let wire = WireBackend::default();
    board
        .nic()
        .unwrap()
        .attach_backend(Box::new(wire.clone()))
        .unwrap();
    program_rings(&mut board);
    let outbound = frame_to(crate::NIC_GATEWAY_MAC);
    queue_frame(&mut board, &outbound);
    let report = board.run_boot(1000).unwrap();
    assert!(
        matches!(report.exit, PagedProbeExit::Halted),
        "{:?}",
        report.exit
    );
    assert_eq!(wire.0.lock().unwrap().sent, vec![outbound]);
    assert_eq!(get(&mut board, TX_RING + 12, 1), [1]);
}

#[test]
fn board_reset_returns_the_nic_and_its_pci_function_to_the_power_on_state() {
    let mut board = loaded(&nic_config());
    let wire = WireBackend::default();
    board
        .nic()
        .unwrap()
        .attach_backend(Box::new(wire.clone()))
        .unwrap();
    program_rings(&mut board);
    write(&mut board, cfg(4), 0x7);
    board.apply_pending_nic_pci_update();
    let nic_port = PortAddress::new(NIC_PCI_IO_BAR_BASE as u16);
    assert_eq!(
        board.bus_mut().read_port(nic_port, AccessWidth::Dword),
        Ok(0)
    );
    write(&mut board, bar(0xD0), 1);
    board.platform_reset(PlatformResetKind::Warm).unwrap();
    assert_eq!(read(&mut board, cfg(4)) & 0xFFFF, 0);
    assert_eq!(read(&mut board, cfg(0x10)), NIC_PCI_BAR_BASE);
    assert_eq!(
        read(&mut board, cfg(0x18)),
        u64::from(NIC_PCI_IO_BAR_BASE | 1)
    );
    assert_eq!(
        board.bus_mut().read_port(nic_port, AccessWidth::Dword),
        Err(BusAccessError::UnmappedPort(nic_port)),
        "platform reset removes the active I/O decode"
    );
    assert_eq!(read(&mut board, bar(0)), 0xFFFF_FFFF);
    write(&mut board, cfg(4), 0x6);
    for (register, name) in [
        (0xD0, "IMS"),
        (0x100, "RCTL"),
        (0x400, "TCTL"),
        (0x3808, "TDLEN"),
    ] {
        assert_eq!(read(&mut board, bar(register)), 0, "{name}");
    }
    assert_eq!(
        wire.0.lock().unwrap().resets,
        1,
        "the backend forgets its flows"
    );
    assert!(!board.nic().unwrap().wakeup_pending());
}

#[test]
fn firmware_code_enumerates_the_function_through_the_ecam_window() {
    // mov edi, ECAM + (6 << 15); mov eax, [rdi] (vendor and device); mov [0x0300_0000], eax;
    // mov eax, [rdi + 8] (revision and class); mov [0x0300_0004], eax; hlt.
    let function = (PCI_ECAM_DESCRIPTOR.base + (u64::from(NIC_PCI_SLOT) << 15)) as u32;
    let mut code = vec![0xBF];
    code.extend(function.to_le_bytes());
    code.extend([0x8B, 0x07, 0x89, 0x04, 0x25, 0, 0, 0, 0x03]);
    code.extend([0x8B, 0x47, 0x08, 0x89, 0x04, 0x25, 4, 0, 0, 0x03, 0xF4]);
    let mut board = load_firmware_image(&test_image(&code, &[]), &nic_config()).unwrap();
    let report = board.run_boot(1000).unwrap();
    assert!(
        matches!(report.exit, PagedProbeExit::Halted),
        "{:?}",
        report.exit
    );
    assert_eq!(
        get(&mut board, 0x0300_0000, 4),
        0x100E_8086u32.to_le_bytes()
    );
    assert_eq!(
        get(&mut board, 0x0300_0004, 4),
        0x0200_0002u32.to_le_bytes(),
        "class 020000, revision 2"
    );
}

#[test]
fn guest_io_enable_is_applied_before_the_next_pio_instruction() {
    // The guest enables Command.IO through ECAM and reads IOADDR in the next instruction. The
    // config write ends the quantum so the board can publish BAR2 before the guest's IN instruction.
    let function = (PCI_ECAM_DESCRIPTOR.base + (u64::from(NIC_PCI_SLOT) << 15)) as u32;
    let mut code = vec![0xBF];
    code.extend(function.to_le_bytes());
    code.extend([0x66, 0xC7, 0x47, 0x04, 0x01, 0x00]); // mov word [rdi + 4], Command.IO
    code.push(0xBA); // mov edx, BAR2 base
    code.extend(NIC_PCI_IO_BAR_BASE.to_le_bytes());
    code.extend([0xEC, 0x88, 0x04, 0x25, 0, 0, 0, 0x03, 0xF4]); // in al,dx; store; hlt
    let mut board = load_firmware_image(&test_image(&code, &[]), &nic_config()).unwrap();
    let report = board.run_boot(1000).unwrap();
    assert!(matches!(report.exit, PagedProbeExit::Halted), "{report:?}");
    assert_eq!(read(&mut board, cfg(4)) & 1, 1);
    assert_eq!(
        get(&mut board, 0x0300_0000, 1),
        [0],
        "the guest's immediate PIO read reached BAR2 after Command.IO changed"
    );
    assert_eq!(
        board.bus_mut().nic_pio_mapping_status(),
        NicPioMappingStatus::Enabled
    );
}

#[test]
fn firmware_code_reaches_the_bar_registers_through_the_exact_window() {
    // mov edi, BAR; mov eax, [rdi + 8] (STATUS); mov [0x0300_0000], eax; hlt. Command.MSE is set
    // by the host, as the firmware driver would do through PCI first.
    let mut code = vec![0xBF];
    code.extend((NIC_PCI_BAR_BASE as u32).to_le_bytes());
    code.extend([0x8B, 0x47, 0x08, 0x89, 0x04, 0x25, 0, 0, 0, 0x03, 0xF4]);
    let mut board = load_firmware_image(&test_image(&code, &[]), &nic_config()).unwrap();
    write(&mut board, cfg(4), 0x6);
    let report = board.run_boot(1000).unwrap();
    assert!(
        matches!(report.exit, PagedProbeExit::Halted),
        "{:?}",
        report.exit
    );
    let status = u32::from_le_bytes(get(&mut board, 0x0300_0000, 4).try_into().unwrap());
    assert_eq!(status & 3, 3);
}

#[test]
fn shared_windows_quantum_services_nic_with_xhci_for_two_and_four_vcpus() {
    for count in [2, 4] {
        for parallel in [false, true] {
            let config = FirmwareBoardConfig {
                vcpu_count: count,
                xhci: Some(crate::xhci::XhciConfig::default()),
                ..linux_nic_config()
            };
            let mut board = load_firmware_image(&minor19_image(&[0xf4]), &config).unwrap();
            let wire = WireBackend::default();
            board
                .nic()
                .unwrap()
                .attach_backend(Box::new(wire.clone()))
                .unwrap();
            program_rings(&mut board);
            let outbound = frame_to(crate::NIC_GATEWAY_MAC);
            let inbound = frame_to(GUEST_MAC);
            queue_frame(&mut board, &outbound);
            write(&mut board, bar(0x3818), 1);
            wire.0.lock().unwrap().to_guest.push(inbound.clone());
            if parallel {
                board.set_execution_mode(crate::ExecutionMode::Parallel);
            }
            // The product entry point initializes the BSP CR3, entry descriptors, Windows
            // CPUID profile and interrupt platform before selecting the requested SMP runner.
            let run = crate::run_firmware_unified_guest(
                &mut board,
                1000,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap();
            assert_eq!(
                run.run.exit,
                PagedProbeExit::Halted,
                "count={count} parallel={parallel}"
            );
            assert_eq!(
                wire.0.lock().unwrap().sent,
                vec![outbound],
                "count={count} parallel={parallel}"
            );
            assert_eq!(get(&mut board, RX_BUFFER, 60), inbound);
        }
    }
}

#[test]
fn shared_port_decode_tracks_bar2_and_rejects_collisions() {
    use od_isa::PortIo;
    let mut board = loaded(&nic_config());
    board.set_execution_mode(crate::ExecutionMode::Parallel);
    write(&mut board, cfg(4), 1);
    {
        let (_, io) = board.bus.split_for_set_step_shared(0);
        assert_eq!(
            io.port_io().read_u32(NIC_PCI_IO_BAR_BASE as u16).unwrap(),
            0
        );
    }
    write(&mut board, cfg(0x18), 0x3001);
    {
        let (_, io) = board.bus.split_for_set_step_shared(0);
        assert!(io.port_io().read_u32(NIC_PCI_IO_BAR_BASE as u16).is_err());
        assert_eq!(io.port_io().read_u32(0x3000).unwrap(), 0);
    }
    write(&mut board, cfg(0x18), 0x3f9);
    {
        let (_, io) = board.bus.split_for_set_step_shared(0);
        assert!(io.port_io().read_u32(0x3000).is_err());
        // COM1 retains the conflicting port range.
        assert!(io.port_io().read_u8(0x3f8).is_ok());
    }
}

#[test]
fn nic_intx_line_tracks_cause_clear_and_platform_reset() {
    let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_nic_config()).unwrap();
    assert!(board.enable_pit_ioapic_irq() && board.enable_uart_ioapic_irq4());
    let line = board.nic_intx.clone().unwrap();
    write(&mut board, cfg(4), 0x6);
    write(&mut board, bar(0xd0), 1);
    write(&mut board, bar(0xc8), 1);
    line.publish_waiting();
    assert!(line.accepted());
    assert_eq!(read(&mut board, bar(0xc0)) & 1, 1);
    line.publish_waiting();
    assert!(!line.accepted());
    write(&mut board, bar(0xc8), 1);
    line.publish_waiting();
    assert!(line.accepted());
    board.nic().unwrap().platform_reset();
    line.publish_waiting();
    assert!(!line.accepted());
}

#[test]
fn parallel_idle_rechecks_rx_irq_after_zero_time_all_idle_decision() {
    use crate::parallel_run::{
        NmiPaging, ParallelConfig, ParallelFinish, ThreadRunOptions, run_threads_rooted,
    };
    use crate::smp_scheduler::Executed;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct SecondPoll {
        polls: Arc<AtomicUsize>,
        frame: Option<Vec<u8>>,
    }
    impl NetBackend for SecondPoll {
        fn transmit(&mut self, _: &[u8]) -> Result<(), Dropped> {
            Ok(())
        }
        fn poll_receive(&mut self, buf: &mut [u8]) -> Option<usize> {
            let poll = self.polls.fetch_add(1, Ordering::SeqCst);
            if poll != 1 {
                return None;
            }
            let frame = self.frame.take()?;
            buf[..frame.len()].copy_from_slice(&frame);
            Some(frame.len())
        }
        fn counters(&self) -> NetCounters {
            NetCounters::default()
        }
        fn reset(&mut self) {}
    }
    let config = FirmwareBoardConfig {
        vcpu_count: 2,
        ..linux_nic_config()
    };
    let mut board = load_firmware_image(&minor19_image(&[0xf4]), &config).unwrap();
    board.bus_mut().enable_apic_mmio_windows();
    assert!(board.enable_pit_ioapic_irq() && board.enable_uart_ioapic_irq4());
    board.serve_firmware_set_windows();
    board.enable_clock_owner().unwrap();
    let polls = Arc::new(AtomicUsize::new(0));
    board
        .nic()
        .unwrap()
        .attach_backend(Box::new(SecondPoll {
            polls: polls.clone(),
            frame: Some(frame_to(GUEST_MAC)),
        }))
        .unwrap();
    program_rings(&mut board);
    write(&mut board, bar(0xd0), 1 << 7);
    write(
        &mut board,
        GuestPhysicalAddress::new(crate::LOCAL_APIC_MMIO_BASE + 0xf0),
        0x1ff,
    );
    write(
        &mut board,
        GuestPhysicalAddress::new(crate::IO_APIC_MMIO_BASE),
        0x34,
    );
    write(
        &mut board,
        GuestPhysicalAddress::new(crate::IO_APIC_MMIO_BASE + 0x10),
        0xa062,
    );
    board.state_mut().rflags |= 1 << 9;
    board.state_mut().activity = Some(od_isa::CpuActivity::Halted);
    let (report, finished) = run_threads_rooted(
        &mut board,
        ParallelConfig {
            budget: 1,
            ..ParallelConfig::default()
        },
        &|_| {
            Ok(Executed {
                retired: 1,
                ..Executed::default()
            })
        },
        None,
        ThreadRunOptions {
            source_free: true,
            windows: true,
            nmi_paging: NmiPaging::Board,
            discard_startup_port_ticks: true,
            fetch_cache: false,
            frame_observer: None,
            nvme_scalar: false,
        },
        |control| control.wait_finished(Duration::from_secs(2)),
    )
    .unwrap();
    assert!(finished);
    assert_ne!(report.finished, ParallelFinish::AllIdle);
    assert!(polls.load(Ordering::SeqCst) >= 2);
    assert_eq!(get(&mut board, RX_BUFFER, 60), frame_to(GUEST_MAC));
}

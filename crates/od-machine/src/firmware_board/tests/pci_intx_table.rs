//! ISSUE-702: the slot, class, BAR0 size and GSI of the opt-in PCI functions are board facts that
//! the firmware repeats (`firmware/uefi/src/pci.rs`, `INTX_FUNCTIONS`, checked there by
//! `the_intx_table_is_the_board_contract`), because the handoff carries no entry for them. This
//! module holds the same table as literals and checks it against the constants of the models and
//! against what the guest reads through the ECAM of an assembled board. The ignored test at the
//! end checks the DSDT the real ROM builds from its scan. Change all of them together.

use super::*;
use crate::audio_hda::{HDA_INTX_GSI, HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES, HDA_PCI_SLOT};
use crate::nvme::InMemoryBackend;
use crate::{
    NIC_INTX_GSI, NIC_PCI_BAR_BASE, NIC_PCI_BAR_BYTES, NIC_PCI_SLOT, NicConfig, XHCI_INTX_GSI,
    XHCI_PCI_BAR_BASE, XHCI_PCI_BAR_BYTES, XHCI_PCI_SLOT,
};

/// (device on bus 0, class code, BAR0 bytes, GSI) — the rows of the firmware's `INTX_FUNCTIONS`.
const INTX_FUNCTIONS: [(u8, u32, u64, u32); 3] = [
    (5, 0x0C_0330, 0x4000, 17),
    (6, 0x02_0000, 0x2_0000, 18),
    (7, 0x04_0300, 0x4000, 19),
];

const GUEST_MAC: [u8; 6] = [0x02, 0x4F, 0x44, 0x00, 0x00, 0x10];

fn all_functions(config: FirmwareBoardConfig) -> FirmwareBoardConfig {
    FirmwareBoardConfig {
        pci_ecam: true,
        xhci: Some(Default::default()),
        nic: Some(NicConfig { mac: GUEST_MAC }),
        audio: true,
        ..config
    }
}

fn config_dword(board: &mut LoadedFirmwareBoard, slot: u8, register: u64) -> u32 {
    board
        .bus_mut()
        .read_physical(
            GuestPhysicalAddress::new(
                PCI_ECAM_DESCRIPTOR.base + (u64::from(slot) << 15) + register,
            ),
            AccessWidth::Dword,
        )
        .unwrap() as u32
}

fn set_config_dword(board: &mut LoadedFirmwareBoard, slot: u8, register: u64, value: u32) {
    board
        .bus_mut()
        .write_physical(
            GuestPhysicalAddress::new(
                PCI_ECAM_DESCRIPTOR.base + (u64::from(slot) << 15) + register,
            ),
            AccessWidth::Dword,
            u64::from(value),
            |_| {},
        )
        .unwrap();
}

#[test]
fn the_literal_table_is_the_one_of_the_models() {
    assert_eq!(
        INTX_FUNCTIONS,
        [
            (XHCI_PCI_SLOT, 0x0C_0330, XHCI_PCI_BAR_BYTES, XHCI_INTX_GSI),
            (NIC_PCI_SLOT, 0x02_0000, NIC_PCI_BAR_BYTES, NIC_INTX_GSI),
            (HDA_PCI_SLOT, 0x04_0300, HDA_PCI_BAR_BYTES, HDA_INTX_GSI),
        ]
    );
}

/// What the firmware's scan reads: the class at the slot, a memory BAR0 (32- or 64-bit) at the
/// board's address, and (by the sizing probe the scan does not do) the table's window size.
#[test]
fn the_ecam_of_the_board_shows_the_table() {
    let mut board = load_firmware_image(
        &test_image(&[0xf4], &[]),
        &all_functions(reference_config()),
    )
    .unwrap();
    for ((slot, class, bytes, _), base) in
        INTX_FUNCTIONS
            .into_iter()
            .zip([XHCI_PCI_BAR_BASE, NIC_PCI_BAR_BASE, HDA_PCI_BAR_BASE])
    {
        assert_ne!(config_dword(&mut board, slot, 0) & 0xFFFF, 0xFFFF, "{slot}");
        assert_eq!(config_dword(&mut board, slot, 0x08) >> 8, class, "{slot}");
        let low = config_dword(&mut board, slot, 0x10);
        assert_eq!(low & 1, 0, "memory BAR at {slot}");
        let wide = (low >> 1) & 3 == 2;
        let high = if wide {
            config_dword(&mut board, slot, 0x14)
        } else {
            assert_eq!((low >> 1) & 3, 0, "32-bit BAR at {slot}");
            0
        };
        assert_eq!(
            (u64::from(high) << 32) | u64::from(low & !0xF),
            base,
            "{slot}"
        );
        set_config_dword(&mut board, slot, 0x10, u32::MAX);
        if wide {
            set_config_dword(&mut board, slot, 0x14, u32::MAX);
        }
        let mask_low = config_dword(&mut board, slot, 0x10) & !0xF;
        let mask_high = if wide {
            config_dword(&mut board, slot, 0x14)
        } else {
            u32::MAX
        };
        let size = (!((u64::from(mask_high) << 32) | u64::from(mask_low))).wrapping_add(1);
        assert_eq!(size, bytes, "{slot}");
        set_config_dword(&mut board, slot, 0x10, low);
        if wide {
            set_config_dword(&mut board, slot, 0x14, high);
        }
    }
}

/// The ACPI tables the ROM installed, from the RSDP at `0xE_0000`: the DSDT through XSDT and
/// FADT (`X_DSDT`).
fn installed_dsdt(board: &mut LoadedFirmwareBoard) -> Vec<u8> {
    let acpi = board.read_acpi_reservations().unwrap();
    assert_eq!(&acpi[..8], b"RSD PTR ", "the ROM installed the ACPI tables");
    let at = |address: u64| (address - FIRMWARE_ACPI_TABLES_BASE) as usize;
    let xsdt = at(le_u64(&acpi, 24).unwrap());
    assert_eq!(&acpi[xsdt..xsdt + 4], b"XSDT");
    let xsdt_len = le_u32(&acpi, xsdt + 4).unwrap() as usize;
    let fadt = (xsdt + 36..xsdt + xsdt_len)
        .step_by(8)
        .map(|entry| at(le_u64(&acpi, entry).unwrap()))
        .find(|&table| &acpi[table..table + 4] == b"FACP")
        .expect("FADT in the XSDT");
    let dsdt = at(le_u64(&acpi, fadt + 140).unwrap());
    assert_eq!(&acpi[dsdt..dsdt + 4], b"DSDT");
    let len = le_u32(&acpi, dsdt + 4).unwrap() as usize;
    let table = acpi[dsdt..dsdt + len].to_vec();
    assert_eq!(table.iter().copied().fold(0u8, u8::wrapping_add), 0);
    table
}

/// `PCI0._PRT` with an INTA entry per (slot, GSI) and one `DWordMemory` per window, from the
/// constants of the models.
fn assert_routes(dsdt: &[u8], routes: &[(u8, u32)], windows: &[(u64, u64)]) {
    let count = routes.len() as u8;
    let mut prt = vec![0x08, b'_', b'P', b'R', b'T', 0x12, 2 + 12 * count, count];
    for &(slot, gsi) in routes {
        prt.extend([
            0x12, 0x0b, 4, 0x0c, 0xff, 0xff, slot, 0, 0, 0, 0x0a, gsi as u8,
        ]);
    }
    assert!(dsdt.windows(prt.len()).any(|w| w == prt), "{dsdt:02X?}");
    for &(base, bytes) in windows {
        let mut window = vec![0x87, 0x17, 0, 0, 0x0c, 1, 0, 0, 0, 0];
        window.extend((base as u32).to_le_bytes());
        window.extend(((base + bytes - 1) as u32).to_le_bytes());
        window.extend([0, 0, 0, 0]);
        window.extend((bytes as u32).to_le_bytes());
        assert!(
            dsdt.windows(window.len()).any(|w| w == window),
            "window {base:#x}"
        );
    }
}

fn opt_in_routes() -> Vec<(u8, u32)> {
    vec![
        (XHCI_PCI_SLOT, XHCI_INTX_GSI),
        (NIC_PCI_SLOT, NIC_INTX_GSI),
        (HDA_PCI_SLOT, HDA_INTX_GSI),
    ]
}

fn opt_in_windows() -> Vec<(u64, u64)> {
    vec![
        (XHCI_PCI_BAR_BASE, XHCI_PCI_BAR_BYTES),
        (NIC_PCI_BAR_BASE, NIC_PCI_BAR_BYTES),
        (HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES),
    ]
}

/// The real ROM (`OD_FW_ROM`, built by `tools/build/build_firmware.py`) on two boards with the
/// three opt-in functions: the firmware profile loop (`run_boot`), and the Windows guest of the
/// unified loop with `linux_profile` and the PCI NVMe endpoint. Each run ends after the ACPI
/// installation (a budget, not a boot); the DSDT read back from `0xE_0000` routes every function
/// to the GSI of its model and carries its BAR window (`acpi::install` → `ecam_window` →
/// `intx_routes` → `build_segments`), NVMe first on the unified board.
///
/// `OD_FW_ROM=work/stage7/firmware.bin cargo test --release --offline -p od-machine --lib
/// the_rom_routes_the_opt_in_functions_in_its_dsdt -- --ignored`
#[test]
#[ignore = "requires the native UEFI ROM in OD_FW_ROM"]
fn the_rom_routes_the_opt_in_functions_in_its_dsdt() {
    let rom = std::fs::read(std::env::var_os("OD_FW_ROM").expect("OD_FW_ROM")).unwrap();

    let firmware = all_functions(FirmwareBoardConfig {
        acpi_pm: true,
        acpi_tables: true,
        ..FirmwareBoardConfig::default()
    });
    let mut board = load_firmware_image(&rom, &firmware).unwrap();
    let report = board.run_boot(8_000_000).unwrap();
    println!(
        "firmware loop: {:?}, {} retired\n{}",
        report.exit,
        report.retired,
        String::from_utf8_lossy(&report.com1)
    );
    assert!(
        report.page_fault.is_none() && report.memory_error.is_none(),
        "{report:?}"
    );
    assert!(
        !report.com1.windows(10).any(|w| w == b"OD-FW STOP"),
        "{}",
        String::from_utf8_lossy(&report.com1)
    );
    assert_routes(
        &installed_dsdt(&mut board),
        &opt_in_routes(),
        &opt_in_windows(),
    );

    let unified = all_functions(FirmwareBoardConfig {
        acpi_pm: true,
        acpi_tables: true,
        linux_profile: true,
        nvme: vec![NvmeConfig::default()],
        nvme_pci: true,
        ..FirmwareBoardConfig::default()
    });
    let mut board = load_firmware_image(&rom, &unified).unwrap();
    board
        .nvme()
        .unwrap()
        .attach_backend(Box::new(
            InMemoryBackend::from_bytes(vec![0; 1 << 20]).unwrap(),
        ))
        .unwrap();
    let run = crate::run_firmware_unified_guest(
        &mut board,
        8_000_000,
        None,
        Vec::new(),
        None,
        false,
        crate::UnifiedGuest::Windows,
    )
    .unwrap();
    assert!(
        !board
            .com1_transcript()
            .windows(10)
            .any(|w| w == b"OD-FW STOP"),
        "{run:?}\n{}",
        String::from_utf8_lossy(board.com1_transcript())
    );
    let mut routes = vec![(NVME_PCI_SLOT, crate::apic_pair::NVME_PIN as u32)];
    routes.extend(opt_in_routes());
    let mut windows = vec![(NVME_PCI_BAR_BASE, NVME_PCI_BAR_BYTES)];
    windows.extend(opt_in_windows());
    assert_routes(&installed_dsdt(&mut board), &routes, &windows);
}

/// ISSUE-702: each opt-in function, alone, makes the loops that do not deliver its INTx line
/// refuse the board: the parallel loops (`thread_parts`, they do not service it) and the Linux
/// guest of the unified loop (8259 model). The Windows guest takes it (the tests of the devices).
#[test]
fn each_opt_in_function_is_refused_by_the_loops_that_do_not_serve_it() {
    let linux = || FirmwareBoardConfig {
        pci_ecam: true,
        acpi_pm: true,
        acpi_tables: true,
        linux_profile: true,
        ..reference_config()
    };
    for (config, expected_thread_error) in [
        (
            FirmwareBoardConfig {
                xhci: Some(Default::default()),
                ..linux()
            },
            "thread_parts: xHCI is not supported by parallel execution",
        ),
        (
            FirmwareBoardConfig {
                nic: Some(NicConfig { mac: GUEST_MAC }),
                ..linux()
            },
            "thread_parts: NIC is not supported by parallel execution",
        ),
        (
            FirmwareBoardConfig {
                audio: true,
                ..linux()
            },
            "thread_parts: the xHCI, NIC and audio functions are not serviced by the parallel loops",
        ),
    ] {
        let image = test_image(&[0xf4], &[(0x2A, &2u16.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        assert_eq!(
            crate::run_firmware_unified(&mut board, 100).err(),
            Some(FirmwareBoardError::Config(
                "run_firmware_unified (Linux) does not deliver the xHCI, NIC and audio INTx lines (8259 model)"
            ))
        );
        assert!(board.pit_pic_source.is_none(), "nothing was installed");
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        board.enable_clock_owner().unwrap();
        assert_eq!(
            board.thread_parts().err(),
            Some(FirmwareBoardError::Config(expected_thread_error))
        );
    }
}

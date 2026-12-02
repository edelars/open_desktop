//! PCI configuration access through the ECAM window of bus 0 (handoff device code 7), shared by
//! the xHCI driver (XHCI_DEVICE.md sections 2 and 15) and the NVMe driver on PCI (S7-32).
//!
//! The configuration access is behind a trait so the scans and the BAR probe run in host tests;
//! the firmware instance reads and writes the identity-mapped ECAM window with 32-bit accesses.

use core::ptr;

use crate::{
    acpi::manifest::{MAX_PCI_FUNCTIONS, PciRoute, device_type},
    handoff::Handoff,
};

pub(crate) const COMMAND_REGISTER: u16 = 0x04;
pub(crate) const COMMAND_MEMORY_SPACE: u32 = 1 << 1;
pub(crate) const COMMAND_BUS_MASTER: u32 = 1 << 2;
pub(crate) const COMMAND_INTX_DISABLE: u32 = 1 << 10;
pub(crate) const CLASS_REGISTER: u16 = 0x08;
pub(crate) const BAR0_LOW: u16 = 0x10;
pub(crate) const BAR0_HIGH: u16 = 0x14;

/// ECAM window length for bus 0: 32 devices x 8 functions x 4 KiB.
pub(crate) const ECAM_BUS_BYTES: u64 = 1 << 20;

pub(crate) trait ConfigSpace {
    fn read(&self, device: u8, function: u8, register: u16) -> u32;
    fn write(&self, device: u8, function: u8, register: u16, value: u32);
}

/// ECAM offset of a configuration register on bus 0.
pub(crate) const fn ecam_offset(device: u8, function: u8, register: u16) -> u64 {
    ((device as u64) << 15) | ((function as u64) << 12) | register as u64
}

/// The identity-mapped ECAM window of the board (handoff device code 7).
pub(crate) struct Ecam {
    base: u64,
}

impl Ecam {
    /// # Safety
    /// `base` is the ECAM window of bus 0 (at least [`ECAM_BUS_BYTES`]), mapped as MMIO.
    pub(crate) const unsafe fn new(base: u64) -> Self {
        Self { base }
    }

    fn address(&self, device: u8, function: u8, register: u16) -> usize {
        (self.base + ecam_offset(device, function, register & !3)) as usize
    }
}

impl ConfigSpace for Ecam {
    fn read(&self, device: u8, function: u8, register: u16) -> u32 {
        // SAFETY: `new` guarantees the window; accesses are aligned dwords.
        let value = unsafe {
            ptr::with_exposed_provenance::<u32>(self.address(device, function, register))
                .read_volatile()
        };
        // No read-modify-write folding: the firmware CPU profile has no memory-destination ALU.
        core::hint::black_box(value)
    }

    fn write(&self, device: u8, function: u8, register: u16, value: u32) {
        // SAFETY: as in `read`.
        unsafe {
            ptr::with_exposed_provenance_mut::<u32>(self.address(device, function, register))
                .write_volatile(value)
        };
    }
}

/// The ECAM base of the board when the handoff carries a present window. `Err(length)`: the
/// entry is a PIO entry or shorter than bus 0.
pub(crate) fn ecam_window(handoff: &Handoff<'_>) -> Result<Option<u64>, u64> {
    let (devices, count) = handoff.device_entries();
    let Some(entry) = devices[..count]
        .iter()
        .find(|entry| entry.device_type == device_type::PCIE_ECAM && entry.is_present())
    else {
        return Ok(None);
    };
    if entry.is_pio() || entry.length < ECAM_BUS_BYTES {
        return Err(entry.length);
    }
    Ok(Some(entry.base))
}

/// The class code (base class, subclass, programming interface) of function 0 of `device`, or
/// `None` when the function is absent (the vendor or the whole identifier reads all ones).
pub(crate) fn function_class(config: &impl ConfigSpace, device: u8) -> Option<u32> {
    let id = config.read(device, 0, 0);
    (id != 0xffff_ffff && id & 0xffff != 0xffff)
        .then(|| config.read(device, 0, CLASS_REGISTER) >> 8)
}

/// Bus 0, function 0 of every device number: the first function of `class`.
pub(crate) fn find_class(config: &impl ConfigSpace, class: u32) -> Option<u8> {
    (0..32u8).find(|&device| function_class(config, device) == Some(class))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BarError {
    /// BAR0 is not a 64-bit memory BAR.
    NotMemory64,
    /// The probed size differs from the board contract.
    Size(u64),
    /// BAR0 is not programmed (address 0).
    Unassigned,
}

/// Reads BAR0 and checks its type and that its size is `expected` bytes. The firmware does not
/// reassign it (the board programs it at creation). The probe writes all ones to the BAR and
/// restores it, so the caller keeps Command.MSE clear while this runs.
pub(crate) fn probe_bar0(
    config: &impl ConfigSpace,
    device: u8,
    expected: u64,
) -> Result<u64, BarError> {
    let low = config.read(device, 0, BAR0_LOW);
    let high = config.read(device, 0, BAR0_HIGH);
    // Bit 0 = 0: memory; bits 2:1 = 2: 64-bit.
    if low & 1 != 0 || (low >> 1) & 3 != 2 {
        return Err(BarError::NotMemory64);
    }
    config.write(device, 0, BAR0_LOW, 0xffff_ffff);
    config.write(device, 0, BAR0_HIGH, 0xffff_ffff);
    let mask_low = config.read(device, 0, BAR0_LOW);
    let mask_high = config.read(device, 0, BAR0_HIGH);
    config.write(device, 0, BAR0_LOW, low);
    config.write(device, 0, BAR0_HIGH, high);
    let mask = (u64::from(mask_high) << 32) | u64::from(mask_low & !0xf);
    let size = (!mask).wrapping_add(1);
    if size != expected {
        return Err(BarError::Size(size));
    }
    let address = (u64::from(high) << 32) | u64::from(low & !0xf);
    if address == 0 {
        return Err(BarError::Unassigned);
    }
    Ok(address)
}

/// An opt-in PCI function of the board whose INTA line is hardwired to an IOAPIC input: device
/// number on bus 0 (function 0), class code, BAR0 size and GSI. Board facts of `od-machine`
/// (XHCI_DEVICE.md §2, NIC_DEVICE.md §2, AUDIO_DEVICE.md §11.5); the handoff carries no entry for
/// them, so the firmware describes a function only when its class is found at that slot.
///
/// The same table is a literal in `od-machine`
/// (`firmware_board::tests::pci_intx_table::INTX_FUNCTIONS`), checked there against the board's
/// constants and its ECAM, and checked here by `the_intx_table_is_the_board_contract`; the ignored
/// ROM test `the_rom_routes_the_opt_in_functions_in_its_dsdt` checks the DSDT the real ROM builds.
/// Change all of them together.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct IntxFunction {
    pub(crate) device: u8,
    pub(crate) class: u32,
    pub(crate) bar_bytes: u64,
    pub(crate) gsi: u32,
}

/// xHCI `00:05.0` (GSI 17), NIC `00:06.0` (GSI 18), HD Audio `00:07.0` (GSI 19).
pub(crate) const INTX_FUNCTIONS: [IntxFunction; MAX_PCI_FUNCTIONS] = [
    IntxFunction {
        device: 5,
        class: 0x0c_0330,
        bar_bytes: 0x4000,
        gsi: 17,
    },
    IntxFunction {
        device: 6,
        class: 0x02_0000,
        bar_bytes: 0x2_0000,
        gsi: 18,
    },
    IntxFunction {
        device: 7,
        class: 0x04_0300,
        bar_bytes: 0x4000,
        gsi: 19,
    },
    IntxFunction {
        device: 8,
        class: 0x01_0802,
        bar_bytes: 0x4000,
        gsi: 20,
    },
];

/// The programmed address of a memory BAR0 (32- or 64-bit), read only (no size probe, so it is
/// safe whatever Command holds). `None` for an I/O BAR, a reserved type or address 0.
pub(crate) fn memory_bar0(config: &impl ConfigSpace, device: u8) -> Option<u64> {
    let low = config.read(device, 0, BAR0_LOW);
    let high = match (low & 1, (low >> 1) & 3) {
        (0, 0) => 0,
        (0, 2) => config.read(device, 0, BAR0_HIGH),
        _ => return None,
    };
    let address = (u64::from(high) << 32) | u64::from(low & !0xf);
    (address != 0).then_some(address)
}

/// No route: a board without an ECAM window (the unused array slots are never read).
pub(crate) const NO_INTX_ROUTES: ([PciRoute; MAX_PCI_FUNCTIONS], usize) = (
    [PciRoute {
        min: 0,
        max: 0,
        length: 0,
        slot: 0,
        gsi: 0,
    }; MAX_PCI_FUNCTIONS],
    0,
);

/// The routes of the [`INTX_FUNCTIONS`] present on bus 0, in slot order, and their count. A
/// function is present when its slot holds its class. A present function whose BAR0 the DSDT
/// cannot describe (an I/O BAR or a reserved type, address 0, a window ending above 4 GiB) is a
/// board error, `Err(device)`: the caller refuses the ACPI tables rather than drop the device,
/// the same policy as for a window the manifest refuses (`ManifestError::BadPciFunction`).
pub(crate) fn intx_routes(
    config: &impl ConfigSpace,
) -> Result<([PciRoute; MAX_PCI_FUNCTIONS], usize), u8> {
    let (mut routes, mut count) = NO_INTX_ROUTES;
    for function in INTX_FUNCTIONS {
        if function_class(config, function.device) != Some(function.class) {
            continue;
        }
        let route = memory_bar0(config, function.device).and_then(|base| {
            PciRoute::new(function.device, base, function.bar_bytes, function.gsi)
        });
        routes[count] = route.ok_or(function.device)?;
        count += 1;
    }
    Ok((routes, count))
}

/// A bus-0 configuration space for host tests: function 0 of a few devices, BAR0 with a size mask.
#[cfg(test)]
pub(crate) mod fake {
    use super::{BAR0_HIGH, BAR0_LOW, COMMAND_REGISTER, ConfigSpace};
    use core::cell::RefCell;

    pub(crate) struct Fake {
        /// (device, words 0..8 = registers 0x00..0x20: id, command, class, header, BAR0 low/high).
        pub(crate) functions: RefCell<Vec<(u8, [u32; 8])>>,
        pub(crate) bar_mask: (u32, u32),
        /// The command register of the function at each BAR0 write (device, command): a probe
        /// must run with decoding and bus mastering off.
        pub(crate) bar_write_commands: RefCell<Vec<(u8, u32)>>,
    }

    impl Fake {
        /// The board: NVMe at device 4 (BAR0 0xFC004000, 16 KiB), xHCI at device 5 (0xFC008000).
        pub(crate) fn board() -> Self {
            let xhci = [0x0010_d1a6, 0, 0x0c03_3001, 0, 0xfc00_8004, 0, 0, 0];
            let nvme = [0x0020_d1a6, 0, 0x0108_0201, 0, 0xfc00_4004, 0, 0, 0];
            Self {
                functions: RefCell::new(vec![(4, nvme), (5, xhci)]),
                bar_mask: (0xffff_c000, 0xffff_ffff),
                bar_write_commands: RefCell::new(Vec::new()),
            }
        }

        fn word(&self, device: u8, register: u16) -> Option<u32> {
            let functions = self.functions.borrow();
            let (_, words) = functions.iter().find(|(number, _)| *number == device)?;
            words.get(usize::from(register / 4)).copied()
        }
    }

    impl ConfigSpace for Fake {
        fn read(&self, device: u8, function: u8, register: u16) -> u32 {
            if function != 0 {
                return 0xffff_ffff;
            }
            self.word(device, register).unwrap_or(0xffff_ffff)
        }

        fn write(&self, device: u8, _function: u8, register: u16, value: u32) {
            let mut functions = self.functions.borrow_mut();
            if let Some((_, words)) = functions.iter_mut().find(|(number, _)| *number == device) {
                let slot = usize::from(register / 4);
                if matches!(register, BAR0_LOW | BAR0_HIGH) {
                    let command = words[usize::from(COMMAND_REGISTER / 4)];
                    self.bar_write_commands.borrow_mut().push((device, command));
                }
                match register {
                    BAR0_LOW => words[slot] = (value & self.bar_mask.0) | (words[slot] & 0xf),
                    BAR0_HIGH => words[slot] = value & self.bar_mask.1,
                    _ => words[slot] = value,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;

    #[test]
    fn ecam_offsets_follow_the_bus_device_function_layout() {
        assert_eq!(ecam_offset(0, 0, 0), 0);
        assert_eq!(ecam_offset(5, 0, 0x10), 5 * 0x8000 + 0x10);
        assert_eq!(ecam_offset(31, 7, 0xfff), 0xf_ffff);
    }

    #[test]
    fn the_class_scan_skips_absent_functions() {
        let fake = Fake::board();
        assert_eq!(function_class(&fake, 4), Some(0x01_0802));
        assert_eq!(function_class(&fake, 6), None);
        assert_eq!(find_class(&fake, 0x01_0802), Some(4));
        assert_eq!(find_class(&fake, 0x02_0000), None);
    }

    /// ISSUE-702: the board's NVMe and xHCI plus a NIC (32-bit BAR0) and an audio function
    /// (64-bit BAR0) at their slots.
    fn board_with_nic_and_audio() -> Fake {
        let fake = Fake::board();
        let nic = [0x100e_8086, 0, 0x0200_0002, 0, 0xfc02_0000, 0, 0, 0];
        let audio = [0x2668_8086, 0, 0x0403_0001, 0, 0xfc00_c004, 0, 0, 0];
        fake.functions.borrow_mut().extend([(6, nic), (7, audio)]);
        fake
    }

    /// The board contract of the opt-in functions, written out as literals (the same rows as
    /// the literal table of `od-machine`, `firmware_board::tests::pci_intx_table`).
    #[test]
    fn the_intx_table_is_the_board_contract() {
        assert_eq!(
            INTX_FUNCTIONS.map(|f| (f.device, f.class, f.bar_bytes, f.gsi)),
            [
                (5, 0x0c_0330, 0x4000, 17),
                (6, 0x02_0000, 0x2_0000, 18),
                (7, 0x04_0300, 0x4000, 19),
                (8, 0x01_0802, 0x4000, 20),
            ]
        );
    }

    #[test]
    fn the_intx_scan_routes_the_present_opt_in_functions_in_slot_order() {
        let (routes, count) = intx_routes(&board_with_nic_and_audio()).unwrap();
        assert_eq!(count, 3);
        assert_eq!(
            routes[..count]
                .iter()
                .map(|r| (r.slot, r.min, r.max, r.length, r.gsi))
                .collect::<Vec<_>>(),
            [
                (5, 0xfc00_8000, 0xfc00_bfff, 0x4000, 17),
                (6, 0xfc02_0000, 0xfc03_ffff, 0x2_0000, 18),
                (7, 0xfc00_c000, 0xfc00_ffff, 0x4000, 19),
            ]
        );
        // The default board of the scan (NVMe and xHCI only) gives the xHCI route alone; the NVMe
        // function is the handoff's business (code 8), not the scan's.
        let (routes, count) = intx_routes(&Fake::board()).unwrap();
        assert_eq!((count, routes[0].slot), (1, 5));
    }

    #[test]
    fn tools_nvme_is_scanned_on_slot_eight() {
        let fake = board_with_nic_and_audio();
        fake.functions
            .borrow_mut()
            .push((8, [0x0008_d1a6, 0, 0x0108_0201, 0, 0xfc04_0004, 0, 0, 0]));
        let (routes, count) = intx_routes(&fake).unwrap();
        assert_eq!(count, 4);
        assert_eq!(
            (
                routes[3].slot,
                routes[3].min,
                routes[3].length,
                routes[3].gsi
            ),
            (8, 0xfc04_0000, 0x4000, 20)
        );
    }

    #[test]
    fn absent_and_foreign_functions_are_not_routed() {
        let fake = board_with_nic_and_audio();
        {
            let mut functions = fake.functions.borrow_mut();
            // xHCI removed; the NIC slot holds another class.
            functions.retain(|(number, _)| *number != 5);
            functions.iter_mut().find(|(n, _)| *n == 6).unwrap().1[2] = 0x0108_0201;
        }
        let (routes, count) = intx_routes(&fake).unwrap();
        assert_eq!((count, routes[0].slot), (1, 7));
        // The scan only reads: no BAR write happened.
        assert!(fake.bar_write_commands.borrow().is_empty());
    }

    /// A present function whose BAR0 the DSDT cannot describe is a board error, not a silently
    /// dropped device: I/O BAR, reserved type, address 0, window above 4 GiB.
    #[test]
    fn a_present_function_with_an_indescribable_bar_is_refused() {
        for (low, high) in [
            (0x0000_c001, 0),
            (0xfc00_c006, 0),
            (0x4, 0),
            (0x0, 0),
            (0xfc00_c004, 1),
        ] {
            let fake = board_with_nic_and_audio();
            let mut functions = fake.functions.borrow_mut();
            let audio = &mut functions.iter_mut().find(|(n, _)| *n == 7).unwrap().1;
            audio[4] = low;
            audio[5] = high;
            drop(functions);
            assert_eq!(intx_routes(&fake), Err(7), "{low:#x} {high:#x}");
        }
        assert_eq!(
            memory_bar0(&Fake::board(), 4),
            Some(0xfc00_4000),
            "64-bit BAR"
        );
    }

    #[test]
    fn bar_probe_checks_the_expected_size() {
        let fake = Fake::board();
        assert_eq!(probe_bar0(&fake, 4, 0x4000), Ok(0xfc00_4000));
        assert_eq!(probe_bar0(&fake, 4, 0x2000), Err(BarError::Size(0x4000)));
        assert_eq!(fake.read(4, 0, BAR0_LOW), 0xfc00_4004, "restored");
    }
}

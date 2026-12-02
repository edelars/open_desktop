//! Board manifest: base device table of the handoff block v1.0 plus validated optional records.
//!
//! Only fields defined there exist here. The region table, header fields and the parsing of a
//! whole handoff block belong to the firmware core (S7-04); this module covers the 48-byte
//! device entries the ACPI tables are built from.

use super::bytes::copy_at;

/// Size of one device table entry (FIRMWARE_BOOT.md, 6.3).
pub const DEVICE_ENTRY_SIZE: usize = 48;
/// Number of device entries in v1.0: types 1..=7, each exactly once.
pub const DEVICE_COUNT: usize = 7;

/// `flags` bit 0: the device exists on the board.
pub const FLAG_PRESENT: u32 = 1 << 0;
/// `flags` bit 1: `base`/`length` are I/O ports (otherwise MMIO).
pub const FLAG_PIO: u32 = 1 << 1;
/// `gsi` value meaning "no interrupt".
pub const GSI_NONE: u32 = 0xFFFF_FFFF;

/// `irq_flags` bit 0: 1 = level, 0 = edge.
pub const IRQ_LEVEL: u32 = 1 << 0;
/// `irq_flags` bit 1: 1 = active-low, 0 = active-high.
pub const IRQ_ACTIVE_LOW: u32 = 1 << 1;

/// Device type codes of v1.0 (FIRMWARE_BOOT.md, 6.3).
pub mod device_type {
    pub const COM1: u32 = 1;
    pub const LOCAL_APIC: u32 = 2;
    pub const IOAPIC: u32 = 3;
    pub const DISPLAY: u32 = 4;
    pub const NVRAM: u32 = 5;
    pub const TPM_CRB: u32 = 6;
    pub const PCIE_ECAM: u32 = 7;
    /// NVMe, including the optional PCI aperture and INTx route in handoff v1.3.
    pub const NVME: u32 = 8;
    /// ACPI fixed hardware: PM block and SCI route (handoff v1.2, S4-31c).
    pub const ACPI_PM: u32 = 9;
    /// CMOS RTC at PIO 0x70/0x71 with a deterministic UTC base time (handoff v1.4, S7-14).
    pub const RTC_CMOS: u32 = 10;
    /// Optional second serial port for the agent channel (handoff v1.17, S11-21).
    pub const COM2: u32 = 11;
    pub const MAX_RTC_UNIX_SECONDS: u64 = 253_402_300_799;
}

pub const TPM_CRB_BASE: u64 = 0xfed4_0000;
pub const TPM_CRB_LEN: u64 = 0x5000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// A type code outside 1..=7.
    UnknownDeviceType(u32),
    /// A type code appears twice, or one of 1..=7 is missing.
    DeviceTypeNotUnique(u32),
    /// A flag bit other than PRESENT/PIO is set.
    ReservedFlags(u32),
    /// `PRESENT = 0` but `base`/`length` are not zero.
    AbsentDeviceHasAddress(u32),
    /// `irq_flags` has bits above bit 1.
    ReservedIrqFlags(u32),
    /// An ACPI PM entry (code 9) that cannot be described by the FADT; the text names the field.
    BadAcpiPm(&'static str),
    /// A handoff RTC entry (code 10) that does not match its fixed PIO/time contract.
    BadRtc(&'static str),
    BadCom2(&'static str),
    DuplicateCom2,
    BadTpmCrb,
    BadPciNvme,
    /// An opt-in PCI function route that the DSDT cannot describe (see
    /// [`BoardManifest::add_pci_function`]).
    BadPciFunction,
}

/// One 48-byte device entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceEntry {
    pub device_type: u32,
    pub flags: u32,
    pub base: u64,
    pub length: u64,
    pub gsi: u32,
    pub irq_flags: u32,
    pub param0: u64,
    pub param1: u64,
}

/// An all-zero entry, the filler of unused slots (`DeviceEntry::default()` is not const).
pub(crate) const ABSENT_ENTRY: DeviceEntry = DeviceEntry {
    device_type: 0,
    flags: 0,
    base: 0,
    length: 0,
    gsi: 0,
    irq_flags: 0,
    param0: 0,
    param1: 0,
};

const fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

const fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ])
}

impl DeviceEntry {
    /// An NVMe entry of handoff v1.3 with its PCI aperture and INTx route (`gsi`, `irq_flags` or the
    /// slot in `param0`); the v1.1/v1.2 entry of the fixed polled window has none of them. Whether
    /// the rest of the entry is consistent is checked by `BoardManifest::add_nvme`.
    pub(crate) const fn is_pci_nvme(&self) -> bool {
        !(self.gsi == GSI_NONE && self.irq_flags == 0 && self.param0 == 0 && self.param1 == 0)
    }

    /// Decodes an entry (offsets from FIRMWARE_BOOT.md 6.3: `type` 0x00, `flags` 0x04, `base`
    /// 0x08, `length` 0x10, `gsi` 0x18, `irq_flags` 0x1C, `param0` 0x20, `param1` 0x28).
    pub const fn parse(raw: &[u8; DEVICE_ENTRY_SIZE]) -> Self {
        Self::read_at(raw, 0)
    }

    pub(crate) const fn read_at(raw: &[u8], start: usize) -> Self {
        DeviceEntry {
            device_type: le32(raw, start),
            flags: le32(raw, start + 0x04),
            base: le64(raw, start + 0x08),
            length: le64(raw, start + 0x10),
            gsi: le32(raw, start + 0x18),
            irq_flags: le32(raw, start + 0x1C),
            param0: le64(raw, start + 0x20),
            param1: le64(raw, start + 0x28),
        }
    }

    /// Encodes the entry into the 48 bytes of FIRMWARE_BOOT.md 6.3 (the inverse of
    /// [`DeviceEntry::parse`]); the manifest hash of the ACPI blob (S4-31d) is taken over them.
    pub const fn to_bytes(&self) -> [u8; DEVICE_ENTRY_SIZE] {
        let mut raw = [0u8; DEVICE_ENTRY_SIZE];
        copy_at(&mut raw, 0x00, &self.device_type.to_le_bytes());
        copy_at(&mut raw, 0x04, &self.flags.to_le_bytes());
        copy_at(&mut raw, 0x08, &self.base.to_le_bytes());
        copy_at(&mut raw, 0x10, &self.length.to_le_bytes());
        copy_at(&mut raw, 0x18, &self.gsi.to_le_bytes());
        copy_at(&mut raw, 0x1C, &self.irq_flags.to_le_bytes());
        copy_at(&mut raw, 0x20, &self.param0.to_le_bytes());
        copy_at(&mut raw, 0x28, &self.param1.to_le_bytes());
        raw
    }

    pub const fn is_present(&self) -> bool {
        self.flags & FLAG_PRESENT != 0
    }

    pub const fn is_pio(&self) -> bool {
        self.flags & FLAG_PIO != 0
    }
}

/// Most opt-in PCI functions a manifest describes besides NVMe (xHCI, NIC, audio).
pub const MAX_PCI_FUNCTIONS: usize = 4;
pub const MAX_PCI_NVME: usize = 4;

/// The seven base handoff entries and validated optional devices used by ACPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardManifest {
    devices: [DeviceEntry; DEVICE_COUNT],
    pci_nvme: [Option<PciRoute>; MAX_PCI_NVME],
    rtc: Option<DeviceEntry>,
    /// Presence of the validated fixed COM2 agent channel (handoff v1.17).
    com2: bool,
    /// Opt-in PCI functions found on bus 0 (`add_pci_function`), in the order they were added.
    pci_functions: [Option<PciRoute>; MAX_PCI_FUNCTIONS],
}

/// The BAR window and the hardwired INTA route of one PCI function on bus 0: the producer
/// window of `PCI0._CRS` and the entry of `PCI0._PRT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciRoute {
    pub min: u32,
    pub max: u32,
    pub length: u32,
    pub slot: u8,
    pub gsi: u32,
}

impl PciRoute {
    /// The route of a function at device number `slot` with BAR0 at `base` (`length` bytes)
    /// and INTA on `gsi`. `None` when the window does not end at or below 4 GiB or `length`
    /// does not fit 32 bits; the rest is checked by [`BoardManifest::add_pci_function`].
    pub const fn new(slot: u8, base: u64, length: u64, gsi: u32) -> Option<Self> {
        let Some(end) = base.checked_add(length) else {
            return None;
        };
        if length == 0 || length > u32::MAX as u64 || end > (1u64 << 32) {
            return None;
        }
        Some(PciRoute {
            min: base as u32,
            max: (end - 1) as u32,
            length: length as u32,
            slot,
            gsi,
        })
    }

    const fn overlaps(&self, other: &PciRoute) -> bool {
        self.min <= other.max && other.min <= self.max
    }
}

impl BoardManifest {
    pub(super) const fn empty() -> Self {
        let mut devices = [ABSENT_ENTRY; DEVICE_COUNT];
        let mut index = 0;
        while index < DEVICE_COUNT {
            devices[index].device_type = index as u32 + 1;
            index += 1;
        }
        Self {
            devices,
            pci_nvme: [None; MAX_PCI_NVME],
            rtc: None,
            com2: false,
            pci_functions: [None; MAX_PCI_FUNCTIONS],
        }
    }

    /// Accepts the entries in any order and checks FIRMWARE_BOOT.md 6.3/6.5 for devices: each
    /// type 1..=7 exactly once, reserved bits zero, no address for an absent device.
    pub const fn from_entries(entries: [DeviceEntry; DEVICE_COUNT]) -> Result<Self, ManifestError> {
        let mut manifest = Self::empty();
        match manifest.set_base_entries(entries) {
            Ok(()) => Ok(manifest),
            Err(error) => Err(error),
        }
    }

    pub(super) const fn set_base_entries(
        &mut self,
        entries: [DeviceEntry; DEVICE_COUNT],
    ) -> Result<(), ManifestError> {
        let mut slots = [ABSENT_ENTRY; DEVICE_COUNT];
        let mut seen = [false; DEVICE_COUNT];
        let mut i = 0;
        while i < DEVICE_COUNT {
            let entry = entries[i];
            i += 1;
            let index = match entry.device_type {
                1..=7 => (entry.device_type - 1) as usize,
                other => return Err(ManifestError::UnknownDeviceType(other)),
            };
            if seen[index] {
                return Err(ManifestError::DeviceTypeNotUnique(entry.device_type));
            }
            if entry.flags & !(FLAG_PRESENT | FLAG_PIO) != 0 {
                return Err(ManifestError::ReservedFlags(entry.flags));
            }
            if !entry.is_present() && (entry.base != 0 || entry.length != 0) {
                return Err(ManifestError::AbsentDeviceHasAddress(entry.device_type));
            }
            if entry.irq_flags & !(IRQ_LEVEL | IRQ_ACTIVE_LOW) != 0 {
                return Err(ManifestError::ReservedIrqFlags(entry.irq_flags));
            }
            if entry.device_type == device_type::TPM_CRB
                && entry.is_present()
                && (entry.flags != FLAG_PRESENT
                    || entry.base != TPM_CRB_BASE
                    || entry.length != TPM_CRB_LEN
                    || entry.gsi != GSI_NONE
                    || entry.irq_flags != 0
                    || entry.param0 != 0
                    || entry.param1 != 0)
            {
                return Err(ManifestError::BadTpmCrb);
            }
            seen[index] = true;
            slots[index] = entry;
        }
        // Seven entries, no repeats and all in range: every slot is filled.
        self.devices = slots;
        Ok(())
    }

    pub const fn tpm_crb(&self) -> Option<&DeviceEntry> {
        match self.device(device_type::TPM_CRB) {
            Some(entry) if entry.is_present() => Some(entry),
            _ => None,
        }
    }

    pub(super) const fn add_nvme(&mut self, entry: &DeviceEntry) -> Result<(), ManifestError> {
        // Handoff v1.1/v1.2 NVMe is polled at a fixed MMIO address.
        if !entry.is_pci_nvme() {
            return Ok(());
        }
        let Some(ecam) = self.device(device_type::PCIE_ECAM) else {
            return Err(ManifestError::BadPciNvme);
        };
        let Some(ioapic) = self.device(device_type::IOAPIC) else {
            return Err(ManifestError::BadPciNvme);
        };
        let Some(end) = entry.base.checked_add(entry.length) else {
            return Err(ManifestError::BadPciNvme);
        };
        let Some(ecam_end) = ecam.base.checked_add(ecam.length) else {
            return Err(ManifestError::BadPciNvme);
        };
        if entry.flags != FLAG_PRESENT
            || entry.base == 0
            || entry.length > u32::MAX as u64
            || !entry.length.is_power_of_two()
            || entry.base & (entry.length - 1) != 0
            || end > (1u64 << 32)
            || (entry.base < ecam_end && ecam.base < end)
            || entry.gsi < 16
            || entry.gsi >= 24
            || entry.irq_flags != (IRQ_LEVEL | IRQ_ACTIVE_LOW)
            || entry.param0 > 31
            || entry.param1 != 0
            || !ecam.is_present()
            || !ioapic.is_present()
        {
            return Err(ManifestError::BadPciNvme);
        }
        let route = PciRoute {
            min: entry.base as u32,
            max: (end - 1) as u32,
            length: entry.length as u32,
            slot: entry.param0 as u8,
            gsi: entry.gsi,
        };
        let mut i = 0;
        let mut free = None;
        while i < MAX_PCI_NVME {
            match self.pci_nvme[i] {
                Some(other) if other.slot == route.slot || other.overlaps(&route) => {
                    return Err(ManifestError::BadPciNvme);
                }
                None if free.is_none() => free = Some(i),
                _ => {}
            }
            i += 1;
        }
        let Some(index) = free else {
            return Err(ManifestError::BadPciNvme);
        };
        self.pci_nvme[index] = Some(route);
        Ok(())
    }

    pub(super) const fn pci_nvme(&self) -> &[Option<PciRoute>; MAX_PCI_NVME] {
        &self.pci_nvme
    }

    /// Adds an opt-in PCI function of bus 0 (found by the firmware's ECAM scan, not a handoff
    /// entry). Refused (`BadPciFunction`) without a present ECAM window and IOAPIC, for a BAR0
    /// window that is not a power of two, not aligned to its size, overlaps ECAM, the NVMe window
    /// or another function, a device number above 31 or already routed, a GSI outside the IOAPIC
    /// inputs 16..=23 of PCI, or more than [`MAX_PCI_FUNCTIONS`] functions.
    pub const fn add_pci_function(&mut self, route: PciRoute) -> Result<(), ManifestError> {
        let (Some(ecam), Some(ioapic)) = (
            self.device(device_type::PCIE_ECAM),
            self.device(device_type::IOAPIC),
        ) else {
            return Err(ManifestError::BadPciFunction);
        };
        let ecam_end = ecam.base.saturating_add(ecam.length);
        if !ecam.is_present()
            || !ioapic.is_present()
            || !(route.length as u64).is_power_of_two()
            || route.min & (route.length - 1) != 0
            || ((route.min as u64) < ecam_end && ecam.base <= route.max as u64)
            || route.slot > 31
            || route.gsi < 16
            || route.gsi >= 24
        {
            return Err(ManifestError::BadPciFunction);
        }
        let mut n = 0;
        while n < MAX_PCI_NVME {
            if let Some(nvme) = self.pci_nvme[n] {
                if nvme.slot == route.slot
                    && nvme.min == route.min
                    && nvme.max == route.max
                    && nvme.length == route.length
                    && nvme.gsi == route.gsi
                {
                    return Ok(());
                }
                if nvme.slot == route.slot || nvme.overlaps(&route) {
                    return Err(ManifestError::BadPciFunction);
                }
            }
            n += 1;
        }
        let mut free = None;
        let mut i = 0;
        while i < MAX_PCI_FUNCTIONS {
            match self.pci_functions[i] {
                Some(other) if other.slot == route.slot || other.overlaps(&route) => {
                    return Err(ManifestError::BadPciFunction);
                }
                None if free.is_none() => free = Some(i),
                _ => {}
            }
            i += 1;
        }
        let Some(free) = free else {
            return Err(ManifestError::BadPciFunction);
        };
        self.pci_functions[free] = Some(route);
        Ok(())
    }

    /// The opt-in PCI functions in the order they were added (`None` slots last). A reference,
    /// not a copy: a by-value copy of the array compiles to `rep movsd`, which the firmware CPU
    /// profile of `run_boot` does not execute (ISSUE-702, found by the ROM test).
    pub(super) const fn pci_functions(&self) -> &[Option<PciRoute>; MAX_PCI_FUNCTIONS] {
        &self.pci_functions
    }

    pub(super) const fn add_rtc(&mut self, entry: DeviceEntry) -> Result<(), ManifestError> {
        if entry.flags != (FLAG_PRESENT | FLAG_PIO) {
            return Err(ManifestError::BadRtc("flags"));
        }
        if entry.base != 0x70 || entry.length != 2 {
            return Err(ManifestError::BadRtc("ports"));
        }
        if entry.gsi != GSI_NONE || entry.irq_flags != 0 || entry.param1 != 0 {
            return Err(ManifestError::BadRtc("reserved fields"));
        }
        if entry.param0 > device_type::MAX_RTC_UNIX_SECONDS {
            return Err(ManifestError::BadRtc("base UTC time"));
        }
        self.rtc = Some(entry);
        Ok(())
    }

    pub(super) const fn add_com2(&mut self, entry: DeviceEntry) -> Result<(), ManifestError> {
        if self.com2 {
            return Err(ManifestError::DuplicateCom2);
        }
        if entry.device_type != device_type::COM2 || entry.flags != (FLAG_PRESENT | FLAG_PIO) {
            return Err(ManifestError::BadCom2("type or flags"));
        }
        if entry.base != 0x2f8 || entry.length != 8 {
            return Err(ManifestError::BadCom2("ports"));
        }
        if entry.gsi != 3 || entry.irq_flags != 0 || entry.param0 != 2 || entry.param1 != 0 {
            return Err(ManifestError::BadCom2("interrupt or UID"));
        }
        if self.devices[device_type::COM1 as usize - 1].is_present()
            && self.devices[device_type::COM1 as usize - 1].param0 == entry.param0
        {
            return Err(ManifestError::BadCom2("UID conflicts with COM1"));
        }
        self.com2 = true;
        Ok(())
    }

    pub(super) const fn has_com2(&self) -> bool {
        self.com2
    }

    pub(super) const fn rtc(&self) -> Option<&DeviceEntry> {
        self.rtc.as_ref()
    }

    /// The entry of a device type (1..=7).
    pub const fn device(&self, device_type: u32) -> Option<&DeviceEntry> {
        if device_type == 0 || device_type as usize > DEVICE_COUNT {
            return None;
        }
        Some(&self.devices[device_type as usize - 1])
    }
}

/// Length of `PM1a_EVT_BLK` (PM1_STS + PM1_EN), `PM1a_CNT_BLK`, `PM_TMR_BLK` and `RESET_REG`
/// in bytes. They are constants of the board's PM block (`ACPI_PM_DESCRIPTOR`), not handoff fields.
pub(super) const PM1_EVT_LEN: u32 = 4;
pub(super) const PM1_CNT_LEN: u32 = 2;
pub(super) const PM_TMR_LEN: u32 = 4;
pub(super) const RESET_REG_LEN: u32 = 1;

/// The ACPI fixed hardware entry (device code 9, handoff v1.2): the PM block ports and the SCI
/// route. Decoded from `param0` (four `u16` lanes: `PM1a_EVT_BLK`, `PM1a_CNT_BLK`, `PM_TMR_BLK`,
/// `RESET_REG`) and `param1` (`RESET_VALUE`, S5 `SLP_TYP`). The FADT serializer (S4-31e) takes
/// this value; the whole-block parser of the handoff is S7-04.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcpiPmEntry {
    /// First port and number of ports of the whole PM block.
    pub base_port: u16,
    pub port_count: u16,
    pub pm1a_evt_blk: u16,
    pub pm1a_cnt_blk: u16,
    pub pm_tmr_blk: u16,
    pub reset_reg: u16,
    pub reset_value: u8,
    pub slp_typ_s5: u8,
    /// SCI global system interrupt.
    pub sci_gsi: u32,
    pub sci_level: bool,
    pub sci_active_low: bool,
}

impl AcpiPmEntry {
    /// Validates a code-9 entry: `PRESENT | PIO` only, block inside the 16-bit port space, the
    /// four registers inside the block, in order and without overlap, a real SCI GSI, `param1`
    /// bits above 16 and `SLP_TYP` above 7 are zero.
    pub const fn from_entry(entry: &DeviceEntry) -> Result<Self, ManifestError> {
        if entry.device_type != device_type::ACPI_PM {
            return Err(ManifestError::BadAcpiPm("device type is not 9"));
        }
        if entry.flags != FLAG_PRESENT | FLAG_PIO {
            return Err(ManifestError::BadAcpiPm("flags must be PRESENT | PIO"));
        }
        if entry.irq_flags & !(IRQ_LEVEL | IRQ_ACTIVE_LOW) != 0 {
            return Err(ManifestError::ReservedIrqFlags(entry.irq_flags));
        }
        if entry.length == 0 || entry.base.saturating_add(entry.length) > 0x1_0000 {
            return Err(ManifestError::BadAcpiPm(
                "block outside the 16-bit port space",
            ));
        }
        if entry.gsi == GSI_NONE {
            return Err(ManifestError::BadAcpiPm("SCI needs a GSI"));
        }
        if entry.param1 >> 16 != 0 || (entry.param1 >> 8) & 0xFF > 7 {
            return Err(ManifestError::BadAcpiPm(
                "param1 reserved bits or SLP_TYP above 7",
            ));
        }
        let evt = (entry.param0 & 0xFFFF) as u32;
        let cnt = ((entry.param0 >> 16) & 0xFFFF) as u32;
        let tmr = ((entry.param0 >> 32) & 0xFFFF) as u32;
        let reset = ((entry.param0 >> 48) & 0xFFFF) as u32;
        let reset_value = (entry.param1 & 0xFF) as u8;
        let (start, end) = (entry.base as u32, (entry.base + entry.length) as u32);
        if evt < start
            || evt + PM1_EVT_LEN > cnt
            || cnt + PM1_CNT_LEN > tmr
            || tmr + PM_TMR_LEN > end
            || if reset == 0 {
                reset_value != 0
            } else {
                tmr + PM_TMR_LEN > reset || reset + RESET_REG_LEN > end
            }
        {
            return Err(ManifestError::BadAcpiPm(
                "registers must lie in the block in the order EVT, CNT, TMR, RESET",
            ));
        }
        Ok(AcpiPmEntry {
            base_port: entry.base as u16,
            port_count: entry.length as u16,
            pm1a_evt_blk: evt as u16,
            pm1a_cnt_blk: cnt as u16,
            pm_tmr_blk: tmr as u16,
            reset_reg: reset as u16,
            reset_value,
            slp_typ_s5: ((entry.param1 >> 8) & 0xFF) as u8,
            sci_gsi: entry.gsi,
            sci_level: entry.irq_flags & IRQ_LEVEL != 0,
            sci_active_low: entry.irq_flags & IRQ_ACTIVE_LOW != 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(device_type: u32, flags: u32, base: u64) -> DeviceEntry {
        DeviceEntry {
            device_type,
            flags,
            base,
            length: if flags & FLAG_PRESENT != 0 { 8 } else { 0 },
            gsi: GSI_NONE,
            ..DeviceEntry::default()
        }
    }

    fn all_absent() -> [DeviceEntry; DEVICE_COUNT] {
        core::array::from_fn(|i| entry(i as u32 + 1, 0, 0))
    }

    #[test]
    fn parse_reads_the_documented_offsets() {
        // FIRMWARE_BOOT.md 6.3, COM1 row: PRESENT|PIO, base 0x3F8, length 8, gsi 4, edge/high,
        // param0 = 1. Bytes written out by hand in little-endian order.
        let raw: [u8; DEVICE_ENTRY_SIZE] = [
            0x01, 0x00, 0x00, 0x00, // type
            0x03, 0x00, 0x00, 0x00, // flags
            0xF8, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // base
            0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // length
            0x04, 0x00, 0x00, 0x00, // gsi
            0x00, 0x00, 0x00, 0x00, // irq_flags
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // param0
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // param1
        ];
        let e = DeviceEntry::parse(&raw);
        assert_eq!(
            (e.device_type, e.flags, e.base, e.length, e.gsi, e.param0),
            (1, 3, 0x3F8, 8, 4, 1)
        );
        assert!(e.is_present() && e.is_pio());
    }

    #[test]
    fn to_bytes_is_the_inverse_of_parse() {
        let entry = DeviceEntry {
            device_type: 9,
            flags: FLAG_PRESENT | FLAG_PIO,
            base: 0x600,
            length: 0x10,
            gsi: 9,
            irq_flags: 0b11,
            param0: 0x060C_0608_0604_0600,
            param1: 0x0506,
        };
        let raw = entry.to_bytes();
        assert_eq!(DeviceEntry::parse(&raw), entry);
        assert_eq!(&raw[0x20..0x28], &0x060C_0608_0604_0600u64.to_le_bytes());
        const CONST_RAW: [u8; DEVICE_ENTRY_SIZE] = ABSENT_ENTRY.to_bytes();
        assert_eq!(CONST_RAW, [0u8; DEVICE_ENTRY_SIZE]);
    }

    #[test]
    fn entries_may_come_in_any_order_and_are_indexed_by_type() {
        let mut entries = all_absent();
        entries.reverse();
        let m = BoardManifest::from_entries(entries).unwrap();
        for t in 1..=7 {
            assert_eq!(m.device(t).unwrap().device_type, t);
        }
        assert!(m.device(0).is_none() && m.device(8).is_none());
    }

    #[test]
    fn duplicate_or_unknown_types_are_rejected() {
        let mut dup = all_absent();
        dup[1].device_type = 1;
        assert_eq!(
            BoardManifest::from_entries(dup),
            Err(ManifestError::DeviceTypeNotUnique(1))
        );
        let mut unknown = all_absent();
        unknown[3].device_type = 9;
        assert_eq!(
            BoardManifest::from_entries(unknown),
            Err(ManifestError::UnknownDeviceType(9))
        );
    }

    #[test]
    fn com2_is_an_optional_extension_without_expanding_the_v10_base_table() {
        assert_eq!(DEVICE_COUNT, 7);
        let base = BoardManifest::from_entries(all_absent()).unwrap();
        let com2 = DeviceEntry {
            device_type: device_type::COM2,
            flags: FLAG_PRESENT | FLAG_PIO,
            base: 0x2f8,
            length: 8,
            gsi: 3,
            param0: 2,
            ..DeviceEntry::default()
        };
        let mut with_com2 = base;
        with_com2.add_com2(com2).unwrap();
        assert!(with_com2.has_com2());
        assert_eq!(with_com2.add_com2(com2), Err(ManifestError::DuplicateCom2));
        for bad in [
            DeviceEntry {
                base: 0x3f8,
                ..com2
            },
            DeviceEntry { length: 7, ..com2 },
            DeviceEntry { gsi: 4, ..com2 },
            DeviceEntry {
                irq_flags: IRQ_LEVEL,
                ..com2
            },
            DeviceEntry {
                flags: FLAG_PRESENT,
                ..com2
            },
            DeviceEntry { param0: 1, ..com2 },
        ] {
            let mut candidate = base;
            assert!(matches!(
                candidate.add_com2(bad),
                Err(ManifestError::BadCom2(_))
            ));
        }
    }

    #[test]
    fn reserved_bits_and_addresses_of_absent_devices_are_rejected() {
        let mut flags = all_absent();
        flags[0].flags = 1 << 2;
        assert_eq!(
            BoardManifest::from_entries(flags),
            Err(ManifestError::ReservedFlags(1 << 2))
        );
        let mut addr = all_absent();
        addr[4].base = 0xFF00_0000;
        assert_eq!(
            BoardManifest::from_entries(addr),
            Err(ManifestError::AbsentDeviceHasAddress(5))
        );
        let mut irq = all_absent();
        irq[0].irq_flags = 4;
        assert_eq!(
            BoardManifest::from_entries(irq),
            Err(ManifestError::ReservedIrqFlags(4))
        );
    }

    /// The code-9 entry as `od-machine` emits it with `acpi_tables` (FIRMWARE_BOOT.md 6.3),
    /// bytes written out by hand in little-endian order (the same 48 bytes as the machine's
    /// own test).
    const PM_ENTRY_RAW: [u8; DEVICE_ENTRY_SIZE] = [
        0x09, 0x00, 0x00, 0x00, // type
        0x03, 0x00, 0x00, 0x00, // flags: PRESENT | PIO
        0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // base 0x0600
        0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // length 0x10
        0x09, 0x00, 0x00, 0x00, // gsi 9
        0x03, 0x00, 0x00, 0x00, // level, active-low
        0x00, 0x06, 0x04, 0x06, 0x08, 0x06, 0x0C, 0x06, // param0
        0x06, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // param1
    ];

    #[test]
    fn code_9_entry_is_decoded_into_the_pm_block_and_the_sci_route() {
        let entry = DeviceEntry::parse(&PM_ENTRY_RAW);
        assert_eq!(entry.device_type, device_type::ACPI_PM);
        let pm = AcpiPmEntry::from_entry(&entry).unwrap();
        assert_eq!(
            pm,
            AcpiPmEntry {
                base_port: 0x600,
                port_count: 0x10,
                pm1a_evt_blk: 0x600,
                pm1a_cnt_blk: 0x604,
                pm_tmr_blk: 0x608,
                reset_reg: 0x60C,
                reset_value: 0x06,
                slp_typ_s5: 5,
                sci_gsi: 9,
                sci_level: true,
                sci_active_low: true,
            }
        );
        // const fn: usable in a const item.
        const PM: Result<AcpiPmEntry, ManifestError> = AcpiPmEntry::from_entry(&DeviceEntry {
            device_type: 9,
            flags: FLAG_PRESENT | FLAG_PIO,
            base: 0x600,
            length: 0x10,
            gsi: 9,
            irq_flags: IRQ_LEVEL | IRQ_ACTIVE_LOW,
            param0: 0x060C_0608_0604_0600,
            param1: 0x0506,
        });
        assert_eq!(PM, Ok(pm));
    }

    #[test]
    fn acpi_pm_can_expose_s5_without_a_reset_register() {
        let mut raw = PM_ENTRY_RAW;
        raw[0x26..0x29].fill(0);
        let pm = AcpiPmEntry::from_entry(&DeviceEntry::parse(&raw)).unwrap();
        assert_eq!((pm.reset_reg, pm.reset_value, pm.slp_typ_s5), (0, 0, 5));
        assert_eq!((pm.pm1a_cnt_blk, pm.pm_tmr_blk), (0x604, 0x608));
        raw[0x28] = 1;
        assert!(AcpiPmEntry::from_entry(&DeviceEntry::parse(&raw)).is_err());
        raw[0x28] = 0;
        raw[0x10] = 0x0b;
        assert!(AcpiPmEntry::from_entry(&DeviceEntry::parse(&raw)).is_err());
    }

    #[test]
    fn code_9_entries_that_the_fadt_cannot_use_are_rejected() {
        let good = DeviceEntry::parse(&PM_ENTRY_RAW);
        let bad = |edit: fn(&mut DeviceEntry)| {
            let mut e = good;
            edit(&mut e);
            AcpiPmEntry::from_entry(&e)
        };
        assert!(matches!(
            bad(|e| e.device_type = 7),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.flags = FLAG_PRESENT),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.flags = 0),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.length = 0),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.base = 0xFFF8),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.gsi = GSI_NONE),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert_eq!(
            bad(|e| e.irq_flags = 4),
            Err(ManifestError::ReservedIrqFlags(4))
        );
        assert!(matches!(
            bad(|e| e.param1 |= 1 << 16),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.param1 = 0x0806),
            Err(ManifestError::BadAcpiPm(_))
        ));
        // A register outside the block, out of order or overlapping.
        assert!(matches!(
            bad(|e| e.length = 0x0C),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.param0 = 0x060C_0608_0602_0600),
            Err(ManifestError::BadAcpiPm(_))
        ));
        assert!(matches!(
            bad(|e| e.param0 = 0x060C_0604_0608_0600),
            Err(ManifestError::BadAcpiPm(_))
        ));
        // The v1.0 manifest still has exactly seven devices and does not accept code 9.
        let mut entries = all_absent();
        entries[6] = good;
        assert_eq!(
            BoardManifest::from_entries(entries),
            Err(ManifestError::UnknownDeviceType(9))
        );
    }
}

//! Parser for the machine-owned firmware handoff block (FIRMWARE_BOOT.md §6).
//!
//! This module is allocation-free so it can validate the header, CRC and table extents before
//! firmware services exist. Region/device record structure is checked; device-specific parameter
//! values and consistency with the complete board memory map are validated by later steps.

use crate::acpi::manifest::{
    ABSENT_ENTRY, AcpiPmEntry, DeviceEntry, ManifestError, TPM_CRB_BASE, TPM_CRB_LEN, device_type,
};

pub const HANDOFF_WINDOW_SIZE: usize = 0x1_0000;
pub const MAX_HANDOFF_REGIONS: usize = 128;
pub const BOOT_PAGE_TABLES_GPA: u64 = 0x0060_0000;
const MAGIC: &[u8; 8] = b"ODHANDOF";
const HEADER_SIZE: usize = 0xA0;
const FV_APP_HEADER_SIZE: usize = 0xA8;
const ACPI_HEADER_SIZE: usize = 0xB0;
const COM2_HEADER_SIZE: usize = 0xB8;
const CRC_OFFSET: usize = 0x14;
const NO_OWNER: u32 = u32::MAX;
const DEVICE_RTC_CMOS: u32 = 10;
const HANDOFF_MINOR_RTC: u16 = 4;
const HANDOFF_MINOR_FV_APP: u16 = 5;
const HANDOFF_MINOR_FV_APP_VARS: u16 = 6;
const HANDOFF_MINOR_NVRAM: u16 = 7;
const HANDOFF_MINOR_FV_APP_RT: u16 = 8;
const HANDOFF_MINOR_FV_APP_ACPI: u16 = 9;
const HANDOFF_MINOR_FV_APP_GOP: u16 = 10;
const HANDOFF_MINOR_FV_APP_BLK: u16 = 11;
const HANDOFF_MINOR_FV_APP_FS: u16 = 12;
const HANDOFF_MINOR_TPM: u16 = 13;
const HANDOFF_MINOR_PROTECTED_NVRAM: u16 = 14;
const HANDOFF_MINOR_SECURE_BOOT: u16 = 15;
const HANDOFF_MINOR_PKCS7: u16 = od_uefi_security::pkcs7::transport::HANDOFF_MINOR;
const HANDOFF_MINOR_SMP: u16 = 17;
const HANDOFF_NVRAM_FLAG_SECURE_BOOT: u64 = 1 << 0;
const HANDOFF_NVRAM_FLAG_PKCS7_VERIFY: u64 = 1 << 1;
const HANDOFF_NVRAM_FLAGS: u64 = HANDOFF_NVRAM_FLAG_SECURE_BOOT | HANDOFF_NVRAM_FLAG_PKCS7_VERIFY;
/// Versioned optional COM2 agent-channel entry (S11-21); all earlier minor versions stay valid.
pub const HANDOFF_MINOR_COM2: u16 = 19;
pub const HANDOFF_MINOR_MULTI_NVME: u16 = 20;
#[cfg(not(feature = "s8-20-nvme-fixture"))]
pub const HANDOFF_MINOR_MAX: u16 = HANDOFF_MINOR_COM2;
#[cfg(feature = "s8-20-nvme-fixture")]
pub const HANDOFF_MINOR_MAX: u16 = HANDOFF_MINOR_MULTI_NVME;
const FEATURE_ENFORCE_PE: u32 = 1 << 0;
const FEATURE_PKCS7_VERIFY: u32 = 1 << 1;
const DEVICE_NVRAM: u32 = 5;
const NVRAM_BASE: u64 = 0xff00_0000;
const NVRAM_BYTES: u64 = 0x0004_1000;
const DEVICE_COM2: u32 = 11;
const MAX_HANDOFF_DEVICES: usize = 14;
const MAX_RTC_BASE_UNIX_SECONDS: u64 = 253_402_300_799;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum FirmwareFvApp {
    Hello = 1,
    Ebs = 2,
    Vars = 3,
    Rt = 4,
    Acpi = 5,
    Gop = 6,
    Blk = 7,
    Fs = 8,
    Tpm = 9,
    Reboot = 10,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handoff<'a> {
    bytes: &'a [u8],
    version_minor: u16,
    tsc_hz: u64,
    board_profile: u32,
    fv_app: Option<FirmwareFvApp>,
    region_table_offset: usize,
    region_count: usize,
    region_entry_size: usize,
    device_table_offset: usize,
    device_count: usize,
    device_entry_size: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffError {
    TruncatedHeader,
    BadMagic,
    UnsupportedVersion {
        major: u16,
        minor: u16,
    },
    InvalidHeaderSize(u32),
    InvalidTotalSize(u32),
    InvalidFvApp(u32),
    InvalidVirtualCpuMHz(u32),
    MisalignedOffset {
        table: &'static str,
        offset: u32,
    },
    OverlappingTables,
    InvalidTableCount {
        table: &'static str,
        count: u32,
    },
    InvalidDeviceCountForVersion {
        version_minor: u16,
        count: u32,
    },
    InvalidRegionType {
        index: usize,
        kind: u32,
    },
    InvalidRegionAttributes {
        index: usize,
        attrs: u32,
    },
    InvalidRegionRange {
        index: usize,
    },
    InvalidRegionOwner {
        index: usize,
        owner: u32,
    },
    NonZeroRegionReserved {
        index: usize,
    },
    RegionsUnsortedOrOverlapping {
        index: usize,
    },
    InvalidDeviceType {
        index: usize,
        kind: u32,
    },
    DuplicateDeviceType {
        index: usize,
        kind: u32,
    },
    InvalidDeviceFlags {
        index: usize,
        flags: u32,
    },
    InvalidDeviceIrqFlags {
        index: usize,
        flags: u32,
    },
    InvalidDeviceRange {
        index: usize,
    },
    InvalidDeviceVersion {
        index: usize,
        kind: u32,
        version_minor: u16,
    },
    InvalidRtcBaseTime {
        index: usize,
    },
    RequiredDeviceNotPresent {
        index: usize,
        kind: u32,
    },
    MissingDeviceType {
        kind: u32,
    },
    InvalidHeaderFlags(u32),
    InvalidHandoffFeatures(u32),
    InvalidBoardProfile(u32),
    InvalidCpuCount(u32),
    InvalidTscFrequency(u64),
    InvalidSerialLength(u16),
    InvalidSerial,
    NonZeroHeaderReserved {
        offset: usize,
    },
    InvalidBootReservation {
        kind: u32,
    },
    InvalidAcpiReservations,
    InvalidBootPageTableSize {
        expected: u64,
        actual: u64,
    },
    InvalidTableEntrySize {
        table: &'static str,
        actual: u32,
    },
    TableOutOfBounds {
        table: &'static str,
    },
    BadCrc {
        stored: u32,
        computed: u32,
    },
}

impl HandoffError {
    /// Maps a parser failure to the firmware stop code and its diagnostic detail.
    /// The groups and detail values follow FIRMWARE_BOOT.md §12.
    pub fn stop_code_detail(self) -> (u8, u64) {
        use crate::stop::*;

        match self {
            Self::TruncatedHeader => (STOP_HANDOFF_SIZE, 0),
            Self::BadMagic => (STOP_HANDOFF_MAGIC, 0),
            Self::UnsupportedVersion { major, minor } => (
                STOP_HANDOFF_VERSION,
                (u64::from(major) << 16) | u64::from(minor),
            ),
            Self::InvalidHeaderSize(size) => (STOP_HANDOFF_SIZE, u64::from(size)),
            Self::InvalidTotalSize(size) => (STOP_HANDOFF_SIZE, u64::from(size)),
            Self::BadCrc { stored, .. } => (STOP_HANDOFF_CRC, u64::from(stored)),
            Self::MisalignedOffset { offset, .. } => (STOP_HANDOFF_TABLE, u64::from(offset)),
            Self::OverlappingTables => (STOP_HANDOFF_TABLE, 0),
            Self::InvalidTableCount { count, .. } => (STOP_HANDOFF_TABLE, u64::from(count)),
            Self::InvalidTableEntrySize { actual, .. } => (STOP_HANDOFF_SIZE, u64::from(actual)),
            Self::TableOutOfBounds { table } => (
                STOP_HANDOFF_TABLE,
                if table == "region" { 0x30 } else { 0x3C },
            ),
            Self::InvalidDeviceCountForVersion { count, .. } => {
                (STOP_HANDOFF_DEVICE, u64::from(count))
            }
            Self::InvalidRegionType { index, .. }
            | Self::InvalidRegionAttributes { index, .. }
            | Self::InvalidRegionRange { index }
            | Self::InvalidRegionOwner { index, .. }
            | Self::NonZeroRegionReserved { index }
            | Self::RegionsUnsortedOrOverlapping { index } => (STOP_HANDOFF_REGION, index as u64),
            Self::InvalidDeviceType { index, .. }
            | Self::DuplicateDeviceType { index, .. }
            | Self::InvalidDeviceFlags { index, .. }
            | Self::InvalidDeviceIrqFlags { index, .. }
            | Self::InvalidDeviceRange { index }
            | Self::InvalidDeviceVersion { index, .. }
            | Self::InvalidRtcBaseTime { index }
            | Self::RequiredDeviceNotPresent { index, .. } => (STOP_HANDOFF_DEVICE, index as u64),
            Self::MissingDeviceType { kind } => (STOP_HANDOFF_DEVICE, u64::from(kind)),
            Self::InvalidHeaderFlags(flags) => (STOP_HANDOFF_SIZE, u64::from(flags)),
            Self::InvalidHandoffFeatures(flags) => (STOP_HANDOFF_SIZE, u64::from(flags)),
            Self::InvalidBoardProfile(profile) => (STOP_HANDOFF_REGION, u64::from(profile)),
            Self::InvalidCpuCount(count) => (STOP_HANDOFF_CPU_COUNT, u64::from(count)),
            Self::InvalidTscFrequency(hz) => (STOP_HANDOFF_TSC, hz),
            Self::InvalidVirtualCpuMHz(mhz) => (STOP_HANDOFF_CPU_COUNT, u64::from(mhz)),
            Self::InvalidSerialLength(length) => (STOP_HANDOFF_SERIAL, u64::from(length)),
            Self::InvalidSerial => (STOP_HANDOFF_SERIAL, 0),
            Self::InvalidFvApp(value) => (STOP_HANDOFF_FV_APP, u64::from(value)),
            Self::NonZeroHeaderReserved { offset } => (STOP_HANDOFF_SIZE, offset as u64),
            Self::InvalidBootReservation { kind: 9 } => (STOP_HANDOFF_SHADOW, 9),
            Self::InvalidBootReservation { kind } => (STOP_HANDOFF_REGION, u64::from(kind)),
            Self::InvalidAcpiReservations => (STOP_HANDOFF_REGION, 0),
            Self::InvalidBootPageTableSize { actual, .. } => (STOP_HANDOFF_REGION, actual),
        }
    }
}

const fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

const fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

const fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

const fn crc32_with_zeroed_field(bytes: &[u8]) -> u32 {
    crate::crc32::with_zeroed_word(bytes, CRC_OFFSET)
}

const fn table_fits(
    offset: u32,
    count: u32,
    entry_size: u32,
    header_size: usize,
    total: usize,
) -> bool {
    let Some(size) = (count as usize).checked_mul(entry_size as usize) else {
        return false;
    };
    let Some(end) = (offset as usize).checked_add(size) else {
        return false;
    };
    offset as usize >= header_size && end <= total
}

const fn table_end(offset: u32, count: u32, entry_size: u32) -> usize {
    offset as usize + count as usize * entry_size as usize
}

/// Region codes from FIRMWARE_BOOT.md section 6.2.
pub(crate) mod region_kind {
    pub(crate) const RAM: u32 = 1;
    pub(crate) const RESERVED: u32 = 2;
    pub(crate) const MMIO: u32 = 3;
    pub(crate) const ROM: u32 = 4;
    pub(crate) const NVRAM: u32 = 5;
    pub(crate) const FRAMEBUFFER: u32 = 6;
    pub(crate) const HANDOFF: u32 = 7;
    pub(crate) const BOOT_STACK: u32 = 8;
    pub(crate) const FIRMWARE_SHADOW: u32 = 9;
    pub(crate) const BOOT_PAGE_TABLES: u32 = 10;
    pub(crate) const ACPI_TABLES: u32 = 11;
    pub(crate) const ACPI_NVS: u32 = 12;
}

#[derive(Clone, Copy)]
pub(crate) struct RegionRecord {
    pub(crate) kind: u32,
    pub(crate) attrs: u32,
    pub(crate) base: u64,
    pub(crate) length: u64,
    pub(crate) owner: u32,
}

const fn region_at(bytes: &[u8], table_offset: usize, index: usize) -> RegionRecord {
    let at = table_offset + index * 0x20;
    RegionRecord {
        kind: u32_at(bytes, at),
        attrs: u32_at(bytes, at + 4),
        base: u64_at(bytes, at + 8),
        length: u64_at(bytes, at + 16),
        owner: u32_at(bytes, at + 24),
    }
}

fn mapped_block_count(bytes: &[u8], offset: usize, count: usize, shift: u32) -> u64 {
    let mut next_unseen = 0u64;
    let mut total = 0u64;
    for index in 0..count {
        let region = region_at(bytes, offset, index);
        if region.kind == 2 {
            continue;
        }
        let first = region.base >> shift;
        let end_exclusive = ((region.base + region.length - 1) >> shift) + 1;
        if end_exclusive > next_unseen {
            total += end_exclusive - first.max(next_unseen);
            next_unseen = end_exclusive;
        }
    }
    total
}

const fn range_within(base: u64, length: u64, limit: u64) -> bool {
    match base.checked_add(length) {
        Some(end) => end <= limit,
        None => false,
    }
}

const fn validate_regions(
    bytes: &[u8],
    offset: usize,
    count: usize,
    device_count: usize,
    version_minor: u16,
) -> Result<(), HandoffError> {
    let mut previous_end = 0u64;
    let mut index = 0;
    while index < count {
        let at = offset + index * 0x20;
        let kind = u32_at(bytes, at);
        let attrs = u32_at(bytes, at + 4);
        let base = u64_at(bytes, at + 8);
        let length = u64_at(bytes, at + 16);
        let owner = u32_at(bytes, at + 24);
        let reserved = u32_at(bytes, at + 28);

        if kind == 0 || kind > 12 || (kind >= 11 && version_minor < 2) {
            return Err(HandoffError::InvalidRegionType { index, kind });
        }
        if (kind == 6 && attrs > 0xFF) || (kind != 6 && attrs != 0) {
            return Err(HandoffError::InvalidRegionAttributes { index, attrs });
        }
        if base % 0x1000 != 0
            || length == 0
            || length % 0x1000 != 0
            || !range_within(base, length, 1 << 36)
        {
            return Err(HandoffError::InvalidRegionRange { index });
        }
        if owner != u32::MAX && owner as usize >= device_count {
            return Err(HandoffError::InvalidRegionOwner { index, owner });
        }
        if reserved != 0 {
            return Err(HandoffError::NonZeroRegionReserved { index });
        }
        if index != 0 && base < previous_end {
            return Err(HandoffError::RegionsUnsortedOrOverlapping { index });
        }
        previous_end = base + length;
        index += 1;
    }
    Ok(())
}

const fn validate_devices(
    bytes: &[u8],
    offset: usize,
    count: usize,
    version_minor: u16,
) -> Result<(), HandoffError> {
    let mut seen = [false; 12];
    let mut tpm_present = false;
    let mut nvme_count = 0usize;
    let mut index = 0;
    while index < count {
        let at = offset + index * 0x30;
        let kind = u32_at(bytes, at);
        let flags = u32_at(bytes, at + 4);
        let base = u64_at(bytes, at + 8);
        let length = u64_at(bytes, at + 16);
        let param0 = u64_at(bytes, at + 0x20);
        let irq_flags = u32_at(bytes, at + 0x1C);
        let present = flags & 1 != 0;
        let pio = flags & 2 != 0;

        if kind == 0 || kind > DEVICE_COM2 {
            return Err(HandoffError::InvalidDeviceType { index, kind });
        }
        let required_minor = match kind {
            DEVICE_NVRAM if present && param0 == 2 => HANDOFF_MINOR_PROTECTED_NVRAM,
            DEVICE_NVRAM if present => HANDOFF_MINOR_NVRAM,
            device_type::TPM_CRB if present => HANDOFF_MINOR_TPM,
            8 => 1,
            9 => 2,
            DEVICE_RTC_CMOS => HANDOFF_MINOR_RTC,
            DEVICE_COM2 => HANDOFF_MINOR_COM2,
            _ => 0,
        };
        if version_minor < required_minor {
            return Err(HandoffError::InvalidDeviceVersion {
                index,
                kind,
                version_minor,
            });
        }
        if kind == device_type::NVME {
            nvme_count += 1;
        }
        if seen[kind as usize]
            && !(version_minor == HANDOFF_MINOR_MULTI_NVME
                && kind == device_type::NVME
                && nvme_count <= 4)
        {
            return Err(HandoffError::DuplicateDeviceType { index, kind });
        }
        seen[kind as usize] = true;
        if flags & !0x3 != 0 {
            return Err(HandoffError::InvalidDeviceFlags { index, flags });
        }
        if irq_flags & !0x3 != 0 {
            return Err(HandoffError::InvalidDeviceIrqFlags {
                index,
                flags: irq_flags,
            });
        }
        if pio && !matches!(kind, 1 | 9 | DEVICE_RTC_CMOS | DEVICE_COM2)
            || present && matches!(kind, 1 | 9 | DEVICE_RTC_CMOS | DEVICE_COM2) && !pio
        {
            return Err(HandoffError::InvalidDeviceFlags { index, flags });
        }
        if (kind >= 8
            || (kind == device_type::TPM_CRB && version_minor == HANDOFF_MINOR_TPM)
            || (kind == device_type::DISPLAY && version_minor == HANDOFF_MINOR_FV_APP_GOP)
            || (kind == DEVICE_NVRAM
                && version_minor >= HANDOFF_MINOR_NVRAM
                && version_minor <= HANDOFF_MINOR_FV_APP_RT))
            && !present
        {
            return Err(HandoffError::RequiredDeviceNotPresent { index, kind });
        }
        if (!present && (base != 0 || length != 0))
            || (present
                && (length == 0
                    || if pio {
                        !range_within(base, length, 0x1_0000)
                    } else {
                        !range_within(base, length, 1 << 36)
                    }))
        {
            return Err(HandoffError::InvalidDeviceRange { index });
        }
        if kind == DEVICE_RTC_CMOS {
            let base_time = u64_at(bytes, at + 0x20);
            let reserved = u64_at(bytes, at + 0x28);
            if base != 0x70
                || length != 2
                || u32_at(bytes, at + 0x18) != NO_OWNER
                || irq_flags != 0
                || base_time > MAX_RTC_BASE_UNIX_SECONDS
                || reserved != 0
            {
                return Err(HandoffError::InvalidRtcBaseTime { index });
            }
        }
        if kind == DEVICE_NVRAM {
            let param1 = u64_at(bytes, at + 0x28);
            let valid_capabilities = if version_minor == HANDOFF_MINOR_SMP {
                param1 & !HANDOFF_NVRAM_FLAGS == 0
                    && (param0 == 2 || param1 == 0)
                    && (param1 & HANDOFF_NVRAM_FLAG_PKCS7_VERIFY == 0
                        || param1 & HANDOFF_NVRAM_FLAG_SECURE_BOOT != 0)
            } else {
                param1 == 0
            };
            if !valid_capabilities
                || if present {
                    base != NVRAM_BASE
                        || length != NVRAM_BYTES
                        || u32_at(bytes, at + 0x18) != NO_OWNER
                        || irq_flags != 0
                        || !(param0 <= 2 && param0 != 1)
                } else {
                    param0 != 0 || param1 != 0
                }
            {
                return Err(HandoffError::InvalidDeviceRange { index });
            }
        }
        if kind == DEVICE_COM2
            && (flags != 3
                || base != 0x2f8
                || length != 8
                || u32_at(bytes, at + 0x18) != 3
                || irq_flags != 0
                || param0 != 2
                || u64_at(bytes, at + 0x28) != 0)
        {
            return Err(HandoffError::InvalidDeviceRange { index });
        }
        if kind == device_type::TPM_CRB && present {
            tpm_present = true;
            if base != TPM_CRB_BASE
                || length != TPM_CRB_LEN
                || u32_at(bytes, at + 0x18) != NO_OWNER
                || irq_flags != 0
                || u64_at(bytes, at + 0x20) != 0
                || u64_at(bytes, at + 0x28) != 0
            {
                return Err(HandoffError::InvalidDeviceRange { index });
            }
        }
        index += 1;
    }
    let mut kind = 1;
    while kind <= 7 {
        if !seen[kind] {
            return Err(HandoffError::MissingDeviceType { kind: kind as u32 });
        }
        kind += 1;
    }
    if version_minor == 1 && !seen[8] {
        return Err(HandoffError::MissingDeviceType { kind: 8 });
    }
    if version_minor == 2 && !seen[9] {
        return Err(HandoffError::MissingDeviceType { kind: 9 });
    }
    if version_minor == 3 {
        if !seen[8] {
            return Err(HandoffError::MissingDeviceType { kind: 8 });
        }
        if !seen[9] {
            return Err(HandoffError::MissingDeviceType { kind: 9 });
        }
    }
    if version_minor == HANDOFF_MINOR_RTC && !seen[DEVICE_RTC_CMOS as usize] {
        return Err(HandoffError::MissingDeviceType {
            kind: DEVICE_RTC_CMOS,
        });
    }
    if (matches!(
        version_minor,
        HANDOFF_MINOR_FV_APP_RT | HANDOFF_MINOR_FV_APP_ACPI | HANDOFF_MINOR_TPM
    ) || tpm_present)
        && !seen[9]
    {
        return Err(HandoffError::MissingDeviceType { kind: 9 });
    }
    if version_minor == HANDOFF_MINOR_FV_APP_RT && !seen[DEVICE_RTC_CMOS as usize] {
        return Err(HandoffError::MissingDeviceType {
            kind: DEVICE_RTC_CMOS,
        });
    }
    if matches!(
        version_minor,
        HANDOFF_MINOR_FV_APP_BLK | HANDOFF_MINOR_FV_APP_FS
    ) && !seen[device_type::NVME as usize]
    {
        return Err(HandoffError::MissingDeviceType {
            kind: device_type::NVME,
        });
    }
    if version_minor == HANDOFF_MINOR_COM2 && !seen[DEVICE_COM2 as usize] {
        return Err(HandoffError::MissingDeviceType { kind: DEVICE_COM2 });
    }
    if version_minor >= HANDOFF_MINOR_MULTI_NVME && (nvme_count < 2 || nvme_count > 4) {
        return Err(HandoffError::InvalidDeviceCountForVersion {
            version_minor,
            count: count as u32,
        });
    }
    Ok(())
}

fn validate_header_fields(bytes: &[u8], version_minor: u16) -> Result<(), HandoffError> {
    let cpu_count = u32_at(bytes, 0x1C);
    let valid_cpu_count = if version_minor < HANDOFF_MINOR_SMP {
        cpu_count == 1
    } else {
        (1..=4).contains(&cpu_count)
    };
    if !valid_cpu_count {
        return Err(HandoffError::InvalidCpuCount(cpu_count));
    }
    let tsc_hz = u64_at(bytes, 0x20);
    if tsc_hz == 0 {
        return Err(HandoffError::InvalidTscFrequency(tsc_hz));
    }
    let serial_len = u16_at(bytes, 0x58);
    if serial_len > 64 {
        return Err(HandoffError::InvalidSerialLength(serial_len));
    }
    let serial_end = 0x60 + serial_len as usize;
    if bytes[0x60..serial_end]
        .iter()
        .any(|byte| !(0x20..=0x7E).contains(byte))
        || bytes[serial_end..0xA0].iter().any(|&byte| byte != 0)
    {
        return Err(HandoffError::InvalidSerial);
    }
    let flags = u32_at(bytes, 0x18);
    if flags != 0 {
        return Err(HandoffError::InvalidHeaderFlags(flags));
    }
    let board_profile = u32_at(bytes, 0x28);
    if board_profile != 1 {
        return Err(HandoffError::InvalidBoardProfile(board_profile));
    }
    for (offset, range) in [(0x2C, 0x2C..0x30), (0x5A, 0x5A..0x60)] {
        if bytes[range].iter().any(|&byte| byte != 0) {
            return Err(HandoffError::NonZeroHeaderReserved { offset });
        }
    }
    Ok(())
}

impl<'a> Handoff<'a> {
    // Shared framing checks for live boot and the freestanding ACPI carrier.
    const fn parse_wire(bytes: &'a [u8], supported_minor_max: u16) -> Result<Self, HandoffError> {
        if bytes.len() < HEADER_SIZE {
            return Err(HandoffError::TruncatedHeader);
        }
        let mut index = 0;
        while index < MAGIC.len() {
            if bytes[index] != MAGIC[index] {
                return Err(HandoffError::BadMagic);
            }
            index += 1;
        }
        let major = u16_at(bytes, 0x08);
        let minor = u16_at(bytes, 0x0A);
        if major != 1 {
            return Err(HandoffError::UnsupportedVersion { major, minor });
        }
        if minor > supported_minor_max || minor > HANDOFF_MINOR_MULTI_NVME {
            return Err(HandoffError::UnsupportedVersion { major, minor });
        }
        let header_size = u32_at(bytes, 0x0C);
        let expected_header = if minor >= HANDOFF_MINOR_COM2 {
            COM2_HEADER_SIZE
        } else if minor >= HANDOFF_MINOR_FV_APP_ACPI {
            ACPI_HEADER_SIZE
        } else if minor >= HANDOFF_MINOR_FV_APP {
            FV_APP_HEADER_SIZE
        } else {
            HEADER_SIZE
        };
        if header_size as usize != expected_header {
            return Err(HandoffError::InvalidHeaderSize(header_size));
        }
        let total_size = u32_at(bytes, 0x10);
        let total = total_size as usize;
        if total < expected_header
            || total > HANDOFF_WINDOW_SIZE
            || total > bytes.len()
            || total % 8 != 0
        {
            return Err(HandoffError::InvalidTotalSize(total_size));
        }
        // CRC is the first content check after validating the range it covers. Report corruption
        // uniformly before interpreting table metadata from the damaged block.
        let stored = u32_at(bytes, CRC_OFFSET);
        let contents = bytes.split_at(total).0;
        let computed = crc32_with_zeroed_field(contents);
        if stored != computed {
            return Err(HandoffError::BadCrc { stored, computed });
        }
        let region_offset = u32_at(bytes, 0x30);
        let region_count = u32_at(bytes, 0x34);
        let region_entry_size = u32_at(bytes, 0x38);
        if region_count == 0 || region_count > MAX_HANDOFF_REGIONS as u32 {
            return Err(HandoffError::InvalidTableCount {
                table: "region",
                count: region_count,
            });
        }
        if region_entry_size != 0x20 {
            return Err(HandoffError::InvalidTableEntrySize {
                table: "region",
                actual: region_entry_size,
            });
        }
        if region_offset % 8 != 0 {
            return Err(HandoffError::MisalignedOffset {
                table: "region",
                offset: region_offset,
            });
        }
        if !table_fits(
            region_offset,
            region_count,
            region_entry_size,
            expected_header,
            total,
        ) {
            return Err(HandoffError::TableOutOfBounds { table: "region" });
        }
        let device_offset = u32_at(bytes, 0x3C);
        let device_count = u32_at(bytes, 0x40);
        let device_entry_size = u32_at(bytes, 0x44);
        let valid_device_count = match minor {
            0 => device_count == 7,
            1 => device_count == 8,
            2 => device_count >= 8 && device_count <= 9,
            3 => device_count == 9,
            HANDOFF_MINOR_RTC => device_count >= 8 && device_count <= 10,
            HANDOFF_MINOR_FV_APP
            | HANDOFF_MINOR_FV_APP_VARS
            | HANDOFF_MINOR_NVRAM
            | HANDOFF_MINOR_FV_APP_RT
            | HANDOFF_MINOR_FV_APP_ACPI
            | HANDOFF_MINOR_FV_APP_GOP
            | HANDOFF_MINOR_PROTECTED_NVRAM
            | HANDOFF_MINOR_SECURE_BOOT
            | HANDOFF_MINOR_PKCS7
            | HANDOFF_MINOR_SMP => device_count >= 7 && device_count <= 10,
            HANDOFF_MINOR_COM2 => device_count >= 8 && device_count <= 11,
            HANDOFF_MINOR_MULTI_NVME => device_count >= 9 && device_count <= 14,
            HANDOFF_MINOR_FV_APP_BLK | HANDOFF_MINOR_FV_APP_FS | HANDOFF_MINOR_TPM => {
                device_count >= 8 && device_count <= 10
            }
            _ => false,
        };
        if !valid_device_count {
            return Err(HandoffError::InvalidDeviceCountForVersion {
                version_minor: minor,
                count: device_count,
            });
        }
        if device_entry_size != 0x30 {
            return Err(HandoffError::InvalidTableEntrySize {
                table: "device",
                actual: device_entry_size,
            });
        }
        if device_offset % 8 != 0 {
            return Err(HandoffError::MisalignedOffset {
                table: "device",
                offset: device_offset,
            });
        }
        if !table_fits(
            device_offset,
            device_count,
            device_entry_size,
            expected_header,
            total,
        ) {
            return Err(HandoffError::TableOutOfBounds { table: "device" });
        }
        let region_end = table_end(region_offset, region_count, region_entry_size);
        let device_end = table_end(device_offset, device_count, device_entry_size);
        if region_count != 0
            && device_count != 0
            && (region_offset as usize) < device_end
            && (device_offset as usize) < region_end
        {
            return Err(HandoffError::OverlappingTables);
        }
        Ok(Self {
            bytes: contents,
            version_minor: minor,
            tsc_hz: u64_at(bytes, 0x20),
            board_profile: u32_at(bytes, 0x28),
            fv_app: None,
            region_table_offset: region_offset as usize,
            region_count: region_count as usize,
            region_entry_size: region_entry_size as usize,
            device_table_offset: device_offset as usize,
            device_count: device_count as usize,
            device_entry_size: device_entry_size as usize,
        })
    }

    /// Validates the sealed block, including the regions, devices and header fields.
    pub fn parse(bytes: &'a [u8], supported_minor_max: u16) -> Result<Self, HandoffError> {
        let mut handoff = Self::parse_wire(bytes, supported_minor_max)?;
        let bytes = handoff.bytes;
        let minor = handoff.version_minor;
        validate_regions(
            bytes,
            handoff.region_table_offset,
            handoff.region_count,
            handoff.device_count,
            minor,
        )?;
        validate_devices(
            bytes,
            handoff.device_table_offset,
            handoff.device_count,
            minor,
        )?;
        validate_header_fields(bytes, minor)?;
        if minor >= HANDOFF_MINOR_MULTI_NVME {
            handoff.validate_multi_nvme()?;
        }
        let fv_app = if minor >= HANDOFF_MINOR_FV_APP {
            if u32_at(bytes, 0xA4) != 0 {
                return Err(HandoffError::NonZeroHeaderReserved { offset: 0xA4 });
            }
            match u32_at(bytes, 0xA0) {
                0 => None,
                1 => Some(FirmwareFvApp::Hello),
                2 => Some(FirmwareFvApp::Ebs),
                3 if minor >= HANDOFF_MINOR_FV_APP_VARS => Some(FirmwareFvApp::Vars),
                4 if minor >= HANDOFF_MINOR_FV_APP_RT => Some(FirmwareFvApp::Rt),
                5 if minor >= HANDOFF_MINOR_FV_APP_ACPI => Some(FirmwareFvApp::Acpi),
                6 if minor >= HANDOFF_MINOR_FV_APP_GOP => Some(FirmwareFvApp::Gop),
                7 if minor >= HANDOFF_MINOR_FV_APP_BLK => Some(FirmwareFvApp::Blk),
                8 if minor >= HANDOFF_MINOR_FV_APP_FS => Some(FirmwareFvApp::Fs),
                9 if minor >= HANDOFF_MINOR_TPM => Some(FirmwareFvApp::Tpm),
                10 if minor >= HANDOFF_MINOR_TPM => Some(FirmwareFvApp::Reboot),
                value => return Err(HandoffError::InvalidFvApp(value)),
            }
        } else {
            None
        };
        if minor == HANDOFF_MINOR_FV_APP_RT && fv_app != Some(FirmwareFvApp::Rt) {
            return Err(HandoffError::InvalidFvApp(u32_at(bytes, 0xA0)));
        }
        if minor == HANDOFF_MINOR_FV_APP_ACPI && fv_app != Some(FirmwareFvApp::Acpi) {
            return Err(HandoffError::InvalidFvApp(u32_at(bytes, 0xA0)));
        }
        if minor == HANDOFF_MINOR_FV_APP_GOP && fv_app != Some(FirmwareFvApp::Gop) {
            return Err(HandoffError::InvalidFvApp(u32_at(bytes, 0xA0)));
        }
        if minor == HANDOFF_MINOR_FV_APP_BLK && fv_app != Some(FirmwareFvApp::Blk) {
            return Err(HandoffError::InvalidFvApp(u32_at(bytes, 0xA0)));
        }
        if minor == HANDOFF_MINOR_FV_APP_FS && fv_app != Some(FirmwareFvApp::Fs) {
            return Err(HandoffError::InvalidFvApp(u32_at(bytes, 0xA0)));
        }
        if minor >= HANDOFF_MINOR_FV_APP_ACPI {
            let mhz = u32_at(bytes, 0xA8);
            if mhz == 0 || mhz > u16::MAX as u32 {
                return Err(HandoffError::InvalidVirtualCpuMHz(mhz));
            }
            if u32_at(bytes, 0xAC) != 0 {
                return Err(HandoffError::NonZeroHeaderReserved { offset: 0xAC });
            }
        }
        handoff.fv_app = fv_app;
        if minor >= HANDOFF_MINOR_NVRAM {
            handoff.validate_nvram_region()?;
        }
        if (HANDOFF_MINOR_PROTECTED_NVRAM..HANDOFF_MINOR_SMP).contains(&minor)
            && !handoff.protected_nvram()
        {
            return Err(HandoffError::InvalidBootReservation {
                kind: region_kind::NVRAM,
            });
        }
        if minor == HANDOFF_MINOR_TPM || handoff.tpm_crb_base().is_some() {
            handoff.validate_tpm_region()?;
        }
        if minor >= HANDOFF_MINOR_COM2 {
            let features = u32_at(bytes, 0xB0);
            if features & !(FEATURE_ENFORCE_PE | FEATURE_PKCS7_VERIFY) != 0
                || (features & FEATURE_PKCS7_VERIFY != 0 && features & FEATURE_ENFORCE_PE == 0)
                || (features & FEATURE_ENFORCE_PE != 0 && !handoff.protected_nvram())
            {
                return Err(HandoffError::InvalidHandoffFeatures(features));
            }
            if u32_at(bytes, 0xB4) != 0 {
                return Err(HandoffError::NonZeroHeaderReserved { offset: 0xB4 });
            }
        }
        Ok(handoff)
    }

    const fn validate_multi_nvme(&self) -> Result<(), HandoffError> {
        let fixed = [0xfc00_1000u64, 0xfc04_0000, 0xfc04_4000, 0xfc04_8000];
        let pci = [0xfc00_4000u64, 0xfc04_0000, 0xfc04_4000, 0xfc04_8000];
        let slots = [4u64, 8, 9, 10];
        let gsis = [16u32, 20, 21, 22];
        let mut ordinal = 0usize;
        let mut pci_profile = false;
        let mut extra_started = false;
        let mut i = 0usize;
        while i < self.device_count {
            let at = self.device_table_offset + i * self.device_entry_size;
            let kind = u32_at(self.bytes, at);
            if kind == device_type::NVME {
                if ordinal == 0 {
                    if i != 7 {
                        return Err(HandoffError::InvalidDeviceRange { index: i });
                    }
                    pci_profile = u64_at(self.bytes, at + 8) == pci[0];
                } else {
                    extra_started = true;
                }
                let base = if pci_profile {
                    pci[ordinal]
                } else {
                    fixed[ordinal]
                };
                let len = if pci_profile { 0x4000 } else { 0x2000 };
                let gsi = if pci_profile { gsis[ordinal] } else { NO_OWNER };
                let irq = if pci_profile { 3 } else { 0 };
                let param = if pci_profile { slots[ordinal] } else { 0 };
                if u32_at(self.bytes, at + 4) != 1
                    || u64_at(self.bytes, at + 8) != base
                    || u64_at(self.bytes, at + 16) != len
                    || u32_at(self.bytes, at + 24) != gsi
                    || u32_at(self.bytes, at + 28) != irq
                    || u64_at(self.bytes, at + 32) != param
                    || u64_at(self.bytes, at + 40) != 0
                {
                    return Err(HandoffError::InvalidDeviceRange { index: i });
                }
                if gsi != NO_OWNER {
                    let mut other = 0usize;
                    while other < self.device_count {
                        let other_at = self.device_table_offset + other * self.device_entry_size;
                        if other != i
                            && u32_at(self.bytes, other_at + 4) & 1 != 0
                            && u32_at(self.bytes, other_at + 24) == gsi
                        {
                            return Err(HandoffError::InvalidDeviceRange { index: i });
                        }
                        other += 1;
                    }
                }
                let mut matches = 0usize;
                let mut r = 0usize;
                while r < self.region_count {
                    let region = region_at(self.bytes, self.region_table_offset, r);
                    if region.owner == i as u32 {
                        if region.kind != region_kind::MMIO
                            || region.base != base
                            || region.length != len
                        {
                            return Err(HandoffError::InvalidBootReservation {
                                kind: region_kind::MMIO,
                            });
                        }
                        matches += 1;
                    }
                    r += 1;
                }
                if matches != 1 {
                    return Err(HandoffError::InvalidBootReservation {
                        kind: region_kind::MMIO,
                    });
                }
                ordinal += 1;
            } else if extra_started {
                return Err(HandoffError::InvalidDeviceRange { index: i });
            }
            i += 1;
        }
        Ok(())
    }

    /// Parses and validates the block for use as this board's firmware boot handoff.
    pub fn parse_for_boot(bytes: &'a [u8], supported_minor_max: u16) -> Result<Self, HandoffError> {
        let handoff = Self::parse(bytes, supported_minor_max)?;
        handoff.validate_boot_reservations()?;
        Ok(handoff)
    }

    pub(crate) fn regions(&self) -> impl Iterator<Item = RegionRecord> + '_ {
        (0..self.region_count).map(|index| region_at(self.bytes, self.region_table_offset, index))
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn fv_app(&self) -> Option<FirmwareFvApp> {
        self.fv_app
    }

    /// Available only in a block with the validated NVRAM device and region.
    pub fn nvram_base(&self) -> Option<u64> {
        self.nvram_owner().map(|_| NVRAM_BASE)
    }
    pub fn protected_nvram(&self) -> bool {
        self.nvram_owner().is_some_and(|index| {
            let at = self.device_table_offset + index as usize * self.device_entry_size;
            u64_at(self.bytes, at + 0x20) == 2
        })
    }

    fn nvram_capabilities(&self) -> u64 {
        self.nvram_owner().map_or(0, |index| {
            let at = self.device_table_offset + index as usize * self.device_entry_size;
            u64_at(self.bytes, at + 0x28)
        })
    }

    pub fn enforces_secure_boot(&self) -> bool {
        if self.version_minor >= HANDOFF_MINOR_COM2 {
            u32_at(self.bytes, 0xB0) & FEATURE_ENFORCE_PE != 0
        } else if self.version_minor >= HANDOFF_MINOR_SMP {
            self.nvram_capabilities() & HANDOFF_NVRAM_FLAG_SECURE_BOOT != 0
        } else {
            self.protected_nvram() && self.version_minor >= HANDOFF_MINOR_SECURE_BOOT
        }
    }

    pub fn supports_pkcs7_verify(&self) -> bool {
        if self.version_minor >= HANDOFF_MINOR_COM2 {
            u32_at(self.bytes, 0xB0) & FEATURE_PKCS7_VERIFY != 0
        } else if self.version_minor >= HANDOFF_MINOR_SMP {
            self.nvram_capabilities() & HANDOFF_NVRAM_FLAG_PKCS7_VERIFY != 0
        } else {
            self.protected_nvram() && self.version_minor >= HANDOFF_MINOR_PKCS7
        }
    }

    fn nvram_owner(&self) -> Option<u32> {
        self.present_device_owner(DEVICE_NVRAM)
    }

    fn present_device_owner(&self, kind: u32) -> Option<u32> {
        (0..self.device_count)
            .find(|&index| {
                let at = self.device_table_offset + index * self.device_entry_size;
                u32_at(self.bytes, at) == kind && u32_at(self.bytes, at + 4) & 1 != 0
            })
            .map(|index| index as u32)
    }

    pub fn tpm_crb_base(&self) -> Option<u64> {
        self.present_device_owner(device_type::TPM_CRB)
            .map(|_| TPM_CRB_BASE)
    }

    fn validate_tpm_region(&self) -> Result<(), HandoffError> {
        if let Some(owner) = self.present_device_owner(device_type::TPM_CRB)
            && self.regions().any(|region| {
                region.kind == region_kind::MMIO
                    && region.attrs == 0
                    && region.owner == owner
                    && region.base == TPM_CRB_BASE
                    && region.length == TPM_CRB_LEN
            })
        {
            return Ok(());
        }
        Err(HandoffError::InvalidBootReservation {
            kind: region_kind::MMIO,
        })
    }

    fn validate_nvram_region(&self) -> Result<(), HandoffError> {
        let mut regions = self
            .regions()
            .filter(|region| region.kind == region_kind::NVRAM);
        match (self.nvram_owner(), regions.next()) {
            (None, None) => Ok(()),
            (Some(owner), Some(region))
                if region.base == NVRAM_BASE
                    && region.length == NVRAM_BYTES
                    && region.owner == owner
                    && regions.next().is_none() =>
            {
                Ok(())
            }
            _ => Err(HandoffError::InvalidBootReservation {
                kind: region_kind::NVRAM,
            }),
        }
    }

    pub const fn version_minor(&self) -> u16 {
        self.version_minor
    }

    pub const fn tsc_hz(&self) -> u64 {
        self.tsc_hz
    }

    pub const fn board_profile(&self) -> u32 {
        self.board_profile
    }

    pub(crate) fn system_uuid(&self) -> &[u8; 16] {
        self.bytes[0x48..0x58].try_into().unwrap()
    }

    pub(crate) fn serial(&self) -> &[u8] {
        let length = u16_at(self.bytes, 0x58) as usize;
        &self.bytes[0x60..0x60 + length]
    }

    pub(crate) fn cpu_count(&self) -> u16 {
        u32_at(self.bytes, 0x1C) as u16
    }

    pub(crate) fn virtual_cpu_mhz(&self) -> u16 {
        if self.version_minor >= HANDOFF_MINOR_FV_APP_ACPI {
            u32_at(self.bytes, 0xA8) as u16
        } else {
            0
        }
    }

    pub const fn region_count(&self) -> usize {
        self.region_count
    }

    pub const fn device_count(&self) -> usize {
        self.device_count
    }

    /// Decode the validated handoff entries in wire order.
    pub const fn device_entries(&self) -> ([DeviceEntry; MAX_HANDOFF_DEVICES], usize) {
        decode_devices(
            self.bytes,
            self.device_table_offset,
            self.device_entry_size,
            self.device_count,
        )
    }

    /// Returns the decoded and validated fixed ACPI hardware entry, if present.
    pub fn acpi_fixed_hardware(&self) -> Result<Option<AcpiPmEntry>, ManifestError> {
        for index in 0..self.device_count {
            let at = self.device_table_offset + index * self.device_entry_size;
            if u32_at(self.bytes, at) != device_type::ACPI_PM {
                continue;
            }
            return AcpiPmEntry::from_entry(&DeviceEntry::read_at(self.bytes, at)).map(Some);
        }
        Ok(None)
    }

    /// Deterministic UTC Unix-seconds base time supplied by handoff v1.4, if present.
    pub fn rtc_base_unix_seconds(&self) -> Option<u64> {
        (0..self.device_count).find_map(|index| {
            let at = self.device_table_offset + index * self.device_entry_size;
            (u32_at(self.bytes, at) == DEVICE_RTC_CMOS).then(|| u64_at(self.bytes, at + 0x20))
        })
    }

    /// Checks the fixed boot reservations and the temporary page-table reservation against the
    /// board contract. The caller invokes this after parsing the block and before using its map.
    pub fn validate_boot_reservations(&self) -> Result<(), HandoffError> {
        self.check_reservation(7, 0x0010_0000, 0x1_0000)?;
        self.check_reservation(8, 0x0011_0000, 0x4_0000)?;
        self.check_reservation(9, 0x0020_0000, 0x40_0000)?;
        let page_tables = self.unique_reservation(10)?;
        let expected_pages =
            mapped_block_count(self.bytes, self.region_table_offset, self.region_count, 21)
                + mapped_block_count(self.bytes, self.region_table_offset, self.region_count, 30)
                + mapped_block_count(self.bytes, self.region_table_offset, self.region_count, 39)
                + 1;
        let expected_bytes = expected_pages * 0x1000;
        if page_tables.base != BOOT_PAGE_TABLES_GPA
            || page_tables.length != expected_bytes
            || page_tables.owner != NO_OWNER
        {
            return Err(HandoffError::InvalidBootPageTableSize {
                expected: expected_bytes,
                actual: page_tables.length,
            });
        }

        self.validate_acpi_reservations()
    }

    const fn unique_reservation(&self, kind: u32) -> Result<RegionRecord, HandoffError> {
        let mut found = None;
        let mut index = 0;
        while index < self.region_count {
            let region = region_at(self.bytes, self.region_table_offset, index);
            if region.kind == kind {
                if found.is_some() {
                    return Err(HandoffError::InvalidBootReservation { kind });
                }
                found = Some(region);
            }
            index += 1;
        }
        match found {
            Some(region) => Ok(region),
            None => Err(HandoffError::InvalidBootReservation { kind }),
        }
    }

    const fn check_reservation(
        &self,
        kind: u32,
        base: u64,
        length: u64,
    ) -> Result<(), HandoffError> {
        match self.unique_reservation(kind) {
            Ok(region)
                if region.base == base
                    && region.length == length
                    && region.attrs == 0
                    && region.owner == NO_OWNER =>
            {
                Ok(())
            }
            _ => Err(HandoffError::InvalidBootReservation { kind }),
        }
    }

    const fn validate_acpi_reservations(&self) -> Result<(), HandoffError> {
        let mut acpi_tables = 0;
        let mut acpi_nvs = 0;
        let mut index = 0;
        while index < self.region_count {
            match region_at(self.bytes, self.region_table_offset, index).kind {
                region_kind::ACPI_TABLES => acpi_tables += 1,
                region_kind::ACPI_NVS => acpi_nvs += 1,
                _ => {}
            }
            index += 1;
        }
        let mut index = 0;
        let mut acpi_device_present = false;
        while index < self.device_count {
            let at = self.device_table_offset + index * self.device_entry_size;
            if u32_at(self.bytes, at) == device_type::ACPI_PM && u32_at(self.bytes, at + 4) & 1 != 0
            {
                acpi_device_present = true;
            }
            index += 1;
        }
        if acpi_tables != acpi_device_present as usize || acpi_tables != acpi_nvs {
            return Err(HandoffError::InvalidAcpiReservations);
        }
        if acpi_device_present {
            use crate::acpi::blob::{
                ACPI_RECLAIM_END, ACPI_REGION_BASE, ACPI_REGION_END, FACS_ADDRESS,
            };
            if let Err(error) = self.check_reservation(
                region_kind::ACPI_TABLES,
                ACPI_REGION_BASE,
                ACPI_RECLAIM_END - ACPI_REGION_BASE,
            ) {
                return Err(error);
            }
            return self.check_reservation(
                region_kind::ACPI_NVS,
                FACS_ADDRESS,
                ACPI_REGION_END - FACS_ADDRESS,
            );
        }
        Ok(())
    }

    /// Read the sealed block for data-only ACPI compilation. Check the same
    /// wire framing, device ranges and ACPI reservations used by live boot.
    pub const fn acpi_blob_devices(
        bytes: &'a [u8],
    ) -> Result<([DeviceEntry; MAX_HANDOFF_DEVICES], usize), HandoffError> {
        let handoff = match Self::parse_wire(bytes, HANDOFF_MINOR_MAX) {
            Ok(handoff) => handoff,
            Err(error) => return Err(error),
        };
        if handoff.bytes.len() != bytes.len() {
            return Err(HandoffError::InvalidTotalSize(bytes.len() as u32));
        }
        if let Err(error) = validate_regions(
            bytes,
            handoff.region_table_offset,
            handoff.region_count,
            handoff.device_count,
            handoff.version_minor,
        ) {
            return Err(error);
        }
        if let Err(error) = validate_devices(
            bytes,
            handoff.device_table_offset,
            handoff.device_count,
            handoff.version_minor,
        ) {
            return Err(error);
        }
        match handoff.validate_acpi_reservations() {
            Ok(()) => Ok(handoff.device_entries()),
            Err(error) => Err(error),
        }
    }
}

const fn decode_devices(
    bytes: &[u8],
    offset: usize,
    entry_size: usize,
    count: usize,
) -> ([DeviceEntry; MAX_HANDOFF_DEVICES], usize) {
    let mut devices = [ABSENT_ENTRY; MAX_HANDOFF_DEVICES];
    let mut index = 0;
    while index < count {
        devices[index] = DeviceEntry::read_at(bytes, offset + index * entry_size);
        index += 1;
    }
    (devices, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let region_offset = HEADER_SIZE;
        let device_offset = region_offset + 0x20;
        let total_size = device_offset + 7 * 0x30;
        let mut b = vec![0u8; total_size];
        b[..8].copy_from_slice(MAGIC);
        b[0x08..0x0A].copy_from_slice(&1u16.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&0u16.to_le_bytes());
        b[0x0C..0x10].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        b[0x10..0x14].copy_from_slice(&(total_size as u32).to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&1u32.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&1_000_000_000u64.to_le_bytes());
        b[0x28..0x2C].copy_from_slice(&1u32.to_le_bytes());
        b[0x30..0x34].copy_from_slice(&(region_offset as u32).to_le_bytes());
        b[0x34..0x38].copy_from_slice(&1u32.to_le_bytes());
        b[0x38..0x3C].copy_from_slice(&0x20u32.to_le_bytes());
        b[0x3C..0x40].copy_from_slice(&(device_offset as u32).to_le_bytes());
        b[0x40..0x44].copy_from_slice(&7u32.to_le_bytes());
        b[0x44..0x48].copy_from_slice(&0x30u32.to_le_bytes());
        b[region_offset..region_offset + 4].copy_from_slice(&1u32.to_le_bytes());
        b[region_offset + 16..region_offset + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        b[region_offset + 24..region_offset + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        for index in 0..7 {
            let at = device_offset + index * 0x30;
            b[at..at + 4].copy_from_slice(&((index + 1) as u32).to_le_bytes());
        }
        let crc = crc32_with_zeroed_field(&b);
        b[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&crc.to_le_bytes());
        b
    }

    fn seal(bytes: &mut [u8]) {
        let crc = crc32_with_zeroed_field(bytes);
        bytes[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&crc.to_le_bytes());
    }

    #[test]
    fn v19_binds_acpi_metadata_and_offline_devices_to_the_same_handoff() {
        const BLOCK: &[u8] = include_bytes!("../../../tests/fixtures/firmware/acpi_handoff.bin");
        let boot = Handoff::parse_for_boot(BLOCK, HANDOFF_MINOR_MAX).unwrap();
        assert_eq!(boot.fv_app(), Some(FirmwareFvApp::Acpi));
        assert_eq!(boot.nvram_base(), None);
        assert_eq!(boot.virtual_cpu_mhz(), 1000);
        assert_eq!(Handoff::acpi_blob_devices(BLOCK), Ok(boot.device_entries()));

        let mut corrupt = BLOCK.to_vec();
        corrupt[0xA8] ^= 1;
        assert!(matches!(
            Handoff::acpi_blob_devices(&corrupt),
            Err(HandoffError::BadCrc { .. })
        ));
        corrupt[0xA8..0xAC].fill(0);
        seal(&mut corrupt);
        assert_eq!(
            Handoff::parse(&corrupt, HANDOFF_MINOR_MAX),
            Err(HandoffError::InvalidVirtualCpuMHz(0))
        );
        let mut corrupt = BLOCK.to_vec();
        corrupt.push(0);
        assert!(matches!(
            Handoff::acpi_blob_devices(&corrupt),
            Err(HandoffError::InvalidTotalSize(_))
        ));
    }

    fn sample_with_two_regions() -> Vec<u8> {
        let mut b = sample();
        let old_device_offset = HEADER_SIZE + 0x20;
        let new_device_offset = old_device_offset + 0x20;
        b.resize(b.len() + 0x20, 0);
        b.copy_within(
            old_device_offset..old_device_offset + 7 * 0x30,
            new_device_offset,
        );
        let total_size = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total_size.to_le_bytes());
        b[0x34..0x38].copy_from_slice(&2u32.to_le_bytes());
        b[0x3C..0x40].copy_from_slice(&(new_device_offset as u32).to_le_bytes());
        let second = old_device_offset;
        b[second..second + 4].copy_from_slice(&1u32.to_le_bytes());
        b[second + 8..second + 16].copy_from_slice(&0u64.to_le_bytes());
        b[second + 16..second + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        b[second + 24..second + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        seal(&mut b);
        b
    }

    fn sample_minor1() -> Vec<u8> {
        let mut b = sample();
        let device_offset = u32_at(&b, 0x3C) as usize;
        b.resize(b.len() + 0x30, 0);
        let total_size = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total_size.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&1u16.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&8u32.to_le_bytes());
        let extension = device_offset + 7 * 0x30;
        b[extension..extension + 4].copy_from_slice(&8u32.to_le_bytes());
        b[extension + 4..extension + 8].copy_from_slice(&1u32.to_le_bytes());
        b[extension + 8..extension + 16].copy_from_slice(&0xFC00_1000u64.to_le_bytes());
        b[extension + 16..extension + 24].copy_from_slice(&0x2000u64.to_le_bytes());
        seal(&mut b);
        b
    }

    fn sample_multi_nvme(count: usize, pci: bool, com2: bool) -> Vec<u8> {
        let mut b = sample_minor_com2();
        let old_device = u32_at(&b, 0x3c) as usize;
        b.splice(old_device..old_device, vec![0u8; count * 0x20]);
        let device = old_device + count * 0x20;
        b[0x3c..0x40].copy_from_slice(&(device as u32).to_le_bytes());
        b[0x34..0x38].copy_from_slice(&((count + 1) as u32).to_le_bytes());
        if !com2 {
            b.truncate(device + 7 * 0x30);
        } else {
            let record = b[device + 7 * 0x30..device + 8 * 0x30].to_vec();
            b[device + 7 * 0x30..device + 8 * 0x30].fill(0);
            b.extend_from_slice(&record);
        }
        b.resize(device + (7 + count + usize::from(com2)) * 0x30, 0);
        let bases = if pci {
            [0xfc00_4000u64, 0xfc04_0000, 0xfc04_4000, 0xfc04_8000]
        } else {
            [0xfc00_1000u64, 0xfc04_0000, 0xfc04_4000, 0xfc04_8000]
        };
        let slots = [4u64, 8, 9, 10];
        let gsis = [16u32, 20, 21, 22];
        let len = if pci { 0x4000u64 } else { 0x2000u64 };
        for i in 0..count {
            let index = if i == 0 { 7 } else { 7 + i + usize::from(com2) };
            let at = device + index * 0x30;
            b[at..at + 4].copy_from_slice(&8u32.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&bases[i].to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&len.to_le_bytes());
            b[at + 24..at + 28]
                .copy_from_slice(&(if pci { gsis[i] } else { NO_OWNER }).to_le_bytes());
            b[at + 28..at + 32].copy_from_slice(&(if pci { 3u32 } else { 0 }).to_le_bytes());
            b[at + 32..at + 40].copy_from_slice(&(if pci { slots[i] } else { 0 }).to_le_bytes());
            let r = old_device + i * 0x20;
            b[r..r + 4].copy_from_slice(&region_kind::MMIO.to_le_bytes());
            b[r + 8..r + 16].copy_from_slice(&bases[i].to_le_bytes());
            b[r + 16..r + 24].copy_from_slice(&len.to_le_bytes());
            b[r + 24..r + 28].copy_from_slice(&(index as u32).to_le_bytes());
        }
        b[0x0a..0x0c].copy_from_slice(&HANDOFF_MINOR_MULTI_NVME.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&((7 + count + usize::from(com2)) as u32).to_le_bytes());
        let total = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total.to_le_bytes());
        seal(&mut b);
        b
    }

    #[test]
    fn v20_multi_nvme_validation() {
        for count in 2..=4 {
            for pci in [false, true] {
                for com2 in [false, true] {
                    let b = sample_multi_nvme(count, pci, com2);
                    let parsed = Handoff::parse(&b, HANDOFF_MINOR_MULTI_NVME).unwrap();
                    assert_eq!(parsed.device_count(), 7 + count + usize::from(com2));
                    assert_eq!(parsed.device_entries().1, parsed.device_count());
                    assert_eq!(
                        Handoff::parse(&b, HANDOFF_MINOR_MAX).is_ok(),
                        cfg!(feature = "s8-20-nvme-fixture")
                    );
                }
            }
        }
        let good = sample_multi_nvme(3, true, true);
        let dev = u32_at(&good, 0x3c) as usize;
        let reg = u32_at(&good, 0x30) as usize + 0x20;
        for (offset, value) in [
            (dev + 9 * 0x30 + 32, 9u8),
            (dev + 9 * 0x30 + 24, 16),
            (dev + 9 * 0x30 + 8, 1),
            (reg + 24, 8),
            (0xb0, 2),
            (0xb4, 1),
            (dev + 9 * 0x30, 11),
        ] {
            let mut bad = good.clone();
            bad[offset] = value;
            seal(&mut bad);
            assert!(
                Handoff::parse(&bad, HANDOFF_MINOR_MULTI_NVME).is_err(),
                "offset {offset:x}"
            );
        }
        let mut reserved_18 = good.clone();
        reserved_18[0x0a..0x0c].copy_from_slice(&18u16.to_le_bytes());
        seal(&mut reserved_18);
        assert!(Handoff::parse(&reserved_18, HANDOFF_MINOR_MULTI_NVME).is_err());
        let mut one = sample_multi_nvme(2, false, false);
        let dev = u32_at(&one, 0x3c) as usize;
        one[dev + 8 * 0x30..dev + 8 * 0x30 + 4].copy_from_slice(&10u32.to_le_bytes());
        seal(&mut one);
        assert!(Handoff::parse(&one, HANDOFF_MINOR_MULTI_NVME).is_err());
    }

    fn sample_minor4() -> Vec<u8> {
        let mut b = sample();
        let device_offset = u32_at(&b, 0x3C) as usize;
        b.resize(b.len() + 0x30, 0);
        let total_size = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total_size.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&HANDOFF_MINOR_RTC.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&8u32.to_le_bytes());
        let rtc = device_offset + 7 * 0x30;
        b[rtc..rtc + 4].copy_from_slice(&DEVICE_RTC_CMOS.to_le_bytes());
        b[rtc + 4..rtc + 8].copy_from_slice(&3u32.to_le_bytes());
        b[rtc + 8..rtc + 16].copy_from_slice(&0x70u64.to_le_bytes());
        b[rtc + 16..rtc + 24].copy_from_slice(&2u64.to_le_bytes());
        b[rtc + 0x18..rtc + 0x1C].copy_from_slice(&NO_OWNER.to_le_bytes());
        b[rtc + 0x20..rtc + 0x28].copy_from_slice(&1_700_000_000u64.to_le_bytes());
        seal(&mut b);
        b
    }

    fn sample_smp_minor(minor: u16, cpu_count: u32) -> Vec<u8> {
        let mut b = sample();
        b.splice(
            HEADER_SIZE..HEADER_SIZE,
            [0; ACPI_HEADER_SIZE - HEADER_SIZE],
        );
        let region_offset = ACPI_HEADER_SIZE;
        let device_offset = region_offset + 0x20;
        let total_size = b.len() as u32;
        b[0x0A..0x0C].copy_from_slice(&minor.to_le_bytes());
        b[0x0C..0x10].copy_from_slice(&(ACPI_HEADER_SIZE as u32).to_le_bytes());
        b[0x10..0x14].copy_from_slice(&total_size.to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&cpu_count.to_le_bytes());
        b[0xA8..0xAC].copy_from_slice(&1000u32.to_le_bytes());
        b[0x30..0x34].copy_from_slice(&(region_offset as u32).to_le_bytes());
        b[0x3C..0x40].copy_from_slice(&(device_offset as u32).to_le_bytes());
        seal(&mut b);
        b
    }

    fn sample_minor_com2() -> Vec<u8> {
        let mut b = sample();
        b.splice(HEADER_SIZE..HEADER_SIZE, [0u8; 0x18]);
        let region = u32_at(&b, 0x30) + 0x18;
        b[0x30..0x34].copy_from_slice(&region.to_le_bytes());
        let device_offset = u32_at(&b, 0x3c) as usize + 0x18;
        b[0x3c..0x40].copy_from_slice(&(device_offset as u32).to_le_bytes());
        b.resize(b.len() + 0x30, 0);
        let com2 = device_offset + 7 * 0x30;
        b[com2..com2 + 4].copy_from_slice(&DEVICE_COM2.to_le_bytes());
        b[com2 + 4..com2 + 8].copy_from_slice(&3u32.to_le_bytes());
        b[com2 + 8..com2 + 16].copy_from_slice(&0x2f8u64.to_le_bytes());
        b[com2 + 16..com2 + 24].copy_from_slice(&8u64.to_le_bytes());
        b[com2 + 0x18..com2 + 0x1c].copy_from_slice(&3u32.to_le_bytes());
        b[com2 + 0x20..com2 + 0x28].copy_from_slice(&2u64.to_le_bytes());
        b[0x0a..0x0c].copy_from_slice(&HANDOFF_MINOR_COM2.to_le_bytes());
        b[0x0c..0x10].copy_from_slice(&(COM2_HEADER_SIZE as u32).to_le_bytes());
        b[0xa8..0xac].copy_from_slice(&1_000u32.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&8u32.to_le_bytes());
        let total = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total.to_le_bytes());
        seal(&mut b);
        b
    }

    fn sample_minor_com2_with_protected_nvram(features: u32) -> Vec<u8> {
        let mut b = sample_minor_com2();
        let old_device_table = u32_at(&b, 0x3c) as usize;
        b.splice(old_device_table..old_device_table, [0u8; 0x20]);
        let nvram_region = old_device_table;
        let device_table = old_device_table + 0x20;
        let nvram_device = device_table + 4 * 0x30;
        b[0x3c..0x40].copy_from_slice(&(device_table as u32).to_le_bytes());
        b[0x34..0x38].copy_from_slice(&2u32.to_le_bytes());
        b[nvram_region..nvram_region + 4].copy_from_slice(&region_kind::NVRAM.to_le_bytes());
        b[nvram_region + 8..nvram_region + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
        b[nvram_region + 16..nvram_region + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
        b[nvram_region + 24..nvram_region + 28].copy_from_slice(&4u32.to_le_bytes());
        b[nvram_device + 4..nvram_device + 8].copy_from_slice(&1u32.to_le_bytes());
        b[nvram_device + 8..nvram_device + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
        b[nvram_device + 16..nvram_device + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
        b[nvram_device + 0x18..nvram_device + 0x1c].copy_from_slice(&NO_OWNER.to_le_bytes());
        b[nvram_device + 0x20..nvram_device + 0x28].copy_from_slice(&2u64.to_le_bytes());
        b[0xB0..0xB4].copy_from_slice(&features.to_le_bytes());
        let total = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total.to_le_bytes());
        seal(&mut b);
        b
    }

    #[test]
    fn v19_com2_is_opt_in_versioned_and_preserves_older_handoff() {
        let legacy = sample();
        assert_eq!(
            Handoff::parse(&legacy, HANDOFF_MINOR_MAX)
                .unwrap()
                .device_count(),
            7
        );

        let com2 = sample_minor_com2();
        let parsed = Handoff::parse(&com2, HANDOFF_MINOR_MAX).unwrap();
        assert_eq!(parsed.device_count(), 8);
        assert!(!parsed.enforces_secure_boot());
        assert!(!parsed.supports_pkcs7_verify());
        assert_eq!(parsed.device_entries().1, 8);

        let mut legacy_stage11 = com2.clone();
        legacy_stage11[0x0a..0x0c].copy_from_slice(&17u16.to_le_bytes());
        seal(&mut legacy_stage11);
        assert_eq!(
            Handoff::parse(&legacy_stage11, HANDOFF_MINOR_MAX),
            Err(HandoffError::InvalidHeaderSize(COM2_HEADER_SIZE as u32))
        );

        let mut bad_gsi = com2.clone();
        let com2_record = u32_at(&bad_gsi, 0x3c) as usize + 7 * 0x30;
        bad_gsi[com2_record + 0x18..com2_record + 0x1c].copy_from_slice(&NO_OWNER.to_le_bytes());
        seal(&mut bad_gsi);
        assert_eq!(
            Handoff::parse(&bad_gsi, HANDOFF_MINOR_MAX),
            Err(HandoffError::InvalidDeviceRange { index: 7 })
        );
        assert_eq!(
            Handoff::parse(&com2, HANDOFF_MINOR_PKCS7),
            Err(HandoffError::UnsupportedVersion {
                major: 1,
                minor: HANDOFF_MINOR_COM2,
            })
        );

        let mut malformed = com2.clone();
        let at = u32_at(&malformed, 0x3c) as usize + 7 * 0x30;
        malformed[at + 8] ^= 1;
        seal(&mut malformed);
        assert_eq!(
            Handoff::parse(&malformed, HANDOFF_MINOR_MAX),
            Err(HandoffError::InvalidDeviceRange { index: 7 })
        );

        let mut duplicate = com2;
        let com2 = u32_at(&duplicate, 0x3c) as usize + 7 * 0x30;
        let record = duplicate[com2..com2 + 0x30].to_vec();
        duplicate.extend_from_slice(&record);
        let total = duplicate.len() as u32;
        duplicate[0x10..0x14].copy_from_slice(&total.to_le_bytes());
        duplicate[0x40..0x44].copy_from_slice(&9u32.to_le_bytes());
        seal(&mut duplicate);
        assert_eq!(
            Handoff::parse(&duplicate, HANDOFF_MINOR_MAX),
            Err(HandoffError::DuplicateDeviceType {
                index: 8,
                kind: DEVICE_COM2
            })
        );

        for features in [FEATURE_PKCS7_VERIFY, 4] {
            let malformed = sample_minor_com2_with_protected_nvram(features);
            let expected = HandoffError::InvalidHandoffFeatures(features);
            assert_eq!(Handoff::parse(&malformed, HANDOFF_MINOR_MAX), Err(expected));
        }
        let mut pe_without_protected_nvram =
            sample_minor_com2_with_protected_nvram(FEATURE_ENFORCE_PE);
        let nvram_device = u32_at(&pe_without_protected_nvram, 0x3c) as usize + 4 * 0x30;
        pe_without_protected_nvram[nvram_device + 0x20..nvram_device + 0x28]
            .copy_from_slice(&0u64.to_le_bytes());
        seal(&mut pe_without_protected_nvram);
        assert_eq!(
            Handoff::parse(&pe_without_protected_nvram, HANDOFF_MINOR_MAX),
            Err(HandoffError::InvalidHandoffFeatures(FEATURE_ENFORCE_PE))
        );

        let pe_only_bytes = sample_minor_com2_with_protected_nvram(FEATURE_ENFORCE_PE);
        let pe_only = Handoff::parse(&pe_only_bytes, HANDOFF_MINOR_MAX).unwrap();
        assert!(pe_only.enforces_secure_boot());
        assert!(!pe_only.supports_pkcs7_verify());
        let pkcs7_bytes =
            sample_minor_com2_with_protected_nvram(FEATURE_ENFORCE_PE | FEATURE_PKCS7_VERIFY);
        let pkcs7 = Handoff::parse(&pkcs7_bytes, HANDOFF_MINOR_MAX).unwrap();
        assert!(pkcs7.enforces_secure_boot());
        assert!(pkcs7.supports_pkcs7_verify());

        let mut reserved = sample_minor_com2();
        reserved[0xB4] = 1;
        seal(&mut reserved);
        assert_eq!(
            Handoff::parse(&reserved, HANDOFF_MINOR_MAX),
            Err(HandoffError::NonZeroHeaderReserved { offset: 0xB4 })
        );
    }

    fn sample_board_map(acpi: bool) -> Vec<u8> {
        let mut regions: Vec<(u32, u64, u64)> = Vec::new();
        if acpi {
            regions.extend([
                (1u32, 0, 0xE_0000),
                (11, 0xE_0000, 0xF000),
                (12, 0xE_F000, 0x1000),
                (1, 0xF_0000, 0x1_0000),
            ]);
        } else {
            regions.push((1u32, 0, 0x10_0000));
        }
        regions.extend([
            (7, 0x10_0000, 0x1_0000),
            (8, 0x11_0000, 0x4_0000),
            (1, 0x15_0000, 0xB_0000),
            (9, 0x20_0000, 0x40_0000),
            (10, 0x60_0000, 0x4_3000),
            (1, 0x64_3000, 128 * 1024 * 1024 - 0x64_3000),
        ]);
        let device_count = if acpi { 8 } else { 7 };
        let region_offset = HEADER_SIZE;
        let device_offset = region_offset + regions.len() * 0x20;
        let total = device_offset + device_count * 0x30;
        let mut b = vec![0u8; total];
        b[..8].copy_from_slice(MAGIC);
        b[0x08..0x0A].copy_from_slice(&1u16.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&(if acpi { 2u16 } else { 0u16 }).to_le_bytes());
        b[0x0C..0x10].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        b[0x10..0x14].copy_from_slice(&(total as u32).to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&1u32.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&1_000_000_000u64.to_le_bytes());
        b[0x28..0x2C].copy_from_slice(&1u32.to_le_bytes());
        b[0x30..0x34].copy_from_slice(&(region_offset as u32).to_le_bytes());
        b[0x34..0x38].copy_from_slice(&(regions.len() as u32).to_le_bytes());
        b[0x38..0x3C].copy_from_slice(&0x20u32.to_le_bytes());
        b[0x3C..0x40].copy_from_slice(&(device_offset as u32).to_le_bytes());
        b[0x40..0x44].copy_from_slice(&(device_count as u32).to_le_bytes());
        b[0x44..0x48].copy_from_slice(&0x30u32.to_le_bytes());
        for (index, (kind, base, length)) in regions.iter().enumerate() {
            let at = region_offset + index * 0x20;
            b[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&base.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&length.to_le_bytes());
            b[at + 24..at + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        }
        for index in 0..7 {
            let at = device_offset + index * 0x30;
            b[at..at + 4].copy_from_slice(&((index + 1) as u32).to_le_bytes());
        }
        if acpi {
            let at = device_offset + 7 * 0x30;
            b[at..at + 4].copy_from_slice(&9u32.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&3u32.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&0x600u64.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&0x10u64.to_le_bytes());
            b[at + 0x18..at + 0x1C].copy_from_slice(&9u32.to_le_bytes());
            b[at + 0x1C..at + 0x20].copy_from_slice(&3u32.to_le_bytes());
        }
        seal(&mut b);
        b
    }

    fn sample_producer_handoff(minor: u16, cpu_count: u32, nvram: Option<(u64, u64)>) -> Vec<u8> {
        let source = sample_board_map(false);
        let source_region_offset = u32_at(&source, 0x30) as usize;
        let source_region_count = u32_at(&source, 0x34) as usize;
        let source_device_offset = u32_at(&source, 0x3C) as usize;
        let header_size = if minor >= HANDOFF_MINOR_FV_APP_ACPI {
            ACPI_HEADER_SIZE
        } else if minor >= HANDOFF_MINOR_FV_APP {
            FV_APP_HEADER_SIZE
        } else {
            HEADER_SIZE
        };
        let mut regions: Vec<(u64, [u8; 0x20])> = (0..source_region_count)
            .map(|index| {
                let at = source_region_offset + index * 0x20;
                let mut entry = [0; 0x20];
                entry.copy_from_slice(&source[at..at + 0x20]);
                (u64_at(&entry, 8), entry)
            })
            .collect();
        if nvram.is_some() {
            let mut entry = [0; 0x20];
            entry[0..4].copy_from_slice(&region_kind::NVRAM.to_le_bytes());
            entry[8..16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
            entry[16..24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
            entry[24..28].copy_from_slice(&4u32.to_le_bytes());
            regions.push((NVRAM_BASE, entry));
            regions.sort_by_key(|(base, _)| *base);
        }

        let region_offset = header_size;
        let device_offset = region_offset + regions.len() * 0x20;
        let device_count = u32_at(&source, 0x40) as usize;
        let total_size = device_offset + device_count * 0x30;
        let mut block = vec![0; total_size];
        block[..HEADER_SIZE].copy_from_slice(&source[..HEADER_SIZE]);
        block[0x0A..0x0C].copy_from_slice(&minor.to_le_bytes());
        block[0x0C..0x10].copy_from_slice(&(header_size as u32).to_le_bytes());
        block[0x10..0x14].copy_from_slice(&(total_size as u32).to_le_bytes());
        block[0x1C..0x20].copy_from_slice(&cpu_count.to_le_bytes());
        block[0x30..0x34].copy_from_slice(&(region_offset as u32).to_le_bytes());
        block[0x34..0x38].copy_from_slice(&(regions.len() as u32).to_le_bytes());
        block[0x3C..0x40].copy_from_slice(&(device_offset as u32).to_le_bytes());
        if minor >= HANDOFF_MINOR_FV_APP {
            block[0xA0..0xA8].fill(0);
        }
        if minor >= HANDOFF_MINOR_FV_APP_ACPI {
            block[0xA8..0xAC].copy_from_slice(&1000u32.to_le_bytes());
        }
        for (index, (_, entry)) in regions.iter().enumerate() {
            let at = region_offset + index * 0x20;
            block[at..at + 0x20].copy_from_slice(entry);
        }
        block[device_offset..device_offset + device_count * 0x30]
            .copy_from_slice(&source[source_device_offset..]);
        if let Some((param0, param1)) = nvram {
            let at = device_offset + 4 * 0x30;
            block[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
            block[at + 8..at + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
            block[at + 16..at + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
            block[at + 0x18..at + 0x1C].copy_from_slice(&NO_OWNER.to_le_bytes());
            block[at + 0x20..at + 0x28].copy_from_slice(&param0.to_le_bytes());
            block[at + 0x28..at + 0x30].copy_from_slice(&param1.to_le_bytes());
        }
        let page_table_bytes = (mapped_block_count(&block, region_offset, regions.len(), 21)
            + mapped_block_count(&block, region_offset, regions.len(), 30)
            + mapped_block_count(&block, region_offset, regions.len(), 39)
            + 1)
            * 0x1000;
        let page_tables = (0..regions.len())
            .map(|index| region_offset + index * 0x20)
            .find(|&at| u32_at(&block, at) == region_kind::BOOT_PAGE_TABLES)
            .unwrap();
        let old_page_table_bytes = u64_at(&block, page_tables + 16);
        block[page_tables + 16..page_tables + 24].copy_from_slice(&page_table_bytes.to_le_bytes());
        let following_ram = page_tables + 0x20;
        if u32_at(&block, following_ram) == region_kind::RAM {
            let base = u64_at(&block, following_ram + 8);
            let end = base + u64_at(&block, following_ram + 16);
            let new_base = base + page_table_bytes - old_page_table_bytes;
            block[following_ram + 8..following_ram + 16].copy_from_slice(&new_base.to_le_bytes());
            block[following_ram + 16..following_ram + 24]
                .copy_from_slice(&(end - new_base).to_le_bytes());
        }
        seal(&mut block);
        block
    }

    fn sample_sparse_board_map() -> Vec<u8> {
        use std::collections::BTreeSet;

        const LOW_END: u64 = 0xF400_0000;
        let mapped = [
            (0u64, LOW_END),
            (0xF400_0000, 0x0240_0000),
            (0xF800_0000, 0x0240_0000),
            (0xFC00_0000, 0x1000),
            (0xFEC0_0000, 0x1000),
            (0xFEE0_0000, 0x1000),
            (0xFFC0_0000, 0x0040_0000),
            (0x1_0000_0000, 0x0800_0000),
        ];
        let mut pt = BTreeSet::new();
        let mut pd = BTreeSet::new();
        let mut pdpt = BTreeSet::new();
        for (base, length) in mapped {
            let end = base + length - 1;
            pt.extend(base >> 21..=end >> 21);
            pd.extend(base >> 30..=end >> 30);
            pdpt.extend(base >> 39..=end >> 39);
        }
        let page_table_bytes = (pt.len() + pd.len() + pdpt.len() + 1) as u64 * 0x1000;
        let mut regions: Vec<(u32, u64, u64, u32, u32)> = vec![
            (1u32, 0, 0x10_0000, 0, u32::MAX),
            (7, 0x10_0000, 0x1_0000, 0, u32::MAX),
            (8, 0x11_0000, 0x4_0000, 0, u32::MAX),
            (1, 0x15_0000, 0xB_0000, 0, u32::MAX),
            (9, 0x20_0000, 0x40_0000, 0, u32::MAX),
            (10, 0x60_0000, page_table_bytes, 0, u32::MAX),
            (
                1,
                0x60_0000 + page_table_bytes,
                LOW_END - (0x60_0000 + page_table_bytes),
                0,
                u32::MAX,
            ),
            (6, 0xF400_0000, 0x0240_0000, 1, 3),
            (6, 0xF800_0000, 0x0240_0000, 0, 3),
            (3, 0xFC00_0000, 0x1000, 0, 3),
            (2, 0xFC00_3000, 0x1000, 0, u32::MAX),
            (3, 0xFEC0_0000, 0x1000, 0, 2),
            (3, 0xFEE0_0000, 0x1000, 0, 1),
            (4, 0xFFC0_0000, 0x0040_0000, 0, u32::MAX),
            (1, 0x1_0000_0000, 0x0800_0000, 0, u32::MAX),
        ];
        regions.sort_by_key(|region| region.1);
        let region_offset = HEADER_SIZE;
        let device_offset = region_offset + regions.len() * 0x20;
        let total = device_offset + 7 * 0x30;
        let mut b = vec![0u8; total];
        b[..8].copy_from_slice(MAGIC);
        b[0x08..0x0A].copy_from_slice(&1u16.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&0u16.to_le_bytes());
        b[0x0C..0x10].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        b[0x10..0x14].copy_from_slice(&(total as u32).to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&1u32.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&1_000_000_000u64.to_le_bytes());
        b[0x28..0x2C].copy_from_slice(&1u32.to_le_bytes());
        b[0x30..0x34].copy_from_slice(&(region_offset as u32).to_le_bytes());
        b[0x34..0x38].copy_from_slice(&(regions.len() as u32).to_le_bytes());
        b[0x38..0x3C].copy_from_slice(&0x20u32.to_le_bytes());
        b[0x3C..0x40].copy_from_slice(&(device_offset as u32).to_le_bytes());
        b[0x40..0x44].copy_from_slice(&7u32.to_le_bytes());
        b[0x44..0x48].copy_from_slice(&0x30u32.to_le_bytes());
        for (index, (kind, base, length, attrs, owner)) in regions.iter().enumerate() {
            let at = region_offset + index * 0x20;
            b[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&attrs.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&base.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&length.to_le_bytes());
            b[at + 24..at + 28].copy_from_slice(&owner.to_le_bytes());
        }
        for index in 0..7 {
            let at = device_offset + index * 0x30;
            b[at..at + 4].copy_from_slice(&((index + 1) as u32).to_le_bytes());
        }
        for (kind, base, length) in [
            (2usize, 0xFEE0_0000u64, 0x1000u64),
            (3, 0xFEC0_0000, 0x1000),
            (4, 0xFC00_0000, 0x1000),
        ] {
            let at = device_offset + (kind - 1) * 0x30;
            b[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&base.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&length.to_le_bytes());
        }
        seal(&mut b);
        b
    }

    #[test]
    fn parses_canonical_v1_tables_and_checks_crc() {
        let b = sample();
        let parsed = Handoff::parse(&b, 2).unwrap();
        assert_eq!(parsed.region_count, 1);
        assert_eq!(parsed.device_count, 7);
        assert_eq!(parsed.device_entry_size, 0x30);
        assert_eq!(parsed.bytes().len(), b.len());
    }

    #[test]
    fn validates_the_v15_fv_app_extension() {
        let mut bytes = sample();
        bytes.splice(HEADER_SIZE..HEADER_SIZE, [0; 8]);
        let total = bytes.len() as u32;
        bytes[0x0A..0x0C].copy_from_slice(&5u16.to_le_bytes());
        bytes[0x0C..0x10].copy_from_slice(&0xA8u32.to_le_bytes());
        bytes[0x10..0x14].copy_from_slice(&total.to_le_bytes());
        bytes[0x30..0x34].copy_from_slice(&0xA8u32.to_le_bytes());
        bytes[0x3C..0x40].copy_from_slice(&0xC8u32.to_le_bytes());
        for (raw, expected) in [
            (0, None),
            (1, Some(FirmwareFvApp::Hello)),
            (2, Some(FirmwareFvApp::Ebs)),
        ] {
            bytes[0xA0] = raw;
            seal(&mut bytes);
            assert_eq!(Handoff::parse(&bytes, 5).unwrap().fv_app(), expected);
        }
        assert_eq!(
            Handoff::parse(&bytes, 4),
            Err(HandoffError::UnsupportedVersion { major: 1, minor: 5 })
        );
        bytes[0xA0] = 3;
        assert!(matches!(
            Handoff::parse(&bytes, 5),
            Err(HandoffError::BadCrc { .. })
        ));
        seal(&mut bytes);
        let error = Handoff::parse(&bytes, 5).unwrap_err();
        assert_eq!(error, HandoffError::InvalidFvApp(3));
        assert_eq!(
            error.stop_code_detail(),
            (crate::stop::STOP_HANDOFF_FV_APP, 3)
        );
        bytes[0x0A] = 6;
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse(&bytes, 6).unwrap().fv_app(),
            Some(FirmwareFvApp::Vars)
        );
        assert_eq!(
            Handoff::parse(&bytes, 5),
            Err(HandoffError::UnsupportedVersion { major: 1, minor: 6 })
        );
        bytes[0x0A] = 5;
        bytes[0xA0] = 1;
        bytes[0xA7] = 1;
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse(&bytes, 5),
            Err(HandoffError::NonZeroHeaderReserved { offset: 0xA4 })
        );
        bytes[0xA7] = 0;
        bytes[0x30..0x34].copy_from_slice(&0xA0u32.to_le_bytes());
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse(&bytes, 5),
            Err(HandoffError::TableOutOfBounds { table: "region" })
        );
    }

    #[test]
    fn v17_binds_the_nvram_device_to_its_exact_owned_region() {
        let mut bytes = sample();
        bytes.splice(HEADER_SIZE..HEADER_SIZE, [0; 8]);
        let region = FV_APP_HEADER_SIZE + 0x20;
        bytes.splice(region..region, [0; 0x20]);
        let total = bytes.len() as u32;
        let devices = region + 0x20;
        let nvram = devices + 4 * 0x30;
        bytes[0x0A] = 7;
        bytes[0xA0] = 3;
        bytes[0x0C..0x10].copy_from_slice(&0xA8u32.to_le_bytes());
        bytes[0x10..0x14].copy_from_slice(&total.to_le_bytes());
        bytes[0x30..0x34].copy_from_slice(&0xA8u32.to_le_bytes());
        bytes[0x34..0x38].copy_from_slice(&2u32.to_le_bytes());
        bytes[0x3C..0x40].copy_from_slice(&(devices as u32).to_le_bytes());
        bytes[region..region + 4].copy_from_slice(&region_kind::NVRAM.to_le_bytes());
        bytes[region + 8..region + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
        bytes[region + 16..region + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
        bytes[region + 24..region + 28].copy_from_slice(&4u32.to_le_bytes());
        bytes[nvram + 4..nvram + 8].copy_from_slice(&1u32.to_le_bytes());
        bytes[nvram + 8..nvram + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
        bytes[nvram + 16..nvram + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
        bytes[nvram + 24..nvram + 28].copy_from_slice(&NO_OWNER.to_le_bytes());
        seal(&mut bytes);
        let handoff = Handoff::parse(&bytes, 7).unwrap();
        assert_eq!(handoff.nvram_base(), Some(NVRAM_BASE));
        assert_eq!(handoff.fv_app(), Some(FirmwareFvApp::Vars));
        bytes[0x0A] = 8;
        bytes[0xA0] = 4;
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse(&bytes, 7),
            Err(HandoffError::UnsupportedVersion { major: 1, minor: 8 })
        );
        assert_eq!(
            Handoff::parse(&bytes, 8),
            Err(HandoffError::MissingDeviceType { kind: 9 })
        );
        bytes[0xA0] = 3;
        bytes[0x0A] = 6;
        seal(&mut bytes);
        assert!(matches!(
            Handoff::parse(&bytes, 7),
            Err(HandoffError::InvalidDeviceVersion { kind: 5, .. })
        ));
        bytes[0x0A] = 7;
        bytes[region + 24] = 3;
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse(&bytes, 7),
            Err(HandoffError::InvalidBootReservation {
                kind: region_kind::NVRAM
            })
        );
    }

    #[test]
    fn v114_requires_protected_nvram_and_allows_no_tpm() {
        let mut bytes = sample();
        bytes.splice(
            HEADER_SIZE..HEADER_SIZE,
            [0; ACPI_HEADER_SIZE - HEADER_SIZE],
        );
        let nvram_region = ACPI_HEADER_SIZE + 0x20;
        bytes.splice(nvram_region..nvram_region, [0; 0x20]);
        let device_table = nvram_region + 0x20;
        let nvram_device = device_table + 4 * 0x30;
        let size = bytes.len() as u32;
        bytes[0x0A] = 14;
        bytes[0x0C..0x10].copy_from_slice(&(ACPI_HEADER_SIZE as u32).to_le_bytes());
        bytes[0x10..0x14].copy_from_slice(&size.to_le_bytes());
        bytes[0x30..0x34].copy_from_slice(&(ACPI_HEADER_SIZE as u32).to_le_bytes());
        bytes[0x34..0x38].copy_from_slice(&2u32.to_le_bytes());
        bytes[0x3C..0x40].copy_from_slice(&(device_table as u32).to_le_bytes());
        bytes[0xA8..0xAC].copy_from_slice(&1000u32.to_le_bytes());
        bytes[nvram_region..nvram_region + 4].copy_from_slice(&region_kind::NVRAM.to_le_bytes());
        bytes[nvram_region + 8..nvram_region + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
        bytes[nvram_region + 16..nvram_region + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
        bytes[nvram_region + 24..nvram_region + 28].copy_from_slice(&4u32.to_le_bytes());
        bytes[nvram_device + 4..nvram_device + 8].copy_from_slice(&1u32.to_le_bytes());
        bytes[nvram_device + 8..nvram_device + 16].copy_from_slice(&NVRAM_BASE.to_le_bytes());
        bytes[nvram_device + 16..nvram_device + 24].copy_from_slice(&NVRAM_BYTES.to_le_bytes());
        bytes[nvram_device + 24..nvram_device + 28].copy_from_slice(&NO_OWNER.to_le_bytes());
        bytes[nvram_device + 0x20..nvram_device + 0x28].copy_from_slice(&2u64.to_le_bytes());
        seal(&mut bytes);
        let handoff = Handoff::parse(&bytes, 14).unwrap();
        assert_eq!(handoff.nvram_base(), Some(NVRAM_BASE));
        assert!(handoff.protected_nvram());
        assert!(!handoff.enforces_secure_boot());
        assert_eq!(handoff.tpm_crb_base(), None);
        assert_eq!(
            Handoff::parse(&bytes, 13),
            Err(HandoffError::UnsupportedVersion {
                major: 1,
                minor: 14
            })
        );

        bytes[0x0A] = 15;
        seal(&mut bytes);
        let handoff = Handoff::parse(&bytes, 15).unwrap();
        assert_eq!(handoff.nvram_base(), Some(NVRAM_BASE));
        assert!(handoff.enforces_secure_boot());
        assert!(!handoff.supports_pkcs7_verify());
        assert_eq!(
            Handoff::parse(&bytes, 14),
            Err(HandoffError::UnsupportedVersion {
                major: 1,
                minor: 15
            })
        );

        bytes[0x0A] = HANDOFF_MINOR_PKCS7 as u8;
        seal(&mut bytes);
        let handoff = Handoff::parse(&bytes, HANDOFF_MINOR_PKCS7).unwrap();
        assert!(handoff.enforces_secure_boot());
        assert!(handoff.supports_pkcs7_verify());

        bytes[0x0A] = HANDOFF_MINOR_SECURE_BOOT as u8;
        bytes[nvram_device + 0x20] = 0;
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse(&bytes, 15),
            Err(HandoffError::InvalidBootReservation {
                kind: region_kind::NVRAM
            })
        );
    }

    #[test]
    fn pci_v13_and_rtc_v14_can_coexist() {
        let mut b = sample_minor1();
        let devices = u32_at(&b, 0x3C) as usize;
        let nvme = devices + 7 * 0x30;
        b[nvme + 8..nvme + 16].copy_from_slice(&0xFC00_4000u64.to_le_bytes());
        b[nvme + 0x18..nvme + 0x1C].copy_from_slice(&16u32.to_le_bytes());
        b[nvme + 0x1C..nvme + 0x20].copy_from_slice(&3u32.to_le_bytes());
        b[nvme + 0x20..nvme + 0x28].copy_from_slice(&4u64.to_le_bytes());
        b.resize(b.len() + 0x30, 0);
        let acpi = devices + 8 * 0x30;
        b[acpi..acpi + 4].copy_from_slice(&9u32.to_le_bytes());
        b[acpi + 4..acpi + 8].copy_from_slice(&3u32.to_le_bytes());
        b[acpi + 8..acpi + 16].copy_from_slice(&0x600u64.to_le_bytes());
        b[acpi + 16..acpi + 24].copy_from_slice(&0x10u64.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&3u16.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&9u32.to_le_bytes());
        let size = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&size.to_le_bytes());
        seal(&mut b);
        assert_eq!(Handoff::parse(&b, 4).unwrap().rtc_base_unix_seconds(), None);

        let rtc_fixture = sample_minor4();
        let rtc_offset = u32_at(&rtc_fixture, 0x3C) as usize + 7 * 0x30;
        b.extend_from_slice(&rtc_fixture[rtc_offset..rtc_offset + 0x30]);
        b[0x0A..0x0C].copy_from_slice(&4u16.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&10u32.to_le_bytes());
        let size = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&size.to_le_bytes());
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 4).unwrap().rtc_base_unix_seconds(),
            Some(1_700_000_000)
        );
    }

    #[test]
    fn parses_v14_rtc_base_time_and_rejects_invalid_rtc_payloads() {
        let b = sample_minor4();
        let parsed = Handoff::parse(&b, HANDOFF_MINOR_RTC).unwrap();
        assert_eq!(parsed.version_minor(), HANDOFF_MINOR_RTC);
        assert_eq!(parsed.device_count(), 8);
        assert_eq!(parsed.rtc_base_unix_seconds(), Some(1_700_000_000));
        assert_eq!(
            Handoff::parse(&b, HANDOFF_MINOR_RTC - 1),
            Err(HandoffError::UnsupportedVersion {
                major: 1,
                minor: HANDOFF_MINOR_RTC
            })
        );

        let mut invalid_time = b.clone();
        let rtc = u32_at(&b, 0x3C) as usize + 7 * 0x30;
        invalid_time[rtc + 0x20..rtc + 0x28]
            .copy_from_slice(&(MAX_RTC_BASE_UNIX_SECONDS + 1).to_le_bytes());
        seal(&mut invalid_time);
        assert!(matches!(
            Handoff::parse(&invalid_time, HANDOFF_MINOR_RTC),
            Err(HandoffError::InvalidRtcBaseTime { index: 7 })
        ));

        let mut invalid_port = b.clone();
        invalid_port[rtc + 8..rtc + 16].copy_from_slice(&0x71u64.to_le_bytes());
        seal(&mut invalid_port);
        assert!(matches!(
            Handoff::parse(&invalid_port, HANDOFF_MINOR_RTC),
            Err(HandoffError::InvalidRtcBaseTime { index: 7 })
        ));

        let mut nonzero_reserved = b.clone();
        nonzero_reserved[rtc + 0x28..rtc + 0x30].copy_from_slice(&1u64.to_le_bytes());
        seal(&mut nonzero_reserved);
        assert!(matches!(
            Handoff::parse(&nonzero_reserved, HANDOFF_MINOR_RTC),
            Err(HandoffError::InvalidRtcBaseTime { index: 7 })
        ));

        let mut missing_rtc = b;
        missing_rtc[rtc..rtc + 4].copy_from_slice(&8u32.to_le_bytes());
        missing_rtc[rtc + 4..rtc + 8].copy_from_slice(&1u32.to_le_bytes());
        missing_rtc[rtc + 8..rtc + 16].copy_from_slice(&0xFC00_1000u64.to_le_bytes());
        missing_rtc[rtc + 16..rtc + 24].copy_from_slice(&0x2000u64.to_le_bytes());
        seal(&mut missing_rtc);
        assert!(matches!(
            Handoff::parse(&missing_rtc, HANDOFF_MINOR_RTC),
            Err(HandoffError::MissingDeviceType {
                kind: DEVICE_RTC_CMOS
            })
        ));
    }

    #[test]
    fn maps_handoff_errors_to_documented_stop_codes() {
        use crate::stop::*;

        assert_eq!(
            HandoffError::BadMagic.stop_code_detail(),
            (STOP_HANDOFF_MAGIC, 0)
        );
        assert_eq!(
            HandoffError::UnsupportedVersion { major: 2, minor: 3 }.stop_code_detail(),
            (STOP_HANDOFF_VERSION, 0x0002_0003)
        );
        assert_eq!(
            HandoffError::InvalidHeaderSize(0x80).stop_code_detail(),
            (STOP_HANDOFF_SIZE, 0x80)
        );
        assert_eq!(
            HandoffError::BadCrc {
                stored: 0x1234,
                computed: 0x5678
            }
            .stop_code_detail(),
            (STOP_HANDOFF_CRC, 0x1234)
        );
        assert_eq!(
            HandoffError::TableOutOfBounds { table: "device" }.stop_code_detail(),
            (STOP_HANDOFF_TABLE, 0x3C)
        );
        assert_eq!(
            HandoffError::InvalidCpuCount(2).stop_code_detail(),
            (STOP_HANDOFF_CPU_COUNT, 2)
        );
        assert_eq!(
            HandoffError::InvalidTscFrequency(0).stop_code_detail(),
            (STOP_HANDOFF_TSC, 0)
        );
        assert_eq!(
            HandoffError::InvalidSerialLength(65).stop_code_detail(),
            (STOP_HANDOFF_SERIAL, 65)
        );
        assert_eq!(
            HandoffError::InvalidBootReservation { kind: 9 }.stop_code_detail(),
            (STOP_HANDOFF_SHADOW, 9)
        );
        assert_eq!(
            HandoffError::InvalidBootReservation { kind: 7 }.stop_code_detail(),
            (STOP_HANDOFF_REGION, 7)
        );
    }

    #[test]
    fn accepts_canonical_v1_block_with_48_byte_device_records() {
        let b = sample();
        let parsed = Handoff::parse(&b, 2).unwrap();
        assert_eq!(parsed.region_count, 1);
        assert_eq!(parsed.device_count, 7);
        assert_eq!(parsed.device_entry_size, 0x30);
        assert_eq!(parsed.bytes().len(), b.len());
    }

    #[test]
    fn rejects_invalid_signature_version_and_sizes() {
        let mut b = sample();
        b[0] ^= 1;
        assert_eq!(Handoff::parse(&b, 2), Err(HandoffError::BadMagic));
        let mut b = sample();
        b[8] = 2;
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::UnsupportedVersion { major: 2, minor: 0 })
        );
        let mut b = sample();
        b[10] = 3;
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::UnsupportedVersion { major: 1, minor: 3 })
        );
        let mut b = sample();
        b[12] = 0;
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidHeaderSize(_))
        ));
        assert_eq!(
            Handoff::parse(&b[..16], 2),
            Err(HandoffError::TruncatedHeader)
        );
    }

    #[test]
    fn rejects_tables_outside_declared_block_and_crc_mismatch() {
        let mut b = sample();
        b[0x30..0x34].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::BadCrc { .. })
        ));
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::TableOutOfBounds { table: "region" })
        );
        let mut b = sample();
        b[0x20] = 1;
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::BadCrc { .. })
        ));
    }

    #[test]
    fn rejects_overlapping_and_misaligned_tables() {
        let mut b = sample();
        b[0x3C..0x40].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        seal(&mut b);
        assert_eq!(Handoff::parse(&b, 2), Err(HandoffError::OverlappingTables));

        b[0x3C..0x40].copy_from_slice(&((HEADER_SIZE + 1) as u32).to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::MisalignedOffset {
                table: "device",
                ..
            })
        ));
    }

    #[test]
    fn validates_region_kind_attributes_range_owner_reserved_and_order() {
        let mut b = sample();
        let at = HEADER_SIZE;
        seal(&mut b);
        assert!(Handoff::parse(&b, 2).is_ok());

        b[at..at + 4].copy_from_slice(&99u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidRegionType { .. })
        ));
        b[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
        b[at + 4..at + 8].copy_from_slice(&256u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidRegionAttributes { .. })
        ));

        b[at + 4..at + 8].copy_from_slice(&0u32.to_le_bytes());
        b[at + 16..at + 24].copy_from_slice(&0u64.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidRegionRange { .. })
        ));

        b[at + 16..at + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        b[at + 24..at + 28].copy_from_slice(&7u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidRegionOwner { .. })
        ));

        b[at + 24..at + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        b[at + 28..at + 32].copy_from_slice(&1u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::NonZeroRegionReserved { .. })
        ));

        b[at + 28..at + 32].copy_from_slice(&0u32.to_le_bytes());
        b[at + 8..at + 16].copy_from_slice(&((1u64 << 36) - 0x1000).to_le_bytes());
        b[at + 16..at + 24].copy_from_slice(&0x2000u64.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidRegionRange { .. })
        ));

        b[at..at + 4].copy_from_slice(&6u32.to_le_bytes());
        b[at + 4..at + 8].copy_from_slice(&0xFFu32.to_le_bytes());
        b[at + 8..at + 16].copy_from_slice(&0u64.to_le_bytes());
        b[at + 16..at + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        seal(&mut b);
        assert!(Handoff::parse(&b, 2).is_ok());

        b[at..at + 4].copy_from_slice(&11u32.to_le_bytes());
        b[at + 4..at + 8].copy_from_slice(&0u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 0),
            Err(HandoffError::InvalidRegionType { .. })
        ));
        b.extend_from_slice(&[0; 0x30]);
        let total_size = b.len() as u32;
        b[0x10..0x14].copy_from_slice(&total_size.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&8u32.to_le_bytes());
        let device_offset = u32_at(&b, 0x3C) as usize;
        let extension = device_offset + 7 * 0x30;
        b[extension..extension + 4].copy_from_slice(&9u32.to_le_bytes());
        b[extension + 4..extension + 8].copy_from_slice(&3u32.to_le_bytes());
        b[extension + 8..extension + 16].copy_from_slice(&0x600u64.to_le_bytes());
        b[extension + 16..extension + 24].copy_from_slice(&0x10u64.to_le_bytes());
        b[extension + 0x18..extension + 0x1C].copy_from_slice(&9u32.to_le_bytes());
        b[extension + 0x1C..extension + 0x20].copy_from_slice(&3u32.to_le_bytes());
        b[0x0A..0x0C].copy_from_slice(&2u16.to_le_bytes());
        seal(&mut b);
        assert!(Handoff::parse(&b, 2).is_ok());
        b[extension + 4..extension + 8].copy_from_slice(&0u32.to_le_bytes());
        b[extension + 8..extension + 24].fill(0);
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::RequiredDeviceNotPresent { kind: 9, .. })
        ));
    }

    #[test]
    fn rejects_unsorted_or_overlapping_region_ranges_and_invalid_counts() {
        let mut b = sample_with_two_regions();
        let second = HEADER_SIZE + 0x20;
        // This page overlaps the first RAM page and is also out of order.
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::RegionsUnsortedOrOverlapping { index: 1 })
        );

        b[second + 8..second + 16].copy_from_slice(&0x2000u64.to_le_bytes());
        seal(&mut b);
        assert!(Handoff::parse(&b, 2).is_ok());

        b[0x34..0x38].copy_from_slice(&0u32.to_le_bytes());
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidTableCount {
                table: "region",
                count: 0
            })
        );

        let mut b = sample();
        b[0x40..0x44].copy_from_slice(&8u32.to_le_bytes());
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceCountForVersion {
                version_minor: 0,
                count: 8
            })
        );
    }

    #[test]
    fn validates_device_types_flags_presence_and_address_ranges() {
        let mut b = sample();
        let offset = u32_at(&b, 0x3C) as usize;
        seal(&mut b);
        assert!(Handoff::parse(&b, 2).is_ok());

        b[offset..offset + 4].copy_from_slice(&99u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceType { .. })
        ));

        b[offset..offset + 4].copy_from_slice(&1u32.to_le_bytes());
        let second = offset + 0x30;
        b[second..second + 4].copy_from_slice(&1u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::DuplicateDeviceType { .. })
        ));

        b[second..second + 4].copy_from_slice(&2u32.to_le_bytes());
        b[offset + 4..offset + 8].copy_from_slice(&4u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceFlags { .. })
        ));

        b[offset + 4..offset + 8].copy_from_slice(&0u32.to_le_bytes());
        b[offset + 0x1C..offset + 0x20].copy_from_slice(&4u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceIrqFlags { .. })
        ));

        b[offset + 0x1C..offset + 0x20].copy_from_slice(&0u32.to_le_bytes());
        b[offset + 8..offset + 16].copy_from_slice(&1u64.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceRange { .. })
        ));

        b[offset + 8..offset + 16].copy_from_slice(&0xFFFFu64.to_le_bytes());
        b[offset + 16..offset + 24].copy_from_slice(&2u64.to_le_bytes());
        b[offset + 4..offset + 8].copy_from_slice(&3u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceRange { .. })
        ));

        b[offset + 8..offset + 16].copy_from_slice(&0x3F8u64.to_le_bytes());
        b[offset + 16..offset + 24].copy_from_slice(&8u64.to_le_bytes());
        b[offset + 4..offset + 8].copy_from_slice(&3u32.to_le_bytes());
        seal(&mut b);
        assert!(Handoff::parse(&b, 2).is_ok());

        let third = offset + 0x30;
        b[third + 4..third + 8].copy_from_slice(&1u32.to_le_bytes());
        b[third + 8..third + 16].copy_from_slice(&((1u64 << 36) - 0x1000).to_le_bytes());
        b[third + 16..third + 24].copy_from_slice(&0x2000u64.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceRange { .. })
        ));

        let mut b = sample();
        let offset = u32_at(&b, 0x3C) as usize;
        b[offset..offset + 4].copy_from_slice(&8u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceVersion { .. })
        ));

        let mut b = sample_minor1();
        assert!(Handoff::parse(&b, 2).is_ok());
        let extension = u32_at(&b, 0x3C) as usize + 7 * 0x30;
        b[extension + 4..extension + 8].copy_from_slice(&0u32.to_le_bytes());
        b[extension + 8..extension + 24].fill(0);
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::RequiredDeviceNotPresent { kind: 8, .. })
        ));
        b[extension + 4..extension + 8].copy_from_slice(&1u32.to_le_bytes());
        b[extension + 8..extension + 16].copy_from_slice(&0xFC00_1000u64.to_le_bytes());
        b[extension + 16..extension + 24].copy_from_slice(&0x2000u64.to_le_bytes());
        b[extension..extension + 4].copy_from_slice(&9u32.to_le_bytes());
        seal(&mut b);
        assert!(matches!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidDeviceVersion { .. })
        ));
    }

    #[test]
    fn validates_cpu_profile_clock_board_reserved_and_serial_fields() {
        let cases: &[(usize, &[u8], HandoffError)] = &[
            (0x18, &[1, 0, 0, 0], HandoffError::InvalidHeaderFlags(1)),
            (0x1C, &[2, 0, 0, 0], HandoffError::InvalidCpuCount(2)),
            (0x20, &[0; 8], HandoffError::InvalidTscFrequency(0)),
            (0x28, &[2, 0, 0, 0], HandoffError::InvalidBoardProfile(2)),
        ];
        for (offset, value, expected) in cases {
            let mut b = sample();
            b[*offset..*offset + value.len()].copy_from_slice(value);
            seal(&mut b);
            assert_eq!(Handoff::parse(&b, 2), Err(*expected));
        }

        let mut b = sample();
        b[0x2C] = 1;
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::NonZeroHeaderReserved { offset: 0x2C })
        );
        let mut b = sample();
        b[0x5A] = 1;
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::NonZeroHeaderReserved { offset: 0x5A })
        );
        let mut b = sample();
        b[0x58..0x5A].copy_from_slice(&65u16.to_le_bytes());
        seal(&mut b);
        assert_eq!(
            Handoff::parse(&b, 2),
            Err(HandoffError::InvalidSerialLength(65))
        );
        let mut b = sample();
        b[0x58..0x5A].copy_from_slice(&1u16.to_le_bytes());
        b[0x60] = 0x7F;
        seal(&mut b);
        assert_eq!(Handoff::parse(&b, 2), Err(HandoffError::InvalidSerial));
        let mut b = sample();
        b[0x61] = b'X';
        seal(&mut b);
        assert_eq!(Handoff::parse(&b, 2), Err(HandoffError::InvalidSerial));
    }

    #[test]
    fn cpu_count_is_one_before_smp_minor_and_bounded_by_four_in_v1_17() {
        for (minor, cpu_count, accepted) in [
            (16, 0, false),
            (16, 1, true),
            (16, 2, false),
            (16, 4, false),
            (16, 5, false),
            (17, 0, false),
            (17, 1, true),
            (17, 2, true),
            (17, 4, true),
            (17, 5, false),
        ] {
            let block = sample_smp_minor(minor, cpu_count);
            let result = validate_header_fields(&block, minor);
            if accepted {
                assert!(
                    result.is_ok(),
                    "minor={minor} cpu_count={cpu_count}: {result:?}"
                );
            } else {
                assert_eq!(result, Err(HandoffError::InvalidCpuCount(cpu_count)));
            }
        }
    }

    #[test]
    fn producer_handoff_roundtrips_cpu_count_and_nvram_capabilities() {
        let profiles = [
            ("no NVRAM", None, 0, false, false),
            ("ordinary NVRAM", Some((0, 0)), 7, false, false),
            (
                "protected NVRAM with Secure Boot disabled",
                Some((2, 0)),
                HANDOFF_MINOR_PROTECTED_NVRAM,
                false,
                false,
            ),
            (
                "protected NVRAM with Secure Boot and PKCS#7",
                Some((2, HANDOFF_NVRAM_FLAGS)),
                HANDOFF_MINOR_PKCS7,
                true,
                true,
            ),
        ];

        for cpu_count in [1, 2] {
            for (name, nvram, single_cpu_minor, secure_boot, pkcs7) in profiles {
                let minor = if cpu_count == 1 {
                    single_cpu_minor
                } else {
                    HANDOFF_MINOR_SMP
                };
                let capabilities = if cpu_count == 2 && secure_boot {
                    nvram.map_or(0, |(_, flags)| flags)
                } else {
                    0
                };
                let nvram = nvram.map(|(param0, _)| (param0, capabilities));
                let bytes = sample_producer_handoff(minor, cpu_count, nvram);
                let handoff = Handoff::parse_for_boot(&bytes, HANDOFF_MINOR_MAX)
                    .unwrap_or_else(|error| panic!("{name}, cpu_count={cpu_count}: {error:?}"));
                assert_eq!(
                    handoff.version_minor(),
                    minor,
                    "{name}, cpu_count={cpu_count}"
                );
                assert_eq!(handoff.cpu_count(), cpu_count as u16, "{name}");
                assert_eq!(
                    handoff.protected_nvram(),
                    nvram.is_some_and(|(param0, _)| param0 == 2)
                );
                assert_eq!(handoff.enforces_secure_boot(), secure_boot, "{name}");
                assert_eq!(handoff.supports_pkcs7_verify(), pkcs7, "{name}");
            }
        }

        let secure_boot_only = sample_producer_handoff(
            HANDOFF_MINOR_SMP,
            2,
            Some((2, HANDOFF_NVRAM_FLAG_SECURE_BOOT)),
        );
        let handoff = Handoff::parse_for_boot(&secure_boot_only, HANDOFF_MINOR_MAX).unwrap();
        assert!(handoff.enforces_secure_boot());
        assert!(!handoff.supports_pkcs7_verify());

        for (param0, param1) in [
            (0, HANDOFF_NVRAM_FLAG_SECURE_BOOT),
            (2, 4),
            (2, HANDOFF_NVRAM_FLAG_PKCS7_VERIFY),
        ] {
            let invalid = sample_producer_handoff(HANDOFF_MINOR_SMP, 2, Some((param0, param1)));
            assert!(matches!(
                Handoff::parse_for_boot(&invalid, HANDOFF_MINOR_MAX),
                Err(HandoffError::InvalidDeviceRange { .. })
            ));
        }
    }

    #[test]
    fn firmware_memory_map_overlays_only_the_active_boot_reservations() {
        use crate::mem::map::{
            MAX_INITIAL_DESCRIPTORS, MemoryDescriptor, MemoryMap, MemoryMapError, MemoryType,
        };
        use crate::paging::{BootPaging, PAGE_BYTES, ShadowSections};

        let bytes = sample_board_map(true);
        let handoff = Handoff::parse_for_boot(&bytes, 2).unwrap();
        let paging = BootPaging::plan(&handoff).unwrap();
        let root = paging.root();
        let shadow = ShadowSections {
            read_only_start: 0x20_4000,
            writable_start: 0x20_5000,
        };
        let mut buffer = [MemoryDescriptor::EMPTY; MAX_INITIAL_DESCRIPTORS];
        assert!(matches!(
            MemoryMap::from_active_paging(&paging, 0x60_0000, shadow, &mut buffer),
            Err(MemoryMapError::TablesNotActive)
        ));
        assert!(buffer.iter().all(|&d| d == MemoryDescriptor::EMPTY));
        let map = MemoryMap::from_active_paging(&paging, root, shadow, &mut buffer).unwrap();
        assert_eq!(map.key(), 1);
        let entries = map.descriptors();
        let required = entries.len();
        let find = |address| {
            entries
                .iter()
                .find(|d| {
                    let end = d.physical_start + d.number_of_pages * PAGE_BYTES;
                    d.physical_start <= address && address < end
                })
                .unwrap()
        };
        for (address, expected_kind, attribute) in [
            (0, MemoryType::CONVENTIONAL, 8),
            (0xE0000, MemoryType::ACPI_RECLAIM, 8),
            (0xEF000, MemoryType::ACPI_NVS, 8),
            (0x10_0000, MemoryType::RESERVED, 8),
            (0x11_0000, MemoryType::BOOT_SERVICES_DATA, 8),
            (root, MemoryType::BOOT_SERVICES_DATA, 8),
            (paging.guard_page(), MemoryType::RESERVED, 0),
            (
                paging.guard_page() + PAGE_BYTES,
                MemoryType::BOOT_SERVICES_DATA,
                8,
            ),
            (paging.stack_top(), MemoryType::CONVENTIONAL, 8),
            (0x20_0000, MemoryType::BOOT_SERVICES_CODE, 8),
            (shadow.read_only_start, MemoryType::BOOT_SERVICES_DATA, 8),
            (shadow.writable_start, MemoryType::BOOT_SERVICES_DATA, 8),
            (0x60_0000, MemoryType::CONVENTIONAL, 8),
        ] {
            let desc = find(address);
            assert_eq!(desc.memory_type, expected_kind.raw(), "{address:#x}");
            assert_eq!(desc.attribute, attribute, "{address:#x}");
        }
        assert_eq!(find(paging.guard_page()).number_of_pages, 1);
        assert!(
            entries
                .iter()
                .all(|d| d.virtual_start == 0 && d.number_of_pages != 0)
        );
        let mut next = 0;
        for region in handoff.regions() {
            let mut at = region.base;
            while at < region.base + region.length {
                let desc = &entries[next];
                assert_eq!(desc.physical_start, at);
                at += desc.number_of_pages * PAGE_BYTES;
                next += 1;
            }
            assert_eq!(at, region.base + region.length);
        }
        assert_eq!(next, required);

        for capacity in (required - 1)..=(required + 1) {
            let mut storage = vec![MemoryDescriptor::EMPTY; capacity];
            let result = MemoryMap::from_active_paging(&paging, root, shadow, &mut storage);
            if capacity < required {
                assert!(matches!(
                    result,
                    Err(MemoryMapError::BufferTooSmall { required: needed }) if needed == required
                ));
                assert!(storage.iter().all(|&d| d == MemoryDescriptor::EMPTY));
            } else {
                assert_eq!(result.unwrap().descriptors(), entries);
                assert!(
                    storage[required..]
                        .iter()
                        .all(|&d| d == MemoryDescriptor::EMPTY)
                );
            }
        }
    }

    #[test]
    fn firmware_memory_map_preserves_sparse_device_types_and_high_ram() {
        use crate::mem::map::{MAX_INITIAL_DESCRIPTORS, MemoryDescriptor, MemoryMap, MemoryType};
        use crate::paging::{BootPaging, PAGE_BYTES, ShadowSections};

        let mut bytes = sample_sparse_board_map();
        // Reuse the second framebuffer's non-overlapping aperture as a
        // synthetic NVRAM record to check its distinct attributes.
        let second_fb = HEADER_SIZE + 8 * 0x20;
        assert_eq!(u32_at(&bytes, second_fb), region_kind::FRAMEBUFFER);
        bytes[second_fb..second_fb + 4].copy_from_slice(&region_kind::NVRAM.to_le_bytes());
        seal(&mut bytes);
        let handoff = Handoff::parse_for_boot(&bytes, 2).unwrap();
        let paging = BootPaging::plan(&handoff).unwrap();
        assert!(paging.root() > 0x60_0000);
        let mut buffer = [MemoryDescriptor::EMPTY; MAX_INITIAL_DESCRIPTORS];
        let map = MemoryMap::from_active_paging(
            &paging,
            paging.root(),
            ShadowSections {
                read_only_start: 0x20_4000,
                writable_start: 0x20_5000,
            },
            &mut buffer,
        )
        .unwrap();
        let find = |address| {
            map.descriptors()
                .iter()
                .find(|d| d.physical_start == address)
        };
        for (base, ty, attributes) in [
            (0xF400_0000, MemoryType::MEMORY_MAPPED_IO, 1),
            (0xF800_0000, MemoryType::MEMORY_MAPPED_IO, 1 | (1 << 63)),
            (0xFC00_0000, MemoryType::MEMORY_MAPPED_IO, 1),
            (0xFC00_3000, MemoryType::RESERVED, 0),
            (0xFFC0_0000, MemoryType::RESERVED, 1),
            (0x1_0000_0000, MemoryType::CONVENTIONAL, 8),
        ] {
            let desc = find(base).unwrap();
            assert_eq!(desc.memory_type, ty.raw(), "{base:#x}");
            assert_eq!(desc.attribute, attributes, "{base:#x}");
        }
        assert!(map.descriptors().iter().all(|d| {
            let end = d.physical_start + d.number_of_pages * PAGE_BYTES;
            end <= 0xFC00_1000 || d.physical_start >= 0xFC00_3000
        }));
    }

    fn boot_leaf(words: &[u64], root: u64, page: u64) -> u64 {
        let mut table = 0;
        for shift in [39, 30, 21] {
            let entry = words[table + ((page >> shift) & 511) as usize];
            if entry == 0 {
                return 0;
            }
            assert_eq!(entry & (4095 | (1 << 63)), 3);
            table = ((entry & !4095) - root) as usize / 8;
        }
        words[table + ((page >> 12) & 511) as usize]
    }

    #[test]
    fn firmware_paging_reserves_stack_and_maps_image_permissions() {
        use crate::paging::{BootPaging, PagingError, ShadowSections};

        const NX: u64 = 1 << 63;
        let bytes = sample_board_map(true);
        let handoff = Handoff::parse_for_boot(&bytes, 2).unwrap();
        let paging = BootPaging::plan(&handoff).unwrap();
        assert_eq!(paging.root(), 0x15_0000);
        let shadow = ShadowSections {
            read_only_start: 0x20_4000,
            writable_start: 0x20_5000,
        };
        let mut words = vec![u64::MAX; paging.table_words()];
        assert_eq!(
            paging.build(&mut words[1..], shadow),
            Err(PagingError::WrongStorageLength)
        );
        assert_eq!(
            paging.build(
                &mut words,
                ShadowSections {
                    writable_start: 0x20_5001,
                    ..shadow
                }
            ),
            Err(PagingError::InvalidShadowBoundaries)
        );
        assert!(words.iter().all(|&word| word == u64::MAX));
        let used = paging.build(&mut words, shadow).unwrap();
        assert_eq!(used, 0x43);
        let leaf = |page| boot_leaf(&words, paging.root(), page);
        assert_eq!(leaf(0), NX | 3);
        assert_eq!(leaf(0xE0000), NX | 0xE0000 | 3);
        assert_eq!(leaf(0xEF000), NX | 0xEF000 | 3);
        assert_eq!(leaf(0x10_0000), NX | 0x10_0000 | 1);
        assert_eq!(leaf(0x11_0000), NX | 0x11_0000 | 3);
        assert_eq!(leaf(0x60_0000), NX | 0x60_0000 | 3);
        assert_eq!(leaf(0x20_3000), 0x20_3000 | 1);
        assert_eq!(leaf(0x20_4000), NX | 0x20_4000 | 1);
        assert_eq!(leaf(0x20_5000), NX | 0x20_5000 | 3);
        assert_eq!(leaf(paging.root()), NX | paging.root() | 3);
        assert_eq!(leaf(paging.guard_page()), 0);
        assert_eq!(paging.stack_top() - paging.guard_page(), 0x41_000);
        let stack_base = paging.guard_page() + 4096;
        assert_eq!(leaf(stack_base), NX | stack_base | 3);
        let stack_last = paging.stack_top() - 4096;
        assert_eq!(leaf(stack_last), NX | stack_last | 3);
        assert_eq!(leaf(128 * 1024 * 1024), 0);
    }

    #[test]
    fn firmware_paging_covers_sparse_board_at_the_physical_address_limit() {
        use crate::paging::{BootPaging, ShadowSections};

        const NX: u64 = 1 << 63;
        const PHYSICAL_END: u64 = 1 << 36;
        let mut bytes = sample_sparse_board_map();
        let region_count = u32_at(&bytes, 0x34) as usize;
        let high_ram = HEADER_SIZE + (region_count - 1) * 0x20;
        let high_base = u64_at(&bytes, high_ram + 8);
        assert_eq!(high_base, 0x1_0000_0000);

        // Expand the final mapped high-RAM region from 128 MiB to the top of
        // the 36-bit physical address space. All lower mappings are preserved.
        let high_len = u64_at(&bytes, high_ram + 16);
        let new_high_len = PHYSICAL_END - high_base;
        let extra_pt = (new_high_len - high_len) >> 21;
        let extra_pd = ((new_high_len - 1) >> 30) - ((high_len - 1) >> 30);
        let extra_bytes = (extra_pt + extra_pd) * 4096;
        let temporary = HEADER_SIZE + 5 * 0x20;
        let temporary_len = u64_at(&bytes, temporary + 16);
        let low_ram = temporary + 0x20;
        let low_base = u64_at(&bytes, low_ram + 8);
        let low_len = u64_at(&bytes, low_ram + 16);
        for (at, value) in [
            (high_ram + 16, new_high_len),
            (temporary + 16, temporary_len + extra_bytes),
            (low_ram + 8, low_base + extra_bytes),
            (low_ram + 16, low_len - extra_bytes),
        ] {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        seal(&mut bytes);

        let handoff = Handoff::parse_for_boot(&bytes, 2).unwrap();
        let paging = BootPaging::plan(&handoff).unwrap();
        assert_eq!(paging.root(), low_base + extra_bytes);
        let mut words = vec![0; paging.table_words()];
        let used = paging
            .build(
                &mut words,
                ShadowSections {
                    read_only_start: 0x20_4000,
                    writable_start: 0x20_5000,
                },
            )
            .unwrap();
        assert_eq!(used as u64 * 4096, temporary_len + extra_bytes);
        let leaf = |page| boot_leaf(&words, paging.root(), page);
        assert_eq!(leaf(paging.guard_page()), 0);
        assert_eq!(leaf(0xFC00_0000), NX | 0xFC00_0000 | 3);
        assert_eq!(leaf(0xFC00_3000), 0);
        assert_eq!(leaf(0xF400_0000), NX | 0xF400_0000 | 3);
        assert_eq!(leaf(0xFFC0_0000), NX | 0xFFC0_0000 | 1);
        assert_eq!(leaf(high_base), NX | high_base | 3);
        assert_eq!(leaf(PHYSICAL_END - 4096), NX | (PHYSICAL_END - 4096) | 3);
    }

    #[test]
    fn validates_fixed_boot_reservations_page_tables_and_acpi_split() {
        for acpi in [false, true] {
            let bytes = sample_board_map(acpi);
            assert!(Handoff::parse_for_boot(&bytes, 2).is_ok());
        }

        let mut bytes = sample_board_map(false);
        let page_table_region = HEADER_SIZE + 5 * 0x20;
        bytes[page_table_region + 16..page_table_region + 24]
            .copy_from_slice(&0x42_000u64.to_le_bytes());
        seal(&mut bytes);
        assert!(matches!(
            Handoff::parse_for_boot(&bytes, 2),
            Err(HandoffError::InvalidBootPageTableSize { .. })
        ));

        let mut bytes = sample_board_map(true);
        let acpi_region = HEADER_SIZE + 0x20;
        bytes[acpi_region..acpi_region + 4].copy_from_slice(&1u32.to_le_bytes());
        seal(&mut bytes);
        assert_eq!(
            Handoff::parse_for_boot(&bytes, 2),
            Err(HandoffError::InvalidAcpiReservations)
        );
    }

    #[test]
    fn page_table_size_matches_sparse_mmio_rom_and_high_ram_map() {
        let bytes = sample_sparse_board_map();
        assert!(Handoff::parse_for_boot(&bytes, 2).is_ok());
    }
}

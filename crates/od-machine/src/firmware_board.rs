//! Firmware board v1: ROM backing, shadow copy, handoff block v1.0 and the
//! direct Long64 entry described by `docs/specs/FIRMWARE_BOOT.md`.
//!
//! The machine knows nothing about UEFI, PE or ACPI here: it validates the
//! flat `ODFWIMG1` header, fills ROM, copies the image to the RAM shadow,
//! builds the temporary 4 KiB identity page tables and the handoff block, and
//! hands over a `LongModeState`. It is not a reset vector and not real mode.

#[cfg(feature = "test-support")]
thread_local! {
    static STOP_POLL_OBSERVER: std::cell::RefCell<Option<Box<dyn FnMut()>>> = std::cell::RefCell::new(None);
}

/// Installs a thread-local observer for tests; it cannot alter the stop decision.
#[cfg(feature = "test-support")]
pub fn set_stop_poll_observer_for_test(observer: Option<Box<dyn FnMut()>>) {
    STOP_POLL_OBSERVER.with(|slot| *slot.borrow_mut() = observer);
}

use crate::agent_channel::AgentChannel;
use crate::audio_hda::irq_source::HdaIoapicIrqSource;
use crate::audio_hda::{HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES, HDA_PCI_SLOT, HdaDevice, HdaHandle};
use crate::clock_owner::{ClockOwner, ClockOwnerError, IdleOutcome};
use crate::console_output_context::{
    ConsoleContextTrigger, ConsoleLineTrigger, ConsoleOutputContextSnapshot, MAX_CAPTURE_COUNT,
    UartOutputByteContextSnapshot, UartOutputContextCapture, UartOutputContextDiagnostic,
    capture_frame_chain,
};
use crate::crc32::crc32_ieee;
use crate::execution_observations::{
    LinuxExecutionObservationCollector, LinuxExecutionObservations, RdtscClockReadCompletion,
    RdtscClockReadLedger,
};
use crate::fetch_cache_report::{CallObservation, FetchCacheAccumulator, LinuxFetchCacheReport};
use crate::fetch_cache_sweep::{FetchCacheSweep, FetchSweepReport, SweepConfig};
use crate::fetch_translation_cache::{FetchCacheInvalidation, FetchCacheTag};
use crate::idle_arbiter::{SchedActivity, WakeView};
use crate::irq_source::{BoardIrqSource, IrqBoundaryHook, IrqCounters, NoIrqSource};
use crate::linux_checkpoints::{
    CheckpointRecorder, LinuxCheckpointRecord, LinuxCheckpointTable, LinuxCheckpointTableError,
};
use crate::nic_e1000::irq_source::{NicIntxLine, NicIoapicIrqSource};
use crate::nic_e1000::{
    NIC_PCI_BAR_BASE, NIC_PCI_BAR_BYTES, NIC_PCI_SLOT, NicConfig, NicDevice, NicHandle,
};
use crate::nvme::irq_source::NvmeIoapicIrqSource;
use crate::nvme::{NVME_PCI_BAR_BASE, NVME_PCI_BAR_BYTES, NVME_PCI_SLOT};
use crate::nvram_device::{
    NVRAM_MMIO_BASE, NVRAM_MMIO_BYTES, NvramConfig, NvramContentsError, NvramDevice, NvramHandle,
};
use crate::page_walk::translate_long64_2m_ram_read_only;
use crate::paged_memory_adapter::deliver_nmi_at_boundary;
use crate::paged_memory_adapter::{
    IrqDeliveryFailure, PagedCpl0SetExit, run_cpl0_set_paged_2m_ram_observed_with_sweep,
};
use crate::paged_probe::{FirmwareMmio, run_paged_firmware_probe, run_paged_probe_2m_ram};
use crate::pit_ioapic_irq_source::PitIoapicIrqSource;
use crate::pit_pic_irq_source::PitPicIrqSource;
use crate::smp_scheduler::{
    BoardSmpHost, Executed, QuantumPolicy, SmpError, SmpScheduler, StopRequest,
};
use crate::stop_diagnostic::{self, VcpuDiagnosticState};
use crate::tpm_crb::{
    TPM_CRB_BASE, TPM_CRB_LEN, TpmCommandLog, TpmConfig, TpmCrb, TpmCrbHandle, TpmPlatformPort,
};
use crate::uart_ioapic_irq_source::UartIoapicIrqSource;
use crate::uart_pic_irq_source::UartPicIrqSource;
use crate::vcpu::{
    BOOT_VCPU_INDEX, LINUX_AP_CPUID_PROFILE, MAX_VCPUS, NmiBoundary, StartupApplied, Vcpu,
    VcpuCpuid, vcpu_set,
};
use crate::xhci::irq_source::{XhciIntxLine, XhciIoapicIrqSource};
use crate::{
    ACPI_PM_DESCRIPTOR, ACPI_SCI_GSI, ACPI_SCI_IRQ_FLAGS, AbsentPortRegion, AbsentPorts,
    AccessWidth, AcpiPm, AcpiPmHandle, BusAccessError, BusBuildError, CMOS_INDEX_PORT,
    CMOS_PORT_BYTES, DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES, DISPLAY_REGISTERS_BASE,
    DISPLAY_REGISTERS_BYTES, DISPLAY_SECOND_FRAMEBUFFER_BASE, DMA_PAGE_0_PORT,
    DMA_PAGE_0_PORT_BYTES, DisplayDevice, DisplayHandle, DmaPage0, GuestLinearAddress,
    GuestPhysicalAddress, GuestPhysicalRange, IO_APIC_MMIO_BASE, IO_APIC_MMIO_SIZE, IoApic,
    LOCAL_APIC_MMIO_BASE, LOCAL_APIC_MMIO_SIZE, LocalApic, LocalApicHandle, Long64ProbeConfig,
    MachineBus, MachineMemoryMap, MachineStopReason, MemoryAccessError, MemoryRegionKind,
    MemoryRegionSpec, MmioBinding, NVME_MMIO_BASE, NVME_MMIO_BYTES, NvmeConfig, NvmeConfigError,
    NvmeDevice, NvmeHandle, PCI_CONF1_BASE_PORT, PCI_CONF1_PORT_BYTES, PCI_ECAM_DESCRIPTOR,
    PIC_ELCR_BASE_PORT, PIC_ELCR_PORT_BYTES, PIC_MASTER_BASE_PORT, PIC_PORT_BYTES,
    PIC_SLAVE_BASE_PORT, PIT_BASE_PORT, PIT_PORT_B, PIT_PORT_B_BYTES, PIT_PORT_BYTES,
    PagedProbeExit, PagedProbeIntegrationError, PagedProbeQuantumReport, PagedProbeRejection,
    PciEcam, Pic8259Handle, Pic8259Pair, Pit8254Devices, Pit8254Handle, PortAddress, PortRange,
    PortRegionBinding, RamLimits, RtcCmos, TrackedAccessError, Uart16550Handle, Uart16550PollingTx,
    UartPortSpec, VirtualClock, VirtualClockError, VirtualClockHandle, run_paged_probe,
    run_paged_probe_with_rdtsc,
};
use crate::{
    DiagnosticReadError, DiagnosticReadFailure, DiagnosticTranslateError, DisplayReadError,
    FrameInfo, HidDevices, XHCI_PCI_BAR_BASE, XHCI_PCI_BAR_BYTES, XHCI_PCI_SLOT, XhciConfig,
    XhciDevice, XhciHandle,
};
use od_isa::cpuid::CpuidProfile;
use od_isa::execute::{Cpl0ProfileSet, GuestFpState, RunExit, TranslationContextChange};
use od_isa::memory::{
    AccessContext, AccessKind, AccessOrigin, InstructionMode, PageFaultRecord, PrivilegeLevel,
};
use od_isa::{CpuActivity, INTEGER_FLAGS, IretqUserEntry, LongModeState, Register, StiShadow};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) mod vcpu_quantum;
pub(crate) mod windows_quantum;

/// Image size, fixed by the contract (FIRMWARE_BOOT.md 3.2).
pub const FIRMWARE_IMAGE_BYTES: usize = 0x0040_0000;
/// ROM window `[0xFFC0_0000, 2^32)` (FIRMWARE_BOOT.md section 2).
pub const FIRMWARE_ROM_BASE: u64 = 0xFFC0_0000;
/// Link base of the image and start of the RAM shadow.
pub const FIRMWARE_LINK_BASE: u64 = 0x0020_0000;
/// Handoff block GPA; also the value of `RDI` at entry.
pub const FIRMWARE_HANDOFF_GPA: u64 = 0x0010_0000;
pub const FIRMWARE_HANDOFF_WINDOW_BYTES: u64 = 0x1_0000;
pub const FIRMWARE_BOOT_STACK_BASE: u64 = 0x0011_0000;
/// Initial `RSP`: the top of the boot stack.
pub const FIRMWARE_BOOT_STACK_TOP: u64 = 0x0015_0000;
/// `CR3` at entry: first page of the temporary page tables.
pub const FIRMWARE_BOOT_PAGE_TABLES_GPA: u64 = 0x0060_0000;
pub const FIRMWARE_MIN_RAM_BYTES: u64 = 128 << 20;
pub const FIRMWARE_MAX_RAM_BYTES: u64 = 0xF_F400_0000;
pub const FIRMWARE_COM1_PORT: u16 = 0x03f8;
pub const FIRMWARE_EFER: u64 = 0x0d00;
/// `IA32_EFER.NXE` (bit 11).
const EFER_NXE: u64 = 1 << 11;
/// ACPI table area (S4-31c, `acpi_tables`): `[0xE_0000, 0xE_F000)`, an E820 ACPI
/// reclaim range in S4-37; the RSDP will sit at its first byte.
pub const FIRMWARE_ACPI_TABLES_BASE: u64 = 0x000E_0000;
pub const FIRMWARE_ACPI_TABLES_BYTES: u64 = 0xF000;
/// FACS page `[0xE_F000, 0xF_0000)`, an E820 ACPI NVS range in S4-37.
pub const FIRMWARE_ACPI_FACS_BASE: u64 = 0x000E_F000;
pub const FIRMWARE_ACPI_FACS_BYTES: u64 = 0x1000;

pub(crate) const FIRMWARE_CR0: u64 = 0x8001_0033;
pub(crate) const FIRMWARE_CR4: u64 = 0x20;

/// GDTR modeled for the unified loop (S7-31c): base 0, limit 0xFFFF, the value after reset
/// (Intel SDM Vol. 3A, 10.1.1, Table 10-1).
pub(crate) const UNIFIED_ENTRY_GDTR_BASE: u64 = 0;
pub(crate) const UNIFIED_ENTRY_GDTR_LIMIT: u16 = 0xffff;
/// Hidden segment caches modeled for the unified loop: limit 0xFFFF_FFFF, access 0x93 (present,
/// writable data), flags 0xC (D/B and G). These are NOT reset values (a reset gives limit
/// 0xFFFF); they are the flat values of the Linux entry state. In 64-bit mode base and limit of
/// SS/DS/ES/FS/GS are not used, so they affect nothing the guest can observe.
pub(crate) const UNIFIED_ENTRY_SEGMENT_LIMIT: u32 = 0xffff_ffff;
pub(crate) const UNIFIED_ENTRY_SEGMENT_ACCESS: u8 = 0x93;
pub(crate) const UNIFIED_ENTRY_SEGMENT_FLAGS: u8 = 0xc;

/// The descriptor-table and segment-cache state the unified loop (S7-31c) gives a ROM entry
/// state, which leaves all of it unmodeled (`LongModeState::default()`, FIRMWARE_BOOT.md, entry
/// contract). The CPL0 set refuses `LGDT` without a modeled GDTR and loads a selector into
/// SS/DS/ES/FS/GS only over a modeled cache. Each field is set only when it is unmodeled, so a
/// second call changes nothing. The ROM replaces all of it with its own GDT in
/// `od_fw_install_gdt`, its first function.
pub(crate) fn model_unified_entry_descriptors(state: &mut LongModeState) {
    let data = od_isa::DataSegmentDescriptorCache {
        base: 0,
        limit: UNIFIED_ENTRY_SEGMENT_LIMIT,
        access: UNIFIED_ENTRY_SEGMENT_ACCESS,
        flags: UNIFIED_ENTRY_SEGMENT_FLAGS,
    };
    let flat = od_isa::FsDescriptorCache {
        limit: UNIFIED_ENTRY_SEGMENT_LIMIT,
        access: UNIFIED_ENTRY_SEGMENT_ACCESS,
        flags: UNIFIED_ENTRY_SEGMENT_FLAGS,
    };
    state.gdtr.get_or_insert(od_isa::state::Gdtr {
        base: UNIFIED_ENTRY_GDTR_BASE,
        limit: UNIFIED_ENTRY_GDTR_LIMIT,
    });
    if state.ss_cache.is_none() {
        state.ss_cache = Some(data);
        state.ss_selector.get_or_insert(0);
    }
    state.ds_cache.get_or_insert(data);
    state.es_cache.get_or_insert(data);
    state.fs_cache.get_or_insert(flat);
    state.gs_cache.get_or_insert(flat);
}
pub(crate) const FIRMWARE_LOW_RAM_LIMIT: u64 = 0xF400_0000;
pub(crate) const FIRMWARE_HIGH_RAM_BASE: u64 = 0x1_0000_0000;
const PAGE: u64 = 0x1000;
/// Count frequency of the LAPIC timer under `linux_profile` (S4-37a4): 100 MHz,
/// before the divide configuration. A board choice (as in S4-27i2), not declared
/// in the handoff.
const FIRMWARE_APIC_TIMER_HZ: u64 = 100_000_000;
/// Virtual time one guest `RDTSC` costs on the board under `linux_profile`
/// (S4-37a6b), like a port read of the PM timer or the PIT.
const RDTSC_TICK_NS: u64 = 1_000;
const NX: u64 = 1 << 63;
const IMAGE_HEADER_BYTES: usize = 0x40;
const IMAGE_MAGIC: &[u8; 8] = b"ODFWIMG1";
const IMAGE_CRC_OFFSET: usize = 0x30;
const SHADOW_END: u64 = FIRMWARE_LINK_BASE + FIRMWARE_IMAGE_BYTES as u64;

// Handoff block v1.0 layout (FIRMWARE_BOOT.md section 6).
const HANDOFF_MAGIC: &[u8; 8] = b"ODHANDOF";
const HANDOFF_HEADER_BYTES: usize = 0xA0;
const FV_APP_HANDOFF_HEADER_BYTES: usize = 0xA8;
const ACPI_HANDOFF_HEADER_BYTES: usize = 0xB0;
const COM2_HANDOFF_HEADER_BYTES: usize = 0xB8;

/// Charge one virtual execution cycle for each retired instruction on this board.
pub const FIRMWARE_EXECUTION_CYCLE_NS: u64 = 1;
const REGION_ENTRY_BYTES: usize = 32;
const DEVICE_ENTRY_BYTES: usize = 48;
/// Devices of handoff v1.0; the optional NVMe entry of v1.1 follows them.
const BASE_DEVICE_COUNT: usize = 7;
const MAX_REGIONS: usize = 128;
const BOARD_PROFILE: u32 = 1;
const NO_OWNER: u32 = 0xFFFF_FFFF;
const NO_GSI: u32 = 0xFFFF_FFFF;

const REGION_RAM: u32 = 1;
const REGION_RESERVED: u32 = 2;
const REGION_MMIO: u32 = 3;
const REGION_ROM: u32 = 4;
const REGION_NVRAM: u32 = 5;
const REGION_FRAMEBUFFER: u32 = 6;
const REGION_HANDOFF: u32 = 7;
const REGION_BOOT_STACK: u32 = 8;
const REGION_FIRMWARE_SHADOW: u32 = 9;
const REGION_BOOT_PAGE_TABLES: u32 = 10;
/// Sub-ranges of low RAM written only with `acpi_tables` (handoff v1.2).
const REGION_ACPI_TABLES: u32 = 11;
const REGION_ACPI_NVS: u32 = 12;

const DEVICE_PRESENT: u32 = 1;
const DEVICE_PIO: u32 = 2;
const DEV_COM1: usize = 0;
const DEV_LAPIC: usize = 1;
const DEV_IOAPIC: usize = 2;
const DEV_DISPLAY: usize = 3;
const DEV_NVRAM: usize = 4;
const DEVICE_CODE_NVRAM: u32 = 5;
const DEV_TPM: usize = 5;
const DEVICE_CODE_TPM: u32 = 6;
/// Device-table index and bus index of the optional NVMe controller (device code 8).
const DEV_NVME_TABLE: usize = 7;
const DEVICE_CODE_NVME: u32 = 8;
/// Device-table index of the PCIe ECAM entry (device code 7, a v1.0 slot).
const DEV_ECAM_TABLE: usize = 6;
const DEVICE_CODE_ECAM: u32 = 7;
/// ACPI fixed hardware: PM block and SCI route (S4-31c, handoff v1.2).
const DEVICE_CODE_ACPI_PM: u32 = 9;
/// RTC/CMOS ports and deterministic UTC base time (handoff v1.4, S7-14).
const DEVICE_CODE_RTC_CMOS: u32 = 10;
/// Optional second UART (COM2) for the agent channel (handoff v1.19, S11-21).
const DEVICE_CODE_COM2: u32 = 11;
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
const HANDOFF_MINOR_COM2: u16 = 19;
const HANDOFF_MINOR_MULTI_NVME: u16 = 20;
const EXTRA_NVME_BASES: [u64; 3] = [0xFC04_0000, 0xFC04_4000, 0xFC04_8000];
const EXTRA_NVME_PCI_SLOTS: [u64; 3] = [8, 9, 10];
const EXTRA_NVME_GSIS: [u32; 3] = [20, 21, 22];
const HANDOFF_FEATURE_ENFORCE_PE: u32 = 1 << 0;
const HANDOFF_FEATURE_PKCS7_VERIFY: u32 = 1 << 1;
const MAX_RTC_BASE_UNIX_SECONDS: u64 = 253_402_300_799;
/// Handoff minor version emitted when the NVMe entry is present.
const HANDOFF_MINOR_NVME: u16 = 1;
/// Handoff minor version emitted when the ACPI fixed hardware entry (code 9) is present.
const HANDOFF_MINOR_ACPI: u16 = 2;
const HANDOFF_MINOR_NVME_PCI: u16 = 3;

/// A diagnostic application selected from the built-in firmware volume.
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
    /// Counts boots in an NVRAM variable and resets the machine (S7-26); handoff v1.13 like `Tpm`.
    Reboot = 10,
}

/// Owned tools-media bytes and a distinct controller identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolsNvmeConfig {
    pub identity: NvmeConfig,
    pub bytes: Arc<[u8]>,
}

/// Host-supplied board configuration. Defaults follow FIRMWARE_BOOT.md 6.1.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FirmwareBoardConfig {
    /// Total RAM `R`: a multiple of 2 MiB in `[128 MiB, 0xF_F400_0000]`.
    pub ram_bytes: u64,
    /// Second display screen (DISPLAY_DEVICE.md 16.3).
    pub second_screen: bool,
    /// Primary display device. Defaults to true for the existing firmware profile;
    /// the S5 NVMe stand profile disables it.
    pub display_enabled: bool,
    pub tsc_hz: u64,
    /// SMBIOS Type 1 UUID bytes, copied verbatim; all zero means "absent".
    pub system_uuid: [u8; 16],
    /// ASCII `0x20..=0x7E`, at most 64 bytes; empty means no serial number.
    pub serial: Vec<u8>,
    /// Ordered NVMe configurations. Empty and single-entry profiles retain legacy bytes.
    /// Multiple entries are validated but construction is not yet supported.
    pub nvme: Vec<NvmeConfig>,
    /// Firmware-unmanaged PCI-only read-only tools namespace.
    pub tools_nvme: Option<ToolsNvmeConfig>,
    /// Empty, permanently read-only tools endpoint reserved for a verified snapshot.
    /// The identity namespace size must equal the verified snapshot size.
    pub tools_nvme_empty: Option<NvmeConfig>,
    /// Optional variable device. Its presence uses handoff v1.7 and slot 5.
    pub nvram: Option<NvramConfig>,
    /// Optional TPM 2.0 CRB. Requires ACPI and handoff v1.13.
    pub tpm: Option<TpmConfig>,
    /// Direct Linux boot only: expose NVMe at 00:04.0 with BAR0/1 and INTx.
    /// Requires `nvme` and `linux_profile` and selects handoff v1.3.
    pub nvme_pci: bool,
    /// USB xHCI controller with a keyboard on port 1 and an absolute pointer on port 2
    /// (S8-42, S8-43; `XHCI_DEVICE.md`): PCI function 00:05.0 with BAR0 `[0xFC00_8000,
    /// 0xFC00_C000)`, INTA on GSI 17. Requires `pci_ecam`. `None` keeps the board, the handoff
    /// block and the ACPI manifest hash byte for byte: the controller has no handoff device
    /// code (firmware finds it by PCI enumeration), only the memory map and its region table
    /// gain the BAR window.
    pub xhci: Option<XhciConfig>,
    /// Network interface (S11-32; `NIC_DEVICE.md`): an 82540EM-compatible NIC at PCI function
    /// 00:06.0 with BAR0 `[0xFC02_0000, 0xFC04_0000)` and INTA on GSI 18, the board form of
    /// `network = nat`. Requires `pci_ecam`. `None` (`network = none`) keeps the board, the
    /// handoff block and the ACPI manifest hash byte for byte: the NIC has no handoff device
    /// code (firmware finds it by PCI enumeration), only the memory map and its region table
    /// gain the BAR window. The host connects the backend with `NicHandle::attach_backend`.
    pub nic: Option<NicConfig>,
    /// Audio controller (S11-42; `AUDIO_DEVICE.md`): an Intel HD Audio-compatible controller
    /// (8086:2668, class 0x040300) with one output stream and one codec at PCI function 00:07.0,
    /// BAR0 `[0xFC00_C000, 0xFC01_0000)`, INTA on GSI 19. Opt-in and off by default: the board
    /// of `VIRTUAL_BOARD.md` does not include it until its owner decides. Requires `pci_ecam`.
    /// `false` keeps the board, the handoff block and the ACPI manifest hash byte for byte; with
    /// it only the memory map and its region table gain the BAR window. The host connects the
    /// output with `HdaHandle::attach_sink`.
    pub audio: bool,
    /// PCI configuration device (S4-30c): ECAM window plus conf1 ports 0xCF8..=0xCFF
    /// over bus 0. `false` keeps handoff v1.0 byte for byte (code 7
    /// `PRESENT = 0`); `true` makes code 7 `PRESENT = 1` (a v1.0 slot, so
    /// `version_minor` and the entry count do not change) and adds the MMIO
    /// region of the window. The Linux board may provide an NVMe PCI function.
    pub pci_ecam: bool,
    /// ACPI fixed hardware (S7-14a): PM1a event/control, PM timer and reset
    /// register on ports `0x0600..0x0610`. The handoff block does not describe it
    /// (`false` and `true` give the same bytes); `ACPI_PM_DESCRIPTOR` is the
    /// source of the FADT. With the flag `run_boot` stops on an S5 or reset write.
    pub acpi_pm: bool,
    /// ACPI discovery tables manifest (S4-31c). `false` keeps handoff v1.0 (or
    /// v1.1 with NVMe) byte for byte. `true` requires `acpi_pm` and adds device
    /// code 9 (the PM block and the SCI route: GSI 9, level, active-low), splits
    /// low RAM in the region table into RAM, `ACPI_TABLES`
    /// `[0xE_0000, 0xE_F000)`, `ACPI_NVS` `[0xE_F000, 0xF_0000)` and RAM again,
    /// and raises `version_minor` to 2. The memory map is unchanged (the range
    /// is part of the low RAM region); no table bytes are written yet (S4-31d..g).
    pub acpi_tables: bool,
    /// Optional deterministic RTC base time in UTC Unix seconds (S7-14). Supplying it
    /// adds handoff device code 10 and requires an image with `handoff_minor_max >= 4`.
    /// This value is explicit configuration; the machine never reads host wall time.
    pub rtc_base_unix_seconds: Option<u64>,
    /// A present selector requests the handoff v1.5 header extension.
    pub fv_app: Option<FirmwareFvApp>,
    /// Linux profile (S4-37a1), opt-in. Requires `acpi_pm`, `acpi_tables` and
    /// `pci_ecam` (otherwise `Config`). Binds, on the board clock: the PIT
    /// `0x40..=0x43` and port B `0x61`, the 8259 pair `0x20..=0x21` and
    /// `0xA0..=0xA1`, and the absent-device sinks (read `0xFF`, write ignored)
    /// for CMOS `0x70..=0x71`, `0xED` and `0x80`. The handoff and ACPI manifest
    /// are unchanged unless the separate `nvme_pci` option is selected.
    /// Not bound: `0x60/0x64` (a trap), LAPIC shared timer, port tick, IRQ delivery.
    pub linux_profile: bool,
    /// The agent channel (S11-21, ADR-0007): a second UART at COM2 (`0x2F8..0x2FF`, IRQ3, 16450
    /// profile) with bounded host queues ([`crate::AgentChannel`], `AGENT_CHANNEL_DEVICE.md`). `false`
    /// (the default) is the board as it was: nothing is bound at `0x2F8` (a trap, or the absent
    /// UART under the Linux profile, S7-31j). `true` binds the device there instead and takes
    /// `AbsentPortRegion::Uart2` off the Linux profile. It does not change the handoff block or the
    /// ACPI manifest unless the manifest records COM2 (see the spec). The run loops pump the
    /// channel with COM1 and end a quantum on its occupied THR; the IOAPIC board
    /// ([`Self::enable_uart_ioapic_irq4`]) routes its IRQ3 line to INTIN3. Needs no other option.
    pub agent_channel: bool,
    /// Number of vCPUs `N` (S6-11), `1..=4`; `1` is the board as it was. Each has its own Local
    /// APIC with APIC ID equal to its index, and the IOAPIC accepts those IDs as destinations.
    /// Only the boot processor runs; the v1.17 handoff reports this count, while the ACPI blob
    /// and CPUID still describe one processor (their `N` is S6-15/S7-02).
    pub vcpu_count: usize,
}

impl Default for FirmwareBoardConfig {
    fn default() -> Self {
        Self {
            ram_bytes: FIRMWARE_MIN_RAM_BYTES,
            second_screen: false,
            display_enabled: true,
            tsc_hz: 1_000_000_000,
            system_uuid: [0; 16],
            serial: Vec::new(),
            nvme: Vec::new(),
            tools_nvme: None,
            tools_nvme_empty: None,
            nvram: None,
            tpm: None,
            nvme_pci: false,
            xhci: None,
            nic: None,
            audio: false,
            pci_ecam: false,
            acpi_pm: false,
            acpi_tables: false,
            rtc_base_unix_seconds: None,
            fv_app: None,
            linux_profile: false,
            agent_channel: false,
            vcpu_count: 1,
        }
    }
}

impl FirmwareBoardConfig {
    /// Host-side S5 NVMe stand: 128 MiB RAM, COM1, LAPIC/IOAPIC, PM timer block,
    /// and the polling NVMe controller, without PCI, display, vTPM, or network.
    pub fn s5_nvme_stand() -> Self {
        Self {
            display_enabled: false,
            nvme: vec![NvmeConfig::default()],
            acpi_pm: true,
            ..Self::default()
        }
    }

    /// Manifest hash of the ACPI table blob for this board (S4-31d): SHA-256 over the resolved
    /// device table (the entries the handoff block would carry), see
    /// [`crate::acpi_manifest_hash`]. A blob built for another configuration carries another
    /// hash and is refused by [`crate::validate_acpi_blob`]; changing the configuration
    /// therefore requires rebuilding the blob.
    pub fn acpi_manifest_hash(&self) -> Result<crate::AcpiManifestHash, FirmwareBoardError> {
        validate_config(self)?;
        if self.nvme.len() > 1 {
            return Err(FirmwareBoardError::Config(
                "multiple NVMe controllers are not implemented",
            ));
        }
        let devices = configured_board_devices(self);
        let encoded: Vec<[u8; DEVICE_ENTRY_BYTES]> =
            devices.iter().copied().map(DeviceEntry::to_bytes).collect();
        crate::acpi_manifest_hash(&encoded).map_err(|_| {
            FirmwareBoardError::Config("the device table has an invalid or repeated type code")
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum FirmwareBoardError {
    ImageSize {
        expected: usize,
        actual: usize,
    },
    /// A header field differs from the v1 contract (the host never starts the guest).
    ImageHeader {
        field: &'static str,
        value: u64,
    },
    /// A header read ran past the end of the buffer (malformed input, not a panic).
    ImageTruncated {
        offset: usize,
        len: usize,
    },
    ImageCrc {
        stored: u32,
        computed: u32,
    },
    Config(&'static str),
    Nvme(NvmeConfigError),
    Nvram(NvramContentsError),
    Tpm(od_tpm::StateError),
    BootTablesDoNotFit {
        required_end: u64,
        ram_end: u64,
    },
    TooManyRegions(usize),
    PageTableCountMismatch {
        expected: u64,
        built: u64,
    },
    Memory(MemoryAccessError),
    BusBuild(BusBuildError),
    Bus(BusAccessError),
    Clock(VirtualClockError),
    /// An external interrupt could not be delivered during a Linux run. Keep the original
    /// typed failure's Debug form and the guest execution point for the host evidence record.
    ExternalInterruptDelivery {
        vector: u8,
        failure: String,
        rip: u64,
        cs_selector: Option<u16>,
    },
    /// An application processor in legacy mode (the trampoline between SIPI and its 64-bit jump,
    /// S6-16c) stopped on an instruction or a state the real-mode, protected-mode or long-mode
    /// entry models do not admit. The vCPU keeps its state (the refusal changes nothing).
    ApLegacyRefused {
        cpu: usize,
        refusal: crate::ap_legacy_exec::ApLegacyRefusal,
    },
    /// The long-mode quantum of a vCPU ([`LoadedFirmwareBoard::run_vcpu_set_quantum`], S6-16d)
    /// ended on something other than a budget, a stop request, a `HLT` or a partial `REP`: a
    /// fault, a page fault, an unsupported instruction, a refused configuration. `detail` is the
    /// `Debug` text of the set exit; the vCPU keeps the state the failing call left.
    VcpuQuantum {
        cpu: usize,
        detail: String,
    },
    /// A peer did not acknowledge a generated-code revocation before the bounded wait expired.
    CodeWatchRevocationTimeout {
        cpu: usize,
        detail: String,
    },
}

impl fmt::Display for FirmwareBoardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "firmware board v1 load failed: {self:?}")
    }
}

impl std::error::Error for FirmwareBoardError {}

/// `N` bytes at `offset`, or `ImageTruncated` when the buffer is too short
/// (no panic on a malformed buffer).
fn le_bytes<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], FirmwareBoardError> {
    let truncated = || FirmwareBoardError::ImageTruncated {
        offset,
        len: bytes.len(),
    };
    let end = offset.checked_add(N).ok_or_else(truncated)?;
    bytes
        .get(offset..end)
        .and_then(|slice| <[u8; N]>::try_from(slice).ok())
        .ok_or_else(truncated)
}
fn le_u16(bytes: &[u8], offset: usize) -> Result<u16, FirmwareBoardError> {
    le_bytes(bytes, offset).map(u16::from_le_bytes)
}
fn le_u32(bytes: &[u8], offset: usize) -> Result<u32, FirmwareBoardError> {
    le_bytes(bytes, offset).map(u32::from_le_bytes)
}
fn le_u64(bytes: &[u8], offset: usize) -> Result<u64, FirmwareBoardError> {
    le_bytes(bytes, offset).map(u64::from_le_bytes)
}

/// Validate the `ODFWIMG1` header (FIRMWARE_BOOT.md 3.2) and return `entry_offset`.
fn validate_image(image: &[u8], required_minor: u16) -> Result<u64, FirmwareBoardError> {
    if image.len() != FIRMWARE_IMAGE_BYTES {
        return Err(FirmwareBoardError::ImageSize {
            expected: FIRMWARE_IMAGE_BYTES,
            actual: image.len(),
        });
    }
    let bad = |field, value| Err(FirmwareBoardError::ImageHeader { field, value });
    if &image[..8] != IMAGE_MAGIC {
        return bad("magic", le_u64(image, 0)?);
    }
    if le_u32(image, 0x08)? != 1 {
        return bad("format_version", u64::from(le_u32(image, 0x08)?));
    }
    if le_u32(image, 0x0C)? as usize != IMAGE_HEADER_BYTES {
        return bad("header_size", u64::from(le_u32(image, 0x0C)?));
    }
    if le_u64(image, 0x10)? != FIRMWARE_IMAGE_BYTES as u64 {
        return bad("image_size", le_u64(image, 0x10)?);
    }
    if le_u64(image, 0x18)? != FIRMWARE_LINK_BASE {
        return bad("link_base", le_u64(image, 0x18)?);
    }
    let entry_offset = le_u64(image, 0x20)?;
    if !(IMAGE_HEADER_BYTES as u64..FIRMWARE_IMAGE_BYTES as u64).contains(&entry_offset) {
        return bad("entry_offset", entry_offset);
    }
    if le_u16(image, 0x28)? != 1 {
        return bad("handoff_major", u64::from(le_u16(image, 0x28)?));
    }
    // The machine emits handoff v1.0 unless the NVMe entry is configured (v1.1),
    // so the image must understand that minor; for 0 every u16 value passes.
    if le_u16(image, 0x2A)? < required_minor {
        return bad("handoff_minor_max", u64::from(le_u16(image, 0x2A)?));
    }
    if le_u32(image, 0x2C)? != 0 {
        return bad("flags", u64::from(le_u32(image, 0x2C)?));
    }
    if image[0x34..IMAGE_HEADER_BYTES]
        .iter()
        .any(|&byte| byte != 0)
    {
        return bad("reserved", 0);
    }
    let stored = le_u32(image, IMAGE_CRC_OFFSET)?;
    let computed = crc32_ieee(&[
        &image[..IMAGE_CRC_OFFSET],
        &[0; 4],
        &image[IMAGE_CRC_OFFSET + 4..],
    ]);
    if stored != computed {
        return Err(FirmwareBoardError::ImageCrc { stored, computed });
    }
    Ok(entry_offset)
}

fn validate_config(config: &FirmwareBoardConfig) -> Result<(), FirmwareBoardError> {
    if config.nvme.len() > 4 {
        return Err(FirmwareBoardError::Config("at most four NVMe controllers"));
    }
    for (index, nvme) in config.nvme.iter().enumerate() {
        nvme.validate().map_err(FirmwareBoardError::Nvme)?;
        for previous in &config.nvme[..index] {
            if nvme.serial == previous.serial
                || nvme.subsystem_uuid == previous.subsystem_uuid
                || nvme.namespace_uuid == previous.namespace_uuid
            {
                return Err(FirmwareBoardError::Config(
                    "NVMe identities must be distinct",
                ));
            }
        }
    }
    if config.tools_nvme.is_some() && config.tools_nvme_empty.is_some() {
        return Err(FirmwareBoardError::Config(
            "only one tools NVMe configuration is allowed",
        ));
    }
    if let Some(identity) = config
        .tools_nvme
        .as_ref()
        .map(|tools| &tools.identity)
        .or(config.tools_nvme_empty.as_ref())
    {
        identity.validate().map_err(FirmwareBoardError::Nvme)?;
        if config.nvme.len() > 1
            || !config.nvme_pci
            || !config.linux_profile
            || config.vcpu_count != 1
        {
            return Err(FirmwareBoardError::Config(
                "tools NVMe needs at most one primary PCI NVMe, Linux profile and one vCPU",
            ));
        }
        let size = config
            .tools_nvme
            .as_ref()
            .map(|tools| tools.bytes.len() as u64)
            .unwrap_or_else(|| identity.namespace_sectors.saturating_mul(512));
        if !(1 << 20..=128 << 20).contains(&size) || size % 512 != 0 {
            return Err(FirmwareBoardError::Config(
                "tools NVMe size must be 1..=128 MiB and sector aligned",
            ));
        }
        if config.nvme.first().is_some_and(|primary| {
            identity.serial == primary.serial
                || identity.subsystem_uuid == primary.subsystem_uuid
                || identity.namespace_uuid == primary.namespace_uuid
        }) {
            return Err(FirmwareBoardError::Config(
                "NVMe identities must be distinct",
            ));
        }
    }
    if config.ram_bytes % (2 << 20) != 0
        || !(FIRMWARE_MIN_RAM_BYTES..=FIRMWARE_MAX_RAM_BYTES).contains(&config.ram_bytes)
    {
        return Err(FirmwareBoardError::Config(
            "ram_bytes must be a multiple of 2 MiB in [128 MiB, 0xF_F400_0000]",
        ));
    }
    if config.tsc_hz == 0 {
        return Err(FirmwareBoardError::Config("tsc_hz must not be zero"));
    }
    if !(1..=MAX_VCPUS).contains(&config.vcpu_count) {
        return Err(FirmwareBoardError::Config(
            "vcpu_count must be in 1..=MAX_VCPUS",
        ));
    }
    if config.second_screen && !config.display_enabled {
        return Err(FirmwareBoardError::Config(
            "second_screen requires display_enabled",
        ));
    }
    if config.acpi_tables && !config.acpi_pm {
        return Err(FirmwareBoardError::Config(
            "acpi_tables describes the PM block and needs acpi_pm",
        ));
    }
    if config.fv_app == Some(FirmwareFvApp::Rt)
        && !(config.acpi_tables && config.rtc_base_unix_seconds.is_some() && config.nvram.is_some())
    {
        return Err(FirmwareBoardError::Config(
            "rt FV application needs ACPI fixed hardware, RTC and NVRAM",
        ));
    }
    if config.fv_app == Some(FirmwareFvApp::Acpi) && !config.acpi_tables {
        return Err(FirmwareBoardError::Config(
            "acpi FV application needs ACPI tables",
        ));
    }
    if config.fv_app == Some(FirmwareFvApp::Gop) && !config.display_enabled {
        return Err(FirmwareBoardError::Config(
            "gop FV application needs the primary display",
        ));
    }
    if matches!(config.fv_app, Some(FirmwareFvApp::Blk | FirmwareFvApp::Fs))
        && (config.nvme.is_empty() || config.nvme_pci || config.linux_profile)
    {
        return Err(FirmwareBoardError::Config(
            "storage FV application needs fixed NVMe MMIO",
        ));
    }
    if config.tpm.is_some() && !config.acpi_tables {
        return Err(FirmwareBoardError::Config("TPM CRB needs ACPI tables"));
    }
    if config.fv_app == Some(FirmwareFvApp::Tpm) && config.tpm.is_none() {
        return Err(FirmwareBoardError::Config(
            "tpm FV application needs TPM CRB",
        ));
    }
    if config.fv_app == Some(FirmwareFvApp::Reboot)
        && !(config.tpm.is_some() && config.nvram.is_some())
    {
        return Err(FirmwareBoardError::Config(
            "reboot FV application needs the TPM CRB and NVRAM",
        ));
    }
    if config.linux_profile && !(config.acpi_pm && config.acpi_tables && config.pci_ecam) {
        return Err(FirmwareBoardError::Config(
            "linux_profile needs acpi_pm, acpi_tables and pci_ecam",
        ));
    }
    // ISSUE-702: the opt-in PCI functions (xHCI, NIC, audio) are allowed with `linux_profile`
    // too. Their interrupt path (INTx through the IOAPIC chain, quantum cut, HLT wake) exists only
    // in the unified loop of a ROM board (`run_firmware_unified_guest`, Windows guest); the Linux
    // direct loader (`load_linux_direct`), the parallel loops (`thread_parts`) and the Linux variant
    // of `run_firmware_unified_guest` (8259 model) refuse them.
    if config.xhci.is_some() && !config.pci_ecam {
        return Err(FirmwareBoardError::Config("xhci needs pci_ecam"));
    }
    if let Some(nic) = &config.nic {
        if !config.pci_ecam {
            return Err(FirmwareBoardError::Config("nic needs pci_ecam"));
        }
        nic.validate().map_err(|_| {
            FirmwareBoardError::Config("nic mac must be unicast, non-zero and not the gateway")
        })?;
    }
    if config.audio && !config.pci_ecam {
        return Err(FirmwareBoardError::Config("audio needs pci_ecam"));
    }
    if config.nvme_pci
        && ((config.nvme.is_empty()
            && (config.tools_nvme.is_none() && config.tools_nvme_empty.is_none()))
            || !config.linux_profile)
    {
        return Err(FirmwareBoardError::Config(
            "nvme_pci needs nvme and linux_profile",
        ));
    }
    if config.serial.len() > 64 || config.serial.iter().any(|b| !(0x20..=0x7e).contains(b)) {
        return Err(FirmwareBoardError::Config(
            "serial must be at most 64 ASCII 0x20..0x7E bytes",
        ));
    }
    if config
        .rtc_base_unix_seconds
        .is_some_and(|seconds| seconds > MAX_RTC_BASE_UNIX_SECONDS)
    {
        return Err(FirmwareBoardError::Config(
            "RTC base time must be a UTC Unix timestamp through 9999-12-31",
        ));
    }
    Ok(())
}

/// One entry of the device table. The same list builds the bus bindings, the
/// MMIO windows of the memory map and the handoff block (S7-03, item 2).
#[derive(Clone, Copy, Debug)]
struct DeviceEntry {
    code: u32,
    flags: u32,
    base: u64,
    length: u64,
    gsi: u32,
    irq_flags: u32,
    param0: u64,
    param1: u64,
}

impl DeviceEntry {
    const fn present(&self) -> bool {
        self.flags & DEVICE_PRESENT != 0
    }
    const fn is_mmio(&self) -> bool {
        self.present() && self.flags & DEVICE_PIO == 0
    }
    /// The 48-byte handoff encoding of the entry (FIRMWARE_BOOT.md 6.3).
    fn to_bytes(self) -> [u8; DEVICE_ENTRY_BYTES] {
        let mut raw = [0u8; DEVICE_ENTRY_BYTES];
        raw[0x00..0x04].copy_from_slice(&self.code.to_le_bytes());
        raw[0x04..0x08].copy_from_slice(&self.flags.to_le_bytes());
        raw[0x08..0x10].copy_from_slice(&self.base.to_le_bytes());
        raw[0x10..0x18].copy_from_slice(&self.length.to_le_bytes());
        raw[0x18..0x1C].copy_from_slice(&self.gsi.to_le_bytes());
        raw[0x1C..0x20].copy_from_slice(&self.irq_flags.to_le_bytes());
        raw[0x20..0x28].copy_from_slice(&self.param0.to_le_bytes());
        raw[0x28..0x30].copy_from_slice(&self.param1.to_le_bytes());
        raw
    }
    const fn absent(code: u32) -> Self {
        Self {
            code,
            flags: 0,
            base: 0,
            length: 0,
            gsi: NO_GSI,
            irq_flags: 0,
            param0: 0,
            param1: 0,
        }
    }
}

/// Device table of firmware board v1 (FIRMWARE_BOOT.md 6.3). The base NVRAM, TPM CRB,
/// and ECAM slots start absent. ECAM is `PRESENT = 0` unless
/// `pci_ecam` is set (S4-30c). With `nvme` the table gets the eighth entry,
/// device code 8 (FIRMWARE_BOOT.md 6.3); with `acpi_tables` the last entry is code 9.
fn board_devices(nvme: bool, pci_ecam: bool, acpi_tables: bool, display: bool) -> Vec<DeviceEntry> {
    let mmio = |code, base, length| DeviceEntry {
        code,
        flags: DEVICE_PRESENT,
        base,
        length,
        gsi: NO_GSI,
        irq_flags: 0,
        param0: 0,
        param1: 0,
    };
    let mut devices = vec![
        DeviceEntry {
            code: 1,
            flags: DEVICE_PRESENT | DEVICE_PIO,
            base: u64::from(FIRMWARE_COM1_PORT),
            length: 8,
            gsi: 4,
            irq_flags: 0,
            param0: 1,
            param1: 0,
        },
        mmio(2, LOCAL_APIC_MMIO_BASE, LOCAL_APIC_MMIO_SIZE),
        mmio(3, IO_APIC_MMIO_BASE, IO_APIC_MMIO_SIZE),
        if display {
            mmio(4, DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES)
        } else {
            DeviceEntry::absent(4)
        },
        DeviceEntry::absent(DEVICE_CODE_NVRAM),
        DeviceEntry::absent(DEVICE_CODE_TPM),
        DeviceEntry::absent(DEVICE_CODE_ECAM),
    ];
    debug_assert_eq!(devices.len(), BASE_DEVICE_COUNT);
    if pci_ecam {
        let ecam = PCI_ECAM_DESCRIPTOR;
        devices[DEV_ECAM_TABLE] = DeviceEntry {
            param0: u64::from(ecam.segment),
            param1: ecam.handoff_param1(),
            ..mmio(DEVICE_CODE_ECAM, ecam.base, ecam.size)
        };
    }
    if nvme {
        // Polling only: no IRQ route in slice A (`gsi = 0xFFFF_FFFF`).
        devices.push(mmio(DEVICE_CODE_NVME, NVME_MMIO_BASE, NVME_MMIO_BYTES));
    }
    if acpi_tables {
        // PIO block with the SCI route; the entry follows NVMe when both exist.
        let pm = ACPI_PM_DESCRIPTOR;
        devices.push(DeviceEntry {
            code: DEVICE_CODE_ACPI_PM,
            flags: DEVICE_PRESENT | DEVICE_PIO,
            base: u64::from(pm.base_port),
            length: u64::from(pm.port_bytes),
            gsi: ACPI_SCI_GSI,
            irq_flags: ACPI_SCI_IRQ_FLAGS,
            param0: pm.handoff_param0(),
            param1: pm.handoff_param1(),
        });
    }
    devices
}

fn configured_board_devices(config: &FirmwareBoardConfig) -> Vec<DeviceEntry> {
    let mut devices = board_devices(
        !config.nvme.is_empty(),
        config.pci_ecam,
        config.acpi_tables,
        config.display_enabled,
    );
    if let Some(nvram) = &config.nvram {
        devices[DEV_NVRAM] = DeviceEntry {
            flags: DEVICE_PRESENT,
            base: NVRAM_MMIO_BASE,
            length: NVRAM_MMIO_BYTES,
            param0: if nvram.is_protected() { 2 } else { 0 },
            ..DeviceEntry::absent(DEVICE_CODE_NVRAM)
        };
    }
    if config.tpm.is_some() {
        devices[DEV_TPM] = DeviceEntry {
            flags: DEVICE_PRESENT,
            base: TPM_CRB_BASE,
            length: TPM_CRB_LEN,
            ..DeviceEntry::absent(DEVICE_CODE_TPM)
        };
    }
    if let Some(base_unix_seconds) = config.rtc_base_unix_seconds {
        devices.push(DeviceEntry {
            code: DEVICE_CODE_RTC_CMOS,
            flags: DEVICE_PRESENT | DEVICE_PIO,
            base: 0x70,
            length: 2,
            gsi: NO_GSI,
            irq_flags: 0,
            param0: base_unix_seconds,
            param1: 0,
        });
    }
    if config.agent_channel {
        let spec = UartPortSpec::COM2;
        devices.push(DeviceEntry {
            code: DEVICE_CODE_COM2,
            flags: DEVICE_PRESENT | DEVICE_PIO,
            base: u64::from(spec.base_port),
            length: u64::from(UartPortSpec::PORT_BYTES),
            gsi: u32::from(spec.irq_line),
            irq_flags: 0,
            param0: 2,
            param1: 0,
        });
    }
    if let Some(nvme) = devices.get_mut(DEV_NVME_TABLE)
        && config.nvme_pci
        && nvme.code == DEVICE_CODE_NVME
    {
        nvme.base = NVME_PCI_BAR_BASE;
        nvme.length = NVME_PCI_BAR_BYTES;
        nvme.gsi = crate::apic_pair::NVME_PIN as u32;
        nvme.irq_flags = 0b11;
        nvme.param0 = u64::from(NVME_PCI_SLOT);
    }
    for (ordinal, base) in EXTRA_NVME_BASES
        .iter()
        .enumerate()
        .take(config.nvme.len().saturating_sub(1))
    {
        devices.push(DeviceEntry {
            code: DEVICE_CODE_NVME,
            flags: DEVICE_PRESENT,
            base: *base,
            length: if config.nvme_pci {
                NVME_PCI_BAR_BYTES
            } else {
                NVME_MMIO_BYTES
            },
            gsi: if config.nvme_pci {
                EXTRA_NVME_GSIS[ordinal]
            } else {
                NO_GSI
            },
            irq_flags: if config.nvme_pci { 3 } else { 0 },
            param0: if config.nvme_pci {
                EXTRA_NVME_PCI_SLOTS[ordinal]
            } else {
                0
            },
            param1: 0,
        });
    }
    devices
}

/// `version_minor` of the handoff block, per FIRMWARE_BOOT.md 6.4.
fn handoff_minor(config: &FirmwareBoardConfig, devices: &[DeviceEntry]) -> u16 {
    let minor = if config.nvme.len() > 1 {
        HANDOFF_MINOR_MULTI_NVME
    } else if config.agent_channel {
        HANDOFF_MINOR_COM2
    } else if config.nvram.as_ref().is_some_and(NvramConfig::is_protected) {
        HANDOFF_MINOR_PROTECTED_NVRAM
    } else if config.tpm.is_some() {
        HANDOFF_MINOR_TPM
    } else if config.fv_app == Some(FirmwareFvApp::Fs) {
        HANDOFF_MINOR_FV_APP_FS
    } else if config.fv_app == Some(FirmwareFvApp::Blk) {
        HANDOFF_MINOR_FV_APP_BLK
    } else if config.fv_app == Some(FirmwareFvApp::Gop) {
        HANDOFF_MINOR_FV_APP_GOP
    } else if config.fv_app == Some(FirmwareFvApp::Acpi) {
        HANDOFF_MINOR_FV_APP_ACPI
    } else if config.fv_app == Some(FirmwareFvApp::Rt) {
        HANDOFF_MINOR_FV_APP_RT
    } else if config.nvram.is_some() {
        HANDOFF_MINOR_NVRAM
    } else if config.fv_app == Some(FirmwareFvApp::Vars) {
        HANDOFF_MINOR_FV_APP_VARS
    } else if config.fv_app.is_some() {
        HANDOFF_MINOR_FV_APP
    } else if devices.iter().any(|d| d.code == DEVICE_CODE_RTC_CMOS) {
        HANDOFF_MINOR_RTC
    } else if devices
        .iter()
        .any(|d| d.code == DEVICE_CODE_NVME && d.gsi != u32::MAX)
    {
        HANDOFF_MINOR_NVME_PCI
    } else if devices.iter().any(|d| d.code == DEVICE_CODE_ACPI_PM) {
        HANDOFF_MINOR_ACPI
    } else if devices.iter().any(|d| d.code == DEVICE_CODE_NVME) {
        HANDOFF_MINOR_NVME
    } else {
        0
    };
    if config.vcpu_count > 1 {
        minor.max(HANDOFF_MINOR_SMP)
    } else {
        minor
    }
}

fn range(start: u64, len: u64) -> Result<GuestPhysicalRange, FirmwareBoardError> {
    GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len)
        .map_err(FirmwareBoardError::Memory)
}

fn board_map(
    config: &FirmwareBoardConfig,
    devices: &[DeviceEntry],
) -> Result<MachineMemoryMap, FirmwareBoardError> {
    let low_end = config.ram_bytes.min(FIRMWARE_LOW_RAM_LIMIT);
    let high = config.ram_bytes - low_end;
    let mut regions = vec![MemoryRegionSpec::new(
        range(0, low_end)?,
        MemoryRegionKind::Ram,
    )];
    if high > 0 {
        regions.push(MemoryRegionSpec::new(
            range(FIRMWARE_HIGH_RAM_BASE, high)?,
            MemoryRegionKind::Ram,
        ));
    }
    regions.push(MemoryRegionSpec::new(
        range(FIRMWARE_ROM_BASE, FIRMWARE_IMAGE_BYTES as u64)?,
        MemoryRegionKind::Rom,
    ));
    if config.display_enabled {
        regions.push(MemoryRegionSpec::new(
            range(DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES)?,
            MemoryRegionKind::Framebuffer,
        ));
        if config.second_screen {
            regions.push(MemoryRegionSpec::new(
                range(DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES)?,
                MemoryRegionKind::Framebuffer,
            ));
        }
    }
    for device in devices.iter().filter(|device| device.is_mmio()) {
        regions.push(MemoryRegionSpec::new(
            range(device.base, device.length)?,
            MemoryRegionKind::Mmio,
        ));
    }
    // The xHCI BAR0 has no device-table entry (the firmware enumerates PCI): its window is a
    // memory map region only, and so a region of the handoff table.
    if config.xhci.is_some() {
        regions.push(MemoryRegionSpec::new(
            range(XHCI_PCI_BAR_BASE, XHCI_PCI_BAR_BYTES)?,
            MemoryRegionKind::Mmio,
        ));
    }
    // The same for the NIC BAR0.
    if config.nic.is_some() {
        regions.push(MemoryRegionSpec::new(
            range(NIC_PCI_BAR_BASE, NIC_PCI_BAR_BYTES)?,
            MemoryRegionKind::Mmio,
        ));
    }
    // And for the audio controller BAR0.
    if config.audio {
        regions.push(MemoryRegionSpec::new(
            range(HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES)?,
            MemoryRegionKind::Mmio,
        ));
    }
    if config.tools_nvme.is_some() || config.tools_nvme_empty.is_some() {
        regions.push(MemoryRegionSpec::new(
            range(EXTRA_NVME_BASES[0], NVME_PCI_BAR_BYTES)?,
            MemoryRegionKind::Mmio,
        ));
    }
    MachineMemoryMap::new(36, regions).map_err(FirmwareBoardError::Memory)
}

fn is_mapped(kind: MemoryRegionKind) -> bool {
    kind != MemoryRegionKind::Reserved
}

/// `N` of FIRMWARE_BOOT.md section 4: distinct 2 MiB blocks (PT pages), 1 GiB
/// blocks (PD), 512 GiB blocks (PDPT) touched by mapped regions, plus the PML4.
fn boot_page_table_count(map: &MachineMemoryMap) -> u64 {
    let (mut pt, mut pd, mut pdpt) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for region in map.regions().iter().filter(|region| is_mapped(region.kind)) {
        let first = region.range.start().get();
        let last = first + region.range.len() - 1;
        pt.extend(first >> 21..=last >> 21);
        pd.extend(first >> 30..=last >> 30);
        pdpt.extend(first >> 39..=last >> 39);
    }
    (pt.len() + pd.len() + pdpt.len()) as u64 + 1
}

/// Temporary identity tables, 4 KiB leaves only (FIRMWARE_BOOT.md section 4).
/// Pages are allocated in order of first use over the address-sorted regions;
/// the PML4 is page 0.
fn build_boot_tables(
    map: &MachineMemoryMap,
    root: u64,
    expected_pages: u64,
) -> Result<Vec<u8>, FirmwareBoardError> {
    let mut entries: Vec<u64> = vec![0; 512];
    let mut pdpt: BTreeMap<u64, usize> = BTreeMap::new();
    let mut pd: BTreeMap<u64, usize> = BTreeMap::new();
    let mut pt: BTreeMap<u64, usize> = BTreeMap::new();
    let table_address = |page: usize| root + page as u64 * PAGE;
    fn allocate(entries: &mut Vec<u64>) -> usize {
        entries.resize(entries.len() + 512, 0);
        entries.len() / 512 - 1
    }
    for region in map.regions().iter().filter(|region| is_mapped(region.kind)) {
        let leaf_flags = match region.kind {
            MemoryRegionKind::Ram => 0x3,
            MemoryRegionKind::Rom => 0x1 | NX,
            _ => 0x3 | NX,
        };
        let start = region.range.start().get();
        let end = start + region.range.len();
        for address in (start..end).step_by(PAGE as usize) {
            let pml4_index = ((address >> 39) & 511) as usize;
            let pdpt_index = ((address >> 30) & 511) as usize;
            let pd_index = ((address >> 21) & 511) as usize;
            let pt_index = ((address >> 12) & 511) as usize;
            let pdpt_page = *pdpt.entry(address >> 39).or_insert_with(|| {
                let page = allocate(&mut entries);
                entries[pml4_index] = table_address(page) | 0x3;
                page
            });
            let pd_page = *pd.entry(address >> 30).or_insert_with(|| {
                let page = allocate(&mut entries);
                entries[pdpt_page * 512 + pdpt_index] = table_address(page) | 0x3;
                page
            });
            let pt_page = *pt.entry(address >> 21).or_insert_with(|| {
                let page = allocate(&mut entries);
                entries[pd_page * 512 + pd_index] = table_address(page) | 0x3;
                page
            });
            entries[pt_page * 512 + pt_index] = address | leaf_flags;
        }
    }
    let built = (entries.len() / 512) as u64;
    if built != expected_pages {
        return Err(FirmwareBoardError::PageTableCountMismatch {
            expected: expected_pages,
            built,
        });
    }
    Ok(entries
        .iter()
        .flat_map(|entry| entry.to_le_bytes())
        .collect())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct HandoffRegion {
    kind: u32,
    attrs: u32,
    base: u64,
    length: u64,
    owner: u32,
}

/// Handoff region table: every region of the map, with the lowest RAM region
/// split by the boot reservations of FIRMWARE_BOOT.md section 2.
/// The boot page tables region is fixed at `FIRMWARE_BOOT_PAGE_TABLES_GPA`, which must equal
/// `SHADOW_END` (checked in `assemble_board`).
fn handoff_regions(
    map: &MachineMemoryMap,
    devices: &[DeviceEntry],
    page_table_bytes: u64,
) -> Vec<HandoffRegion> {
    let owner_of = |base: u64| {
        devices
            .iter()
            .position(|device| device.is_mmio() && device.base == base)
            .map_or(NO_OWNER, |index| index as u32)
    };
    let mut table = Vec::new();
    for region in map.regions() {
        let base = region.range.start().get();
        let length = region.range.len();
        let simple = |kind, attrs, owner| HandoffRegion {
            kind,
            attrs,
            base,
            length,
            owner,
        };
        match region.kind {
            MemoryRegionKind::Ram if base == 0 => {
                let tables_end = FIRMWARE_BOOT_PAGE_TABLES_GPA + page_table_bytes;
                // Code 9 present: the ACPI table area and the FACS page are cut
                // out of low RAM below the handoff block (S4-31c).
                let acpi = devices.iter().any(|d| d.code == DEVICE_CODE_ACPI_PM);
                let facs_end = FIRMWARE_ACPI_FACS_BASE + FIRMWARE_ACPI_FACS_BYTES;
                let mut pieces = Vec::new();
                if acpi {
                    pieces.extend([
                        (0, FIRMWARE_ACPI_TABLES_BASE, REGION_RAM),
                        (
                            FIRMWARE_ACPI_TABLES_BASE,
                            FIRMWARE_ACPI_FACS_BASE,
                            REGION_ACPI_TABLES,
                        ),
                        (FIRMWARE_ACPI_FACS_BASE, facs_end, REGION_ACPI_NVS),
                        (facs_end, FIRMWARE_HANDOFF_GPA, REGION_RAM),
                    ]);
                } else {
                    pieces.push((0, FIRMWARE_HANDOFF_GPA, REGION_RAM));
                }
                pieces.extend([
                    (
                        FIRMWARE_HANDOFF_GPA,
                        FIRMWARE_BOOT_STACK_BASE,
                        REGION_HANDOFF,
                    ),
                    (
                        FIRMWARE_BOOT_STACK_BASE,
                        FIRMWARE_BOOT_STACK_TOP,
                        REGION_BOOT_STACK,
                    ),
                    (FIRMWARE_BOOT_STACK_TOP, FIRMWARE_LINK_BASE, REGION_RAM),
                    (FIRMWARE_LINK_BASE, SHADOW_END, REGION_FIRMWARE_SHADOW),
                    (
                        FIRMWARE_BOOT_PAGE_TABLES_GPA,
                        tables_end,
                        REGION_BOOT_PAGE_TABLES,
                    ),
                    (tables_end, length, REGION_RAM),
                ]);
                for (start, end, kind) in pieces {
                    if end > start {
                        table.push(HandoffRegion {
                            kind,
                            attrs: 0,
                            base: start,
                            length: end - start,
                            owner: NO_OWNER,
                        });
                    }
                }
            }
            MemoryRegionKind::Ram => table.push(simple(REGION_RAM, 0, NO_OWNER)),
            MemoryRegionKind::Reserved => table.push(simple(REGION_RESERVED, 0, NO_OWNER)),
            MemoryRegionKind::Mmio => {
                let kind = if base == NVRAM_MMIO_BASE {
                    REGION_NVRAM
                } else {
                    REGION_MMIO
                };
                table.push(simple(kind, 0, owner_of(base)));
            }
            MemoryRegionKind::Rom => table.push(simple(REGION_ROM, 0, NO_OWNER)),
            MemoryRegionKind::Framebuffer => {
                let screen = u32::from(base == DISPLAY_SECOND_FRAMEBUFFER_BASE);
                table.push(simple(REGION_FRAMEBUFFER, screen, DEV_DISPLAY as u32));
            }
        }
    }
    table
}

fn build_handoff(
    config: &FirmwareBoardConfig,
    devices: &[DeviceEntry],
    regions: &[HandoffRegion],
    minor: u16,
    security_features: u32,
) -> Vec<u8> {
    let header_size = if minor >= HANDOFF_MINOR_COM2 {
        COM2_HANDOFF_HEADER_BYTES
    } else if minor >= HANDOFF_MINOR_FV_APP_ACPI {
        ACPI_HANDOFF_HEADER_BYTES
    } else if minor >= HANDOFF_MINOR_FV_APP {
        FV_APP_HANDOFF_HEADER_BYTES
    } else {
        HANDOFF_HEADER_BYTES
    };
    let region_table_offset = header_size;
    let device_table_offset = region_table_offset + REGION_ENTRY_BYTES * regions.len();
    let total_size = device_table_offset + DEVICE_ENTRY_BYTES * devices.len();
    let mut block = vec![0u8; total_size];
    let put16 = |block: &mut [u8], offset: usize, value: u16| {
        block[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    };
    let put32 = |block: &mut [u8], offset: usize, value: u32| {
        block[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put64 = |block: &mut [u8], offset: usize, value: u64| {
        block[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    };
    block[..8].copy_from_slice(HANDOFF_MAGIC);
    put16(&mut block, 0x08, 1);
    put16(&mut block, 0x0A, minor);
    put32(&mut block, 0x0C, header_size as u32);
    put32(&mut block, 0x10, total_size as u32);
    // 0x14 crc32 is filled last.
    put32(&mut block, 0x1C, config.vcpu_count as u32);
    put64(&mut block, 0x20, config.tsc_hz);
    put32(&mut block, 0x28, BOARD_PROFILE);
    put32(&mut block, 0x30, region_table_offset as u32);
    put32(&mut block, 0x34, regions.len() as u32);
    put32(&mut block, 0x38, REGION_ENTRY_BYTES as u32);
    put32(&mut block, 0x3C, device_table_offset as u32);
    put32(&mut block, 0x40, devices.len() as u32);
    put32(&mut block, 0x44, DEVICE_ENTRY_BYTES as u32);
    block[0x48..0x58].copy_from_slice(&config.system_uuid);
    put16(&mut block, 0x58, config.serial.len() as u16);
    block[0x60..0x60 + config.serial.len()].copy_from_slice(&config.serial);
    if let Some(app) = config.fv_app {
        put32(&mut block, HANDOFF_HEADER_BYTES, app as u32);
    }
    if minor >= HANDOFF_MINOR_FV_APP_ACPI {
        put32(
            &mut block,
            0xA8,
            (1_000 / FIRMWARE_EXECUTION_CYCLE_NS) as u32,
        );
    }
    if minor >= HANDOFF_MINOR_COM2 {
        put32(&mut block, 0xB0, security_features);
    }
    for (index, region) in regions.iter().enumerate() {
        let at = region_table_offset + index * REGION_ENTRY_BYTES;
        put32(&mut block, at, region.kind);
        put32(&mut block, at + 0x04, region.attrs);
        put64(&mut block, at + 0x08, region.base);
        put64(&mut block, at + 0x10, region.length);
        put32(&mut block, at + 0x18, region.owner);
    }
    for (index, device) in devices.iter().enumerate() {
        let at = device_table_offset + index * DEVICE_ENTRY_BYTES;
        // The same encoder the manifest hash uses (`to_bytes`), so the two cannot drift apart.
        block[at..at + DEVICE_ENTRY_BYTES].copy_from_slice(&device.to_bytes());
    }
    let crc = crc32_ieee(&[&block]);
    put32(&mut block, 0x14, crc);
    block
}

/// A failed run of the board loop (S4-38L1): the error and the instructions retired before it.
#[derive(Debug)]
pub(crate) struct LinuxRunFailure {
    pub(crate) error: FirmwareBoardError,
    /// Instructions of the quanta that had executed when the error happened (including the
    /// quantum whose clock advance failed).
    pub(crate) retired: u64,
}

/// The clock owner's error as the board's (S4-23j).
fn owner_error(error: ClockOwnerError) -> FirmwareBoardError {
    match error {
        ClockOwnerError::Clock(error) => FirmwareBoardError::Clock(error),
        ClockOwnerError::Dispatch { .. } => {
            FirmwareBoardError::Config("clock owner: a Local APIC timer dispatch failed")
        }
    }
}

const UNROUTED_LAPIC_WAKE: FirmwareBoardError = FirmwareBoardError::Config(
    "clock owner: a Local APIC vector would wake the CPU, but the loop delivers the board source only",
);

/// Result of [`LoadedFirmwareBoard::run_linux_boot_cpl0_set`] (S4-38L3).
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct LinuxSetRunReport {
    pub(crate) parallel_quantum: Option<u64>,
    pub(crate) smp_counters: Option<Vec<crate::linux_direct::FirmwareVcpuCounters>>,
    /// The usual run report; `exit` is the set's exit in `PagedProbeExit` terms.
    pub(crate) run: FirmwareRunReport,
    /// Every retired `MOV CR3`, in retirement order; a `MOV CR3` that ended the run in an
    /// integration error is the last entry (see `PagedCpl0SetReport::translation_context_changes`).
    pub(crate) translation_context_changes: Vec<TranslationContextChange>,
    /// The `Debug` text of the set's own final exit (`PagedCpl0SetExit`), before it was
    /// expressed as a `PagedProbeExit`.
    pub(crate) set_exit_detail: String,
    /// The leaf (EAX) of the `CPUID` the run stopped before (S4-38L4, `cpuid_divergence`): the
    /// instruction did not execute. `None` for every other exit.
    pub(crate) cpuid_divergence_leaf: Option<u32>,
    /// The validated frame of the `IRETQ` the run stopped at (S4-38L9I, `user_entry`): a return to
    /// CPL3 the set does not execute. The instruction did not retire: RIP is on it. `None` for
    /// every other exit.
    pub(crate) user_entry: Option<IretqUserEntry>,
    /// Instructions retired through the CPL3 entry in this call (S4-39c, `with_user_mode`); part
    /// of `run.retired`. `0` for a set without the member.
    pub(crate) cpl3_retired: u64,
    /// The system calls of this call (S4-39f, `with_user_mode`): `SYSCALL` entries and `SYSRETQ`
    /// returns, as a ring of the last entries. Empty for a set without the member.
    pub(crate) syscall_journal: crate::linux_direct::SyscallJournal,
    /// Exceptions delivered to the guest through its IDT in this call (S4-38L5c `#PF`, S4-38L9v
    /// `#GP(0)`, since S7-32 slice Q every fault-class exception, counted once per handler entry
    /// also when nested exceptions or `#DF` led to it); a delivery is not a retired instruction.
    pub(crate) exceptions_delivered: u64,
    /// Successfully delivered guest `#PF` exceptions in this call.
    pub(crate) page_faults_delivered: u64,
    /// Successfully delivered guest `#GP` exceptions in this call (any error code since S7-32
    /// slice Q).
    pub(crate) general_protection_faults_delivered: u64,
    /// Present only for a one-shot opt-in execution-observation run.
    pub(crate) execution_observations: Option<LinuxExecutionObservations>,
    /// What the interrupt hook counted in this call (S4-38L8b); all zero without a source or
    /// without the hook.
    pub(crate) irq: IrqCounters,
}

/// Whether the CPL0 set loop calls the set again after a quantum that ended on `exit` (S4-38L4b).
///
/// Both resumable exits need the run to be neither stopped by the guest (`stop_requested`) nor
/// out of budget (`remaining == 0`):
/// - a `StopRequested` of a tick flag, once the quantum retired something (the flag is consumed
///   between quanta, so a quantum that retired nothing would only repeat itself);
/// - the partial REP exit `RepIterationBudgetExhausted`: the iteration limit of one REP step is
///   a quantum boundary like a tick. RIP is still on the REP instruction and RCX/RSI/RDI carry
///   the iterations done, so the next call continues the same instruction. It retires nothing
///   and costs no budget (budget unit: the instruction; the REP is counted once, when it
///   completes), and it cannot repeat forever: every call completes at least one iteration,
///   which lowers the count.
fn resumes_set_exit(
    exit: &PagedCpl0SetExit,
    stop_requested: bool,
    remaining: u64,
    instructions_executed: u64,
) -> bool {
    !stop_requested
        && remaining > 0
        && match exit {
            PagedCpl0SetExit::Run(RunExit::StopRequested) => instructions_executed > 0,
            PagedCpl0SetExit::Run(RunExit::RepIterationBudgetExhausted) => true,
            _ => false,
        }
}

/// Whether the CPL0 set loop calls the set again after a quantum shortened by a deadline or
/// the scheduler: the quantum ran its shortened budget out
/// (`InstructionBudgetExhausted`) after retiring something, the run was not stopped by the guest
/// and the run budget is not spent.
fn resumes_budget_cut(
    exit: &PagedCpl0SetExit,
    shortened: bool,
    stop_requested: bool,
    remaining: u64,
    instructions_executed: u64,
) -> bool {
    shortened
        && !stop_requested
        && remaining > 0
        && instructions_executed > 0
        && matches!(
            exit,
            PagedCpl0SetExit::Run(RunExit::InstructionBudgetExhausted)
        )
}

/// Expresses the final exit of the CPL0 set loop as a `PagedProbeExit`, together with its own
/// `Debug` text. `StopAddress` has no counterpart: the loop passes no stop address, so it is an
/// integration error of the board, reported as such instead of being folded into another exit.
///
/// `RepIterationBudgetExhausted` (S4-38L4b) is the set's partial REP exit. The loop resumes it
/// ([`resumes_set_exit`]); it reaches this function only when the run ends on it anyway (a stop
/// the guest asked for, or no budget left) and is then expressed like the quantum stop
/// (`Stopped`), which the loop turns into `BudgetExhausted` once the budget is spent.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SetExitMappingError {
    Integration(&'static str),
    ExternalInterrupt {
        vector: u8,
        failure: IrqDeliveryFailure,
    },
}

impl SetExitMappingError {
    pub(crate) fn into_board_error(self, state: &LongModeState) -> FirmwareBoardError {
        match self {
            Self::Integration(detail) => FirmwareBoardError::Config(detail),
            Self::ExternalInterrupt { vector, failure } => {
                FirmwareBoardError::ExternalInterruptDelivery {
                    vector,
                    failure: format!("{failure:?}"),
                    rip: state.rip,
                    cs_selector: state.cs_selector,
                }
            }
        }
    }
}

pub(crate) fn set_exit_to_probe_exit(
    exit: PagedCpl0SetExit,
) -> Result<(PagedProbeExit, String), SetExitMappingError> {
    let detail = format!("{exit:?}");
    let mapped = match exit {
        PagedCpl0SetExit::Run(run) => match run {
            RunExit::Halted => PagedProbeExit::Halted,
            RunExit::InstructionBudgetExhausted => PagedProbeExit::BudgetExhausted,
            RunExit::StopRequested | RunExit::RepIterationBudgetExhausted => {
                PagedProbeExit::Stopped
            }
            RunExit::Fault(fault) => PagedProbeExit::Fault(fault),
            RunExit::Unsupported { opcode } => PagedProbeExit::Unsupported { opcode },
            RunExit::MemoryError(error) => PagedProbeExit::Backend(error),
            RunExit::StopAddress => {
                return Err(SetExitMappingError::Integration(
                    "the CPL0 set returned an exit the board never asks for",
                ));
            }
            // S6-20: the CPL0 set refuses a non-Running activity at its own entry; the board runs
            // vCPU 0 only, which is Running.
            RunExit::NotRunning => {
                return Err(SetExitMappingError::Integration(
                    "the CPL0 set returned NotRunning, an activity the board never runs",
                ));
            }
        },
        PagedCpl0SetExit::Rejected(error) => {
            PagedProbeExit::Rejected(PagedProbeRejection::Cpl0Set(error))
        }
        PagedCpl0SetExit::Configuration(error) => {
            PagedProbeExit::Rejected(PagedProbeRejection::Configuration(error))
        }
        PagedCpl0SetExit::Cr3EffectMismatch {
            active_cr3,
            effect_old_cr3,
            cpu_cr3,
            effect_new_cr3,
        } => PagedProbeExit::IntegrationError(PagedProbeIntegrationError::Cr3EffectMismatch {
            active_cr3,
            effect_old_cr3,
            cpu_cr3,
            effect_new_cr3,
        }),
        PagedCpl0SetExit::Cr3SnapshotRejected { effect, error } => {
            PagedProbeExit::IntegrationError(PagedProbeIntegrationError::Cr3SnapshotRejected {
                effect,
                error,
            })
        }
        PagedCpl0SetExit::UnexpectedContextChange { effect } => {
            PagedProbeExit::IntegrationError(PagedProbeIntegrationError::UnexpectedContextChange {
                effect,
            })
        }
        PagedCpl0SetExit::PortIo(error) => PagedProbeExit::PortIo(error),
        // S7-32 slice Q: a triple fault is the shutdown of the CPU (Intel SDM Vol. 3A Table 7-5);
        // the chain of nested exceptions is in the `Debug` text of the set exit (`detail`).
        PagedCpl0SetExit::ExceptionDeliveryFailed {
            failure: crate::PagedCpl0ExceptionFailure::TripleFault { .. },
            ..
        } => PagedProbeExit::Shutdown,
        // S4-38L5c: the guest fault stays the stop, as it was before delivery existed; the
        // reason it was not delivered is in the `Debug` text of the set exit (`detail`).
        PagedCpl0SetExit::ExceptionDeliveryFailed { fault, .. } => PagedProbeExit::Fault(fault),
        // A stop of the board, not an exit of the CPU: `Stopped`, told apart by the report's
        // `cpuid_divergence_leaf` (the exit enum gets no new variant).
        PagedCpl0SetExit::CpuidDivergence { .. } => PagedProbeExit::Stopped,
        // S4-38L9I: likewise a stop of the board (the set never runs CPL3 code), told apart by the
        // report's `user_entry` frame.
        PagedCpl0SetExit::UserEntry(_) => PagedProbeExit::Stopped,
        PagedCpl0SetExit::UnknownSetExit => {
            return Err(SetExitMappingError::Integration(
                "the CPL0 set returned an exit variant the board does not know",
            ));
        }
        // S4-38L8b: an interrupt of the board source that could not be delivered is an error of
        // the run, never a quiet stop; the vector and the reason are in the `Debug` text of the
        // set exit.
        PagedCpl0SetExit::IrqDeliveryFailed { vector, failure } => {
            return Err(SetExitMappingError::ExternalInterrupt { vector, failure });
        }
    };
    Ok((mapped, detail))
}

/// Where a run stands at a quantum boundary ([`LoadedFirmwareBoard::run_boot_with_quantum_hook`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuantumProgress {
    /// Instructions retired since the run began.
    pub retired: u64,
    /// Quanta completed since the run began.
    pub quanta: u64,
}

/// Result of [`LoadedFirmwareBoard::run_boot`].
#[derive(Debug, Eq, PartialEq)]
pub struct FirmwareRunReport {
    pub exit: PagedProbeExit,
    pub page_fault: Option<PageFaultRecord>,
    pub memory_error: Option<TrackedAccessError>,
    pub retired: u64,
    pub quanta: u64,
    /// Bytes the guest transmitted through COM1, in order.
    pub com1: Vec<u8>,
    pub virtual_ns: u64,
    pub tsc_hz: u64,
    /// Successful guest RDTSC reads in this call; `None` without the Linux-profile source.
    pub rdtsc_reads: Option<u64>,
    /// Successful guest RDTSC reads by CPL ring 0..3; `None` without the Linux-profile source.
    pub rdtsc_reads_by_cpl: Option<[u64; 4]>,
    /// Successful guest reads of PIT port B (`0x61`) during this call; `None` without a PIT.
    pub pit_port_b_reads: Option<u64>,
    /// Successful guest reads of PIT channel 2 (`0x42`) during this call; `None` without a PIT.
    pub pit_counter_port_reads: Option<u64>,
    /// Set when the guest asked the PM block to stop the machine (S5 or reset,
    /// S7-14a); `exit` is then `Stopped`. Always `None` without `acpi_pm`.
    pub stop_reason: Option<MachineStopReason>,
}

/// Who advances the clock of the CPL0-set loop (S4-23j).
#[derive(Debug)]
enum BoardClock {
    /// The board advances its clock itself (`VirtualClockHandle::advance_standalone`).
    Standalone,
    /// The single [`ClockOwner`] holds the clock's advancer for good; every move of time of the
    /// loop goes through it, and a standalone advance fails with `ClockAlreadyOwned`.
    Owned(ClockOwner),
}

#[derive(Default)]
pub(crate) struct Com1Log {
    bytes: Vec<u8>,
    lf_trace: Option<Com1LfTrace>,
    slow_window: Option<BackgroundSlowWindow>,
    pc_snapshot: Option<BackgroundPcSnapshot>,
    observer: Option<Box<dyn FnMut(u8) + Send>>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PcSection {
    #[default]
    Background,
    Horizon,
    ObjectRemover,
    Hdr,
}

impl PcSection {
    fn sidecar_field(self) -> &'static str {
        match self {
            Self::Background => "",
            Self::Horizon => " section=horizon",
            Self::ObjectRemover => " section=object_remover",
            Self::Hdr => " section=hdr",
        }
    }
}

/// Opt-in host diagnostic; checked only at unified set-quantum boundaries.
struct BackgroundSlowWindow {
    path: std::path::PathBuf,
    scanned: usize,
    object_seen: bool,
    section: PcSection,
    background_seen: bool,
    horizon_seen: bool,
    remover_seen: bool,
    marker: Option<(std::time::Instant, u64, u64)>,
    start: Option<(std::time::Instant, u64)>,
    retired_bounds: Option<(u64, u64, u64)>,
    finished: bool,
}

struct BackgroundPcSnapshot {
    tracker: BackgroundSlowWindow,
    runner_sha: String,
    source_sha: String,
    request: std::sync::Arc<std::sync::atomic::AtomicU8>,
    pre: Option<(u128, u64, u64, u128, usize, usize)>,
    retired_trigger: bool,
    wall_offset: u64,
    pre_elapsed_ns: Option<u128>,
}

const PC_RETIRED_TARGET: u64 = 20_750_000_000;
const PC_RETIRED_OVERSHOOT: u64 = 10_000_000;
const PC_RETIRED_POST_LIMIT: u64 = 21_089_273_976;

fn pc_wall_pre_in_window(elapsed: std::time::Duration, offset: u64) -> bool {
    elapsed >= std::time::Duration::from_secs(offset - 5)
        && elapsed <= std::time::Duration::from_secs(offset - 2)
}

impl BackgroundPcSnapshot {
    fn new(
        path: std::path::PathBuf,
        runner_sha: String,
        source_sha: String,
        request: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) -> Self {
        Self {
            tracker: BackgroundSlowWindow::new(path),
            runner_sha,
            source_sha,
            request,
            pre: None,
            retired_trigger: false,
            wall_offset: 315,
            pre_elapsed_ns: None,
        }
    }
}

fn publish_pc_artifact(
    path: &std::path::Path,
    extension: &str,
    contents: &[u8],
) -> std::io::Result<()> {
    use std::io::Write as _;
    let temporary = path.with_extension(format!("{extension}-partial"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(contents)?;
    file.sync_all()?;
    std::fs::hard_link(&temporary, path.with_extension(extension))?;
    std::fs::remove_file(temporary)
}

impl BackgroundSlowWindow {
    fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            scanned: 0,
            object_seen: false,
            section: PcSection::Background,
            background_seen: false,
            horizon_seen: false,
            remover_seen: false,
            marker: None,
            start: None,
            retired_bounds: None,
            finished: false,
        }
    }

    fn reset(&mut self) {
        let (section, retired_bounds) = (self.section, self.retired_bounds);
        *self = Self::new(self.path.clone());
        self.section = section;
        self.retired_bounds = retired_bounds;
    }

    /// Consume only complete COM1 lines; a later Running marker invalidates the window.
    fn observe_lines(&mut self, bytes: &[u8], now: std::time::Instant, retired: u64) {
        while let Some(relative) = bytes[self.scanned..].iter().position(|&b| b == b'\n') {
            let end = self.scanned + relative + 1;
            let line = String::from_utf8_lossy(&bytes[self.scanned..end]);
            let line = line.trim();
            if matches!(self.section, PcSection::Hdr | PcSection::ObjectRemover)
                && line == "Multi-Core"
            {
                self.finished = true;
            } else if line == "Running Object Detection"
                && !self.object_seen
                && self.marker.is_none()
            {
                self.object_seen = true;
            } else if line == "Running Background Blur"
                && self.object_seen
                && self.marker.is_none()
                && !self.background_seen
            {
                self.background_seen = true;
                if self.section == PcSection::Background {
                    self.marker = Some((now, retired, (end - 1) as u64));
                }
            } else if line == "Running Horizon Detection"
                && self.section != PcSection::Background
                && self.background_seen
                && !self.horizon_seen
                && self.marker.is_none()
            {
                self.horizon_seen = true;
                if self.section == PcSection::Horizon {
                    self.marker = Some((now, retired, (end - 1) as u64));
                }
            } else if line == "Running Object Remover"
                && matches!(self.section, PcSection::ObjectRemover | PcSection::Hdr)
                && self.horizon_seen
                && !self.remover_seen
                && self.marker.is_none()
            {
                self.remover_seen = true;
                if self.section == PcSection::ObjectRemover {
                    self.marker = Some((now, retired, (end - 1) as u64));
                }
            } else if line == "Running HDR"
                && self.section == PcSection::Hdr
                && self.remover_seen
                && self.marker.is_none()
            {
                self.marker = Some((now, retired, (end - 1) as u64));
            } else if line.starts_with("Running ")
                && (self.object_seen
                    || !matches!(
                        line,
                        "Running File Compression"
                            | "Running Navigation"
                            | "Running HTML5 Browser"
                            | "Running PDF Renderer"
                            | "Running Photo Library"
                            | "Running Clang"
                            | "Running Text Processing"
                            | "Running Asset Compression"
                    ))
            {
                self.finished = true;
            }
            self.scanned = end;
        }
    }
}

fn publish_slow_window_report(
    window: &BackgroundSlowWindow,
    marker: (std::time::Instant, u64, u64),
    start: (std::time::Instant, u64),
    end_retired: u64,
    now: std::time::Instant,
    header: &str,
    report: &str,
) {
    let (marker_time, marker_retired, marker_offset) = marker;
    let (start_time, start_retired) = start;
    let run_id = window
        .path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let elapsed = now.duration_since(marker_time);
    let text = format!(
        "{header}\nrun_id={run_id} pid={} marker_offset={marker_offset} marker_retired={marker_retired} start_retired={start_retired} end_retired={end_retired} start_ns={} end_ns={} duration_ns={}\n{report}",
        std::process::id(),
        start_time.duration_since(marker_time).as_nanos(),
        elapsed.as_nanos(),
        now.duration_since(start_time).as_nanos()
    );
    let temporary = window.path.with_extension("partial");
    let result = (|| -> std::io::Result<()> {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, &window.path)
    })();
    if let Err(error) = result {
        eprintln!("background slow window: {error}");
    }
}

const COM1_LF_TRACE_LIMIT: usize = 8192;

struct Com1LfTrace {
    origin: std::time::Instant,
    lines: Vec<(u64, u64, u64)>, // transcript offset, retired, elapsed nanoseconds
    dropped: u64,
    clock_error: bool,
    last_ns: u64,
    final_event: Option<(u64, u64, String, u64)>, // retired, elapsed, exit, transcript length
}
impl Com1LfTrace {
    fn new() -> Self {
        Self {
            origin: std::time::Instant::now(),
            lines: Vec::new(),
            dropped: 0,
            clock_error: false,
            last_ns: 0,
            final_event: None,
        }
    }
    fn elapsed_ns(&mut self) -> Option<u64> {
        let ns = std::time::Instant::now()
            .checked_duration_since(self.origin)
            .and_then(|elapsed| u64::try_from(elapsed.as_nanos()).ok());
        match ns {
            Some(ns) if ns >= self.last_ns => {
                self.last_ns = ns;
                Some(ns)
            }
            _ => {
                self.clock_error = true;
                None
            }
        }
    }
    fn line(&mut self, offset: u64, retired: u64) {
        let Some(ns) = self.elapsed_ns() else {
            return;
        };
        if self.lines.len() == COM1_LF_TRACE_LIMIT {
            self.dropped += 1;
        } else {
            self.lines.push((offset, retired, ns));
        }
    }
    fn finish(&mut self, retired: u64, exit: &PagedProbeExit, bytes: u64) {
        if let Some(ns) = self.elapsed_ns() {
            self.final_event = Some((retired, ns, format!("{exit:?}"), bytes));
        }
    }
    fn report(&self) -> String {
        use std::fmt::Write as _;
        let mut result = format!(
            "com1-lf-v1 dropped={} clock_error={}\n",
            self.dropped, self.clock_error
        );
        for &(offset, retired, ns) in &self.lines {
            let _ = writeln!(result, "lf {offset} {retired} {ns}");
        }
        if let Some((retired, ns, exit, bytes)) = &self.final_event {
            let _ = writeln!(result, "end {retired} {ns} {exit} {bytes}");
        }
        result
    }
}

impl Com1Log {
    fn push(&mut self, byte: u8) {
        self.bytes.push(byte);
        if let Some(observer) = &mut self.observer {
            observer(byte);
        }
    }
}

/// Move every completed byte from the UART holding/shift registers to the caller's log sink.
/// IRQ sampling and context capture stay with the surrounding run loop.
pub(crate) fn pump_uart_bytes(uart: &Uart16550Handle, mut completed: impl FnMut(u8)) {
    while uart.transfer_holding_to_shift() {
        #[cfg(test)]
        vcpu_quantum::test_after_uart_transfer();
        if let Some(byte) = uart.complete_transmission() {
            completed(byte);
        }
    }
}

/// Drain the device-time requests raised by one PM timer access.
pub(crate) fn take_pm_timer_tick_ns(pm: &AcpiPmHandle) -> u64 {
    pm.take_timer_tick_ns()
}

/// Drain the device-time requests raised by one PIT port access.
pub(crate) fn take_pit_port_tick_ns(pit: &Pit8254Handle) -> u64 {
    pit.take_port_tick_ns()
}

/// What a platform reset does to RAM (S7-26, FIRMWARE_BOOT.md section 12.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformResetKind {
    /// Power-on state: every RAM byte is zero again (the reset register of the board performs
    /// this one: it is a hard reset, and so is every `ResetSystem` type of the firmware).
    Cold,
    /// RAM keeps its contents except what the entry contract rewrites: the firmware shadow, the
    /// handoff block and the boot page tables. Requested through the host API only.
    Warm,
}

/// The bytes and the CPU state a platform reset restores besides the ROM, which is its own
/// source of truth (S7-26): the pristine boot page tables, the root the paged interpreter walks
/// from (the firmware's own `MOV CR3` moves `page_table_root` to its tables while it runs) and
/// the direct-entry state.
struct ResetSource {
    tables: Vec<u8>,
    root: u64,
    entry: LongModeState,
}

/// A loaded firmware board: machine, direct-entry CPU state and handoff block.
pub struct LoadedFirmwareBoard {
    bus: MachineBus,
    /// Optional host-provided entropy source for the guest RDRAND instruction.
    rdrand_source: Option<Box<dyn Fn() -> Option<u64> + Send + Sync>>,
    /// The set of virtual processors (S6-10): exactly one element, index 0; every path takes it.
    vcpus: Vec<Vcpu>,
    /// The state the loader gave the boot processor (the direct entry of the firmware image),
    /// kept for [`Self::restart_vcpus`] (S4-21e). `None` for a Linux-profile board: its caller
    /// sets the entry state itself and the board does not know it.
    entry_state: Option<LongModeState>,
    uart: Uart16550Handle,
    /// The COM2 agent channel when `FirmwareBoardConfig::agent_channel` is set.
    agent_channel: Option<AgentChannel>,
    display: DisplayHandle,
    display_mmio: Option<DisplayDevice>,
    /// Test-profile-only PCI configuration owner for relocatable display BARs.
    display_pci: Option<crate::pci_ecam::DisplayPciHandle>,
    nvme_mmio: Option<NvmeDevice>,
    nvme_extra_mmio: Vec<(u64, NvmeDevice)>,
    nvme: Option<NvmeHandle>,
    nvme_extra: Vec<NvmeHandle>,
    tools_nvme: Option<NvmeHandle>,
    xhci_mmio: Option<XhciDevice>,
    nic_mmio: Option<NicDevice>,
    audio_mmio: Option<HdaDevice>,
    ecam_mmio: Option<crate::pci_ecam::SharedPciEcam>,
    xhci: Option<XhciHandle>,
    /// The INTA line of the xHCI on the IOAPIC, once the Windows interrupt chain is installed.
    xhci_intx: Option<XhciIntxLine>,
    nic_intx: Option<NicIntxLine>,
    /// How the run loops spend the time of a guest whose vCPUs all sleep (default: instantly).
    idle_pacing: crate::IdlePacing,
    /// Longest chunk of one real-time idle wait.
    idle_poll: std::time::Duration,
    /// Wake-up of a real-time idle wait by the host.
    host_wake: Arc<crate::HostWake>,
    nic: Option<NicHandle>,
    audio: Option<HdaHandle>,
    hid: Option<HidDevices>,
    nvram: Option<NvramHandle>,
    tpm: Option<TpmCrbHandle>,
    acpi_pm: Option<AcpiPmHandle>,
    /// The PIT observer of the Linux profile (S4-37a3); `None` without the flag.
    pit: Option<Pit8254Handle>,
    /// Owner/host handle of the LAPIC (the S4-38 pump becomes its owner); it has
    /// a timer on the board clock only under the Linux profile (S4-37a4).
    lapic: LocalApicHandle,
    /// Shared with the PM timer; this board advances it itself (`Standalone`) unless
    /// [`Self::enable_clock_owner`] hands the advancer to a [`ClockOwner`].
    clock: VirtualClockHandle,
    handoff: Vec<u8>,
    page_table_bytes: u64,
    /// `CR3` the paged interpreter walks from (S4-37L4): the board's page-table
    /// root, `FIRMWARE_BOOT_PAGE_TABLES_GPA` for the firmware boot.
    page_table_root: u64,
    /// What [`Self::platform_reset`] puts back at power-on (S7-26); `None` on a Linux board,
    /// which has no firmware entry and cannot be reset this way.
    reset_source: Option<ResetSource>,
    /// The CONFIG_ADDRESS value last recorded by a LinuxDirect run.
    pci_config_address: u32,
    /// The ordinary CPL0 set changed its address cell since the last transfer to the shared bus.
    pci_config_pending: bool,
    /// COM1 bytes recorded by the latest `run_boot`, kept even when it fails.
    com1_log: Com1Log,
    /// Disabled by default. Diagnostic snapshots are sampled only at completed COM1 lines.
    console_context_parser: Option<ConsoleLineTrigger>,
    console_context_snapshots: Vec<ConsoleOutputContextSnapshot>,
    /// Disabled by default. Captures a bounded window after the first nonce marker.
    uart_output_context: Option<UartOutputContextCapture>,
    /// Pending-tick flag of the guest `RDTSC` (S4-37a6b); `Some` only under
    /// `linux_profile`, where `run` hands the CPU a time source. The source sets
    /// it, the `run_boot` stop predicate reads it and `run_boot` clears it.
    rdtsc_tick: Option<Arc<AtomicBool>>,
    /// Host stop request (S4-41c-1): when set by another thread or a signal handler, the CPL0-set
    /// loop ends the quantum at the next instruction boundary and the next quantum starts with an
    /// empty budget (a budget exit). `None` (default) keeps the loop exactly as it was.
    host_stop: Option<Arc<AtomicBool>>,
    /// The latest run was ended by `host_stop` (cleared at the start of each run).
    host_stop_honoured: bool,
    /// Most recently accounted unified prefix for diagnostic error finalization.
    unified_progress: Option<QuantumProgress>,
    /// The source of maskable external interrupts (S4-38L8b). [`NoIrqSource`] (never a vector,
    /// never a deadline) until [`Self::enable_pit_pic_irq`] (S4-39g, user-mode run) installs the
    /// PIT -> 8259 source; consulted only by the CPL0-set loop and only when the run asks for the hook (`irq` member).
    irq_source: Box<dyn BoardIrqSource>,
    /// Handle of the 8259 master chip (S4-39g); `Some` under `linux_profile` (the PIC is bound
    /// there).
    pic_master: Option<Pic8259Handle>,
    /// The PIT -> 8259 IR0 source once [`Self::enable_pit_pic_irq`] installed it (S4-39g).
    pit_pic_source: Option<PitPicIrqSource>,
    /// The UART THRE -> 8259 IR4 source once [`Self::enable_uart_irq4`] installed it (S4-39i).
    uart_irq_source: Option<UartPicIrqSource>,
    /// The UART interrupt output -> IOAPIC INTIN4 source (wrapping the PIT -> INTIN2 source) once
    /// [`Self::enable_uart_ioapic_irq4`] installed it; exclusive with `uart_irq_source` (it needs the
    /// IOAPIC PIT source, which excludes the 8259 one).
    uart_ioapic_source: Option<UartIoapicIrqSource>,
    /// The PIT OUT0 -> IOAPIC INTIN2 -> Local APIC source once [`Self::enable_pit_ioapic_irq`]
    /// installed it (S4-38L8d); exclusive with `pit_pic_source`.
    pit_ioapic_source: Option<PitIoapicIrqSource>,
    /// Who moves the board clock inside the CPL0-set loop (S4-23j): the board itself (default,
    /// byte-for-byte the S4-37/38 behaviour) or a [`ClockOwner`] that [`Self::enable_clock_owner`]
    /// installed. Never `Owned` unless that call succeeded.
    clock_driver: BoardClock,
    linux_interleaved_policy: Option<QuantumPolicy>,
    /// The opt-in checkpoint recorder of the CPL0-set loop (S4-38L4i, observation only). `None`
    /// until [`Self::enable_checkpoints`]; then the loop shows it every instruction boundary.
    checkpoints: Option<CheckpointRecorder>,
    /// S4-13b: the opt-in report of the fetch cache and the page walks of the CPL0-set loop
    /// (measurement only). `fetch_cache_report_enabled` is set by
    /// [`Self::enable_fetch_cache_report`]; the loop leaves the report of its last run in
    /// `fetch_cache_report`.
    fetch_cache_report_enabled: bool,
    fetch_cache_report: Option<LinuxFetchCacheReport>,
    /// S4-13c: the shadow caches requested for the next runs (diagnostics only) and the result the
    /// last run left.
    fetch_cache_sweep_configs: Option<Vec<SweepConfig>>,
    /// S4-13d: what one entry of the CPL0-set loop's fetch cache covers; 4 KiB unless asked.
    fetch_cache_tag: FetchCacheTag,
    /// S7-32 slice R (`--cr0-log`): the journal of `MOV CR0` of the unified loop; it lives as
    /// long as the board and keeps adding the runs of the board; `None` unless
    /// [`Self::enable_cr0_journal`] was called.
    cr0_journal: Option<std::sync::Arc<crate::cr0_journal::Cr0Journal>>,
    /// One turbo engine (template JIT) per vCPU, created by [`Self::enable_turbo_parts`] on a host
    /// that supports it. Each engine lives between quanta and owns its watch journal and arena
    /// part. An empty slot runs through the general step.
    turbo: Vec<Option<Box<crate::turbo::TurboEngine>>>,
    /// [`Self::disable_turbo`] was called: the unified loop runs the general step only (the
    /// reference mode).
    turbo_disabled: bool,
    fetch_cache_sweep_report: Option<FetchSweepReport>,
    /// True when the assembly was given a PIT or LAPIC-timer clock other than the board clock
    /// (a test injection of S4-37a1/a4): their deadlines are in another time domain, so the
    /// clock owner is refused.
    foreign_timer_clock: bool,
    /// Test injection (S4-37a2): `run_boot` drops the queued PM timer ticks
    /// instead of applying them. Never set in production code.
    #[cfg(test)]
    suppress_pm_tick: bool,
    /// Test injection (S4-37a6b): `run_boot` drops the pending RDTSC tick.
    #[cfg(test)]
    suppress_rdtsc_tick: bool,
}

/// The NMI half of a vCPU boundary (see [`LoadedFirmwareBoard::deliver_pending_nmi`]) on what it
/// needs: the vCPU's Local APIC, the vCPU itself, the RAM and the page-table root to use when the
/// vCPU has no CR3 of its own (the board's root, or, for a host thread run of S6-42c, the root the
/// caller named for that vCPU; `None`: there is none, and an NMI that needs one is an error).
/// The caller supplies the EFER used by its instruction walk.
/// A vCPU thread of the parallel mode (S6-34) calls it with the shared reference to the RAM.
pub(crate) fn deliver_pending_nmi_of(
    apic: &LocalApicHandle,
    vcpu: &mut Vcpu,
    memory: &crate::PhysicalMemory,
    page_table_root: Option<u64>,
    efer: u64,
    gate: Option<&dyn crate::bus::SplitLockGate>,
    compatibility32: bool,
) -> Result<NmiBoundary, FirmwareBoardError> {
    use od_isa::Cpl0ExternalInterruptDelivery as Delivery;
    use od_isa::Cpl0ExternalInterruptRefusal as Refusal;
    if !apic.pending_nmi() {
        return Ok(NmiBoundary::NoPending);
    }
    // Holds first, only for what the architecture itself holds back: NMI blocking, and an
    // activity that takes no NMI (`Shutdown`, `WaitForSipi`; an application processor that
    // waits for SIPI has no paging to deliver through and must not be an error). A state the
    // board does not model (activity `None`) is not a hold but an error, before any change.
    if vcpu.state.nmi_blocked {
        return Ok(NmiBoundary::Held);
    }
    match vcpu.state.activity {
        Some(CpuActivity::Running | CpuActivity::Halted) => {}
        Some(CpuActivity::Shutdown | CpuActivity::WaitForSipi) => {
            return Ok(NmiBoundary::Held);
        }
        None => {
            return Err(FirmwareBoardError::Config(
                "deliver_pending_nmi: vCPU activity not modelled",
            ));
        }
    }
    // A started application processor (or one reset by INIT) holds its state in `legacy`
    // until it enters long mode; the long-mode `state` is not rewritten from it, so delivering
    // through the long-mode IDT would be wrong. NMI delivery in real and protected mode is not
    // modelled (item 6(d) of S6-16: an error).
    if vcpu.legacy.is_some() {
        return Err(FirmwareBoardError::Config(
            "deliver_pending_nmi: NMI in real mode not modelled",
        ));
    }
    match vcpu.state.sti_shadow {
        Some(od_isa::StiShadow::Clear) => {}
        Some(od_isa::StiShadow::Blocking) => return Ok(NmiBoundary::Held),
        None => {
            return Err(FirmwareBoardError::Config(
                "deliver_pending_nmi: STI shadow not modelled",
            ));
        }
    }
    // The walk is built on the vCPU's own CR3 (as the S6-16d quantum does); a vCPU without a
    // modelled CR3 uses the root the caller gave (the board's `page_table_root`, or the host
    // run's root of that vCPU). With neither there is nothing to walk: an explicit refusal, not a
    // read at some address the board happens to report (S6-42c).
    let paging_root = vcpu
        .state
        .cr3
        .or(page_table_root)
        .ok_or(FirmwareBoardError::Config(
            "deliver_pending_nmi: the vCPU has no page-table root (no CR3 and no root named for the NMI)",
        ))?;
    let paging = Long64ProbeConfig::from_cpu_state(&vcpu.state, paging_root, efer)
        .map_err(|_| FirmwareBoardError::Config("deliver_pending_nmi: no paging for the vCPU"))?;
    let context = AccessContext {
        mode: if compatibility32 && od_isa::execute::cpl3_compatibility32_state(&vcpu.state, efer) {
            InstructionMode::Compatibility32
        } else {
            InstructionMode::Long64
        },
        privilege: if vcpu.state.cs_selector.is_some_and(|cs| cs & 3 == 3) {
            PrivilegeLevel::Ring3
        } else {
            PrivilegeLevel::Ring0
        },
        origin: AccessOrigin::Explicit,
    };
    let failure = |vcpu: &Vcpu, failure: String| FirmwareBoardError::ExternalInterruptDelivery {
        vector: od_isa::NMI_VECTOR,
        failure,
        rip: vcpu.state.rip,
        cs_selector: vcpu.state.cs_selector,
    };
    match deliver_nmi_at_boundary(&mut vcpu.state, memory, &paging, context, gate) {
        Delivery::Delivered { .. } => {
            apic.take_nmi();
            Ok(NmiBoundary::Delivered)
        }
        // The holds above already decided these; kept as holds, never as drops.
        Delivery::Refused(Refusal::NmiBlocked | Refusal::StiShadowActive) => Ok(NmiBoundary::Held),
        other => Err(failure(vcpu, format!("{other:?}"))),
    }
}

/// The board fields used by one vCPU quantum, split off by [`LoadedFirmwareBoard::quantum_parts`].
/// Parallel workers own disjoint vCPUs; interleaved mode calls the same quantum synchronously.
pub(crate) struct ThreadParts<'a> {
    pub(crate) bus: &'a MachineBus,
    pub(crate) cr0_journal: Option<&'a crate::cr0_journal::Cr0Journal>,
    pub(crate) vcpus: &'a mut [Vcpu],
    pub(crate) turbo: &'a mut [Option<Box<crate::turbo::TurboEngine>>],
    pub(crate) lapic: LocalApicHandle,
    pub(crate) uart: Uart16550Handle,
    pub(crate) acpi_pm: Option<AcpiPmHandle>,
    pub(crate) pit: Option<Pit8254Handle>,
    pub(crate) pit_ioapic_source: Option<PitIoapicIrqSource>,
    pub(crate) nvme: Vec<NvmeHandle>,
    /// The xHCI and its INTx line, for the quanta that serve it; `None` without the function and
    /// without the IOAPIC chain.
    pub(crate) xhci: Option<XhciIntxLine>,
    pub(crate) nic: Option<NicIntxLine>,
    pub(crate) uart_irq_source: Option<&'a UartPicIrqSource>,
    pub(crate) uart_ioapic_source: Option<&'a UartIoapicIrqSource>,
    pub(crate) irq_source: &'a mut dyn BoardIrqSource,
    pub(crate) owner: &'a mut ClockOwner,
    pub(crate) clock: &'a VirtualClockHandle,
    pub(crate) rdtsc_clock: Option<&'a VirtualClockHandle>,
    pub(crate) rdrand_source: Option<&'a (dyn Fn() -> Option<u64> + Send + Sync)>,
    pub(crate) tpm: Option<TpmCrbHandle>,
    pub(crate) com1: &'a mut Com1Log,
    /// The board's page-table root (the walk root of a vCPU that has no CR3 of its own).
    pub(crate) page_table_root: u64,
}

impl LoadedFirmwareBoard {
    /// Reset host lock measurements just before a diagnostic run on a quiescent board.
    #[cfg(feature = "lock-wait-metrics")]
    pub(crate) fn reset_lock_wait_metrics(&mut self) {
        self.bus.reset_device_lock_metrics();
        self.lapic.0.reset_metrics();
    }

    /// Read a coherent diagnostic sample after all vCPUs have joined.
    #[cfg(feature = "lock-wait-metrics")]
    pub(crate) fn lock_wait_metrics(&self) -> crate::BoardLockWaitMetrics {
        crate::BoardLockWaitMetrics {
            device_table: self.bus.device_lock_metrics(),
            apic_pair: self.lapic.0.metrics(),
        }
    }

    /// S6-32: the one execution-mode switch of the machine (see [`crate::ExecutionMode`]); it is
    /// stored in the board's physical memory and the interpreter does not know it. The default is
    /// [`crate::ExecutionMode::Interleaved`], which is what every run uses today; the parallel
    /// mode starts vCPU threads only in S6-34, so selecting it now changes the host memory order
    /// of ordinary RAM accesses and the host fence of the guest fences, never the result of a
    /// single-threaded run.
    /// Choose how the Windows run loops spend the time of a guest whose vCPUs all sleep (both the
    /// interleaved and the parallel loop): [`crate::IdlePacing::Instant`] (default; the virtual
    /// clock jumps to the nearest deadline at once, runs are deterministic) or
    /// [`crate::IdlePacing::Realtime`] (the loop waits in real time, see [`crate::HostWake`]).
    /// Call before the run. The loop calls the host's hook (the quantum hook of the interleaved
    /// loop, the frame observer of the parallel one) at least once per
    /// [`Self::idle_poll_interval`] while it waits, so that the host can poll its stop flag and
    /// input channel; [`Self::host_wake`] ends the wait at once.
    pub fn set_idle_pacing(&mut self, pacing: crate::IdlePacing) {
        self.idle_pacing = pacing;
        if pacing == crate::IdlePacing::Realtime {
            // Everything a host thread can hand a sleeping guest announces it (COM1 bytes, xHCI
            // input and attached devices); a network producer is wired by its owner with
            // `SpscFrameProducer::with_host_wake(board.host_wake())`.
            if let Some(xhci) = &self.xhci {
                xhci.set_host_wake(self.host_wake.clone());
            }
            self.uart.set_host_wake(self.host_wake.clone());
        }
    }

    pub fn idle_pacing(&self) -> crate::IdlePacing {
        self.idle_pacing
    }

    /// The longest real-time wait of one chunk (default [`crate::DEFAULT_IDLE_POLL`], 1 ms). The
    /// host's polling latency while the guest idles. A zero interval is refused (no change); a
    /// longer one than [`crate::host_wake::MAX_IDLE_POLL`] (100 ms) is cut to it: the interval is
    /// the latency of everything no host thread announces with the wake-up.
    pub fn set_idle_poll_interval(&mut self, interval: std::time::Duration) -> bool {
        if interval.is_zero() {
            return false;
        }
        self.idle_poll = interval.min(crate::host_wake::MAX_IDLE_POLL);
        true
    }

    /// Tests only: the interval as given, without the ceiling of the product.
    #[cfg(test)]
    pub(crate) fn set_idle_poll_interval_unclamped(&mut self, interval: std::time::Duration) {
        self.idle_poll = interval;
    }

    pub fn idle_poll_interval(&self) -> std::time::Duration {
        self.idle_poll
    }

    /// The wake-up of the real-time idle wait: call [`crate::HostWake::notify`] from any host
    /// thread after queueing something the run should look at (host input of the xHCI notifies it
    /// by itself once [`crate::IdlePacing::Realtime`] is set).
    pub fn host_wake(&self) -> Arc<crate::HostWake> {
        self.host_wake.clone()
    }

    pub fn set_execution_mode(&mut self, mode: crate::ExecutionMode) {
        self.bus.set_execution_mode(mode);
    }

    pub(crate) fn apply_pending_display_pci_update(&mut self) -> Result<(), FirmwareBoardError> {
        let Some(handle) = self.display_pci.as_ref() else {
            return Ok(());
        };
        let Some(snapshot) = handle.take_snapshot() else {
            return Ok(());
        };
        let enabled = self
            .bus
            .update_display_bar_decode(
                snapshot.bar0,
                snapshot.bar1,
                snapshot.bar2,
                snapshot.memory_enabled,
            )
            .map_err(|_| FirmwareBoardError::Config("display PCI BAR decode update failed"))?;
        if let Some(display) = &self.display_mmio {
            display.set_pci_bases(
                u64::from(snapshot.bar0 & 0xFFFF_F000),
                u64::from(snapshot.bar1 & 0xFC00_0000),
                u64::from(snapshot.bar2 & 0xFC00_0000),
                enabled,
            );
        }
        Ok(())
    }

    fn apply_pending_nic_pci_update(&mut self) {
        let Some(nic) = self.nic.as_ref() else {
            return;
        };
        let Some(snapshot) = nic.take_pci_snapshot() else {
            return;
        };
        self.bus
            .update_nic_pio_binding(snapshot.io_bar2_base, snapshot.io_enabled);
    }

    pub(crate) fn has_interleaved_display_pci_candidate(&self) -> bool {
        self.display_pci.is_some() && matches!(self.vcpus.len(), 2 | 4)
    }

    pub(crate) fn display_pci_pending_flag(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        self.has_interleaved_display_pci_candidate()
            .then(|| self.display_pci.as_ref())
            .flatten()
            .filter(|handle| !handle.has_shared_decode())
            .map(crate::pci_ecam::DisplayPciHandle::pending_flag)
    }

    fn can_use_turbo_quantum(&self) -> bool {
        self.turbo.get(BOOT_VCPU_INDEX).is_some_and(Option::is_some) && self.display_pci.is_none()
    }

    /// S6-32: the execution mode of the board.
    pub fn execution_mode(&self) -> crate::ExecutionMode {
        self.bus.execution_mode()
    }

    /// ISSUE-702: whether the board has one of the opt-in PCI functions (xHCI, NIC, audio), whose
    /// INTx lines only the IOAPIC chain of the unified loop's Windows guest delivers.
    pub(crate) fn has_opt_in_pci_function(&self) -> bool {
        self.xhci.is_some() || self.nic.is_some() || self.audio.is_some()
    }

    /// S6-34: split the board for the vCPU threads of the parallel mode. Refused (`Config`) when
    /// the board is not in [`crate::ExecutionMode::Parallel`], has a non-TSO turbo engine, has no
    /// clock owner, or has diagnostic hooks that read COM1 inside the pump; COM2, dynamic display,
    /// and opt-in PCI devices are also unsupported by these loops. Everything but the vCPUs, the
    /// clock owner, the interrupt source and the log is shared.
    pub(crate) fn thread_parts(&mut self) -> Result<ThreadParts<'_>, FirmwareBoardError> {
        self.parallel_quantum_parts(false, false)
    }

    /// Windows uses the board clock for RDTSC even when the optional standalone tick is absent,
    /// and its parallel loop serves the xHCI (the Windows guest takes the IOAPIC INTx line; the
    /// Linux loop of [`Self::thread_parts`] does not).
    pub(crate) fn windows_thread_parts(&mut self) -> Result<ThreadParts<'_>, FirmwareBoardError> {
        self.parallel_quantum_parts(true, true)
    }

    fn parallel_quantum_parts(
        &mut self,
        force_rdtsc_source: bool,
        serve_xhci: bool,
    ) -> Result<ThreadParts<'_>, FirmwareBoardError> {
        if self.bus.execution_mode() != crate::ExecutionMode::Parallel {
            return Err(FirmwareBoardError::Config(
                "thread_parts: the board is not in the parallel execution mode",
            ));
        }
        if self
            .turbo
            .iter()
            .flatten()
            .any(|engine| engine.memory_order() != crate::turbo::MemoryOrder::Tso)
        {
            return Err(FirmwareBoardError::Config(
                "thread_parts: parallel execution requires TSO turbo engines",
            ));
        }
        if self.xhci.is_some() && !serve_xhci {
            return Err(FirmwareBoardError::Config(
                "thread_parts: xHCI is not supported by parallel execution",
            ));
        }
        if self.nic.is_some() && !serve_xhci {
            return Err(FirmwareBoardError::Config(
                "thread_parts: NIC is not supported by this parallel execution profile",
            ));
        }
        self.quantum_parts(force_rdtsc_source, serve_xhci, false)
    }

    /// The shared vCPU quantum in the single-stream scheduler uses the same service view as the
    /// parallel workers while retaining interleaved memory ordering.
    pub(crate) fn windows_interleaved_quantum_parts(
        &mut self,
    ) -> Result<ThreadParts<'_>, FirmwareBoardError> {
        if self.bus.execution_mode() != crate::ExecutionMode::Interleaved {
            return Err(FirmwareBoardError::Config(
                "interleaved quantum parts: the board is not in interleaved execution mode",
            ));
        }
        if self.display_pci.is_some()
            && !self
                .display_pci
                .as_ref()
                .is_some_and(crate::pci_ecam::DisplayPciHandle::has_shared_decode)
            && !self.has_interleaved_display_pci_candidate()
        {
            return Err(FirmwareBoardError::Config(
                "interleaved quantum parts: dynamic PCI display requires the test candidate profile",
            ));
        }
        if self.display_pci.is_some()
            && !self
                .display_pci
                .as_ref()
                .is_some_and(crate::pci_ecam::DisplayPciHandle::has_shared_decode)
            && self.turbo.iter().any(Option::is_some)
        {
            return Err(FirmwareBoardError::Config(
                "interleaved quantum parts: dynamic PCI display excludes turbo execution",
            ));
        }
        if self.vcpus.len() > 1
            && self
                .turbo
                .iter()
                .flatten()
                .any(|engine| engine.memory_order() == crate::turbo::MemoryOrder::Tso)
        {
            return Err(FirmwareBoardError::Config(
                "interleaved quantum parts: TSO turbo engines require parallel execution",
            ));
        }
        self.quantum_parts(self.vcpus.len() > 1, true, true)
    }

    /// `serve_xhci`: the Windows caller serves both xHCI and NIC between and inside quanta.
    /// Audio is not served by shared quanta.
    fn quantum_parts(
        &mut self,
        force_rdtsc_source: bool,
        serve_xhci: bool,
        exclusive_instruction_boundaries: bool,
    ) -> Result<ThreadParts<'_>, FirmwareBoardError> {
        if self.console_context_parser.is_some() || self.uart_output_context.is_some() {
            return Err(FirmwareBoardError::Config(
                "quantum parts: the console context hooks are not supported by shared quanta",
            ));
        }
        // The vCPU threads of `host_parallel` neither pump the agent channel nor end a quantum on
        // its THR (S11-21): a board with the channel is refused rather than run with a dead COM2.
        if self.agent_channel.is_some() {
            return Err(FirmwareBoardError::Config(
                "quantum parts: the agent channel (COM2) is not pumped by shared quanta",
            ));
        }
        let shared_display = self
            .display_pci
            .as_ref()
            .is_some_and(crate::pci_ecam::DisplayPciHandle::has_shared_decode);
        if self.display_pci.is_some() && shared_display && !serve_xhci {
            return Err(FirmwareBoardError::Config(
                "thread_parts: shared PCI display is supported only by the Windows parallel profile",
            ));
        }
        if self.display_pci.is_some()
            && !shared_display
            && (!exclusive_instruction_boundaries || !self.has_interleaved_display_pci_candidate())
        {
            return Err(FirmwareBoardError::Config(
                "thread_parts: dynamic PCI display requires exclusive instruction-boundary remapping",
            ));
        }
        // Only the Windows shared quanta serve the xHCI and NIC and sample their INTx lines.
        // No shared profile serves audio.
        if self.audio.is_some() || ((self.xhci.is_some() || self.nic.is_some()) && !serve_xhci) {
            return Err(FirmwareBoardError::Config(
                "thread_parts: the xHCI, NIC and audio functions are not serviced by the parallel loops",
            ));
        }
        if self.xhci.is_some() && self.xhci_intx.is_none() {
            return Err(FirmwareBoardError::Config(
                "quantum parts: the xHCI needs the IOAPIC interrupt chain",
            ));
        }
        if self.nic.is_some() && self.nic_intx.is_none() {
            return Err(FirmwareBoardError::Config(
                "quantum parts: the NIC needs the IOAPIC interrupt chain",
            ));
        }
        let owner = match &mut self.clock_driver {
            BoardClock::Owned(owner) => owner,
            BoardClock::Standalone => {
                return Err(FirmwareBoardError::Config(
                    "quantum parts: the board has no clock owner (enable_clock_owner)",
                ));
            }
        };
        Ok(ThreadParts {
            bus: &self.bus,
            cr0_journal: self.cr0_journal.as_deref(),
            vcpus: &mut self.vcpus,
            turbo: &mut self.turbo,
            lapic: self.lapic.clone(),
            uart: self.uart.clone(),
            acpi_pm: self.acpi_pm.clone(),
            pit: self.pit.clone(),
            pit_ioapic_source: self.pit_ioapic_source.clone(),
            nvme: self.nvme.iter().chain(&self.nvme_extra).cloned().collect(),
            xhci: self.xhci_intx.clone(),
            nic: self.nic_intx.clone(),
            uart_irq_source: self.uart_irq_source.as_ref(),
            uart_ioapic_source: self.uart_ioapic_source.as_ref(),
            irq_source: &mut *self.irq_source,
            owner,
            clock: &self.clock,
            rdtsc_clock: (force_rdtsc_source || self.rdtsc_tick.is_some()).then_some(&self.clock),
            rdrand_source: self.rdrand_source.as_deref(),
            tpm: self.tpm.clone(),
            com1: &mut self.com1_log,
            page_table_root: self.page_table_root,
        })
    }

    pub fn state(&self) -> &LongModeState {
        &self.vcpus[BOOT_VCPU_INDEX].state
    }

    /// Accounted progress of an observed unified run, including a prefix ending in error.
    pub fn unified_progress(&self) -> Option<QuantumProgress> {
        self.unified_progress
    }

    pub(crate) fn set_unified_progress(&mut self, progress: Option<QuantumProgress>) {
        self.unified_progress = progress;
    }

    pub fn state_mut(&mut self) -> &mut LongModeState {
        &mut self.vcpus[BOOT_VCPU_INDEX].state
    }

    /// Registers of vCPU `vcpu` for a stop snapshot (S8-10), `None` when the board has no such
    /// vCPU. Read-only: a copy of what the state holds. The boot processor's CR3 is the root the
    /// board walks from; another vCPU's CR3 is the one its state carries.
    pub fn diagnostic_vcpu_state(&self, vcpu: usize) -> Option<VcpuDiagnosticState> {
        let cpu = self.vcpus.get(vcpu)?;
        let state = &cpu.state;
        let cr3 = state
            .cr3
            .or((vcpu == BOOT_VCPU_INDEX).then_some(self.page_table_root));
        let mut diagnostic = VcpuDiagnosticState {
            vcpu,
            rip: state.rip,
            rflags: state.rflags,
            gpr: state.gpr,
            cr0: state.cr0,
            cr2: cpu.guest_cr2.or(state.cr2),
            cr3,
            cr4: state.cr4,
            efer: cpu.guest_efer,
            cs_selector: state.cs_selector,
            cpl: state.cs_selector.map(|selector| (selector & 3) as u8),
            long_mode_model: cpu.legacy.is_none()
                && cpu.activity() != od_isa::CpuActivity::WaitForSipi,
            compatibility32_cs: (cpu.legacy.is_none()
                && od_isa::execute::cpl3_compatibility32_state(state, cpu.guest_efer))
            .then_some(state.cs_cache)
            .flatten(),
            activity: state.activity,
        };
        if let Some(legacy) = cpu.legacy {
            let (gpr, rip, flags, cr0, cr3, cr4, efer, cs) = match legacy {
                crate::vcpu::LegacyCpu::Real(real) => (
                    real.gpr,
                    u64::from(real.mode.eip),
                    real.mode.eflags,
                    real.mode.cr0,
                    None,
                    None,
                    0,
                    real.mode.cs.selector,
                ),
                crate::vcpu::LegacyCpu::Protected(protected) => (
                    protected.gpr,
                    (u64::from(protected.rip_high) << 32) | u64::from(protected.eip),
                    protected.eflags,
                    protected.cr0,
                    Some(u64::from(protected.cr3)),
                    Some(u64::from(protected.cr4)),
                    protected.efer,
                    protected.cs.selector,
                ),
            };
            diagnostic.gpr = [0; 16];
            for (dst, src) in diagnostic.gpr.iter_mut().zip(gpr) {
                *dst = u64::from(src);
            }
            diagnostic.rip = rip;
            diagnostic.rflags = u64::from(flags);
            diagnostic.cr0 = Some(u64::from(cr0));
            diagnostic.cr3 = cr3;
            diagnostic.cr4 = cr4;
            diagnostic.efer = efer;
            diagnostic.cs_selector = Some(cs);
            diagnostic.cpl = Some((cs & 3) as u8);
        }
        Some(diagnostic)
    }

    /// Captures the page-table chain of a stopped AP's protected-mode page refusal without writes.
    pub fn diagnostic_ap_page_fault_walk(
        &self,
        error: &FirmwareBoardError,
    ) -> Option<crate::DiagnosticApPageWalk> {
        let FirmwareBoardError::ApLegacyRefused {
            cpu,
            refusal:
                crate::ApLegacyRefusal::Protected(od_isa::protected_exec::ProtectedRefusal::PageFault {
                    linear,
                    ..
                }),
        } = error
        else {
            return None;
        };
        if *cpu == BOOT_VCPU_INDEX {
            return None;
        }
        let state = self.diagnostic_vcpu_state(*cpu)?;
        let cr3 = state.cr3?;
        if state.cr0.unwrap_or(0) & (1 << 31) == 0
            || state.cr4.unwrap_or(0) & (1 << 5) == 0
            || state.cr4.unwrap_or(0) & (1 << 12) != 0
            || state.efer & (1 << 10) == 0
        {
            return Some(crate::DiagnosticApPageWalk {
                vcpu: *cpu,
                linear: u64::from(*linear),
                cr3,
                status: "unsupported_paging_mode",
                entries: Vec::new(),
            });
        }
        Some(stop_diagnostic::trace_ap_page_walk(
            |physical| {
                let mut bytes = [0u8; 8];
                self.bus.read_physical_bytes_readonly(
                    GuestPhysicalAddress::new(physical),
                    &mut bytes,
                )?;
                Ok(u64::from_le_bytes(bytes))
            },
            *cpu,
            cr3,
            u64::from(*linear),
            state.efer & (1 << 11) != 0,
        ))
    }

    /// Reads `output.len()` bytes of the guest-virtual space of vCPU `vcpu` (S8-10). The 4-level
    /// tables (4 KiB, 2 MiB and 1 GiB pages) are walked from the vCPU's CR3 without setting
    /// accessed or dirty bits, and the bytes come from RAM, ROM or framebuffer only: no device is
    /// touched and no guest byte is written. Permissions are not checked (a diagnostic read).
    /// On failure `read` of the error says how many leading bytes of `output` are valid.
    pub fn diagnostic_read_virtual(
        &self,
        vcpu: usize,
        linear: u64,
        output: &mut [u8],
    ) -> Result<(), DiagnosticReadFailure> {
        let failure = |error| DiagnosticReadFailure {
            read: 0,
            linear,
            error: DiagnosticReadError::Translate(error),
        };
        let state = self
            .diagnostic_vcpu_state(vcpu)
            .ok_or_else(|| failure(DiagnosticTranslateError::NoSuchVcpu))?;
        let cr3 = stop_diagnostic::require_long_mode_paging(
            state.cr0,
            state.cr3,
            state.cr4,
            state.long_mode_model,
        )
        .map_err(failure)?;
        stop_diagnostic::read_virtual(
            |address| {
                stop_diagnostic::translate_long64(
                    |physical| {
                        let mut entry = [0u8; 8];
                        self.bus
                            .read_physical_bytes_readonly(
                                GuestPhysicalAddress::new(physical),
                                &mut entry,
                            )
                            .map(|()| u64::from_le_bytes(entry))
                    },
                    cr3,
                    address,
                )
            },
            |physical, bytes| {
                self.bus
                    .read_physical_bytes_readonly(GuestPhysicalAddress::new(physical), bytes)
            },
            linear,
            output,
        )
    }

    /// Owner/host handle of the board LAPIC (S4-38 pump becomes its owner); it can
    /// write (reset, `set_global_enabled`, `request_fixed_edge`, `acknowledge`,
    /// `dispatch_timer`). `has_timer()` is true only under `linux_profile`.
    pub fn local_apic(&self) -> LocalApicHandle {
        self.lapic.clone()
    }

    /// Number of vCPUs of the board (`FirmwareBoardConfig::vcpu_count`).
    pub fn vcpu_count(&self) -> usize {
        self.vcpus.len()
    }

    /// Handle of the LAPIC of vCPU `index` (its APIC ID), `None` when the board has no such vCPU.
    pub fn local_apic_of(&self, index: usize) -> Option<LocalApicHandle> {
        self.lapic.for_cpu(index)
    }

    /// The state of vCPU `index`, `None` when the board has no such vCPU.
    pub(crate) fn vcpu(&self, index: usize) -> Option<&Vcpu> {
        self.vcpus.get(index)
    }

    /// Mutable state of vCPU `index`, `None` when the board has no such vCPU.
    pub(crate) fn vcpu_mut(&mut self, index: usize) -> Option<&mut Vcpu> {
        self.vcpus.get_mut(index)
    }

    /// The CPUID profile of the legacy models of the board's vCPUs and of the EDX after INIT
    /// (S6-18a), read from `vcpus[0].cpuid.profile`: it is set on every vCPU (`LINUX_AP_CPUID_PROFILE`
    /// on the `linux-direct` board). It is NOT the CPUID of the BSP in long mode: that one is the
    /// `members.cpuid_profile` of `linux_direct.rs`. `DiagnosticV1` until
    /// [`Self::set_cpuid_profile`] changes it.
    pub fn cpuid_profile(&self) -> CpuidProfile {
        self.vcpus[BOOT_VCPU_INDEX].cpuid.profile
    }

    /// Choose the CPUID profile of every vCPU (S6-18a). Each keeps its APIC ID (its index) and
    /// the board's vCPU count. A legacy model that is still in its INIT or power-on state takes
    /// the profile now (its `CPUID` source and EDX); one that has been started keeps what it has,
    /// so the call is made before the guest runs. The Linux boards pick
    /// `OdX8664V1Neutral` (`vcpu::LINUX_AP_CPUID_PROFILE`) for their application processors: the `verify_cpu`
    /// of the kernel's trampoline returns 0 only on it.
    pub fn set_cpuid_profile(&mut self, profile: CpuidProfile) {
        let count = self.vcpus.len();
        for vcpu in &mut self.vcpus {
            let cpuid = VcpuCpuid::new(profile, vcpu.index, count);
            vcpu.set_cpuid(cpuid);
        }
    }

    /// Install the optional host source used by admitted guest RDRAND instructions.
    /// The board owns the callback and its host resources for its lifetime.
    pub fn set_rdrand_source(
        &mut self,
        source: Option<Box<dyn Fn() -> Option<u64> + Send + Sync>>,
    ) {
        self.rdrand_source = source;
    }

    /// The single clock owner, once [`Self::enable_clock_owner`] installed it. The scheduler of
    /// S6-15 moves time through it; the board does not create a second one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn clock_owner_mut(&mut self) -> Option<&mut ClockOwner> {
        match &mut self.clock_driver {
            BoardClock::Owned(owner) => Some(owner),
            BoardClock::Standalone => None,
        }
    }

    /// The reset of the CPU complex of the board (S6-24; what S6-13 left open): every vCPU goes
    /// back to its power-on state and every Local APIC and the IOAPIC route to theirs.
    ///
    /// - The boot processor gets `bsp_state` and `bsp_guest_efer` (the handoff state the loader
    ///   gave it: the board does not keep it), `Running`, no legacy model, the guest cells at their
    ///   initial values (SMP_CONTRACT.md 3, row "Power-on, index 0").
    /// - Every application processor is `WaitForSipi` with the real-mode reset state, whatever it
    ///   did before (Running, Halted, in long mode, shut down): [`Vcpu::new_ap`]. The CPUID
    ///   configuration of every vCPU is kept.
    /// - Every Local APIC, not only the boot processor's, drops its pending INIT, SIPI, NMI, its
    ///   IRR/ISR/TMR and its armed timer, and the route drops its Remote IRR
    ///   ([`LocalApicHandle::reset_all`]); an earlier INIT that the owner's decision left the
    ///   Remote IRR of cannot veto it.
    ///
    /// Not touched: guest RAM, the devices of the board (UART, PIT, PIC, PM timer, NVMe, display),
    /// the interrupt source and the clock: virtual time does not move. The devices and RAM are
    /// reset by [`Self::platform_reset`] (S7-26), which calls this first. On an error nothing has
    /// changed.
    pub(crate) fn reset_cpu_complex(
        &mut self,
        bsp_state: LongModeState,
        bsp_guest_efer: u64,
    ) -> Result<(), FirmwareBoardError> {
        self.lapic.reset_all().map_err(|_| {
            FirmwareBoardError::Config("reset_cpu_complex: the Local APIC reset failed")
        })?;
        for (index, vcpu) in self.vcpus.iter_mut().enumerate() {
            let cpuid = vcpu.cpuid;
            *vcpu = if index == BOOT_VCPU_INDEX {
                let mut boot = Vcpu::new(BOOT_VCPU_INDEX, bsp_state.clone());
                boot.guest_efer = bsp_guest_efer;
                boot
            } else {
                Vcpu::new_ap(index)
            };
            vcpu.set_cpuid(cpuid);
        }
        Ok(())
    }

    /// Restart the processors after a stop (S4-21e, the processor half of the machine reset of
    /// S7-26): the CPU complex goes back to the entry state the loader gave the boot processor
    /// ([`Self::reset_cpu_complex`]: every vCPU at its power-on state, the Local APICs and the IOAPIC
    /// route without pending events) and the guest stop that ended the run is acknowledged. The
    /// acknowledged stop is returned: `Some(Reset)` after the guest wrote the reset register,
    /// `Some(Shutdown)` after S5, `None` for any other end of a run (a halt, a budget, a host STOP,
    /// a guest shutdown or a host fault: a restart is legal after all of them; the host decides).
    ///
    /// A host STOP flag set with [`Self::set_host_stop`] belongs to the host and is not cleared
    /// (only the CPL0-set Linux runs look at it).
    /// Not touched: guest RAM (the entry state is only usable on RAM the caller has put back, or
    /// on a guest that sets up everything itself), ROM, the devices (including the PM block's
    /// registers), NVRAM, the TPM and virtual time. Their reset, and the RAM policy of cold and
    /// warm reset, belong to [`Self::platform_reset`] (S7-26). Without a recorded entry state (a Linux-profile board) it is a
    /// configuration error. On an error nothing has changed.
    pub fn restart_vcpus(&mut self) -> Result<Option<MachineStopReason>, FirmwareBoardError> {
        let entry = self.entry_state.clone().ok_or(FirmwareBoardError::Config(
            "restart_vcpus: the board has no recorded entry state",
        ))?;
        self.reset_cpu_complex(entry, FIRMWARE_EFER)?;
        // The processors restart in another translation context: the engine forgets the old one.
        self.reset_turbo_engine();
        Ok(self
            .acpi_pm
            .as_ref()
            .and_then(AcpiPmHandle::take_stop_request))
    }

    /// The platform reset of the firmware board (S7-26): what the reset register of the board
    /// (`MachineStopReason::Reset`) and a host request do, inside the same process and on the
    /// same board value, with no board rebuilt. The caller runs `run_boot` again afterwards.
    ///
    /// - CPU complex: [`Self::reset_cpu_complex`] to the direct-entry state of the loader, and the
    ///   walk root of the paged interpreter back to the boot page tables.
    /// - RAM: `Cold` zeroes every RAM region; `Warm` keeps it. Either way the ROM is read back
    ///   into the firmware shadow, and the handoff block and the pristine boot page tables are
    ///   written again, because the firmware overwrites all three while it runs.
    /// - Devices back to their power-on state: UART (COM1 is configured again as at load),
    ///   display (framebuffer bytes and `generation` are kept, DISPLAY_DEVICE.md 10), NVMe
    ///   (queues and registers; the attached backend and the disk stay), ACPI PM block (registers
    ///   and the latched stop request) and the TPM CRB (`_TPM_Init`, no locality granted).
    ///   The board has no HPET.
    /// - Not reset: the virtual clock, hence the PM timer and the RTC, which read it; the
    ///   committed banks of the NVRAM (only its registers and a write in flight are lost); the
    ///   persistent state of the TPM (its PCRs, sessions and loaded objects are the volatile
    ///   state and are lost). `TPM2_Startup(CLEAR)` is sent by the firmware that boots next,
    ///   as after the first power-on.
    ///
    /// A Linux board (no firmware entry) and a board with the Linux profile (PIT, 8259 pair) are
    /// refused with `Config` before anything changes; so is a ROM that cannot be read back.
    /// There is no other error path: a failure after the CPU complex was reset would leave a
    /// board that must not be run, and none is reachable for the constant layout of the loader.
    pub fn platform_reset(&mut self, kind: PlatformResetKind) -> Result<(), FirmwareBoardError> {
        if self.reset_source.is_none() || self.has_linux_profile() {
            return Err(FirmwareBoardError::Config(
                "platform_reset: only the firmware profile has an entry to reset to",
            ));
        }
        let rom = GuestPhysicalAddress::new(FIRMWARE_ROM_BASE);
        let mut shadow = vec![0u8; FIRMWARE_IMAGE_BYTES];
        self.bus
            .read_flat_bytes(rom, &mut shadow)
            .map_err(FirmwareBoardError::Bus)?;
        let source = self.reset_source.as_ref().expect("checked above");
        let entry = source.entry.clone();
        self.reset_cpu_complex(entry, FIRMWARE_EFER)?;
        if kind == PlatformResetKind::Cold {
            self.clear_ram()?;
        }
        let source = self.reset_source.as_ref().expect("checked above");
        self.page_table_root = source.root;
        let writes = [
            (FIRMWARE_LINK_BASE, &shadow[..]),
            (source.root, &source.tables[..]),
            (FIRMWARE_HANDOFF_GPA, &self.handoff[..]),
        ];
        for (address, bytes) in writes {
            self.bus
                .write_flat_bytes(GuestPhysicalAddress::new(address), bytes, |_| {})
                .map_err(FirmwareBoardError::Bus)?;
        }
        self.uart.reset();
        if let Some(channel) = &self.agent_channel {
            channel.reset();
        }
        configure_com1(&mut self.bus)?;
        self.display.reset();
        for nvme in self.nvme.iter().chain(&self.nvme_extra) {
            nvme.platform_reset();
        }
        if let Some(xhci) = &self.xhci {
            xhci.platform_reset();
        }
        if let Some(nic) = self.nic.clone() {
            nic.platform_reset();
        }
        self.apply_pending_nic_pci_update();
        if let Some(audio) = &self.audio {
            audio.platform_reset();
        }
        if let Some(pm) = &self.acpi_pm {
            pm.platform_reset();
        }
        if let Some(nvram) = &self.nvram {
            nvram.platform_reset();
        }
        if let Some(tpm) = &self.tpm {
            tpm.platform_reset(self.clock.snapshot().now_ns());
        }
        self.pci_config_address = 0;
        self.pci_config_pending = false;
        self.host_stop_honoured = false;
        // After every RAM write of the reset: the engine also drops the writes logged meanwhile.
        self.reset_turbo_engine();
        Ok(())
    }

    /// The turbo engine forgets everything it derived from guest memory and paging (its code,
    /// translations and remembered decodes): guest memory or the CPU complex changed without
    /// passing through the engine. A platform reset, `restart_vcpus` and a snapshot restore call
    /// this. Nothing to do without an engine.
    pub(crate) fn reset_turbo_engine(&mut self) {
        for engine in self.turbo.iter_mut().flatten() {
            engine.reset(self.bus.physical_memory());
        }
    }

    /// Forget only what vCPU `index` derived from guest memory and paging.
    pub(crate) fn reset_turbo_engine_for(&mut self, index: usize) {
        if let Some(Some(engine)) = self.turbo.get_mut(index) {
            engine.reset(self.bus.physical_memory());
        }
    }

    pub(crate) fn has_turbo_for_all_vcpus(&self) -> bool {
        self.turbo.iter().all(Option::is_some)
    }

    /// The turbo engine of this board, if it has one (tests).
    #[cfg(test)]
    pub(crate) fn turbo_engine(&self) -> Option<&crate::turbo::TurboEngine> {
        self.turbo.first().and_then(Option::as_deref)
    }

    #[cfg(test)]
    pub(crate) fn turbo_engine_for(&self, index: usize) -> Option<&crate::turbo::TurboEngine> {
        self.turbo.get(index).and_then(Option::as_deref)
    }

    /// Zero every RAM region of the memory map, 1 MiB at a time, through the committed-write
    /// path (so the code page generations of a decoded or compiled page change).
    fn clear_ram(&mut self) -> Result<(), FirmwareBoardError> {
        const CHUNK: usize = 1 << 20;
        let zeros = vec![0u8; CHUNK];
        let regions: Vec<_> = self
            .bus
            .physical_memory()
            .region_specs()
            .filter(|spec| spec.kind == MemoryRegionKind::Ram)
            .map(|spec| spec.range)
            .collect();
        for region in regions {
            let end = region.end_exclusive();
            let mut at = u128::from(region.start().get());
            while at < end {
                let len = (end - at).min(CHUNK as u128) as usize;
                let address = GuestPhysicalAddress::new(at as u64);
                self.bus
                    .write_flat_bytes(address, &zeros[..len], |_| {})
                    .map_err(FirmwareBoardError::Bus)?;
                at += len as u128;
            }
        }
        Ok(())
    }

    /// The vCPU `index` applies the INIT and SIPI waiting in its own Local APIC (S6-13), on its
    /// own boundary: the LAPIC hands them over and the vCPU changes its state
    /// ([`Vcpu::apply_startup`]). The scheduler of S6-15 calls it on the boundary of every vCPU
    /// before it picks one (`BoardSmpHost::boundary`); the run loop of the board does not. No such vCPU, or a LAPIC that
    /// cannot reset its timer for an INIT, is an error and nothing is applied.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn apply_pending_startup(
        &mut self,
        index: usize,
    ) -> Result<StartupApplied, FirmwareBoardError> {
        const NO_VCPU: FirmwareBoardError =
            FirmwareBoardError::Config("apply_pending_startup: no such vCPU");
        let apic = self.lapic.for_cpu(index).ok_or(NO_VCPU)?;
        let pending = apic
            .take_startup()
            .map_err(|_| FirmwareBoardError::Config("apply_pending_startup: INIT reset failed"))?;
        let applied = self
            .vcpus
            .get_mut(index)
            .ok_or(NO_VCPU)?
            .apply_startup(pending);
        if applied.init {
            self.reset_turbo_engine_for(index);
        }
        Ok(applied)
    }

    /// The vCPU `index` delivers the NMI waiting in its own Local APIC through vector 2 on its own
    /// boundary (S6-12b), if it can: nothing waits (`NoPending`); the vCPU holds the NMI back, so
    /// the latch stays set (`Held`, only for architectural holds: NMI blocked until the running
    /// handler executes `IRETQ`, an STI shadow in force (`Some(Blocking)`), or an activity that
    /// takes no NMI: `Shutdown`, `WaitForSipi`); or the frame is on the guest stack and the vCPU
    /// is in the handler (`Delivered`: the latch is taken, `nmi_blocked` is set, a `Halted` vCPU
    /// is `Running`). The scheduler of S6-15 calls it on the boundary of every vCPU, after
    /// [`Self::apply_pending_startup`] and before it picks one (`BoardSmpHost::boundary`); the run
    /// loop of the board does not. A gate that cannot deliver (not present, a failed frame store
    /// or a failed read of the TSS `IST[n]` slot; IST ≠ 0 is supported only for NMI delivery,
    /// S6-12c) and a state the board cannot deliver through are errors, not holds: a state that is not
    /// modelled (activity or STI shadow `None`), a vCPU on a legacy-mode model (`legacy` is
    /// `Some`, the trampoline of S6-16c is still running: NMI in real or protected mode is not
    /// modelled; the error text says "real mode"), paging the walker rejects (the EFER is
    /// the vCPU's own `guest_efer`, the root is the vCPU's own CR3, S6-16f). On an error the vCPU is unchanged and the NMI stays pending,
    /// never silently dropped.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn deliver_pending_nmi(
        &mut self,
        index: usize,
    ) -> Result<NmiBoundary, FirmwareBoardError> {
        self.deliver_pending_nmi_with_compatibility(index, false)
    }

    pub(crate) fn deliver_pending_nmi_with_compatibility(
        &mut self,
        index: usize,
        compatibility32: bool,
    ) -> Result<NmiBoundary, FirmwareBoardError> {
        const NO_VCPU: FirmwareBoardError =
            FirmwareBoardError::Config("deliver_pending_nmi: no such vCPU");
        let apic = self.lapic.for_cpu(index).ok_or(NO_VCPU)?;
        let vcpu = self.vcpus.get_mut(index).ok_or(NO_VCPU)?;
        let efer = vcpu.guest_efer;
        deliver_pending_nmi_of(
            &apic,
            vcpu,
            self.bus.physical_memory(),
            Some(self.page_table_root),
            efer,
            None,
            compatibility32,
        )
    }

    pub fn bus(&self) -> &MachineBus {
        &self.bus
    }

    pub fn bus_mut(&mut self) -> &mut MachineBus {
        &mut self.bus
    }

    /// Read the complete fixed ACPI address range in address order for diagnostics.
    pub fn read_acpi_reservations(&mut self) -> Result<Vec<u8>, FirmwareBoardError> {
        let mut bytes = vec![0; (FIRMWARE_ACPI_TABLES_BYTES + FIRMWARE_ACPI_FACS_BYTES) as usize];
        self.bus
            .read_flat_bytes(
                GuestPhysicalAddress::new(FIRMWARE_ACPI_TABLES_BASE),
                &mut bytes,
            )
            .map_err(FirmwareBoardError::Bus)?;
        Ok(bytes)
    }

    /// S4-13d diagnostics: SHA-256 over the bytes of every plain-RAM region in address order,
    /// read-only (the end state of a run, to tell two runs of the same guest apart or equal).
    /// It copies all of RAM into one buffer first (a peak of two to three times the RAM size);
    /// a streaming hash is a separate task. A region that cannot be read is an error naming it,
    /// never a hash over the rest.
    pub fn ram_sha256(&mut self) -> Result<[u8; 32], String> {
        let (memory, _) = self.bus.split_for_pio_step();
        let regions: Vec<_> = memory
            .region_specs()
            .filter(|spec| spec.kind == MemoryRegionKind::Ram)
            .collect();
        let mut data = Vec::new();
        for spec in regions {
            let mut bytes = vec![0u8; spec.range.len() as usize];
            memory
                .load_bytes(spec.range.start(), &mut bytes)
                .map_err(|error| {
                    format!(
                        "RAM region at {:#x} (len {:#x}) is unreadable: {error:?}",
                        spec.range.start().get(),
                        spec.range.len()
                    )
                })?;
            data.extend_from_slice(&bytes);
        }
        Ok(crate::acpi_blob::sha256(&data))
    }

    /// COM1 bytes recorded by the latest `run_boot`, including those of a run
    /// that returned an error (so the runner never loses transcript bytes).
    pub fn com1_transcript(&self) -> &[u8] {
        &self.com1_log.bytes
    }

    /// Enable bounded LF timing only for the single-vCPU interleaved unified loop.
    pub fn enable_com1_lf_trace(&mut self) -> bool {
        if self.vcpu_count() != 1
            || self.execution_mode() != crate::ExecutionMode::Interleaved
            || self.com1_log.slow_window.as_ref().is_some_and(|window| {
                matches!(window.section, PcSection::Hdr | PcSection::ObjectRemover)
            })
        {
            return false;
        }
        self.com1_log.lf_trace = Some(Com1LfTrace::new());
        true
    }

    /// Diagnostic LF transcript offsets, retired counts and elapsed time, when enabled.
    pub fn com1_lf_trace_report(&self) -> Option<String> {
        self.com1_log.lf_trace.as_ref().map(Com1LfTrace::report)
    }

    /// Arm the single-vCPU Background diagnostic before the unified run starts.
    pub fn enable_background_slow_window(&mut self, path: std::path::PathBuf) -> bool {
        self.enable_slow_window(path, PcSection::Background)
    }

    /// Arm the HDR-only slow diagnostic before the unified run starts.
    pub fn enable_hdr_slow_window(&mut self, path: std::path::PathBuf) -> bool {
        self.enable_slow_window(path, PcSection::Hdr)
    }

    /// Arm the Object Remover diagnostic before the unified run starts.
    pub fn enable_object_remover_slow_window(&mut self, path: std::path::PathBuf) -> bool {
        self.enable_slow_window(path, PcSection::ObjectRemover)
    }

    /// Arm an Object Remover profile bounded by absolute retired counters.
    pub fn enable_object_remover_slow_retired_window(
        &mut self,
        path: std::path::PathBuf,
        marker: u64,
        start: u64,
        end: u64,
    ) -> bool {
        if marker == 0 || marker >= start || start >= end {
            return false;
        }
        if !self.enable_slow_window(path, PcSection::ObjectRemover) {
            return false;
        }
        if let Some(window) = self.com1_log.slow_window.as_mut() {
            window.retired_bounds = Some((marker, start, end));
            true
        } else {
            false
        }
    }

    fn enable_slow_window(&mut self, path: std::path::PathBuf, section: PcSection) -> bool {
        if self.vcpu_count() != 1
            || self.execution_mode() != crate::ExecutionMode::Interleaved
            || self.com1_log.pc_snapshot.is_some()
            || (matches!(section, PcSection::Hdr | PcSection::ObjectRemover)
                && self.com1_log.lf_trace.is_some())
            || path.exists()
            || std::env::var_os("OD_TURBO_PC_MAP_OUT").is_some()
            || self.turbo[BOOT_VCPU_INDEX]
                .as_ref()
                .is_none_or(|engine| engine.profile_is_enabled())
        {
            return false;
        }
        let mut window = BackgroundSlowWindow::new(path);
        window.section = section;
        self.com1_log.slow_window = Some(window);
        true
    }

    fn poll_background_slow_window(&mut self, retired: u64) {
        let Some(mut window) = self.com1_log.slow_window.take() else {
            return;
        };
        let now = std::time::Instant::now();
        let Some(engine) = self.turbo[BOOT_VCPU_INDEX].as_mut() else {
            return;
        };
        if window.finished {
            if window.start.is_some() {
                let _ = engine.finish_window_profile(now);
            }
            return;
        }
        if let Some((expected_marker, start_at, end_at)) = window.retired_bounds {
            let Some(marker) = window.marker else {
                self.com1_log.slow_window = Some(window);
                return;
            };
            if marker.1 != expected_marker {
                return;
            }
            if let Some(start) = window.start {
                if retired >= end_at {
                    let Some(report) = engine.finish_window_profile(now) else {
                        return;
                    };
                    publish_slow_window_report(
                        &window,
                        marker,
                        start,
                        retired,
                        now,
                        "object-remover-slow-retired-v1",
                        &report,
                    );
                    return;
                }
            } else if retired >= end_at {
                // The whole requested window crossed this boundary; no sample was collected.
                return;
            } else if retired >= start_at {
                if engine.profile_is_enabled() {
                    return;
                }
                engine.enable_object_remover_window_profile();
                window.start = Some((now, retired));
            }
            self.com1_log.slow_window = Some(window);
            return;
        }
        if let Some((background, marker_retired, marker_offset)) = window.marker {
            let elapsed = now.duration_since(background);
            if window.start.is_none() && elapsed >= std::time::Duration::from_secs(55) {
                if elapsed > std::time::Duration::from_secs(58) || engine.profile_is_enabled() {
                    return;
                }
                if window.section == PcSection::Hdr {
                    engine.enable_hdr_window_profile();
                } else if window.section == PcSection::ObjectRemover {
                    engine.enable_object_remover_window_profile();
                } else {
                    engine.enable_profile(false);
                }
                window.start = Some((now, retired));
            } else if let Some((start, start_retired)) = window.start
                && elapsed >= std::time::Duration::from_secs(65)
            {
                let Some(report) = engine.finish_window_profile(now) else {
                    return;
                };
                if elapsed > std::time::Duration::from_secs(68) {
                    return;
                }
                let header = match window.section {
                    PcSection::Hdr => "hdr-slow-window-v1",
                    PcSection::ObjectRemover => "object-remover-slow-window-v1",
                    _ => "background-slow-window-v1",
                };
                publish_slow_window_report(
                    &window,
                    (background, marker_retired, marker_offset),
                    (start, start_retired),
                    retired,
                    now,
                    header,
                    &report,
                );
                return;
            }
        }
        self.com1_log.slow_window = Some(window);
    }

    /// Arm an opt-in publication-map snapshot, after profile and map are enabled.
    pub fn enable_background_pc_snapshot(
        &mut self,
        path: std::path::PathBuf,
        runner_sha: String,
        source_sha: String,
        request: std::sync::Arc<std::sync::atomic::AtomicU8>,
        retired_trigger: bool,
        wall_offset: u64,
    ) -> bool {
        self.enable_pc_snapshot(
            path,
            runner_sha,
            source_sha,
            request,
            retired_trigger,
            wall_offset,
            PcSection::Background,
        )
    }

    /// Arm a Horizon-only causal snapshot without guest detail capture.
    pub fn enable_horizon_pc_snapshot(
        &mut self,
        path: std::path::PathBuf,
        runner_sha: String,
        source_sha: String,
        request: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) -> bool {
        self.enable_pc_snapshot(
            path,
            runner_sha,
            source_sha,
            request,
            false,
            60,
            PcSection::Horizon,
        )
    }

    /// Arm an Object Remover causal snapshot without guest detail capture.
    pub fn enable_object_remover_pc_snapshot(
        &mut self,
        path: std::path::PathBuf,
        runner_sha: String,
        source_sha: String,
        request: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) -> bool {
        self.enable_pc_snapshot(
            path,
            runner_sha,
            source_sha,
            request,
            false,
            60,
            PcSection::ObjectRemover,
        )
    }

    fn enable_pc_snapshot(
        &mut self,
        path: std::path::PathBuf,
        runner_sha: String,
        source_sha: String,
        request: std::sync::Arc<std::sync::atomic::AtomicU8>,
        retired_trigger: bool,
        wall_offset: u64,
        section: PcSection,
    ) -> bool {
        let sha_ok = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if self.vcpu_count() != 1
            || self.execution_mode() != crate::ExecutionMode::Interleaved
            || self.com1_log.slow_window.is_some()
            || self.com1_log.pc_snapshot.is_some()
            || self.com1_log.lf_trace.is_some()
            || !sha_ok(&runner_sha)
            || !sha_ok(&source_sha)
            || request.load(std::sync::atomic::Ordering::Acquire) != 0
            || !(if section != PcSection::Background {
                wall_offset == 60 && !retired_trigger
            } else {
                matches!(wall_offset, 180 | 315 | 450)
            })
            || (retired_trigger && wall_offset != 315)
            || [
                "pre",
                "map",
                "detail",
                "ready",
                "pre-partial",
                "map-partial",
                "detail-partial",
                "ready-partial",
            ]
            .iter()
            .any(|ext| path.with_extension(ext).exists())
            || self.turbo[BOOT_VCPU_INDEX].as_ref().is_none_or(|engine| {
                !engine.has_profile_and_pc_map()
                    || (section != PcSection::Background && engine.pc_map_has_detail_target())
            })
        {
            return false;
        }
        let mut snapshot = BackgroundPcSnapshot::new(path, runner_sha, source_sha, request);
        snapshot.retired_trigger = retired_trigger;
        snapshot.wall_offset = wall_offset;
        snapshot.tracker.section = section;
        self.com1_log.pc_snapshot = Some(snapshot);
        true
    }

    fn poll_background_pc_snapshot(&mut self, retired: u64) {
        let Some(mut snapshot) = self.com1_log.pc_snapshot.take() else {
            return;
        };
        let signal = snapshot.request.load(std::sync::atomic::Ordering::Acquire);
        if snapshot.tracker.finished || signal == 3 || (signal == 2 && snapshot.pre.is_none()) {
            return;
        }
        if let Some((background, marker_retired, marker_offset)) = snapshot.tracker.marker {
            let now = std::time::Instant::now();
            let elapsed = now.duration_since(background);
            let Some(delta) = retired.checked_sub(marker_retired) else {
                return;
            };
            const TARGET: u64 = PC_RETIRED_TARGET;
            const OVERSHOOT: u64 = PC_RETIRED_OVERSHOOT;
            const POST_LIMIT: u64 = PC_RETIRED_POST_LIMIT;
            let trigger = if snapshot.retired_trigger {
                delta >= TARGET
            } else {
                elapsed >= std::time::Duration::from_secs(snapshot.wall_offset - 5)
            };
            if snapshot.pre.is_none() && trigger {
                if (snapshot.retired_trigger && delta > TARGET + OVERSHOOT)
                    || (!snapshot.retired_trigger
                        && !pc_wall_pre_in_window(elapsed, snapshot.wall_offset))
                    || signal != 0
                {
                    return;
                }
                let Some(pre) = self.turbo[BOOT_VCPU_INDEX]
                    .as_ref()
                    .and_then(|engine| engine.pc_map_checkpoint())
                else {
                    return;
                };
                let path = &snapshot.tracker.path;
                let run_id = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let trigger_fields = if snapshot.retired_trigger {
                    format!(
                        " trigger=retired target_delta={TARGET} max_overshoot={OVERSHOOT} post_limit={POST_LIMIT} pre_overshoot={}",
                        delta - TARGET
                    )
                } else if matches!(snapshot.wall_offset, 60 | 180 | 450) {
                    format!(
                        " trigger=wall sample_offset={} pre_offset={}{}",
                        snapshot.wall_offset,
                        snapshot.wall_offset - 5,
                        snapshot.tracker.section.sidecar_field()
                    )
                } else {
                    String::new()
                };
                let text = format!(
                    "background-pc-pre-v1\nrun_id={run_id} pid={} marker_offset={marker_offset} marker_retired={marker_retired} pre_retired={retired} pre_ns={} pre_mono={} pre_seq={} pre_gen={} anchor_wall={} engine={} arena_base={:#x} runner_sha256={} source_sha256={}{trigger_fields}\n",
                    std::process::id(),
                    elapsed.as_nanos(),
                    pre.0,
                    pre.1,
                    pre.2,
                    pre.3,
                    pre.4,
                    pre.5,
                    snapshot.runner_sha,
                    snapshot.source_sha
                );
                if let Err(error) = publish_pc_artifact(path, "pre", text.as_bytes()) {
                    eprintln!("background PC pre-checkpoint: {error}");
                    return;
                }
                if snapshot
                    .request
                    .compare_exchange(
                        0,
                        1,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                snapshot.pre = Some(pre);
                snapshot.pre_elapsed_ns = Some(elapsed.as_nanos());
            } else if let Some(pre) = snapshot.pre
                && signal == 2
            {
                if (snapshot.retired_trigger && delta > POST_LIMIT)
                    || (!snapshot.retired_trigger
                        && (elapsed < std::time::Duration::from_secs(snapshot.wall_offset)
                            || elapsed > std::time::Duration::from_secs(snapshot.wall_offset + 25)))
                {
                    return;
                }
                let Some(post) = self.turbo[BOOT_VCPU_INDEX]
                    .as_ref()
                    .and_then(|engine| engine.pc_map_checkpoint())
                else {
                    return;
                };
                if post.0 <= pre.0
                    || post.1 < pre.1
                    || post.4 != pre.4
                    || post.5 != pre.5
                    || post.3 != pre.3
                {
                    return;
                }
                let Some(map) = self.turbo[BOOT_VCPU_INDEX]
                    .as_ref()
                    .and_then(|engine| engine.snapshot_pc_map())
                else {
                    return;
                };
                let Some(header) = map.lines().next() else {
                    return;
                };
                if !header
                    .split_whitespace()
                    .any(|field| field == format!("runner_sha256={}", snapshot.runner_sha))
                    || !header
                        .split_whitespace()
                        .any(|field| field == format!("source_sha256={}", snapshot.source_sha))
                {
                    return;
                }
                let hash = crate::acpi_blob::sha256(map.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                let detail = self.turbo[BOOT_VCPU_INDEX]
                    .as_ref()
                    .and_then(|engine| engine.snapshot_pc_detail());
                if detail.as_ref().is_some_and(|(_, text)| text.is_none()) {
                    return;
                }
                let detail = detail.map(|(target, text)| (target, text.expect("checked above")));
                let detail_fields = detail.as_ref().map_or_else(String::new, |(target, text)| {
                    let digest = crate::acpi_blob::sha256(text.as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>();
                    format!(" detail_target={target:#x} detail_sha256={digest}")
                });
                let path = &snapshot.tracker.path;
                let run_id = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let trigger_fields = if snapshot.retired_trigger {
                    format!(
                        " trigger=retired target_delta={TARGET} max_overshoot={OVERSHOOT} post_limit={POST_LIMIT}"
                    )
                } else if matches!(snapshot.wall_offset, 60 | 180 | 450) {
                    format!(
                        " trigger=wall sample_offset={} pre_offset={} pre_ns={}{}",
                        snapshot.wall_offset,
                        snapshot.wall_offset - 5,
                        snapshot
                            .pre_elapsed_ns
                            .expect("pre checkpoint has elapsed time"),
                        snapshot.tracker.section.sidecar_field()
                    )
                } else {
                    String::new()
                };
                let ready = format!(
                    "background-pc-snapshot-v2\nrun_id={run_id} pid={} marker_offset={marker_offset} marker_retired={marker_retired} snapshot_retired={retired} snapshot_ns={} pre_mono={} pre_seq={} pre_gen={} post_mono={} post_seq={} post_gen={} anchor_wall={} engine={} arena_base={:#x} runner_sha256={} source_sha256={} map_sha256={hash}{detail_fields}{trigger_fields}\n",
                    std::process::id(),
                    elapsed.as_nanos(),
                    pre.0,
                    pre.1,
                    pre.2,
                    post.0,
                    post.1,
                    post.2,
                    pre.3,
                    pre.4,
                    pre.5,
                    snapshot.runner_sha,
                    snapshot.source_sha
                );
                let result = publish_pc_artifact(path, "map", map.as_bytes())
                    .and_then(|()| {
                        if let Some((_, text)) = &detail {
                            publish_pc_artifact(path, "detail", text.as_bytes())
                        } else {
                            Ok(())
                        }
                    })
                    .and_then(|()| publish_pc_artifact(path, "ready", ready.as_bytes()));
                if let Err(error) = result {
                    eprintln!("background PC snapshot: {error}");
                }
                snapshot
                    .request
                    .store(4, std::sync::atomic::Ordering::Release);
                return;
            }
        }
        self.com1_log.pc_snapshot = Some(snapshot);
    }

    /// Observe each new COM1 byte after it is appended to the transcript.
    /// Calls follow transcript order, including when workers share COM1. The observer
    /// can run on a vCPU worker under the transcript lock and must not re-enter the
    /// machine or block. Installing another observer replaces the previous one.
    pub fn set_com1_observer(&mut self, observer: impl FnMut(u8) + Send + 'static) {
        self.com1_log.observer = Some(Box::new(observer));
    }
    /// Installs the host stop request (S4-41c-1). Setting the flag (from another thread or an
    /// async-signal-safe handler: one atomic store) ends the current quantum at the next
    /// instruction boundary; the next quantum starts with an empty budget, so the CPL0-set run
    /// ends with the budget exit, and [`Self::take_host_stop_honoured`] says that the stop was
    /// honoured. The quanta are not cut in advance: a run whose flag is never set is identical
    /// to a run without a request. Only `run_linux_boot_cpl0_set*` looks at the request, on one
    /// vCPU (also under the seeded one-vCPU scheduler); the multi-vCPU, threaded and parallel
    /// runners ignore it.
    pub fn set_host_stop(&mut self, flag: Arc<AtomicBool>) {
        self.host_stop = Some(flag);
    }
    /// Whether the latest run was ended by the host stop request; clears the record.
    pub fn take_host_stop_honoured(&mut self) -> bool {
        std::mem::take(&mut self.host_stop_honoured)
    }

    /// Enables bounded diagnostic sampling at selected completed console-output lines.
    /// Sampling reads CPU state and RAM only; the result describes console-output context,
    /// not the unwind state of a previously printed trace.
    pub fn enable_console_output_context_diagnostic(&mut self) {
        self.console_context_parser = Some(ConsoleLineTrigger::default());
        self.console_context_snapshots.clear();
        self.uart_output_context = Some(UartOutputContextCapture::default());
    }

    /// Takes the snapshots produced by the last run, if the diagnostic was enabled.
    pub fn take_console_output_context_diagnostic(&mut self) -> Vec<ConsoleOutputContextSnapshot> {
        std::mem::take(&mut self.console_context_snapshots)
    }

    /// Takes bounded byte-level COM1 provenance, if the diagnostic was enabled.
    pub fn take_uart_output_context_diagnostic(&mut self) -> Option<UartOutputContextDiagnostic> {
        self.uart_output_context
            .take()
            .map(UartOutputContextCapture::finish)
    }

    fn sample_console_output_context(&mut self, byte: u8) {
        if self.console_context_snapshots.len() >= MAX_CAPTURE_COUNT {
            self.console_context_parser = None;
            return;
        }
        let trigger = self
            .console_context_parser
            .as_mut()
            .and_then(|parser| parser.push(byte));
        if let Some(trigger) = trigger {
            self.capture_console_output_context(trigger);
            if self.console_context_snapshots.len() >= MAX_CAPTURE_COUNT {
                self.console_context_parser = None;
            }
        }
    }

    fn sample_uart_output_context(&mut self, byte: u8, offset: u64, retired: u64) {
        let should_capture = self
            .uart_output_context
            .as_mut()
            .is_some_and(|capture| capture.observe_byte(byte, offset));
        if !should_capture {
            return;
        }

        let rip = self.state().rip;
        let rbp = self.state().gpr[Register::Rbp as usize];
        let rsp = self.state().gpr[Register::Rsp as usize];
        let cr3 = self.page_table_root;
        let (frames, ended) = self.capture_console_frame_chain(rip, rbp, cr3);
        let snapshot = UartOutputByteContextSnapshot {
            offset,
            byte,
            retired,
            rip,
            rsp,
            rbp,
            cr3,
            cs_selector: self.state().cs_selector,
            frames,
            ended,
        };
        if let Some(capture) = self.uart_output_context.as_mut() {
            capture.push_snapshot(snapshot);
        }
    }

    fn capture_console_output_context(&mut self, trigger: ConsoleContextTrigger) {
        let rip = self.state().rip;
        let rbp = self.state().gpr[Register::Rbp as usize];
        let cr3 = self.page_table_root;
        let (frames, ended) = self.capture_console_frame_chain(rip, rbp, cr3);
        self.console_context_snapshots
            .push(ConsoleOutputContextSnapshot {
                trigger,
                rip,
                rbp,
                cr3,
                frames,
                ended,
            });
    }

    fn capture_console_frame_chain(
        &mut self,
        rip: u64,
        rbp: u64,
        cr3: u64,
    ) -> (Vec<crate::ConsoleContextFrame>, crate::FrameChainEnd) {
        const CR0_LONG_PAGING: u64 = (1 << 31) | (1 << 16) | (1 << 4) | 1;
        const CR4_PAE: u64 = 1 << 5;
        let paging = Long64ProbeConfig::new(
            self.state().cr0.unwrap_or(CR0_LONG_PAGING),
            cr3,
            self.state().cr4.unwrap_or(CR4_PAE),
            self.efer(),
        );
        let (frames, ended) = match paging {
            Ok(paging) => capture_frame_chain(rbp, |frame_pointer| {
                let mut bytes = [0; 16];
                self.bus
                    .read_virtual_ram_diagnostic(
                        &paging,
                        rip,
                        GuestLinearAddress::new(frame_pointer),
                        AccessContext {
                            mode: InstructionMode::Long64,
                            privilege: PrivilegeLevel::Ring0,
                            origin: AccessOrigin::Explicit,
                        },
                        &mut bytes,
                    )
                    .map(|()| bytes)
                    .map_err(|_| ())
            }),
            Err(_) => (Vec::new(), crate::FrameChainEnd::ReadFailed),
        };
        (frames, ended)
    }

    fn capture_delay_tsc_frame_chain(
        &mut self,
        rip: u64,
        rbp: u64,
        cr3: u64,
    ) -> (Vec<crate::ConsoleContextFrame>, crate::FrameChainEnd) {
        const CR0_LONG_PAGING: u64 = (1 << 31) | (1 << 16) | (1 << 4) | 1;
        const CR4_PAE: u64 = 1 << 5;
        let paging = Long64ProbeConfig::new(
            self.state().cr0.unwrap_or(CR0_LONG_PAGING),
            cr3,
            self.state().cr4.unwrap_or(CR4_PAE),
            self.efer(),
        );
        match paging {
            Ok(paging) => crate::console_output_context::capture_frame_chain_with_limit(
                rbp,
                4,
                |frame_pointer| {
                    let mut bytes = [0; 16];
                    self.bus
                        .read_virtual_ram_diagnostic(
                            &paging,
                            rip,
                            GuestLinearAddress::new(frame_pointer),
                            AccessContext {
                                mode: InstructionMode::Long64,
                                privilege: PrivilegeLevel::Ring0,
                                origin: AccessOrigin::Explicit,
                            },
                            &mut bytes,
                        )
                        .map(|()| bytes)
                        .map_err(|_| ())
                },
            ),
            Err(_) => (Vec::new(), crate::FrameChainEnd::ReadFailed),
        }
    }

    pub fn uart(&self) -> Uart16550Handle {
        self.uart.clone()
    }

    /// The host handle of the COM2 agent channel; `None` unless
    /// `FirmwareBoardConfig::agent_channel` was set. The Linux loop and the firmware loop pump it
    /// with COM1 and end a quantum on its occupied THR (S11-21); `thread_parts` (the parallel
    /// loops) refuses a board that has it.
    pub fn agent_channel(&self) -> Option<AgentChannel> {
        self.agent_channel.clone()
    }

    pub fn display(&self) -> DisplayHandle {
        self.display.clone()
    }

    /// Copies the current frame of the display into `output` (S8-11), read-only: the same
    /// bytes as `self.display().read_frame_into(bus, output)` without needing the bus. Call it
    /// only between quanta (from the hook of [`Self::run_boot_with_quantum_hook`] or after a run).
    pub fn read_display_frame_into(
        &self,
        output: &mut [u8],
    ) -> Result<FrameInfo, DisplayReadError> {
        self.display.read_frame_into(&self.bus, output)
    }

    /// Handle of the NVMe controller; `None` unless `FirmwareBoardConfig::nvme` was set.
    pub fn nvme(&self) -> Option<NvmeHandle> {
        self.nvme.clone()
    }

    /// Controller handle by handoff ordinal; each handle owns a separate controller.
    pub fn nvme_at(&self, ordinal: usize) -> Option<NvmeHandle> {
        if ordinal == 0 {
            self.nvme.clone()
        } else {
            self.nvme_extra.get(ordinal - 1).cloned()
        }
    }

    /// The dedicated PCI-only tools controller, independent of handoff ordinals.
    pub fn tools_nvme(&self) -> Option<NvmeHandle> {
        self.tools_nvme.clone()
    }

    /// Handle of the xHCI controller; `None` unless `FirmwareBoardConfig::xhci` was set. The
    /// host queues input with [`XhciHandle::push_input`]; the run loops service the controller.
    pub fn xhci(&self) -> Option<XhciHandle> {
        self.xhci.clone()
    }

    /// Handle of the NIC; `None` unless `FirmwareBoardConfig::nic` was set. The host attaches
    /// the network backend with [`NicHandle::attach_backend`]; the run loops service the NIC.
    pub fn nic(&self) -> Option<NicHandle> {
        self.nic.clone()
    }

    /// Handle of the audio controller; `None` unless `FirmwareBoardConfig::audio` was set. The
    /// host attaches the output with [`HdaHandle::attach_sink`]; the run loops service it.
    pub fn audio(&self) -> Option<HdaHandle> {
        self.audio.clone()
    }

    /// Host-side handles of the keyboard and the pointer behind the xHCI ports (LED state,
    /// counters); `None` without `FirmwareBoardConfig::xhci`.
    pub fn hid_devices(&self) -> Option<HidDevices> {
        self.hid.clone()
    }

    /// Consume a board stopped by guest Reset and move its primary NVMe backend to its owner.
    ///
    /// The owner must have joined all execution workers and must not service any
    /// retained controller handles. This preserves the exact backend and its lease;
    /// it does not preserve controller state or detach a running machine safely.
    pub fn into_reset_nvme_backend(
        self,
    ) -> Result<Option<(Box<dyn crate::NvmeBackend + Send>, bool)>, Self> {
        if !self.nvme_extra.is_empty()
            || self.tools_nvme.is_some()
            || !self
                .acpi_pm
                .as_ref()
                .is_some_and(|pm| pm.stop_request() == Some(MachineStopReason::Reset))
        {
            return Err(self);
        }
        Ok(self
            .nvme
            .as_ref()
            .and_then(|nvme| nvme.take_stopped_backend()))
    }

    /// Experimental S8-20 candidate: move all attached NVMe backends in ordinal
    /// order after guest Reset and after all execution workers have joined.
    #[cfg(feature = "s8-20-nvme-fixture")]
    pub fn into_reset_nvme_backends(
        self,
    ) -> Result<Vec<(Box<dyn crate::NvmeBackend + Send>, bool)>, Self> {
        if self.tools_nvme.is_some()
            || !self
                .acpi_pm
                .as_ref()
                .is_some_and(|pm| pm.stop_request() == Some(MachineStopReason::Reset))
            || self
                .nvme
                .iter()
                .chain(&self.nvme_extra)
                .any(|nvme| !nvme.has_attached_backend())
        {
            return Err(self);
        }
        Ok(self
            .nvme
            .iter()
            .chain(&self.nvme_extra)
            .map(|nvme| {
                nvme.take_stopped_backend()
                    .expect("all backends checked while stopped")
            })
            .collect())
    }

    /// Both committed NVRAM banks, for the owning host between guest quanta.
    pub fn nvram_snapshot(&self) -> Option<Vec<u8>> {
        self.nvram.as_ref().map(NvramHandle::nvram_snapshot)
    }

    /// Snapshot the TPM's persistent state between guest quanta. Contains
    /// unencrypted secrets and must be protected by the owning host.
    pub fn tpm_state_snapshot(&self) -> Option<Vec<u8>> {
        self.tpm
            .as_ref()
            .map(|handle| handle.persistent_snapshot(self.clock().now_ns()))
    }

    /// Trusted platform locality controls for the board's optional CRB TPM.
    pub fn tpm_platform_port(&self) -> Option<TpmPlatformPort<'_>> {
        self.tpm.as_ref().map(|tpm| tpm.platform_port(&self.clock))
    }

    /// The diagnostic command log of the board's optional CRB TPM (S7-32 slice W): how many
    /// commands the guest started and the first of them with their codes; never their data.
    pub fn tpm_command_log(&self) -> Option<TpmCommandLog> {
        self.tpm.as_ref().map(TpmCrbHandle::command_log)
    }

    /// Replaces the board's interrupt source (S4-38L8b). Only tests call it; production code
    /// installs the PIT -> 8259 source through [`Self::enable_pit_pic_irq`] (S4-39g, user-mode
    /// run). The board has [`NoIrqSource`] by default.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn set_irq_source(&mut self, source: Box<dyn BoardIrqSource>) {
        self.irq_source = source;
    }

    /// A source of the PIT channel 0 line through the IOAPIC INTIN2 and the Local APIC of this
    /// board (S4-38L8c), on the board clock; `None` without the Linux profile (no PIT). It is not
    /// installed: the caller gives it to [`Self::set_irq_source`] (a clone of it stays a handle
    /// for the counters). The `X8664V1Stage4AApic` run installs it through
    /// [`Self::enable_pit_ioapic_irq`] (S4-38L8d); a test may install a source itself.
    ///
    /// The IOAPIC handle is made from the Local APIC handle the way `assemble_board` makes the
    /// IOAPIC device: both views share one pair state.
    pub(crate) fn pit_ioapic_irq_source(&self) -> Option<PitIoapicIrqSource> {
        let pit = self.pit.clone()?;
        let io_apic = IoApic::new(self.lapic.clone()).handle();
        Some(PitIoapicIrqSource::new(
            pit,
            io_apic,
            self.lapic.clone(),
            self.clock.clone(),
        ))
    }

    /// S4-39g: install the PIT channel 0 -> 8259 master IR0 source as the board's interrupt
    /// source (once; a second call keeps the installed one and its state). `false` and nothing
    /// installed without the Linux-profile PIT and PIC, or if the IOAPIC route is active.
    /// Call during board configuration, before executing the guest.
    pub fn enable_pit_pic_irq(&mut self) -> bool {
        if self.pit_pic_source.is_some() {
            return true;
        }
        // S4-38L8d: the 8259 and the IOAPIC sources are exclusive (one board interrupt source).
        if self.pit_ioapic_source.is_some() {
            return false;
        }
        let (Some(pit), Some(pic)) = (self.pit.clone(), self.pic_master.clone()) else {
            return false;
        };
        // S4-39g2: the kernel's clockevent writes channel 0 control word 0x38 (mode 4).
        pit.enable_software_strobe();
        let source = PitPicIrqSource::new(pit, pic, self.clock.clone());
        self.irq_source = Box::new(source.clone());
        self.pit_pic_source = Some(source);
        true
    }

    /// S7-31m: whether [`Self::enable_pit_pic_irq`] would succeed (a pure check): the Linux-profile
    /// PIT and 8259 exist and the IOAPIC source is not installed.
    pub(crate) fn pit_pic_irq_available(&self) -> bool {
        self.pit_pic_source.is_some()
            || (self.pit.is_some() && self.pic_master.is_some() && self.pit_ioapic_source.is_none())
    }

    /// S4-38L8d: whether [`Self::enable_pit_ioapic_irq`] would succeed (a pure check): the
    /// Linux-profile PIT exists and the 8259 source is not installed.
    pub(crate) fn pit_ioapic_irq_available(&self) -> bool {
        self.pit_ioapic_source.is_some() || (self.pit.is_some() && self.pit_pic_source.is_none())
    }

    /// S4-38L8d: install the PIT channel 0 -> IOAPIC INTIN2 -> Local APIC source (ISA IRQ 0 is
    /// overridden to GSI 2 by the MADT) as the board's interrupt source (once; a second call keeps
    /// the installed one). It also arms the PIT software strobe, like the 8259 variant, and opens the
    /// Local APIC and IOAPIC MMIO windows of the set loop (the guest's register accesses). `false`
    /// and nothing installed without the Linux-profile PIT, or when the 8259 source
    /// ([`Self::enable_pit_pic_irq`]) is already installed: the two are exclusive. Called by the
    /// `X8664V1Stage4AApic` run and by explicitly configured host quanta.
    pub fn enable_pit_ioapic_irq(&mut self) -> bool {
        if self.pit_ioapic_source.is_some() {
            return true;
        }
        if self.pit_pic_source.is_some() {
            return false;
        }
        let Some(source) = self.pit_ioapic_irq_source() else {
            return false;
        };
        if let Some(pit) = &self.pit {
            pit.enable_software_strobe();
        }
        self.bus.enable_apic_mmio_windows();
        self.irq_source = Box::new(source.clone());
        self.pit_ioapic_source = Some(source);
        true
    }

    /// The installed PIT -> IOAPIC source (a second handle on it), if any.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pit_ioapic_source(&self) -> Option<PitIoapicIrqSource> {
        self.pit_ioapic_source.clone()
    }

    /// S4-39i: wrap the installed PIT -> IR0 source with the UART interrupt output -> 8259 master
    /// IR4 (once; a second call keeps the installed one). `false` and nothing changed unless
    /// [`Self::enable_pit_pic_irq`] installed the PIT source first (so the PIC exists). Called by
    /// the user-mode run of the Linux board only; without it the UART line reaches nothing.
    pub(crate) fn enable_uart_irq4(&mut self) -> bool {
        if self.uart_irq_source.is_some() {
            return true;
        }
        let (Some(pit_pic), Some(pic)) = (self.pit_pic_source.clone(), self.pic_master.clone())
        else {
            return false;
        };
        let source = UartPicIrqSource::new(pit_pic, self.uart.clone(), pic);
        self.irq_source = Box::new(source.clone());
        self.uart_irq_source = Some(source);
        true
    }

    /// S4-38 (UART -> INTIN4): wrap the installed PIT -> IOAPIC INTIN2 source with the UART
    /// interrupt output -> IOAPIC INTIN4 (once; a second call keeps the installed one). `false` and
    /// nothing changed unless [`Self::enable_pit_ioapic_irq`] installed the PIT source first (so the
    /// IOAPIC and the Local APIC windows are open). The 8259 variant ([`Self::enable_uart_irq4`])
    /// cannot coexist: it needs the 8259 PIT source, which excludes the IOAPIC one. A PCI NVMe
    /// endpoint and the opt-in xHCI, NIC and audio functions also contribute their INTx lines
    /// (GSI 16, 17, 18 and 19) through the same IOAPIC source; the audio source also cuts the
    /// quantum at its stream events and wakes a halted CPU at a buffer completion (ISSUE-702: the
    /// Windows guest of the unified loop installs this chain on a ROM board with `linux_profile`).
    pub fn enable_uart_ioapic_irq4(&mut self) -> bool {
        if self.uart_ioapic_source.is_some() {
            return true;
        }
        let Some(pit_ioapic) = self.pit_ioapic_source.clone() else {
            return false;
        };
        let io_apic = IoApic::new(self.lapic.clone()).handle();
        // The agent channel (COM2, IRQ3) is presented to INTIN3 by the same source (S11-21).
        let source = match &self.agent_channel {
            Some(channel) => UartIoapicIrqSource::new_with_com2(
                pit_ioapic,
                self.uart.clone(),
                channel.uart(),
                io_apic.clone(),
            ),
            None => UartIoapicIrqSource::new(pit_ioapic, self.uart.clone(), io_apic.clone()),
        };
        let mut chain: Box<dyn BoardIrqSource> = match &self.nvme {
            Some(nvme) if nvme.has_pci_transport() => Box::new(NvmeIoapicIrqSource::new(
                Box::new(source.clone()),
                nvme.clone(),
                io_apic.clone(),
            )),
            _ => Box::new(source.clone()),
        };
        for (nvme, gsi) in self.nvme_extra.iter().zip(EXTRA_NVME_GSIS) {
            if nvme.has_pci_transport() {
                chain = Box::new(
                    NvmeIoapicIrqSource::new_at(chain, nvme.clone(), io_apic.clone(), gsi as usize)
                        .expect("configured NVMe GSI is a supported board pin"),
                );
            }
        }
        // The xHCI INTA line (GSI 17) on top, when the board has the controller.
        if let Some(xhci) = &self.xhci {
            let line = XhciIntxLine::new(xhci.clone(), io_apic.clone());
            chain = Box::new(XhciIoapicIrqSource::new(chain, line.clone()));
            self.xhci_intx = Some(line);
        }
        // The NIC INTA line (GSI 18) on top of that.
        if let Some(nic) = &self.nic {
            let line = NicIntxLine::new(nic.clone(), io_apic.clone());
            chain = Box::new(NicIoapicIrqSource::new(chain, line.clone()));
            self.nic_intx = Some(line);
        }
        // The audio INTA line (GSI 19) on top; its stream events also cut the quantum.
        if let Some(audio) = &self.audio {
            chain = Box::new(HdaIoapicIrqSource::new(chain, audio.clone(), io_apic));
        }
        self.irq_source = chain;
        self.uart_ioapic_source = Some(source);
        true
    }

    /// The installed UART -> INTIN4 source (a second handle on it), if any.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn uart_ioapic_source(&self) -> Option<UartIoapicIrqSource> {
        self.uart_ioapic_source.clone()
    }

    /// The installed UART -> IR4 source (a second handle on it), if any.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn uart_irq_source(&self) -> Option<UartPicIrqSource> {
        self.uart_irq_source.clone()
    }

    /// S4-38L4i: install the checkpoint recorder of the CPL0-set loop (replaces a previous one).
    /// It only observes: the run with it retires the same instructions in the same quanta as the
    /// run without it. Off by default.
    /// A table that [`LinuxCheckpointTable::validate`] refuses leaves the board as it was.
    pub(crate) fn enable_checkpoints(
        &mut self,
        table: LinuxCheckpointTable,
    ) -> Result<(), LinuxCheckpointTableError> {
        self.checkpoints = Some(CheckpointRecorder::new(table)?);
        Ok(())
    }

    /// S4-38L4i: the checkpoints recorded so far (in id order) and the recorder removed; `None`
    /// when none was enabled.
    /// S7-31e (diagnostics only): the raw entries of the 4-level walk of `linear` from the board CR3,
    /// read from RAM without touching an accessed or dirty bit. Each item is the level name, the
    /// guest-physical address of the entry and its raw value; the walk stops at the first
    /// non-present entry, at a large page, after the PTE, or when an entry cannot be read from RAM.
    pub(crate) fn raw_page_walk(&mut self, linear: u64) -> Vec<(&'static str, u64, u64)> {
        const LEVELS: [(&str, u32); 4] = [("PML4E", 39), ("PDPTE", 30), ("PDE", 21), ("PTE", 12)];
        let mut table = self.page_table_root & 0x000f_ffff_ffff_f000;
        let mut walk = Vec::new();
        for (index, (name, shift)) in LEVELS.into_iter().enumerate() {
            let address = table + ((linear >> shift) & 0x1ff) * 8;
            let mut raw = [0u8; 8];
            if self
                .bus
                .read_flat_bytes(GuestPhysicalAddress::new(address), &mut raw)
                .is_err()
            {
                break;
            }
            let raw = u64::from_le_bytes(raw);
            walk.push((name, address, raw));
            let large = matches!(index, 1 | 2) && raw & 0x80 != 0;
            if raw & 1 == 0 || large {
                break;
            }
            table = raw & 0x000f_ffff_ffff_f000;
        }
        walk
    }

    /// S7-31e: CR2 and the error code of the first `#PF` delivered to the guest while checkpoints
    /// were enabled (diagnostics only).
    pub(crate) fn first_delivered_page_fault(&self) -> Option<(u64, u32)> {
        self.checkpoints
            .as_ref()
            .and_then(CheckpointRecorder::first_page_fault)
    }

    /// S7-31q: watch the entry of the given functions through the CPL0-set loop (opt-in, observation
    /// only; with no checkpoint table the per-boundary predicates stay off).
    pub(crate) fn enable_call_trace(
        &mut self,
        targets: Vec<crate::linux_checkpoints::CallTraceTarget>,
        system_table: Option<u64>,
    ) {
        match self.checkpoints.as_mut() {
            Some(recorder) => recorder.set_call_trace(targets, system_table),
            None => {
                self.checkpoints = Some(CheckpointRecorder::call_trace_only(targets, system_table))
            }
        }
    }

    /// PERF-20: count the retired operations of the CPL0-set loop (opt-in, observation only).
    pub(crate) fn enable_op_histogram(&mut self) {
        self.checkpoints
            .get_or_insert_with(CheckpointRecorder::histogram_only)
            .enable_op_histogram();
    }

    /// The histogram counted so far and the counting stopped; `None` when none was started.
    pub(crate) fn take_op_histogram(&mut self) -> Option<crate::op_histogram::OpHistogramReport> {
        self.checkpoints
            .as_mut()
            .and_then(CheckpointRecorder::take_op_histogram)
    }

    /// The calls traced so far and the trace removed; `None` when none was started.
    pub(crate) fn take_call_trace(&mut self) -> Option<crate::linux_checkpoints::CallTraceReport> {
        self.checkpoints
            .as_mut()
            .and_then(CheckpointRecorder::take_call_trace)
    }

    pub(crate) fn take_checkpoints(&mut self) -> Option<Vec<LinuxCheckpointRecord>> {
        self.checkpoints.take().map(|recorder| recorder.records())
    }

    /// S4-13b: ask the CPL0-set loop for the fetch cache report of its next runs (page walks by
    /// purpose, the cache counters summed over the calls, the phases around C5). It only
    /// observes. Off by default.
    pub fn enable_fetch_cache_report(&mut self) {
        self.fetch_cache_report_enabled = true;
    }

    /// Give the unified loop the turbo engine (ADR-0022), generating code into `arena`: the
    /// executable region of the owner (`od_host::JitArena` of
    /// [`crate::TURBO_ARENA_BYTES`]). A board that already has an engine keeps it. `false` when the
    /// board has no engine: the engine cannot run on this host or with this arena, or
    /// [`Self::disable_turbo`] was called; the loop then runs the general step only.
    pub fn enable_turbo(&mut self, arena: Box<dyn od_jit::exec_arena::ExecutableArena>) -> bool {
        self.enable_turbo_parts(vec![arena])
    }

    /// Give each vCPU the executable arena part assigned to it. Engines are constructed before
    /// the board is changed, so one unavailable part cannot leave the board partially enabled.
    pub fn enable_turbo_parts(
        &mut self,
        arenas: Vec<Box<dyn od_jit::exec_arena::ExecutableArena>>,
    ) -> bool {
        self.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Relaxed)
    }

    /// Give each vCPU an executable arena part and fix its generated-code memory order.
    pub fn enable_turbo_parts_with_order(
        &mut self,
        arenas: Vec<Box<dyn od_jit::exec_arena::ExecutableArena>>,
        memory_order: crate::turbo::MemoryOrder,
    ) -> bool {
        if self.turbo_disabled {
            return false;
        }
        if memory_order == crate::turbo::MemoryOrder::Tso
            && self.vcpus.len() > 1
            && self.execution_mode() != crate::ExecutionMode::Parallel
        {
            return false;
        }
        if !self.turbo.is_empty() && self.turbo.iter().all(Option::is_some) {
            return self
                .turbo
                .iter()
                .flatten()
                .all(|engine| engine.memory_order() == memory_order);
        }
        if arenas.len() != self.vcpus.len() || self.turbo.iter().any(Option::is_some) {
            return false;
        }
        let engines: Option<Vec<_>> = arenas
            .into_iter()
            .enumerate()
            .map(|(index, arena)| {
                crate::turbo::TurboEngine::new_for_vcpu_order(index, memory_order, arena)
            })
            .collect();
        let Some(engines) = engines else {
            return false;
        };
        self.turbo = engines.into_iter().map(Some).collect();
        true
    }

    /// Install the opt-in exact guest-RIP diagnostic in each vCPU engine before execution.
    pub fn enable_turbo_parts_with_rip_hits(
        &mut self,
        arenas: Vec<Box<dyn od_jit::exec_arena::ExecutableArena>>,
        memory_order: crate::turbo::MemoryOrder,
        spec: crate::turbo::GuestRipHitSpec,
    ) -> bool {
        if spec.validate().is_err()
            || !self.enable_turbo_parts_with_order(arenas, memory_order)
            || self.turbo.iter().any(Option::is_none)
        {
            return false;
        }
        for engine in self.turbo.iter_mut().flatten() {
            if !engine.enable_guest_rip_hits(spec.clone()) {
                return false;
            }
        }
        true
    }

    /// Per-vCPU retired candidate counts, available after the unified run joins its workers.
    pub fn guest_rip_hit_counts(&self) -> Option<Vec<crate::turbo::GuestRipHitCount>> {
        if self.turbo.iter().all(Option::is_none) {
            return None;
        }
        let mut counts = Vec::new();
        for engine in self.turbo.iter().flatten() {
            counts.extend(engine.guest_rip_hit_counts()?);
        }
        Some(counts)
    }

    /// Opt every installed vCPU engine into the bounded experimental Compat32 native path.
    /// Call only for the explicit unified Windows diagnostic profile, before execution.
    pub fn enable_turbo_compatibility32(&mut self) -> bool {
        if self.turbo.len() != self.vcpus.len() || self.turbo.iter().any(Option::is_none) {
            return false;
        }
        for engine in self.turbo.iter_mut().flatten() {
            engine.compatibility32_enabled = true;
        }
        true
    }

    /// The unified loop of this board runs the general step only (the reference mode, the
    /// runner's `--no-turbo`): the engine, if any, is dropped (after it stopped watching guest
    /// memory) and never created again.
    pub fn disable_turbo(&mut self) {
        self.turbo_disabled = true;
        for engine in self.turbo.iter_mut().flatten() {
            engine.reset(self.bus.physical_memory());
        }
        self.turbo.iter_mut().for_each(|engine| *engine = None);
    }

    /// The statistics of the turbo engine as text (`None` without an engine).
    pub fn turbo_report(&self) -> Option<String> {
        self.turbo
            .first()
            .and_then(Option::as_ref)
            .map(|engine| engine.report())
    }

    /// Per-vCPU turbo reports and a sum of their counters for an SMP run.
    pub fn turbo_smp_report(&self) -> Option<String> {
        let mut sum = crate::turbo::TurboStats::default();
        let mut lines = Vec::new();
        for (cpu, engine) in self.turbo.iter().enumerate() {
            if let Some(engine) = engine {
                sum.add_assign(&engine.stats);
                lines.push(format!("vcpu {cpu}: {}", engine.report()));
            }
        }
        if lines.is_empty() {
            return None;
        }
        lines.push(format!("sum: {sum:?}"));
        Some(lines.join("\n"))
    }

    /// Coalesced watch revocations drained by a vCPU's turbo engine.
    pub fn turbo_revocations_drained(&self, cpu: usize) -> Option<u64> {
        self.turbo
            .get(cpu)?
            .as_ref()
            .map(|engine| engine.stats.revocations_drained)
    }

    /// Watch transitions published by this engine and its last observed revoke sequence.
    pub fn turbo_revoke_diagnostics(&self, cpu: usize) -> Option<(u64, u64)> {
        self.turbo.get(cpu)?.as_ref()?;
        Some(
            self.bus
                .physical_memory()
                .code_watch_revoke_diagnostics(cpu),
        )
    }

    /// S7-32 slice R: the unified loop journals the instructions that changed CR0 and the failed
    /// attempts of `MOV CR0` (the first `limit` of them and the count of all; see
    /// [`crate::Cr0Journal`]). A diagnostic: it changes no guest-visible result.
    pub fn enable_cr0_journal(&mut self, limit: usize) {
        self.cr0_journal = Some(std::sync::Arc::new(crate::cr0_journal::Cr0Journal::new(
            limit,
        )));
    }

    /// The journal of [`Self::enable_cr0_journal`], if enabled.
    pub fn cr0_journal(&self) -> Option<&crate::cr0_journal::Cr0Journal> {
        self.cr0_journal.as_deref()
    }

    /// S7-32: the turbo engine profiles its slow exits (forms, reasons, CPL, the host time after
    /// them; two clock reads per run); [`Self::turbo_report`] then carries the profile. A
    /// diagnostic: it changes no guest-visible result. `false` without an engine.
    pub fn enable_turbo_profile(&mut self) -> bool {
        let mut enabled = false;
        let has_peer_vcpus = self.vcpus.len() > 1;
        for engine in self.turbo.iter_mut().flatten() {
            engine.enable_profile(has_peer_vcpus);
            enabled = true;
        }
        enabled
    }

    /// S4-13b: the report the last run left (also after a failed run, with what was counted up to
    /// the failure) and the request removed; `None` when it was not enabled.
    pub fn take_fetch_cache_report(&mut self) -> Option<LinuxFetchCacheReport> {
        self.fetch_cache_report_enabled = false;
        self.fetch_cache_report.take()
    }

    /// S4-13c: ask the CPL0-set loop for shadow caches (the grid of capacity, replacement, tag
    /// granularity, lifecycle and invalidation) over the events of the fetch cache of its next
    /// runs. They only observe; the run, its report and the real cache's counters are unchanged.
    /// Needs the fetch cache on (without it there are no events); the phases around C5 need the
    /// checkpoint recorder. Off by default.
    pub fn enable_fetch_cache_sweep(&mut self, configs: Vec<SweepConfig>) {
        self.fetch_cache_sweep_configs = Some(configs);
    }

    /// S4-13d: let the fetch cache of the CPL0-set loop's next runs tag a walk that ended at a
    /// 2 MiB leaf (plain RAM) with the whole leaf instead of the 4 KiB page. The answers do not
    /// change (permissions, accessed/dirty bits, faults and flushes are those of the 4 KiB tag);
    /// only the number of page walks does. Off by default (4 KiB tag); needs the fetch cache on.
    pub fn enable_fetch_cache_leaf_2m_tag(&mut self) {
        self.fetch_cache_tag = FetchCacheTag::Leaf2M;
    }

    /// S4-13c: the result of the last run (also after a failed run) and the request removed;
    /// `None` when it was not enabled or the run used no fetch cache.
    pub fn take_fetch_cache_sweep(&mut self) -> Option<FetchSweepReport> {
        self.fetch_cache_sweep_configs = None;
        self.fetch_cache_sweep_report.take()
    }

    /// S4-23j: opt in to the single clock owner for the CPL0-set loop. The owner claims the board
    /// clock's advancer for good and takes the LAPICs of all vCPUs in index order; from then on
    /// every move of time of [`Self::run_linux_boot_cpl0_set`] (retired instructions, the PM, PIT
    /// and RDTSC ticks, the idle jump of a halted CPU) goes through it, the quantum is cut with
    /// [`ClockOwner::step_budget`], and `advance_time_ns` (the standalone advance) fails with
    /// `ClockAlreadyOwned`. A second call keeps the owner and succeeds. Refused (nothing
    /// changed) when the PIT or the LAPIC timer was assembled on a clock other than the board
    /// clock (their deadlines would be in another time domain) or when somebody else already
    /// owns the clock. Without this call the board is exactly as before and never claims the
    /// clock.
    ///
    /// After the call `run_boot`, `run_boot_with` and `run` fail wherever they advance time
    /// (`advance_time_ns` gives `ClockAlreadyOwned`). This is expected: the Linux paths that use
    /// the owner call only `run_linux_boot_cpl0_set`, which goes through the owner.
    ///
    /// Idle: when the wake time of the board source is not after `now` the jump is 0 and the
    /// arbiter is not asked, so a Local APIC vector is not checked (`Woken` refusal) in that
    /// case; the CPU wakes for the board source exactly as in `Standalone`.
    pub(crate) fn enable_clock_owner(&mut self) -> Result<(), FirmwareBoardError> {
        if matches!(self.clock_driver, BoardClock::Owned(_)) {
            return Ok(());
        }
        if self.foreign_timer_clock {
            return Err(FirmwareBoardError::Config(
                "clock owner: a timer runs on a clock other than the board clock",
            ));
        }
        let apics: Option<Vec<LocalApicHandle>> = (0..self.vcpus.len())
            .map(|index| self.lapic.for_cpu(index))
            .collect();
        let apics = apics.ok_or(FirmwareBoardError::Config(
            "clock owner: a vCPU has no Local APIC",
        ))?;
        let owner = ClockOwner::new(&self.clock, apics).map_err(FirmwareBoardError::Clock)?;
        self.clock_driver = BoardClock::Owned(owner);
        Ok(())
    }

    /// Whether the clock owner drives the clock of the CPL0-set loop (S4-23j).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn clock_owner_enabled(&self) -> bool {
        matches!(self.clock_driver, BoardClock::Owned(_))
    }

    /// Use the interleaved scheduler for CPL0 Linux execution on a single-vCPU board.
    /// Zero-budget and non-running entry states use the ordinary CPL0 report path.
    pub fn enable_linux_interleaved(&mut self) -> Result<(), FirmwareBoardError> {
        self.enable_linux_interleaved_with_policy(QuantumPolicy::Fixed(u64::MAX))
    }

    /// Use seeded interleaved quanta and the owned clock for Linux on a single-vCPU board.
    /// Each run starts its scheduler from the given seed.
    pub fn enable_seeded_linux_interleaved(&mut self, seed: u64) -> Result<(), FirmwareBoardError> {
        self.enable_linux_interleaved_with_policy(QuantumPolicy::seeded(seed))
    }

    /// S8-20 diagnostic: bound hook latency for single-vCPU firmware input.
    /// Does not alter the default scheduler and is available only in fixture builds.
    #[cfg(feature = "s8-20-nvme-fixture")]
    pub fn enable_diagnostic_fixed_interleaved(
        &mut self,
        quantum: u64,
    ) -> Result<(), FirmwareBoardError> {
        if quantum == 0 {
            return Err(FirmwareBoardError::Config(
                "diagnostic quantum must be positive",
            ));
        }
        self.enable_linux_interleaved_with_policy(QuantumPolicy::Fixed(quantum))
    }

    /// Serve the xHCI between two turns of the interleaved scheduler (and before it idles): the
    /// work a guest register write, the host's quantum hook (queued input) or a port reset that
    /// came due left behind. The INTx level is presented to the IOAPIC at once, with a wait for
    /// the controller, so a halted vCPU wakes at the scheduler's next pass. `true` when the
    /// controller was served.
    pub(crate) fn service_xhci_between_turns(&mut self) -> bool {
        let Some(xhci) = &self.xhci else {
            return false;
        };
        if !xhci.service_due() {
            return false;
        }
        xhci.service(&mut self.bus, |_| {});
        if let Some(line) = &self.xhci_intx {
            line.publish_waiting();
        }
        true
    }

    pub(crate) fn service_nic_between_turns(&mut self) -> bool {
        if self.nic_intx.is_none() {
            return false;
        }
        self.apply_pending_nic_pci_update();
        let line = self.nic_intx.as_ref().expect("NIC line remains installed");
        let report = line.nic().service_ram(self.bus.physical_memory(), |_| {});
        line.publish_waiting();
        report.tx_descriptors != 0 || report.rx_frames != 0
    }

    /// The completion time of a running xHCI port reset, for the idle jump of the scheduler.
    pub(crate) fn xhci_port_deadline_ns(&self) -> Option<u64> {
        self.xhci.as_ref()?.port_deadline_ns()
    }

    fn enable_linux_interleaved_with_policy(
        &mut self,
        policy: QuantumPolicy,
    ) -> Result<(), FirmwareBoardError> {
        if self.vcpu_count() != 1 {
            return Err(FirmwareBoardError::Config(
                "Linux interleaved execution requires one vCPU",
            ));
        }
        self.enable_clock_owner()?;
        self.linux_interleaved_policy = Some(policy);
        Ok(())
    }

    pub(crate) fn linux_interleaved(&self) -> bool {
        self.linux_interleaved_policy.is_some()
    }

    /// Move the board clock of the CPL0-set loop by `ns` of device time (the PM, PIT and RDTSC
    /// ticks): through the board itself, or through the owner (which also dispatches the LAPIC
    /// timers) once [`Self::enable_clock_owner`] installed it.
    fn charge_ns(&mut self, ns: u64) -> Result<(), FirmwareBoardError> {
        match &mut self.clock_driver {
            BoardClock::Standalone => self.advance_time_ns(ns),
            BoardClock::Owned(owner) => owner.account_device_ns(ns).map(drop).map_err(owner_error),
        }
    }

    /// The idle skip of a halted CPU (IF = 1) to the wake time `wake` (of the board source, or the
    /// earlier Local APIC timer under the IOAPIC source, `idle_wake_ns`): returns
    /// the nanoseconds skipped. Standalone: the board advances by `wake - now` (0 when the time
    /// has come), exactly as before. Owned (S4-23j): a wake time that is not after `now` skips
    /// nothing; otherwise the arbiter decides through [`ClockOwner::idle_step`] (every vCPU with its own
    /// [`Vcpu::activity`] and IF; S6-15) and the clock jumps to `wake`;
    /// it ends in `NoProgress` with the skip above 0, because the deadline of the board is then
    /// due and the loop consumes it itself. A Local APIC timer due earlier is dispatched on the
    /// way. A Local APIC vector that would wake the CPU is refused (`Config`), except under the
    /// IOAPIC source (S4-38L8i): its `pending_vector` is the highest eligible Local APIC vector,
    /// so the loop delivers a Local APIC timer vector through the IDT. There `idle_to` returns, the
    /// CPU is `Running` again and the next boundary delivers the vector. Under any other source the
    /// loop delivers the board source only, so the guest would pass its `HLT` with no interrupt.
    fn idle_to(&mut self, wake: u64) -> Result<u64, FirmwareBoardError> {
        let delivers_lapic_vectors = self.pit_ioapic_source.is_some();
        let BoardClock::Owned(owner) = &mut self.clock_driver else {
            let idle = wake.saturating_sub(self.clock.snapshot().now_ns());
            self.advance_time_ns(idle)?;
            return Ok(idle);
        };
        let mut idle = 0u64;
        loop {
            if wake <= owner.now_ns() {
                // Nothing to skip: the wake time has come (first iteration: no jump at all).
                return Ok(idle);
            }
            // S6-15: every vCPU shows its own activity ([`Vcpu::activity`]) and IF; before, the
            // boot CPU was assumed halted and every other vCPU assumed waiting for SIPI. The
            // caller halts the boot CPU with IF = 1 before it asks to skip idle time.
            let views = self
                .vcpus
                .iter()
                .enumerate()
                .map(|(index, vcpu)| {
                    Ok(WakeView {
                        activity: SchedActivity::from(vcpu.activity()),
                        if_set: vcpu.interrupts_enabled(),
                        apic: self.lapic.for_cpu(index).ok_or(FirmwareBoardError::Config(
                            "clock owner: a vCPU has no Local APIC",
                        ))?,
                    })
                })
                .collect::<Result<Vec<_>, FirmwareBoardError>>()?;
            let step = owner
                .idle_step(false, &views, &[wake])
                .map_err(owner_error)?;
            idle += step.idle_ns;
            match step.outcome {
                IdleOutcome::NoProgress if step.idle_ns > 0 => return Ok(idle),
                IdleOutcome::Advanced(_) if step.idle_ns > 0 => {}
                IdleOutcome::Woken(_) if delivers_lapic_vectors => return Ok(idle),
                IdleOutcome::Woken(_) => return Err(UNROUTED_LAPIC_WAKE),
                _ => {
                    return Err(FirmwareBoardError::Config(
                        "clock owner: the idle step did not reach the wake time",
                    ));
                }
            }
        }
    }

    /// S4-38L8i: the virtual time at which the Local APIC timer of the boot CPU can wake a halted
    /// CPU with IF = 1 under the APIC profile: now when a Local APIC vector is deliverable now,
    /// else the deadline of the armed timer when its LVT is unmasked and its vector would be
    /// accepted (Local APIC enabled, class above the processor priority), else `None`. Only with
    /// the clock owner (it dispatches the timers; S4-23j) and the IOAPIC source (it delivers the
    /// Local APIC's vectors); otherwise `None`, as before.
    fn lapic_timer_wake_ns(&self) -> Option<u64> {
        if self.pit_ioapic_source.is_none() || !matches!(self.clock_driver, BoardClock::Owned(_)) {
            return None;
        }
        let lapic = self.lapic.for_cpu(BOOT_VCPU_INDEX)?;
        let now = self.clock.snapshot().now_ns();
        if lapic.eligible().is_some() {
            return Some(now);
        }
        let deadline = lapic.next_timer_deadline()?;
        let vector = lapic.timer_vector()?;
        (lapic.would_accept(vector) && deadline > now).then_some(deadline)
    }

    /// The wake time of a halted CPU: the earlier of the board source's and the Local APIC timer's.
    /// The `min` is not observable on its own: `idle_to` hands the time to the arbiter, which jumps
    /// to the earliest of its Local APIC timer deadlines and this time either way; what this
    /// function adds is the wake time when the source has none (`None`).
    fn idle_wake_ns(&self) -> Option<u64> {
        match (self.irq_source.wake_ns(), self.lapic_timer_wake_ns()) {
            (Some(source), Some(timer)) => Some(source.min(timer)),
            (source, timer) => source.or(timer),
        }
    }

    /// The COM1 transmit path between two calls of a set loop (S4-39i): a THR write clears the THRE
    /// condition and the pump below raises it again before the next instruction boundary; the
    /// interrupt sources sample the level on both sides so that the fall and the rise are both seen
    /// (one edge on IR4 per byte). Every byte that completes goes to `com1_log` (and to the opt-in
    /// console contexts; `retired` is the count the UART output context records). Shared by the
    /// Linux loop and the vCPU quantum of S6-16d.
    fn pump_uart_transmit(&mut self, retired: u64) {
        let uart = self.uart.clone();
        if let Some(source) = &self.uart_irq_source {
            source.sample();
        }
        if let Some(source) = &self.uart_ioapic_source {
            source.sample();
        }
        // The agent channel (COM2) moves its bytes between the same two samples, so that the fall
        // and the rise of its line are both seen (S11-21).
        if let Some(channel) = &self.agent_channel {
            channel.pump();
        }
        pump_uart_bytes(&uart, |byte| {
            self.com1_log.push(byte);
            if byte == b'\n' {
                let offset = self.com1_log.bytes.len() as u64 - 1;
                if let Some(window) = &mut self.com1_log.slow_window {
                    window.observe_lines(&self.com1_log.bytes, std::time::Instant::now(), retired);
                }
                if let Some(snapshot) = &mut self.com1_log.pc_snapshot {
                    snapshot.tracker.observe_lines(
                        &self.com1_log.bytes,
                        std::time::Instant::now(),
                        retired,
                    );
                }
                if let Some(trace) = &mut self.com1_log.lf_trace {
                    trace.line(offset, retired);
                }
            }
            if self.console_context_parser.is_some() {
                self.sample_console_output_context(byte);
            }
            if self.uart_output_context.is_some() {
                self.sample_uart_output_context(
                    byte,
                    self.com1_log.bytes.len() as u64 - 1,
                    retired,
                );
            }
        });
        if let Some(source) = &self.uart_irq_source {
            source.sample();
        }
        if let Some(source) = &self.uart_ioapic_source {
            source.sample();
        }
    }

    /// The nearest edge of the board's interrupt source ([`BoardIrqSource::next_deadline_ns`]):
    /// `None` for [`NoIrqSource`]. The deadline the scheduler of S6-15 gives to every quantum
    /// ([`crate::smp_scheduler::SmpHost::board_deadline`], S6-16d).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn irq_deadline_ns(&self) -> Option<u64> {
        self.irq_source.next_deadline_ns()
    }

    /// The time at which the board's interrupt source can next wake a halted boot processor
    /// ([`BoardIrqSource::wake_ns`]): not after the clock when a vector is deliverable now, `None`
    /// when nothing can wake it (the line is masked or in service, no edge). The scheduler of
    /// S6-15 asks it for the boot processor only ([`crate::smp_scheduler::SmpHost::board_wakes`],
    /// S6-21 step 1).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn irq_wake_ns(&self) -> Option<u64> {
        self.irq_source.wake_ns()
    }

    /// An AP receives a board PIT edge only through its own LAPIC.
    pub(crate) fn ap_pit_wake_ns(&self, cpu: usize) -> Option<u64> {
        self.pit_ioapic_source.as_ref()?.wake_ns_for(cpu)
    }

    /// Charge `retired` instructions to the clock of the CPL0-set loop (one ns each, D7).
    fn charge_retired(&mut self, retired: u64) -> Result<(), FirmwareBoardError> {
        match &mut self.clock_driver {
            BoardClock::Standalone => self.advance_time_ns(retired),
            BoardClock::Owned(owner) => owner
                .account_retired(retired)
                .map(drop)
                .map_err(owner_error),
        }
    }

    /// Handle of the 8259 master chip (S4-39g); `None` without the Linux profile.
    pub(crate) fn pic_master(&self) -> Option<Pic8259Handle> {
        self.pic_master.clone()
    }

    /// The installed PIT -> 8259 source (a second handle on it), if any.
    pub(crate) fn pit_pic_source(&self) -> Option<PitPicIrqSource> {
        self.pit_pic_source.clone()
    }

    /// True under `linux_profile`: the RDTSC time source (and with it the tick) exists only
    /// there, see `assemble_board`.
    pub(crate) const fn has_linux_profile(&self) -> bool {
        self.rdtsc_tick.is_some()
    }

    /// True for a board loaded from a firmware image (it has an entry to reset to); false for the
    /// Linux direct board, which has no firmware.
    pub(crate) const fn has_firmware_entry(&self) -> bool {
        self.reset_source.is_some()
    }

    /// S7-31c (ADR-0013 variant (b)): bind the firmware device apertures (NVRAM, display
    /// registers, the firmware NVMe window, TPM CRB) to the machine bus, so that the CPL0 set
    /// loop serves them like the firmware profile loop does. Idempotent for a given board.
    pub(crate) fn serve_firmware_set_windows(&mut self) {
        let mut apertures = Vec::new();
        if self.display_mmio.is_some() {
            apertures.push((
                crate::display_device::DISPLAY_REGISTERS_BASE,
                crate::display_device::DISPLAY_REGISTERS_BYTES,
            ));
        }
        if self.nvram.is_some() {
            apertures.push((
                crate::nvram_device::NVRAM_MMIO_BASE,
                crate::nvram_device::NVRAM_MMIO_BYTES,
            ));
        }
        // The controller sits at the firmware's own NVMe window unless it is a PCI function
        // (S7-32, `nvme_pci`): then its BAR0 window is already one of the set-step windows
        // (`enable_nvme_pci_mmio_window`).
        if self
            .nvme
            .as_ref()
            .is_some_and(|nvme| !nvme.has_pci_transport())
        {
            apertures.push((crate::nvme::NVME_MMIO_BASE, crate::nvme::NVME_MMIO_BYTES));
        }
        for (base, _) in &self.nvme_extra_mmio {
            apertures.push((*base, NVME_MMIO_BYTES));
        }
        if self.tpm.is_some() {
            apertures.push((crate::tpm_crb::TPM_CRB_BASE, crate::tpm_crb::TPM_CRB_LEN));
        }
        if self.xhci.is_some() {
            apertures.push((XHCI_PCI_BAR_BASE, XHCI_PCI_BAR_BYTES));
        }
        if self.nic.is_some() {
            apertures.push((NIC_PCI_BAR_BASE, NIC_PCI_BAR_BYTES));
        }
        if self.audio.is_some() {
            apertures.push((HDA_PCI_BAR_BASE, HDA_PCI_BAR_BYTES));
        }
        self.bus.serve_firmware_set_windows(&apertures);
    }

    /// The board's `CR3`: the firmware boot tables, or for a Linux board the root of the Linux
    /// identity tables (`page_table_root` passed to `AssembledBoard::into_linux_board`). After a
    /// run through the CPL0 set (`run_linux_boot_cpl0_set`) it is the CR3 of the last `MOV CR3`
    /// the guest retired, also when the run ended in an integration error of that very
    /// instruction (`Cr3EffectMismatch`, `Cr3SnapshotRejected`): the instruction retired, only
    /// the walker was not rebuilt for it.
    pub const fn cr3(&self) -> u64 {
        self.page_table_root
    }

    /// The EFER of the translation walkers of the boot processor: `FIRMWARE_EFER` (LME|LMA) with
    /// the NXE bit of the guest EFER (S2-25f). NXE starts set (`FIRMWARE_EFER`) and a guest
    /// `WRMSR IA32_EFER` through the CPL0 set may clear it (or set it again when the CPU profile
    /// declares NX), so every walker this board builds (the quantum runs, the fetch view, the
    /// frame-chain captures, the stop record) takes it from here instead of the constant. LME and
    /// LMA never change in the set; the guest's `SCE` is not part of it.
    pub fn efer(&self) -> u64 {
        (FIRMWARE_EFER & !EFER_NXE) | (self.vcpus[BOOT_VCPU_INDEX].guest_efer & EFER_NXE)
    }

    /// The guest-visible `IA32_EFER`: the walker EFER, plus `SCE` once the guest wrote it
    /// through the CPL0 set (S4-38L7f).
    pub fn guest_efer(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_efer
    }

    /// Stores the guest-visible EFER a CPL0-set run left (S4-38L7f).
    #[cfg(test)]
    pub(crate) fn set_guest_efer(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_efer = value;
    }

    /// The guest PCI CONFIG_ADDRESS register (S4-38L7w); `0` until a guest `OUT` to `0xCF8`.
    pub const fn pci_config_address(&self) -> u32 {
        self.pci_config_address
    }

    /// Stores the CONFIG_ADDRESS a CPL0-set run left (S4-38L7w).
    pub(crate) fn set_pci_config_address(&mut self, value: u32) {
        self.pci_config_pending |= self.pci_config_address != value;
        self.pci_config_address = value;
    }

    pub(crate) fn import_linux_pci_address(&mut self) -> Result<(), FirmwareBoardError> {
        if self.pci_config_pending {
            self.bus
                .write_port_shared(
                    PortAddress::new(crate::pci_ecam::PCI_CONF1_BASE_PORT),
                    AccessWidth::Dword,
                    self.pci_config_address,
                )
                .map_err(FirmwareBoardError::Bus)?;
            self.pci_config_pending = false;
        }
        Ok(())
    }

    /// The guest `IA32_STAR` (S4-38L7ao); `0` until a guest `WRMSR` of it. Not readable by the
    /// guest: `RDMSR` of STAR stays refused.
    pub fn guest_star(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_star
    }

    /// Stores the STAR a CPL0-set run left (S4-38L7ao).
    #[cfg(test)]
    pub(crate) fn set_guest_star(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_star = value;
    }

    /// The guest `IA32_LSTAR` (S4-38L7ap); `0` until a guest `WRMSR` of it. Not readable by the
    /// guest: `RDMSR` of LSTAR stays refused.
    pub fn guest_lstar(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_lstar
    }

    /// Stores the LSTAR a CPL0-set run left (S4-38L7ap).
    #[cfg(test)]
    pub(crate) fn set_guest_lstar(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_lstar = value;
    }

    /// The guest `IA32_CSTAR` (S4-38L7aq); `0` until a guest `WRMSR` of it. Not readable by the
    /// guest: `RDMSR` of CSTAR stays refused.
    pub fn guest_cstar(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_cstar
    }

    /// Stores the CSTAR a CPL0-set run left (S4-38L7aq).
    #[cfg(test)]
    pub(crate) fn set_guest_cstar(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_cstar = value;
    }

    /// The guest `IA32_SYSENTER_CS` (S4-38L7ar); `0` until a guest `WRMSR` of it. The full 64-bit
    /// value written. Not readable by the guest: `RDMSR` of SYSENTER_CS stays refused.
    pub fn guest_sysenter_cs(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_sysenter_cs
    }

    /// Stores the SYSENTER_CS a CPL0-set run left (S4-38L7ar).
    #[cfg(test)]
    pub(crate) fn set_guest_sysenter_cs(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_sysenter_cs = value;
    }

    /// The guest `IA32_SYSENTER_ESP` (S4-38L7as); `0` until a guest `WRMSR` of it. The full 64-bit
    /// value written. Not readable by the guest: `RDMSR` of SYSENTER_ESP stays refused.
    pub fn guest_sysenter_esp(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_sysenter_esp
    }

    /// Stores the SYSENTER_ESP a CPL0-set run left (S4-38L7as).
    #[cfg(test)]
    pub(crate) fn set_guest_sysenter_esp(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_sysenter_esp = value;
    }

    /// The guest `IA32_SYSENTER_EIP` (S4-38L7as); `0` until a guest `WRMSR` of it. The full 64-bit
    /// value written. Not readable by the guest: `RDMSR` of SYSENTER_EIP stays refused.
    pub fn guest_sysenter_eip(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_sysenter_eip
    }

    /// Stores the SYSENTER_EIP a CPL0-set run left (S4-38L7as).
    #[cfg(test)]
    pub(crate) fn set_guest_sysenter_eip(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_sysenter_eip = value;
    }

    /// The guest `IA32_SYSCALL_MASK` (S4-38L7at); `0` until a guest `WRMSR` of it. The full 64-bit
    /// value written. Not readable by the guest: `RDMSR` of SYSCALL_MASK stays refused.
    pub fn guest_syscall_mask(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_syscall_mask
    }

    /// Stores the SYSCALL_MASK a CPL0-set run left (S4-38L7at).
    #[cfg(test)]
    pub(crate) fn set_guest_syscall_mask(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_syscall_mask = value;
    }

    /// The guest `IA32_KERNEL_GS_BASE` (S4-38L7au); `0` until a guest `WRMSR` of it. The full
    /// 64-bit value written. Not readable by the guest: `RDMSR` of KERNEL_GS_BASE stays refused.
    pub fn guest_kernel_gs_base(&self) -> u64 {
        self.vcpus[BOOT_VCPU_INDEX].guest_kernel_gs_base
    }

    /// Stores the KERNEL_GS_BASE a CPL0-set run left (S4-38L7au).
    #[cfg(test)]
    pub(crate) fn set_guest_kernel_gs_base(&mut self, value: u64) {
        self.vcpus[BOOT_VCPU_INDEX].guest_kernel_gs_base = value;
    }

    /// The guest FP state of the CPL0 set's FP member (S4-38L9d); the initial state until a run
    /// with the member changed it.
    pub fn guest_fp(&self) -> &GuestFpState {
        &self.vcpus[BOOT_VCPU_INDEX].guest_fp
    }

    /// Stores the FP state a CPL0-set run left (S4-38L9d).
    #[cfg(test)]
    pub(crate) fn set_guest_fp(&mut self, value: GuestFpState) {
        self.vcpus[BOOT_VCPU_INDEX].guest_fp = value;
    }

    /// The exact bytes written to RAM at [`FIRMWARE_HANDOFF_GPA`]. Empty for a Linux board
    /// (`AssembledBoard::into_linux_board` builds no handoff block).
    pub fn handoff_block(&self) -> &[u8] {
        &self.handoff
    }

    /// Length of the `BOOT_PAGE_TABLES` region (`4096 * N`). For a Linux board it is the size of
    /// the Linux identity tables written by the loader (`3..=6` pages), not the firmware's.
    pub const fn boot_page_table_bytes(&self) -> u64 {
        self.page_table_bytes
    }

    /// Handle of the ACPI PM block; `None` unless `FirmwareBoardConfig::acpi_pm` was set.
    pub fn acpi_pm(&self) -> Option<AcpiPmHandle> {
        self.acpi_pm.clone()
    }

    /// The virtual clock as of now (a snapshot). Time moves only when somebody advances it: in
    /// `Standalone` through [`Self::advance_time_ns`], once [`Self::enable_clock_owner`] took
    /// the clock through the [`ClockOwner`] (`charge_ns`, `charge_retired`, `idle_to`).
    pub fn clock(&self) -> VirtualClock {
        self.clock.snapshot()
    }

    pub(crate) fn clock_handle(&self) -> &VirtualClockHandle {
        &self.clock
    }

    /// Explicit virtual-time advance; time never moves on its own
    /// (MACHINE_CONTRACT.md, caller-driven virtual clock).
    pub fn advance_time_ns(&mut self, delta_ns: u64) -> Result<(), FirmwareBoardError> {
        self.clock
            .advance_standalone(delta_ns)
            .map_err(FirmwareBoardError::Clock)
    }

    /// One quantum of the existing bounded paged interpreter path. Like the PM
    /// timer and PIT port ticks, the RDTSC tick is not applied here: only
    /// `run_boot` advances the clock between quanta.
    ///
    /// Under `linux_profile` a bare `RDTSC` is executed (S4-37a6b): it returns
    /// the board `clock.tsc()` as of the quantum boundary (the clock does not move
    /// inside a quantum, a known deviation) and queues a 1 us tick. Without the
    /// profile `RDTSC` stays `Unsupported { opcode: 0x31 }`.
    pub fn run(
        &mut self,
        instruction_budget: u64,
        stop: impl FnMut() -> bool,
        committed_write: impl FnMut(GuestPhysicalRange),
    ) -> PagedProbeQuantumReport {
        self.run_quantum(
            false,
            false,
            instruction_budget,
            stop,
            committed_write,
            |_, _| {},
        )
    }

    /// [`Self::run`] with the 4 KiB walker (`large_ram = false`) or with the 2 MiB walk of the
    /// Linux direct boot (`large_ram = true`, S4-38L1: `run_paged_probe_2m_ram`). The CPU
    /// profile, the board CR3 and the RDTSC source are the same in both.
    fn run_quantum(
        &mut self,
        large_ram: bool,
        firmware_boot_profile: bool,
        instruction_budget: u64,
        stop: impl FnMut() -> bool,
        committed_write: impl FnMut(GuestPhysicalRange),
        observe: impl FnMut(u64, u64),
    ) -> PagedProbeQuantumReport {
        // S2-25f: the walker EFER is the guest's current NXE, not the constant.
        let efer = self.efer();
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        if large_ram {
            let mut source = self.rdtsc_tick.clone().map(|tick| {
                let clock = self.clock.clone();
                move || {
                    tick.store(true, Ordering::Relaxed);
                    clock.snapshot().tsc()
                }
            });
            return run_paged_probe_2m_ram(
                &mut self.vcpus[BOOT_VCPU_INDEX].state,
                &mut self.bus,
                self.page_table_root,
                efer,
                context,
                instruction_budget,
                INTEGER_FLAGS,
                stop,
                committed_write,
                source
                    .as_mut()
                    .map(|source| source as &mut dyn FnMut() -> u64),
            );
        }
        if firmware_boot_profile {
            let clock = self.clock();
            let vcpu = &mut self.vcpus[BOOT_VCPU_INDEX];
            let report = run_paged_firmware_probe(
                &mut vcpu.state,
                &mut vcpu.guest_fp,
                &mut self.bus,
                FirmwareMmio {
                    nvram: self.nvram.as_ref(),
                    display: self.display_mmio.as_ref(),
                    nvme: self.nvme_mmio.as_ref(),
                    nvme_extra: core::array::from_fn(|i| {
                        self.nvme_extra_mmio
                            .get(i)
                            .map(|(base, device)| (*base, device))
                    }),
                    tpm: self.tpm.as_ref(),
                    xhci: self.xhci_mmio.as_ref(),
                    nic: self.nic_mmio.as_ref(),
                    audio: self.audio_mmio.as_ref(),
                    ecam: self.ecam_mmio.as_ref(),
                },
                self.page_table_root,
                efer,
                context,
                instruction_budget,
                INTEGER_FLAGS,
                stop,
                committed_write,
                Some(clock),
                observe,
            );
            if let Some(cr3) = vcpu.state.cr3 {
                self.page_table_root = cr3;
            }
            return report;
        }
        if let Some(tick) = self.rdtsc_tick.clone() {
            let clock = self.clock.clone();
            let mut source = move || {
                tick.store(true, Ordering::Relaxed);
                clock.snapshot().tsc()
            };
            return run_paged_probe_with_rdtsc(
                &mut self.vcpus[BOOT_VCPU_INDEX].state,
                &mut self.bus,
                self.page_table_root,
                efer,
                context,
                instruction_budget,
                INTEGER_FLAGS,
                stop,
                committed_write,
                &mut source,
            );
        }
        run_paged_probe(
            &mut self.vcpus[BOOT_VCPU_INDEX].state,
            &mut self.bus,
            self.page_table_root,
            efer,
            context,
            instruction_budget,
            INTEGER_FLAGS,
            stop,
            committed_write,
        )
    }

    /// Up to `len` bytes at `rip` as an instruction fetch would see them (S4-38L1): every byte is
    /// translated through the 2 MiB walk with the board CR3 (no accessed/dirty bit is written) and
    /// read from RAM. Returns the GPA of `rip` (when it translates), the bytes read (they stop at
    /// the first byte that does not translate or is not RAM) and the text of that failure.
    pub(crate) fn fetch_view_2m(
        &mut self,
        rip: u64,
        len: usize,
    ) -> (Option<u64>, Vec<u8>, Option<String>) {
        let efer = self.efer();
        self.fetch_view_2m_with_privilege(rip, len, PrivilegeLevel::Ring0, efer)
    }

    pub(crate) fn fetch_view_2m_with_privilege(
        &mut self,
        rip: u64,
        len: usize,
        privilege: PrivilegeLevel,
        efer: u64,
    ) -> (Option<u64>, Vec<u8>, Option<String>) {
        self.fetch_vcpu_view_2m(BOOT_VCPU_INDEX, rip, len, privilege, efer)
    }

    pub(crate) fn fetch_vcpu_view_2m(
        &mut self,
        cpu: usize,
        rip: u64,
        len: usize,
        privilege: PrivilegeLevel,
        efer: u64,
    ) -> (Option<u64>, Vec<u8>, Option<String>) {
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege,
            origin: AccessOrigin::Explicit,
        };
        let state = &self.vcpus[cpu].state;
        let cr3 = if cpu == BOOT_VCPU_INDEX {
            self.page_table_root
        } else if let Some(cr3) = state.cr3 {
            cr3
        } else {
            return (None, Vec::new(), Some(format!("vCPU {cpu} has no CR3")));
        };
        let paging = match Long64ProbeConfig::from_cpu_state(state, cr3, efer) {
            Ok(paging) => paging,
            Err(error) => return (None, Vec::new(), Some(format!("{error:?}"))),
        };
        let (memory, _) = self.bus.split_for_pio_step();
        let mut first = None;
        let mut bytes = Vec::with_capacity(len);
        for offset in 0..len as u64 {
            let linear = rip.wrapping_add(offset);
            let physical = match translate_long64_2m_ram_read_only(
                memory,
                &paging,
                rip,
                GuestLinearAddress::new(linear),
                context,
                AccessKind::Fetch,
            ) {
                Ok(physical) => physical,
                Err(error) => return (first, bytes, Some(format!("{error:?}"))),
            };
            if offset == 0 {
                first = Some(physical.get());
            }
            match memory.load_u8(physical) {
                Ok(byte) => bytes.push(byte),
                Err(error) => return (first, bytes, Some(format!("{error:?}"))),
            }
        }
        (first, bytes, None)
    }

    pub(crate) fn sync_linux_boot_views(&mut self) -> Result<(), FirmwareBoardError> {
        let cr3 = self.vcpus[BOOT_VCPU_INDEX]
            .state
            .cr3
            .ok_or(FirmwareBoardError::Config(
                "LinuxDirect: the BSP has no CR3",
            ))?;
        self.page_table_root = cr3;
        let cf8 = self
            .bus
            .read_port_shared(
                PortAddress::new(crate::pci_ecam::PCI_CONF1_BASE_PORT),
                AccessWidth::Dword,
            )
            .map_err(FirmwareBoardError::Bus)?;
        self.pci_config_address = cf8;
        Ok(())
    }

    pub(crate) fn pit_read_counts(&self) -> Option<[u64; 2]> {
        self.pit
            .as_ref()
            .map(|pit| [pit.port_b_reads(), pit.counter_port_reads()])
    }

    /// PIT channel 0 as the guest left it (S7-31m); `None` without the Linux profile.
    pub(crate) fn pit_channel0_snapshot(&self) -> Option<crate::PitChannelSnapshot> {
        self.pit.as_ref().map(|pit| pit.snapshot().channel0)
    }

    pub(crate) fn irq0_edges(&self) -> u64 {
        self.irq_source.irq0_edges()
    }

    /// Run quanta until the guest halts, faults or the instruction budget is
    /// spent. Each quantum ends on a COM1 THR write (FIRMWARE_BOOT.md 11); the
    /// byte is moved through the UART and recorded, then virtual time advances
    /// by `retired * 1 ns` before the next quantum (FIRMWARE_BOOT.md 8).
    ///
    /// PM timer port tick (S4-37a2, ISSUE-067): the queue of the PM device is
    /// cleared at the start (host reads through `bus_mut` never move the clock).
    /// A guest read of the PM timer ends the quantum after its instruction, and
    /// the queued 1 us is applied to the clock before the next instruction.
    /// The same holds for the PIT port tick of the Linux profile (S4-37a3):
    /// guest reads of port B `0x61` and of the channel 2 counter `0x42` queue
    /// 1 us each; the queue is cleared at the start and applied after each
    /// quantum together with the PM timer ticks.
    /// The same holds for a guest `RDTSC` under the Linux profile (S4-37a6b): it
    /// ends the quantum, the flag is cleared at the start, and 1 us is applied
    /// after the PIT tick (order: retired ns, PM, PIT, RDTSC).
    pub fn run_boot(
        &mut self,
        instruction_budget: u64,
    ) -> Result<FirmwareRunReport, FirmwareBoardError> {
        self.run_boot_with(false, instruction_budget, |_, _, _| {}, |_, _| {})
            .map_err(|failure| failure.error)
    }

    /// [`Self::run_boot`] that also calls `between_quanta` at every quantum boundary at which
    /// the run continues (S8-11), after the quantum's COM1 bytes and its virtual-time advance are
    /// applied. The hook gets a shared reference: it can read the COM1 transcript, the clock, the
    /// state and a display frame ([`Self::read_display_frame_into`]). It gets no mutable reference;
    /// the callers in this tree call only reading methods (`diagnostic_*`, `read_*`), but the type
    /// does not forbid `&self` methods that change display state (for example through
    /// `display()`), so "read only" is a convention of the hook, not a guarantee of the type.
    /// Quanta are not cut: a run whose hook does nothing is identical to [`Self::run_boot`], so
    /// the hook sees only the boundaries the guest's own I/O and the budget create. The final
    /// boundary (the run ends) is not reported: the caller reads the machine after the run.
    /// Under [`crate::IdlePacing::Realtime`] the hook of the Windows interleaved loop is also
    /// called from the idle wait, repeatedly and with the progress of the last quantum, so "one
    /// call = one quantum" does not hold there.
    pub fn run_boot_with_quantum_hook(
        &mut self,
        instruction_budget: u64,
        between_quanta: impl FnMut(&Self, QuantumProgress),
    ) -> Result<FirmwareRunReport, FirmwareBoardError> {
        self.run_boot_with(false, instruction_budget, |_, _, _| {}, between_quanta)
            .map_err(|failure| failure.error)
    }

    /// Run the firmware interpreter and observe each instruction before fetch.
    /// The observer receives RIP, the total retired instructions (including
    /// this quantum), and the completed quanta since this call began.
    /// Observing an instruction does not imply that it will retire.
    pub fn run_boot_observed(
        &mut self,
        instruction_budget: u64,
        observe: impl FnMut(u64, u64, u64),
    ) -> Result<FirmwareRunReport, FirmwareBoardError> {
        if self.has_linux_profile() {
            return Err(FirmwareBoardError::Config(
                "firmware boot observer requires the firmware profile",
            ));
        }
        self.run_boot_with(false, instruction_budget, observe, |_, _| {})
            .map_err(|failure| failure.error)
    }

    /// [`Self::run_boot`] through the 2 MiB walk of the Linux direct boot (S4-38L1). The ticks
    /// (retired ns, PM timer, PIT, RDTSC) are applied exactly as in `run_boot`.
    ///
    /// Unlike `run_boot`, a failure also carries the instructions retired before it (the clock
    /// can fail after a quantum has executed), so the caller does not report a false zero.
    pub(crate) fn run_linux_boot(
        &mut self,
        instruction_budget: u64,
    ) -> Result<FirmwareRunReport, LinuxRunFailure> {
        self.run_boot_with(true, instruction_budget, |_, _, _| {}, |_, _| {})
    }

    /// The Linux direct boot through the CPL0 profile set instead of the base probe profile
    /// (S4-38L3). Same quantum structure and ticks as [`Self::run_linux_boot`] (retired ns, PM
    /// timer, PIT, RDTSC in that order; a guest port B/PIT/PM-timer read or RDTSC ends the
    /// quantum); the quantum is [`run_cpl0_set_paged_2m_ram`], which rebuilds the 2 MiB walker
    /// on every `MOV CR3` the set retires. A `MOV CR3` is therefore a continuation, not a stop.
    ///
    /// The board CR3 is given to the CPU state for the run (the set must therefore be built
    /// `with_cpu_owned_cr3`, otherwise it refuses the state: `Cr3NotAdmitted`). Afterwards the
    /// CPU state carries no CR3 again and [`Self::cr3`] is the CR3 of the last retired `MOV CR3`
    /// (also on an integration-error exit of that instruction), so the board can be run again
    /// through either path.
    ///
    /// COM1 (`OUT DX, AL`, `with_pio_u8`) goes through the machine bus like in `run_boot`; the
    /// PIT and PM timer port reads of the Linux profile are tick sources only through it.
    ///
    /// A partial REP exit of the set (`RepIterationBudgetExhausted`, S4-38L4b) is a quantum
    /// boundary like a tick: the loop calls the set again on the same RIP while the budget lasts
    /// and no stop was asked for. The budget unit is the instruction: the REP retires, and costs
    /// one unit and one ns, when it completes.
    ///
    /// With `cpuid_boundary` the run stops before a `CPUID` whose EAX is 1 or 0x8000_0001
    /// (S4-38L4, `cpuid_divergence`): the instruction does not execute and the report carries
    /// its leaf. Nothing is answered in its place.
    ///
    /// With `fetch_cache` (S4-13) each call of the set loop keeps an opt-in translation cache for
    /// the instruction fetch (see `fetch_translation_cache`); results are identical to the run
    /// without it, only the number of page walks differs.
    ///
    /// With `irq_hook` (S4-38L8b, the `irq` member) the board source is consulted on every
    /// instruction boundary (`deliver_pending_irq` of the loop), a quantum is never longer than
    /// the instructions left until the source's `next_deadline_ns` (at least one; each cut is
    /// counted and resumed), a guest write to the PIT ports ends the quantum when the source asks
    /// for it, and the counters of the report are filled. The board has [`NoIrqSource`] until
    /// [`Self::enable_pit_pic_irq`] (user-mode run, S4-39g) or a test installs another source; with
    /// [`NoIrqSource`] the hook changes no result. Under the PIT -> 8259 source a halted CPU is
    /// woken (see the idle wake in the loop).
    pub(crate) fn run_linux_boot_cpl0_set(
        &mut self,
        instruction_budget: u64,
        set: &Cpl0ProfileSet<'_>,
        cpuid_boundary: bool,
        fetch_cache: bool,
        irq_hook: bool,
    ) -> Result<LinuxSetRunReport, LinuxRunFailure> {
        self.run_linux_boot_cpl0_set_with_observations(
            instruction_budget,
            set,
            cpuid_boundary,
            fetch_cache,
            irq_hook,
            false,
        )
    }

    pub(crate) fn run_linux_boot_cpl0_set_with_observations(
        &mut self,
        instruction_budget: u64,
        set: &Cpl0ProfileSet<'_>,
        cpuid_boundary: bool,
        fetch_cache: bool,
        irq_hook: bool,
        capture_execution_observations: bool,
    ) -> Result<LinuxSetRunReport, LinuxRunFailure> {
        self.run_linux_boot_cpl0_set_with_post_iret_index(
            instruction_budget,
            set,
            cpuid_boundary,
            fetch_cache,
            irq_hook,
            capture_execution_observations,
            None,
            None,
            1,
            None,
            None,
            None,
            false,
            false,
            false,
            false,
            None,
        )
    }

    pub(crate) fn run_linux_boot_cpl0_set_with_quantum_hook(
        &mut self,
        instruction_budget: u64,
        set: &Cpl0ProfileSet<'_>,
        cpuid_boundary: bool,
        fetch_cache: bool,
        irq_hook: bool,
        hook: Option<&mut dyn FnMut(&Self, QuantumProgress)>,
    ) -> Result<LinuxSetRunReport, LinuxRunFailure> {
        self.run_linux_boot_cpl0_set_with_post_iret_index(
            instruction_budget,
            set,
            cpuid_boundary,
            fetch_cache,
            irq_hook,
            false,
            None,
            None,
            1,
            None,
            None,
            None,
            false,
            false,
            false,
            false,
            hook,
        )
    }

    pub(crate) fn run_linux_boot_cpl0_set_with_post_iret_index(
        &mut self,
        instruction_budget: u64,
        set: &Cpl0ProfileSet<'_>,
        cpuid_boundary: bool,
        fetch_cache: bool,
        irq_hook: bool,
        capture_execution_observations: bool,
        selected_post_iret_ordinal: Option<u64>,
        selected_rdtsc_sample_rip: Option<u64>,
        selected_rdtsc_sample_stride: u64,
        selected_rdtsc_entry_sample_rip: Option<u64>,
        selected_rdtsc_sample_window: Option<crate::RdtscSampleWindow>,
        selected_rdtsc_prefix_sentinel_rip: Option<u64>,
        selected_instruction_path_trace: bool,
        selected_elf_stack_copy: bool,
        selected_delay_tsc_call_summary: bool,
        schedule_standalone: bool,
        mut between_quanta: Option<&mut dyn FnMut(&Self, QuantumProgress)>,
    ) -> Result<LinuxSetRunReport, LinuxRunFailure> {
        if let Some(snapshot) = &self.com1_log.pc_snapshot
            && (self.vcpu_count() != 1
                || self.execution_mode() != crate::ExecutionMode::Interleaved
                || self.com1_log.slow_window.is_some()
                || self.com1_log.lf_trace.is_some()
                || snapshot.request.load(std::sync::atomic::Ordering::Acquire) != 0
                || [
                    "pre",
                    "map",
                    "detail",
                    "ready",
                    "pre-partial",
                    "map-partial",
                    "detail-partial",
                    "ready-partial",
                ]
                .iter()
                .any(|ext| snapshot.tracker.path.with_extension(ext).exists())
                || self.turbo[BOOT_VCPU_INDEX]
                    .as_ref()
                    .is_none_or(|engine| !engine.has_profile_and_pc_map()))
        {
            return Err(LinuxRunFailure {
                error: FirmwareBoardError::Config(
                    "background PC snapshot requires one profiled interleaved turbo vCPU and new outputs",
                ),
                retired: 0,
            });
        }
        if let Some(window) = &self.com1_log.slow_window
            && (self.vcpu_count() != 1
                || self.execution_mode() != crate::ExecutionMode::Interleaved
                || window.path.exists()
                || std::env::var_os("OD_TURBO_PC_MAP_OUT").is_some()
                || self.turbo[BOOT_VCPU_INDEX]
                    .as_ref()
                    .is_none_or(|engine| engine.profile_is_enabled()))
        {
            return Err(LinuxRunFailure {
                error: FirmwareBoardError::Config(
                    "background slow window requires one unprofiled interleaved turbo vCPU and a new output",
                ),
                retired: 0,
            });
        }
        if self.com1_log.lf_trace.is_some()
            && (self.vcpu_count() != 1
                || self.execution_mode() != crate::ExecutionMode::Interleaved)
        {
            return Err(LinuxRunFailure {
                error: FirmwareBoardError::Config("COM1 LF trace requires one interleaved vCPU"),
                retired: 0,
            });
        }
        let observe_quantum = between_quanta.is_some();
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        let cpuid = self.vcpus[BOOT_VCPU_INDEX].cpuid;
        let set = set.with_cpuid_topology(cpuid.apic_id, cpuid.cpu_count);
        let mut remaining = instruction_budget;
        let mut retired = 0u64;
        let mut quanta = 0u64;
        let mut changes: Vec<TranslationContextChange> = Vec::new();
        let mut exceptions_delivered = 0u64;
        let mut page_faults_delivered = 0u64;
        let mut general_protection_faults_delivered = 0u64;
        let mut execution_observations = capture_execution_observations.then(|| {
            LinuxExecutionObservationCollector::with_post_iret_ordinal(selected_post_iret_ordinal)
                .with_elf_stack_copy(selected_elf_stack_copy)
                .with_rdtsc_sample_rip(selected_rdtsc_sample_rip)
                .with_rdtsc_sample_stride(selected_rdtsc_sample_stride)
                .with_rdtsc_entry_sample_rip(selected_rdtsc_entry_sample_rip)
                .with_rdtsc_sample_window(selected_rdtsc_sample_window)
                .with_rdtsc_prefix_sentinel(selected_rdtsc_prefix_sentinel_rip)
                .with_delay_tsc_call_summary(selected_delay_tsc_call_summary)
                .with_instruction_path_trace(selected_instruction_path_trace)
        });
        let mut cpl3_retired = 0u64;
        let mut syscall_journal = crate::linux_direct::SyscallJournal::default();
        self.host_stop_honoured = false;
        self.com1_log.bytes.clear();
        if let Some(snapshot) = &mut self.com1_log.pc_snapshot {
            snapshot.tracker.reset();
            snapshot.pre = None;
            snapshot.pre_elapsed_ns = None;
        }
        if let Some(window) = &mut self.com1_log.slow_window {
            window.reset();
        }
        if self.com1_log.lf_trace.is_some() {
            self.com1_log.lf_trace = Some(Com1LfTrace::new());
        }
        self.console_context_snapshots.clear();
        if self.console_context_parser.is_some() {
            self.console_context_parser = Some(ConsoleLineTrigger::default());
        }
        self.apply_pending_nic_pci_update();
        if self.uart_output_context.is_some() {
            self.uart_output_context = Some(UartOutputContextCapture::default());
        }
        let nvme = self.nvme.clone();
        let nvme_extra = self.nvme_extra.clone();
        let xhci = self.xhci.clone();
        let nic = self.nic.clone();
        let nic_pci_pending = nic.as_ref().map(NicHandle::pci_pending_flag);
        let audio = self.audio.clone();
        let display_pci_pending = self
            .display_pci
            .as_ref()
            .map(crate::pci_ecam::DisplayPciHandle::pending_flag);
        let acpi_pm = self.acpi_pm.clone();
        let pit = self.pit.clone();
        let rdtsc_tick = self.rdtsc_tick.clone();
        let pit_port_b_reads_before = pit.as_ref().map(Pit8254Handle::port_b_reads);
        let pit_counter_port_reads_before = pit.as_ref().map(Pit8254Handle::counter_port_reads);
        let mut rdtsc_reads = 0u64;
        let mut rdtsc_reads_by_cpl = [0u64; 4];
        if let Some(pm) = &acpi_pm {
            take_pm_timer_tick_ns(pm);
        }
        if let Some(pit) = &pit {
            take_pit_port_tick_ns(pit);
        }
        if let Some(flag) = &rdtsc_tick {
            flag.store(false, Ordering::Relaxed);
        }
        for nvme in nvme.iter().chain(&nvme_extra) {
            nvme.service(&mut self.bus, |_| {});
        }
        if let Some(xhci) = &xhci {
            xhci.service(&mut self.bus, |_| {});
        }
        if let Some(nic) = &nic {
            nic.service(&mut self.bus, |_| {});
        }
        if let Some(audio) = &audio {
            audio.service(&mut self.bus, |_| {});
        }
        self.vcpus[BOOT_VCPU_INDEX].state.cr3 = Some(self.page_table_root);
        let mut irq_counters = IrqCounters::default();
        let mut clock_origin = None;
        let mut pm_timer_ns_charged = 0u64;
        let mut pit_ns_charged = 0u64;
        let mut rdtsc_ns_charged = 0u64;
        let mut idle_ns_advanced = 0u64;
        let delivered_irq_mirror = Cell::new(0u64);
        let mut fetch_report = self
            .fetch_cache_report_enabled
            .then(|| FetchCacheAccumulator::new(fetch_cache, self.checkpoints.is_some()));
        self.fetch_cache_report = None;
        self.fetch_cache_sweep_report = None;
        let fetch_sweep = self
            .fetch_cache_sweep_configs
            .as_deref()
            .filter(|_| fetch_cache)
            .map(|configs| std::rc::Rc::new(FetchCacheSweep::new(configs)));
        // The next call resumes a partial REP: its first boundary is inside the REP.
        let mut partial_rep = self.vcpus[BOOT_VCPU_INDEX].skip_first_boundary;
        // S2-25 NXE slice: the walker's EFER is the board's `efer()` (the NXE bit of the guest EFER;
        // a guest `WRMSR IA32_EFER` that cleared NXE in an earlier run keeps it clear); a retired
        // NXE write of a quantum reaches the next one through `report.efer`.
        let mut walker_efer = self.efer();
        // S4-38L5a/c: the set models CR2 for `MOV RAX, CR2`, and a delivered `#PF` writes it
        // (S4-38L5c). Like CR3 (kept in `page_table_root` through `report.cr3` and fed back on
        // entry), the CR2 the guest left is kept in `guest_cr2` and fed back on entry,
        // so a handler that reads CR2 in a later call gets the address of its fault. CR2 is
        // `0` (the architectural reset value) until a `#PF` was delivered or the guest wrote
        // it; the CPU state itself carries no CR2 outside this call (the prior value is
        // restored on exit).
        let prior_cr2 = self.vcpus[BOOT_VCPU_INDEX].state.cr2;
        self.vcpus[BOOT_VCPU_INDEX].state.cr2 = Some(
            self.vcpus[BOOT_VCPU_INDEX]
                .guest_cr2
                .or(prior_cr2)
                .unwrap_or(0),
        );
        let mut previous_halt: Option<(u64, bool)> = None;
        // S7-32: the CR8 member of the set, bound to the boot vCPU's TPR for the whole run.
        let cr8_link = set.cr8_tpr().map(|cell| {
            let lapic = self
                .lapic
                .for_cpu(BOOT_VCPU_INDEX)
                .expect("every board has a local APIC for the boot vCPU");
            crate::irq_source::Cr8TprLink::new(cell, lapic)
        });
        let latest_progress = std::cell::Cell::new(QuantumProgress {
            retired: 0,
            quanta: 0,
        });
        let mut run_quantum = |board: &mut Self,
                               scheduler_budget: Option<u64>,
                               scheduler_stop: &mut dyn FnMut() -> bool,
                               executed: &mut Executed,
                               can_resume_halt: &mut bool| {
            if let Some((halted_after_ns, nmi_was_blocked)) = previous_halt.take() {
                let now = board.clock().now_ns();
                let woke_for_nmi = !nmi_was_blocked && board.state().nmi_blocked;
                // A wake the scheduler gave may be an audio buffer completion: the controller
                // reports it (BCIS, the INTx level) before the route check and the next boundary
                // ask the source (see the idle skip below).
                if let Some(audio) = &audio {
                    audio.service(&mut board.bus, |_| {});
                }
                if !schedule_standalone
                    && !woke_for_nmi
                    && board.pit_ioapic_source.is_none()
                    && board.local_apic().eligible().is_some()
                    && board.irq_wake_ns().is_none_or(|wake| wake > now)
                {
                    board.vcpus[BOOT_VCPU_INDEX].state.activity = Some(CpuActivity::Halted);
                    return ControlFlow::Break(Err(LinuxRunFailure {
                        error: UNROUTED_LAPIC_WAKE,
                        retired,
                    }));
                }
                if !woke_for_nmi {
                    let idle = now.saturating_sub(halted_after_ns);
                    irq_counters.halt_wakes += 1;
                    irq_counters.halt_idle_ns += idle;
                    idle_ns_advanced = idle_ns_advanced.saturating_add(idle);
                    remaining -= 1;
                }
                partial_rep = false;
            }
            // S4-41c-1: a host stop request (it also ended the previous quantum through the stop
            // predicate) empties the remaining budget at this quantum boundary, so the quantum
            // below executes nothing and the run ends with the ordinary budget exit (state as at
            // this boundary). Once honoured it stays honoured.
            if board.host_stop_honoured
                || board
                    .host_stop
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                board.host_stop_honoured = true;
                remaining = 0;
            }
            let uart = board.uart.clone();
            let agent = board.agent_channel.clone();
            // S7-32: on a board loaded from a ROM with the IOAPIC source (the Windows guest of
            // the unified loop) a guest write of a LAPIC timer register ends the quantum, so the
            // clock owner re-reads the programmed deadline (as the vCPU quantum does). The Linux
            // unified loop runs the 8259 source and the Linux direct board has no ROM entry: both
            // unchanged.
            let lapic_timer = (board.pit_ioapic_source.is_some() && board.has_firmware_entry())
                .then(|| board.lapic.for_cpu(BOOT_VCPU_INDEX))
                .flatten();
            let lapic_timer_writes = lapic_timer
                .as_ref()
                .map(LocalApicHandle::timer_register_writes);
            let clock_read = Cell::new(None);
            let quantum_clock_ledger = execution_observations.as_ref().and_then(|observations| {
                observations.build_rdtsc_clock_trace_if_active(|| {
                    let (initial_now_ns, tsc_hz) = *clock_origin.get_or_insert_with(|| {
                        let snapshot = board.clock.snapshot();
                        (snapshot.now_ns(), snapshot.tsc_hz())
                    });
                    delivered_irq_mirror.set(irq_counters.irqs_delivered);
                    RdtscClockReadLedger {
                        initial_now_ns,
                        now_ns: 0,
                        tsc: 0,
                        tsc_hz,
                        retired_instructions_charged: retired,
                        pm_timer_ns_charged,
                        pit_ns_charged,
                        rdtsc_ns_charged,
                        idle_ns_advanced,
                        quantum_ordinal: quanta.saturating_add(1),
                        irqs_delivered: delivered_irq_mirror.get(),
                    }
                })
            });
            let capture_clock_read = quantum_clock_ledger.is_some();
            let clock_read_ref = &clock_read;
            let delivered_irq_mirror_ref = &delivered_irq_mirror;
            let mut source = rdtsc_tick.clone().map(|tick| {
                let clock = board.clock.clone();
                move || {
                    tick.store(true, Ordering::Relaxed);
                    if let Some(quantum_clock_ledger) = quantum_clock_ledger {
                        let snapshot = clock.snapshot();
                        let tsc = snapshot.tsc();
                        clock_read_ref.set(Some(RdtscClockReadLedger {
                            now_ns: snapshot.now_ns(),
                            tsc,
                            irqs_delivered: delivered_irq_mirror_ref.get(),
                            ..quantum_clock_ledger
                        }));
                        tsc
                    } else {
                        clock.snapshot().tsc()
                    }
                }
            });
            // S4-41c-1: the host stop request ends the quantum at the next instruction boundary
            // (one relaxed load, only when a request is installed); the quantum is not cut in
            // advance, so the guest-visible time and the quantum layout of a run whose request is
            // never set are those of a run without a request.
            let host_stop = board.host_stop.clone();
            // PERF-04: the bus flags below (the THR of the two UARTs, an NVMe doorbell, the PM
            // stop and timer tick, the PIT port tick) are raised only while the guest's own
            // instruction reaches the device through the set-step dispatch, or between quanta by
            // the host (the quantum's first call sees those). Their mutexes are taken at the first
            // call of a quantum and whenever the count of device accesses has changed since the
            // last look. The atomic conditions and the flags a host thread can raise during a
            // quantum (the xHCI input queue) are read at every call, as before. See
            // CPU_CORE_PERF_REPORT.md, PERF-04, for the table of who raises each flag.
            let device_accesses = board.bus.device_access_counter();
            let bus_flags_looked_at = Cell::new(false);
            let device_accesses_seen = Cell::new(0u64);
            // The atomic flags of `stop` as one list: a guest write to an xHCI register (a
            // doorbell) or a host input event, a guest write to a NIC register (the tail pointers),
            // the RDTSC tick and the host stop each end the quantum (one relaxed load each).
            let async_stop = crate::paged_memory_adapter::AsyncStopFlags::new([
                xhci.as_ref().map(XhciHandle::wakeup_flag),
                nic.as_ref().map(NicHandle::wakeup_flag),
                rdtsc_tick.as_deref(),
                host_stop.as_deref(),
            ]);
            let stop = || {
                #[cfg(feature = "test-support")]
                STOP_POLL_OBSERVER.with(|slot| {
                    if let Some(observer) = slot.borrow_mut().as_mut() {
                        observer();
                    }
                });
                if (scheduler_budget.is_some() && scheduler_stop()) || async_stop.raised() {
                    return true;
                }
                let accesses = device_accesses.load(Ordering::Relaxed);
                if bus_flags_looked_at.replace(true) && accesses == device_accesses_seen.get() {
                    return false;
                }
                device_accesses_seen.set(accesses);
                uart.holding_occupied()
                    || agent.as_ref().is_some_and(AgentChannel::holding_occupied)
                    || nvme.as_ref().is_some_and(NvmeHandle::doorbell_pending)
                    || nvme_extra.iter().any(NvmeHandle::doorbell_pending)
                    || acpi_pm
                        .as_ref()
                        .is_some_and(|pm| pm.stop_request().is_some())
                    || acpi_pm
                        .as_ref()
                        .is_some_and(AcpiPmHandle::timer_tick_pending)
                    || pit.as_ref().is_some_and(Pit8254Handle::port_tick_pending)
                    // A guest write to an audio register (CORBWP, RUN) is a device access too.
                    || audio.as_ref().is_some_and(HdaHandle::wakeup_pending)
                    || display_pci_pending
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Acquire))
                    || nic_pci_pending
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Acquire))
                    || lapic_timer.as_ref().is_some_and(|lapic| {
                        Some(lapic.timer_register_writes()) != lapic_timer_writes
                    })
            };
            // S4-38L8b: the quantum ends at the next edge of the source; the clock moves only
            // after the quantum (one instruction is one ns), so the limit is the time left.
            let mut quantum_budget = remaining;
            if let BoardClock::Owned(owner) = &board.clock_driver {
                // S4-23j: the owner cuts the quantum at the earliest of its LAPIC timers and the
                // source's deadline (the source is asked only under the hook, once per quantum,
                // as before, also with nothing left). An empty budget is never handed to the
                // owner (it would give one) and stays empty.
                let deadline = if irq_hook {
                    board.irq_source.next_deadline_ns()
                } else {
                    None
                };
                if remaining > 0 {
                    quantum_budget = owner.step_budget(remaining, deadline);
                    debug_assert!(quantum_budget >= 1 && quantum_budget <= remaining);
                }
            } else if irq_hook && let Some(deadline) = board.irq_source.next_deadline_ns() {
                let limit = deadline
                    .saturating_sub(board.clock.snapshot().now_ns())
                    .max(1);
                if limit < remaining {
                    quantum_budget = limit;
                }
            }
            let deadline_budget = quantum_budget;
            if let Some(budget) = scheduler_budget {
                quantum_budget = quantum_budget.min(budget);
            }
            // A seeded turn can end earlier than a pending device deadline.
            if irq_hook && deadline_budget < remaining && quantum_budget == deadline_budget {
                irq_counters.quantum_cut_by_deadline += 1;
            }
            let mut shortened = quantum_budget < remaining;
            // S4-38L4i: the recorder (opt-in, observation only) learns where the quantum starts.
            if let Some(observations) = execution_observations.as_mut() {
                observations.begin_instruction_path_quantum(quanta.saturating_add(1), retired);
            }
            if board.checkpoints.is_some() {
                let ns_at_start = board.clock.snapshot().now_ns();
                if let Some(recorder) = board.checkpoints.as_mut() {
                    recorder.begin_call(retired, quanta + 1, ns_at_start);
                }
            }
            // An ordinary run: the fetch cache is on and no diagnostic looks at every fetch or
            // boundary (no sweep of shadow caches, no fetch cache report, no execution
            // observation).
            let ordinary_run = fetch_cache
                && fetch_sweep.is_none()
                && !board.fetch_cache_report_enabled
                && execution_observations.is_none();
            // The turbo engine runs an ordinary quantum of the unified loop without checkpoints,
            // scheduler budget or CPUID boundary and with the interrupt hook, with the board's
            // transition between RDTSC quanta done inside the loop. Every other quantum runs the
            // general step only.
            let turbo_quantum = board.can_use_turbo_quantum()
                && ordinary_run
                && board.checkpoints.is_none()
                && scheduler_budget.is_none()
                && !cpuid_boundary
                && irq_hook;
            // S7-32 diagnostic (`--device-errors log`): the log counts the retired instructions of
            // an absorbed access from the run's count before this call (and before each merged
            // quantum of the turbo engine, below). Once per quantum, nothing per instruction.
            let device_error_log = board.bus.device_error_log().cloned();
            if let Some(log) = &device_error_log {
                log.set_retired_base(retired);
            }
            // S7-32 slice T: the same base for the journal of MSR #GP(0) of absent MSRs.
            let msr_gp_journal = board.bus.msr_gp_journal().cloned();
            if let Some(journal) = &msr_gp_journal {
                journal.set_retired_base(retired);
            }
            // S7-32 slice R (`--cr0-log`): the same bases for the journal of `MOV CR0`.
            let cr0_journal = board.cr0_journal.clone();
            if let Some(journal) = &cr0_journal {
                journal.set_retired_base(retired);
                journal.set_exceptions_base(exceptions_delivered);
            }
            let irq_observation_policy =
                crate::irq_source::IrqObservationPolicy::for_mode(board.bus.execution_mode());
            let report = if turbo_quantum {
                // The merged transition skips the services between quanta: only for a board
                // whose devices have no work of their own in virtual time (xHCI port resets, NIC
                // timers) — the others act only after a guest access, which ends the merging.
                let fast_allowed = matches!(board.clock_driver, BoardClock::Standalone)
                    && !observe_quantum
                    && !schedule_standalone
                    && agent.is_none()
                    && xhci.is_none()
                    && nic.is_none()
                    && audio.is_none()
                    && rdtsc_tick.is_some();
                let shortened_cell = Cell::new(shortened);
                let device_mark = Cell::new(device_accesses.load(Ordering::Relaxed));
                let clock = board.clock.clone();
                let snapshot = clock.snapshot();
                let now_cell = Cell::new(snapshot.now_ns());
                let tsc_hz = snapshot.tsc_hz();
                // The next edge of the source while no device was reached (`None`: ask it).
                let deadline_cache: Cell<Option<Option<u64>>> = Cell::new(None);
                let report = {
                    let mut fast = |end: crate::turbo::FastQuantumEnd,
                                    source: Option<&dyn crate::irq_source::BoardIrqSource>|
                     -> Option<crate::turbo::FastQuantumStart> {
                        if !fast_allowed {
                            return None;
                        }
                        let tick = rdtsc_tick.as_ref()?;
                        if !tick.load(Ordering::Relaxed)
                            || device_accesses.load(Ordering::Relaxed) != device_mark.get()
                            || xhci
                                .as_ref()
                                .is_some_and(|xhci| xhci.wakeup_flag().load(Ordering::Relaxed))
                            || nic
                                .as_ref()
                                .is_some_and(|nic| nic.wakeup_flag().load(Ordering::Relaxed))
                            || host_stop
                                .as_ref()
                                .is_some_and(|flag| flag.load(Ordering::Acquire))
                        {
                            return None;
                        }
                        let n = end.retired;
                        if remaining <= n {
                            return None;
                        }
                        // The retired instructions and the RDTSC tick: one advance (the same
                        // end state as the two of the board). An overflow leaves the boundary to
                        // the board, which reports it.
                        if clock.advance_standalone(n + RDTSC_TICK_NS).is_err() {
                            return None;
                        }
                        // The board after the quantum (services, the UART pump and the PM/PIT
                        // ticks have nothing to do without a device access).
                        quanta += 1;
                        retired += n;
                        remaining -= n;
                        if let Some(log) = &device_error_log {
                            log.set_retired_base(retired);
                        }
                        if let Some(journal) = &cr0_journal {
                            journal.set_retired_base(retired);
                        }
                        if let Some(journal) = &msr_gp_journal {
                            journal.set_retired_base(retired);
                        }
                        let now = now_cell.get() + n + RDTSC_TICK_NS;
                        now_cell.set(now);
                        tick.store(false, Ordering::Relaxed);
                        rdtsc_reads = rdtsc_reads.saturating_add(1);
                        rdtsc_reads_by_cpl[end.cpl] = rdtsc_reads_by_cpl[end.cpl].saturating_add(1);
                        // The board before the next quantum. Without a device access and before
                        // the next edge the source's answer cannot change (its catch-up applies
                        // nothing then).
                        // The answer is kept only for a source that declares it stable between
                        // device accesses (PERF-05); the others are asked every quantum, as the
                        // board does.
                        let stable =
                            source.is_some_and(|source| source.stable_between_device_accesses());
                        let (deadline, fresh_source) = match deadline_cache.get() {
                            Some(deadline)
                                if stable && deadline.is_none_or(|deadline| now < deadline) =>
                            {
                                (deadline, false)
                            }
                            _ => {
                                let deadline = source.and_then(|source| source.next_deadline_ns());
                                deadline_cache.set(Some(deadline));
                                (deadline, true)
                            }
                        };
                        let mut quantum_budget = remaining;
                        if let Some(deadline) = deadline {
                            let limit = deadline.saturating_sub(now).max(1);
                            if limit < remaining {
                                quantum_budget = limit;
                            }
                        }
                        shortened_cell.set(quantum_budget < remaining);
                        device_mark.set(device_accesses.load(Ordering::Relaxed));
                        let tsc = (u128::from(now) * u128::from(tsc_hz) / 1_000_000_000) as u64;
                        Some(crate::turbo::FastQuantumStart {
                            budget: quantum_budget,
                            cut_by_deadline: quantum_budget < remaining,
                            fresh_source,
                            tsc,
                        })
                    };
                    crate::paged_memory_adapter::run_cpl0_set_paged_turbo(
                        &mut board.vcpus[BOOT_VCPU_INDEX].state,
                        &mut board.bus,
                        board.page_table_root,
                        walker_efer,
                        context,
                        quantum_budget,
                        INTEGER_FLAGS,
                        &set,
                        source
                            .as_mut()
                            .map(|source| source as &mut dyn FnMut() -> u64),
                        stop,
                        |_| {},
                        Some(IrqBoundaryHook {
                            source: &mut *board.irq_source,
                            counters: &mut irq_counters,
                            delivered_mirror: capture_clock_read.then_some(&delivered_irq_mirror),
                            boundary_flags: crate::irq_source::boundary_flags(
                                partial_rep,
                                cr8_link.as_ref(),
                            ),
                            device_accesses: Some(&*device_accesses),
                            polled: None,
                            observation_policy: irq_observation_policy,
                            cr8: cr8_link.as_ref(),
                        }),
                        crate::turbo::TurboHook {
                            engine: board.turbo[BOOT_VCPU_INDEX]
                                .as_deref_mut()
                                .expect("turbo engine"),
                            exact_irq_poll: false,
                            short_quantum: false,
                            native_stop: None,
                            kick_peer: None,
                            tick: rdtsc_tick.as_deref(),
                            fast_quantum: Some(&mut fast),
                        },
                        cr0_journal.as_deref(),
                    )
                };
                shortened = shortened_cell.get();
                report
            } else {
                run_cpl0_set_paged_2m_ram_observed_with_sweep(
                    &mut board.vcpus[BOOT_VCPU_INDEX].state,
                    &mut board.bus,
                    board.page_table_root,
                    walker_efer,
                    context,
                    quantum_budget,
                    INTEGER_FLAGS,
                    &set,
                    source
                        .as_mut()
                        .map(|source| source as &mut dyn FnMut() -> u64),
                    stop,
                    |_| {},
                    cpuid_boundary,
                    fetch_cache.then_some(FetchCacheInvalidation::WriteWatch),
                    irq_hook.then(|| IrqBoundaryHook {
                        source: &mut *board.irq_source,
                        counters: &mut irq_counters,
                        delivered_mirror: capture_clock_read.then_some(&delivered_irq_mirror),
                        boundary_flags: crate::irq_source::boundary_flags(
                            partial_rep,
                            cr8_link.as_ref(),
                        ),
                        // PERF-05: the count of the guest device accesses of this bus.
                        device_accesses: Some(&*device_accesses),
                        polled: None,
                        observation_policy: irq_observation_policy,
                        cr8: cr8_link.as_ref(),
                    }),
                    board.checkpoints.as_mut(),
                    execution_observations.as_mut(),
                    fetch_sweep.as_ref(),
                    board.fetch_cache_tag,
                    cr0_journal.as_deref(),
                )
            };
            // Keep an unfinished REP across external calls, including a zero-budget call.
            partial_rep = matches!(
                report.exit,
                PagedCpl0SetExit::Run(RunExit::RepIterationBudgetExhausted)
            ) || (partial_rep
                && report.instructions_executed == 0
                && matches!(
                    report.exit,
                    PagedCpl0SetExit::Run(RunExit::InstructionBudgetExhausted)
                ));
            if let Err(error) = board.apply_pending_display_pci_update() {
                return ControlFlow::Break(Err(LinuxRunFailure {
                    error,
                    retired: retired.saturating_add(report.instructions_executed),
                }));
            }
            board.apply_pending_nic_pci_update();
            quanta += 1;
            // The walker of the next quantum starts from the CR3 the guest left.
            board.page_table_root = report.cr3;
            walker_efer = report.efer;
            changes.extend(report.translation_context_changes.iter().copied());
            exceptions_delivered += report.delivered_exceptions;
            page_faults_delivered += report.delivered_page_faults;
            general_protection_faults_delivered += report.delivered_general_protection_faults;
            cpl3_retired += report.cpl3_retired;
            for event in &report.syscall_events {
                syscall_journal.record(*event);
            }
            for nvme in nvme.iter().chain(&nvme_extra) {
                nvme.service(&mut board.bus, |_| {});
            }
            if let Some(xhci) = &xhci {
                xhci.service(&mut board.bus, |_| {});
            }
            if let Some(nic) = &nic {
                nic.service(&mut board.bus, |_| {});
            }
            if let Some(audio) = &audio {
                audio.service(&mut board.bus, |_| {});
            }
            retired += report.instructions_executed;
            remaining = remaining.saturating_sub(report.instructions_executed);
            if observe_quantum && scheduler_budget.is_none() {
                board.set_unified_progress(Some(QuantumProgress { retired, quanta }));
            }
            if let Some(accumulator) = fetch_report.as_mut() {
                accumulator.add_call(&CallObservation {
                    retired: report.instructions_executed,
                    walks: report.walk_counts,
                    cache: report.fetch_cache_stats,
                    c5_at_start: report.c5_at_call_start,
                    c5_split: report.c5_split,
                });
            }
            board.pump_uart_transmit(retired);
            if board.com1_log.slow_window.is_some() {
                board.poll_background_slow_window(retired);
            }
            if board.com1_log.pc_snapshot.is_some() {
                board.poll_background_pc_snapshot(retired);
            }
            let failure = |error| LinuxRunFailure { error, retired };
            executed.retired = report.instructions_executed;
            executed.partial_rep = partial_rep;
            if scheduler_budget.is_none()
                && let Err(error) = board.charge_retired(report.instructions_executed)
            {
                return ControlFlow::Break(Err(failure(error)));
            }
            let mut standalone_time = if schedule_standalone && scheduler_budget.is_some() {
                let Some(now) = board.clock().now_ns().checked_add(executed.retired) else {
                    // The scheduler will refuse the retirement charge. Leave device ticks queued.
                    return ControlFlow::Break(Err(failure(FirmwareBoardError::Clock(
                        VirtualClockError::TimeOverflow,
                    ))));
                };
                Some(now)
            } else {
                None
            };
            let mut charge_device = |board: &mut Self, ns| {
                if scheduler_budget.is_some() {
                    if let Some(time) = &mut standalone_time {
                        // Preserve the direct loop's prefix if this tick cannot advance the clock.
                        *time = time
                            .checked_add(ns)
                            .ok_or(FirmwareBoardError::Clock(VirtualClockError::TimeOverflow))?;
                    }
                    executed.device_ns = executed
                        .device_ns
                        .checked_add(ns)
                        .ok_or(FirmwareBoardError::Clock(VirtualClockError::TimeOverflow))?;
                    Ok(())
                } else {
                    board.charge_ns(ns)
                }
            };
            if let Some(pm) = &acpi_pm {
                let tick_ns = take_pm_timer_tick_ns(pm);
                #[cfg(test)]
                let tick_ns = if board.suppress_pm_tick { 0 } else { tick_ns };
                if let Err(error) = charge_device(board, tick_ns) {
                    return ControlFlow::Break(Err(failure(error)));
                }
                if capture_clock_read {
                    pm_timer_ns_charged = pm_timer_ns_charged.saturating_add(tick_ns);
                }
            }
            if let Some(pit) = &pit {
                let tick_ns = take_pit_port_tick_ns(pit);
                if let Err(error) = charge_device(board, tick_ns) {
                    return ControlFlow::Break(Err(failure(error)));
                }
                if capture_clock_read {
                    pit_ns_charged = pit_ns_charged.saturating_add(tick_ns);
                }
            }
            if let Some(flag) = &rdtsc_tick
                && flag.swap(false, Ordering::Relaxed)
            {
                rdtsc_reads = rdtsc_reads.saturating_add(1);
                let cpl = board
                    .state()
                    .cs_selector
                    .map_or(0, |selector| (selector & 3) as usize);
                rdtsc_reads_by_cpl[cpl] = rdtsc_reads_by_cpl[cpl].saturating_add(1);
                if cpl == 0
                    && let Some(observations) = execution_observations.as_mut()
                {
                    let (frame_links, frame_chain_end) = if observations
                        .wants_delay_tsc_call_summary()
                        && report.last_instruction_rip == Some(crate::LINUX_DELAY_TSC_ENTRY_RIP)
                    {
                        board.capture_delay_tsc_frame_chain(
                            report.last_instruction_rip.unwrap_or_default(),
                            board.state().gpr[Register::Rbp as usize],
                            board.page_table_root,
                        )
                    } else {
                        (Vec::new(), crate::FrameChainEnd::NullFramePointer)
                    };
                    observations.record_delay_tsc_entry(
                        report.last_instruction_rip,
                        board.state(),
                        frame_links,
                        frame_chain_end,
                    );
                    observations.record_cpl0_rdtsc(report.last_instruction_rip);
                    observations.record_rdtsc_site_sample(
                        report.last_instruction_rip,
                        board.state(),
                        clock_read.get().filter(|_| {
                            report.last_instruction_rip == selected_rdtsc_entry_sample_rip
                        }),
                    );
                    let prefix_ordinal = observations.record_rdtsc_prefix(
                        report.last_instruction_rip,
                        board.state(),
                        clock_read.get(),
                        page_faults_delivered,
                        general_protection_faults_delivered,
                    );
                    observations.complete_rdtsc_clock_trace(
                        report.last_instruction_rip,
                        RdtscClockReadCompletion {
                            quantum_instructions_executed: report.instructions_executed,
                            retired_instructions_through_rdtsc: retired,
                        },
                    );
                    observations.complete_rdtsc_prefix(
                        prefix_ordinal,
                        RdtscClockReadCompletion {
                            quantum_instructions_executed: report.instructions_executed,
                            retired_instructions_through_rdtsc: retired,
                        },
                    );
                }
                let tick_ns = RDTSC_TICK_NS;
                #[cfg(test)]
                let tick_ns = if board.suppress_rdtsc_tick {
                    0
                } else {
                    tick_ns
                };
                if let Err(error) = charge_device(board, tick_ns) {
                    return ControlFlow::Break(Err(failure(error)));
                }
                if execution_observations
                    .as_ref()
                    .is_some_and(LinuxExecutionObservationCollector::wants_any_rdtsc_clock_trace)
                {
                    rdtsc_ns_charged = rdtsc_ns_charged.saturating_add(tick_ns);
                }
            }
            if let Some(observations) = execution_observations.as_mut() {
                observations
                    .complete_instruction_path_quantum(quanta, report.instructions_executed);
            }
            latest_progress.set(QuantumProgress { retired, quanta });
            let stop_reason = acpi_pm.as_ref().and_then(AcpiPmHandle::stop_request);
            // S4-39g: a halted CPU (`HLT`) with IF = 1 and a source that can wake it: the clock
            // skips to the wake time (the board has nothing else to run), the CPU is `Running`
            // again, and the next boundary delivers the vector. The `HLT` itself retired (its
            // instruction and 1 ns are counted above). IF = 0, a source without a wake time
            // (`None`: the line is masked or in service, no edge) or a PM stop request leave the
            // exit as it was: the run ends as `halted`. Each wake costs one unit of the budget,
            // so a source that wakes the CPU without ever giving a vector cannot loop forever.
            let halted_with_budget = stop_reason.is_none()
                && remaining > 0
                && matches!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));
            let wake_allowed = irq_hook
                && halted_with_budget
                && board.vcpus[BOOT_VCPU_INDEX].state.rflags & (1 << 9) != 0;
            if scheduler_budget.is_some()
                && halted_with_budget
                && ((wake_allowed
                    && (board.pit_ioapic_source.is_some() || board.irq_wake_ns().is_some()))
                    || (!schedule_standalone
                        && !board.state().nmi_blocked
                        && board.local_apic().pending_nmi()))
            {
                *can_resume_halt = true;
                previous_halt = Some((
                    board
                        .clock()
                        .now_ns()
                        .saturating_add(executed.retired)
                        .saturating_add(executed.device_ns),
                    board.state().nmi_blocked,
                ));
            }
            if scheduler_budget.is_none()
                && wake_allowed
                && let Some(wake) = board.idle_wake_ns()
            {
                let idle = match board.idle_to(wake) {
                    Ok(idle) => idle,
                    Err(error) => return ControlFlow::Break(Err(failure(error))),
                };
                // The wake may be an audio buffer completion: the controller reports it (BCIS,
                // the INTx level) before the next boundary samples the line.
                if let Some(audio) = &audio {
                    audio.service(&mut board.bus, |_| {});
                }
                irq_counters.halt_wakes += 1;
                irq_counters.halt_idle_ns += idle;
                if execution_observations
                    .as_ref()
                    .is_some_and(LinuxExecutionObservationCollector::wants_any_rdtsc_clock_trace)
                {
                    idle_ns_advanced = idle_ns_advanced.saturating_add(idle);
                }
                board.vcpus[BOOT_VCPU_INDEX].state.activity = Some(CpuActivity::Running);
                remaining -= 1;
                partial_rep = false;
                return ControlFlow::Continue(());
            }
            let cpuid_divergence_leaf = match report.exit {
                PagedCpl0SetExit::CpuidDivergence { leaf } => Some(leaf),
                _ => None,
            };
            let user_entry = match report.exit {
                PagedCpl0SetExit::UserEntry(entry) => Some(entry),
                _ => None,
            };
            // A quantum stopped by a tick flag (no PM stop request) with budget left resumes,
            // and so does a partial REP exit (S4-38L4b); decided before the exit is converted,
            // so the `Debug` text is built only for the exit that ends the run. The CPUID
            // boundary is neither, so it never resumes.
            if resumes_set_exit(
                &report.exit,
                stop_reason.is_some(),
                remaining,
                report.instructions_executed,
            ) || resumes_budget_cut(
                &report.exit,
                shortened,
                stop_reason.is_some(),
                remaining,
                report.instructions_executed,
            ) {
                return ControlFlow::Continue(());
            }
            let (exit, set_exit_detail) = match set_exit_to_probe_exit(report.exit) {
                Ok(exit) => exit,
                Err(error) => {
                    return ControlFlow::Break(Err(failure(error.into_board_error(board.state()))));
                }
            };
            let exit = match exit {
                PagedProbeExit::Stopped
                    if stop_reason.is_none()
                        && remaining == 0
                        && cpuid_divergence_leaf.is_none()
                        && user_entry.is_none() =>
                {
                    PagedProbeExit::BudgetExhausted
                }
                other => other,
            };
            if let Some(trace) = &mut board.com1_log.lf_trace {
                trace.finish(retired, &exit, board.com1_log.bytes.len() as u64);
            }
            ControlFlow::Break(
                Ok(FirmwareRunReport {
                    exit,
                    page_fault: report.page_fault,
                    memory_error: report.memory_error,
                    retired,
                    quanta,
                    com1: board.com1_log.bytes.clone(),
                    virtual_ns: board.clock().now_ns(),
                    tsc_hz: board.clock().tsc_hz(),
                    rdtsc_reads: rdtsc_tick.as_ref().map(|_| rdtsc_reads),
                    rdtsc_reads_by_cpl: rdtsc_tick.as_ref().map(|_| rdtsc_reads_by_cpl),
                    pit_port_b_reads: pit_port_b_reads_before
                        .zip(pit.as_ref().map(Pit8254Handle::port_b_reads))
                        .map(|(before, after)| after.saturating_sub(before)),
                    pit_counter_port_reads: pit_counter_port_reads_before
                        .zip(pit.as_ref().map(Pit8254Handle::counter_port_reads))
                        .map(|(before, after)| after.saturating_sub(before)),
                    stop_reason,
                })
                .map(|run| (run, set_exit_detail, cpuid_divergence_leaf, user_entry)),
            )
        };
        // Without an explicit policy, a one-vCPU run is cut by its budget and device deadlines.
        let policy = self
            .linux_interleaved_policy
            .clone()
            .or(schedule_standalone.then_some(QuantumPolicy::Fixed(u64::MAX)));
        let result = if let Some(policy) = policy
            && instruction_budget != 0
            && self.vcpus[BOOT_VCPU_INDEX].activity() == CpuActivity::Running
        {
            let stop_request = StopRequest::new();
            let mut scheduler = SmpScheduler::new(1, policy, stop_request.clone())
                .expect("one vCPU and a valid Linux quantum policy");
            let mut outcome = None;
            let run = |board: &mut Self, _, budget, stop: &mut dyn FnMut() -> bool| {
                let mut executed = Executed::default();
                let mut can_resume_halt = false;
                match run_quantum(
                    board,
                    Some(budget),
                    stop,
                    &mut executed,
                    &mut can_resume_halt,
                ) {
                    ControlFlow::Continue(()) => outcome = None,
                    ControlFlow::Break(result) => {
                        outcome = Some(result);
                        if !can_resume_halt {
                            stop_request.request();
                        }
                    }
                }
                Ok(executed)
            };
            let host = if schedule_standalone {
                BoardSmpHost::for_standalone_linux(self, run)
            } else {
                BoardSmpHost::new(self, run)
            };
            let schedule = match host {
                Ok(mut host) => {
                    host.set_compatibility32(set.has_iretq_compatibility32());
                    host.set_quantum_hook(between_quanta.take());
                    scheduler.run(&mut host, instruction_budget)
                }
                Err(error) => Err(SmpError::Host(error)),
            };
            let failure = |error| LinuxRunFailure { error, retired };
            match schedule {
                Ok(_) => outcome.unwrap_or_else(|| {
                    Err(failure(FirmwareBoardError::Config(
                        "Linux scheduler ended without a quantum result",
                    )))
                }),
                Err(SmpError::Host(error)) => Err(failure(error)),
                Err(SmpError::Clock(error)) => Err(failure(owner_error(error))),
                Err(_) => Err(failure(FirmwareBoardError::Config(
                    "Linux scheduler refused a quantum",
                ))),
            }
            .map(|(mut run, detail, leaf, entry)| {
                run.virtual_ns = self.clock().now_ns();
                (run, detail, leaf, entry)
            })
        } else {
            loop {
                if let ControlFlow::Break(result) = run_quantum(
                    self,
                    None,
                    &mut || false,
                    &mut Executed::default(),
                    &mut false,
                ) {
                    break result;
                }
                if let Some(hook) = between_quanta.as_deref_mut() {
                    hook(self, latest_progress.get());
                }
            }
        };
        if let Some(observations) = execution_observations.as_mut() {
            observations.finish_elf_copy_run(
                self.vcpus[BOOT_VCPU_INDEX].state.cr3.unwrap_or(0),
                page_faults_delivered,
                exceptions_delivered,
                changes.len() as u64,
                rdtsc_reads_by_cpl[0],
                retired,
            );
        }
        // S7-32: a CR8 write retired as the last instruction of the run (the budget or a stop
        // ended the loop before the next boundary) reaches the TPR here.
        if let Some(link) = &cr8_link {
            link.flush();
        }
        self.vcpus[BOOT_VCPU_INDEX].skip_first_boundary = partial_rep;
        // The CPU state carries no CR3 outside this call, whatever way the loop ended.
        self.vcpus[BOOT_VCPU_INDEX].state.cr3 = None;
        // CR2 moves to the vCPU's `guest_cr2` cell (see the entry comment); the CPU state gets
        // back what it had.
        self.vcpus[BOOT_VCPU_INDEX].guest_cr2 = self.vcpus[BOOT_VCPU_INDEX].state.cr2;
        self.vcpus[BOOT_VCPU_INDEX].state.cr2 = prior_cr2;
        if let Some(observations) = execution_observations.as_mut() {
            observations.finish_instruction_path_trace();
        }
        let leaf_2m_tag = fetch_cache && self.fetch_cache_tag == FetchCacheTag::Leaf2M;
        self.fetch_cache_report = fetch_report.map(|accumulator| {
            let mut report = accumulator.finish();
            report.leaf_2m_tag = leaf_2m_tag;
            report
        });
        self.fetch_cache_sweep_report = fetch_sweep.map(|sweep| sweep.report());
        if self
            .com1_log
            .slow_window
            .as_ref()
            .is_some_and(|window| window.start.is_some())
            && let Some(engine) = self.turbo[BOOT_VCPU_INDEX].as_mut()
        {
            let _ = engine.finish_window_profile(std::time::Instant::now());
        }
        let (run, set_exit_detail, cpuid_divergence_leaf, user_entry) = result?;
        irq_counters.irq0_edges = self.irq_source.irq0_edges();
        Ok(LinuxSetRunReport {
            parallel_quantum: None,
            smp_counters: None,
            run,
            translation_context_changes: changes,
            set_exit_detail,
            cpuid_divergence_leaf,
            user_entry,
            cpl3_retired,
            syscall_journal,
            exceptions_delivered,
            page_faults_delivered,
            general_protection_faults_delivered,
            execution_observations: execution_observations
                .map(LinuxExecutionObservationCollector::finish),
            irq: irq_counters,
        })
    }

    fn run_boot_with(
        &mut self,
        large_ram: bool,
        instruction_budget: u64,
        mut observe: impl FnMut(u64, u64, u64),
        mut between_quanta: impl FnMut(&Self, QuantumProgress),
    ) -> Result<FirmwareRunReport, LinuxRunFailure> {
        let firmware_boot_profile = !large_ram && !self.has_linux_profile();
        let mut remaining = instruction_budget;
        let mut retired = 0u64;
        let mut quanta = 0u64;
        self.com1_log.bytes.clear();
        self.apply_pending_nic_pci_update();
        let nvme = self.nvme.clone();
        let nvme_extra = self.nvme_extra.clone();
        let xhci = self.xhci.clone();
        let nic = self.nic.clone();
        let nic_pci_pending = nic.as_ref().map(NicHandle::pci_pending_flag);
        let audio = self.audio.clone();
        let display_pci_pending = self
            .display_pci
            .as_ref()
            .map(crate::pci_ecam::DisplayPciHandle::pending_flag);
        let acpi_pm = self.acpi_pm.clone();
        let pit = self.pit.clone();
        let rdtsc_tick = self.rdtsc_tick.clone();
        let pit_port_b_reads_before = pit.as_ref().map(Pit8254Handle::port_b_reads);
        let pit_counter_port_reads_before = pit.as_ref().map(Pit8254Handle::counter_port_reads);
        let mut rdtsc_reads = 0u64;
        let mut rdtsc_reads_by_cpl = [0u64; 4];
        // Ticks queued before this run came from the host, not from the guest.
        if let Some(pm) = &acpi_pm {
            take_pm_timer_tick_ns(pm);
        }
        if let Some(pit) = &pit {
            take_pit_port_tick_ns(pit);
        }
        if let Some(flag) = &rdtsc_tick {
            flag.store(false, Ordering::Relaxed);
        }
        // Doorbells the host rang before the run are executed before the guest starts.
        for nvme in nvme.iter().chain(&nvme_extra) {
            nvme.service(&mut self.bus, |_| {});
        }
        if let Some(xhci) = &xhci {
            xhci.service(&mut self.bus, |_| {});
        }
        if let Some(nic) = &nic {
            nic.service(&mut self.bus, |_| {});
        }
        if let Some(audio) = &audio {
            audio.service(&mut self.bus, |_| {});
        }
        loop {
            let uart = self.uart.clone();
            let agent = self.agent_channel.clone();
            let report = self.run_quantum(
                large_ram,
                firmware_boot_profile,
                remaining,
                || {
                    uart.holding_occupied()
                        || agent.as_ref().is_some_and(AgentChannel::holding_occupied)
                        || nvme.as_ref().is_some_and(NvmeHandle::doorbell_pending)
                    || nvme_extra.iter().any(NvmeHandle::doorbell_pending)
                        // A guest write to an xHCI register (a doorbell) ends the quantum.
                        || xhci.as_ref().is_some_and(XhciHandle::wakeup_pending)
                        // A guest write to a NIC register (the tail pointers) ends it as well.
                        || nic.as_ref().is_some_and(NicHandle::wakeup_pending)
                        // And a write to an audio register (CORBWP, RUN).
                        || audio.as_ref().is_some_and(HdaHandle::wakeup_pending)
                        || acpi_pm
                            .as_ref()
                            .is_some_and(|pm| pm.stop_request().is_some())
                        // A guest PM timer read ends the quantum so that its tick
                        // reaches the clock before the next instruction.
                        || acpi_pm.as_ref().is_some_and(AcpiPmHandle::timer_tick_pending)
                        // The same for a guest read of port B or of the PIT counter.
                        || pit.as_ref().is_some_and(Pit8254Handle::port_tick_pending)
                        // A guest RDTSC (Linux profile) ends the quantum as well.
                        || rdtsc_tick
                            .as_ref()
                            .is_some_and(|flag| flag.load(Ordering::Relaxed))
                        || display_pci_pending
                            .as_ref()
                            .is_some_and(|flag| flag.load(Ordering::Acquire))
                        || nic_pci_pending
                            .as_ref()
                            .is_some_and(|flag| flag.load(Ordering::Acquire))
                },
                |_| {},
                |rip, retired_in_quantum| observe(rip, retired + retired_in_quantum, quanta),
            );
            quanta += 1;
            self.apply_pending_display_pci_update()
                .map_err(|error| LinuxRunFailure { error, retired })?;
            self.apply_pending_nic_pci_update();
            // Doorbell writes only record queue pointers: execute the submitted
            // commands and post completions between quanta (NVME_DEVICE.md).
            for nvme in nvme.iter().chain(&nvme_extra) {
                nvme.service(&mut self.bus, |_| {});
            }
            if let Some(xhci) = &xhci {
                xhci.service(&mut self.bus, |_| {});
            }
            if let Some(nic) = &nic {
                nic.service(&mut self.bus, |_| {});
            }
            if let Some(audio) = &audio {
                audio.service(&mut self.bus, |_| {});
            }
            retired += report.instructions_executed;
            remaining = remaining.saturating_sub(report.instructions_executed);
            if let Some(channel) = &self.agent_channel {
                channel.pump();
            }
            while uart.transfer_holding_to_shift() {
                if let Some(byte) = uart.complete_transmission() {
                    self.com1_log.push(byte);
                }
            }
            self.advance_time_ns(report.instructions_executed * FIRMWARE_EXECUTION_CYCLE_NS)
                .map_err(|error| LinuxRunFailure { error, retired })?;
            if let Some(pm) = &acpi_pm {
                let tick_ns = take_pm_timer_tick_ns(pm);
                #[cfg(test)]
                let tick_ns = if self.suppress_pm_tick { 0 } else { tick_ns };
                self.advance_time_ns(tick_ns)
                    .map_err(|error| LinuxRunFailure { error, retired })?;
            }
            if let Some(pit) = &pit {
                self.advance_time_ns(take_pit_port_tick_ns(pit))
                    .map_err(|error| LinuxRunFailure { error, retired })?;
            }
            if let Some(flag) = &rdtsc_tick
                && flag.swap(false, Ordering::Relaxed)
            {
                rdtsc_reads = rdtsc_reads.saturating_add(1);
                let cpl = self
                    .state()
                    .cs_selector
                    .map_or(0, |selector| (selector & 3) as usize);
                rdtsc_reads_by_cpl[cpl] = rdtsc_reads_by_cpl[cpl].saturating_add(1);
                let tick_ns = RDTSC_TICK_NS;
                #[cfg(test)]
                let tick_ns = if self.suppress_rdtsc_tick { 0 } else { tick_ns };
                self.advance_time_ns(tick_ns)
                    .map_err(|error| LinuxRunFailure { error, retired })?;
            }
            let stop_reason = acpi_pm.as_ref().and_then(AcpiPmHandle::stop_request);
            let exit = match report.exit {
                // A requested machine stop is final: no further quantum, and it is
                // not reported as an exhausted budget.
                PagedProbeExit::Stopped if stop_reason.is_some() => PagedProbeExit::Stopped,
                PagedProbeExit::Stopped if remaining == 0 => PagedProbeExit::BudgetExhausted,
                PagedProbeExit::Stopped if report.instructions_executed > 0 => {
                    between_quanta(self, QuantumProgress { retired, quanta });
                    continue;
                }
                other => other,
            };
            return Ok(FirmwareRunReport {
                exit,
                page_fault: report.page_fault,
                memory_error: report.memory_error,
                retired,
                quanta,
                com1: self.com1_log.bytes.clone(),
                virtual_ns: self.clock().now_ns(),
                tsc_hz: self.clock().tsc_hz(),
                rdtsc_reads: rdtsc_tick.as_ref().map(|_| rdtsc_reads),
                rdtsc_reads_by_cpl: rdtsc_tick.as_ref().map(|_| rdtsc_reads_by_cpl),
                pit_port_b_reads: pit_port_b_reads_before
                    .zip(pit.as_ref().map(Pit8254Handle::port_b_reads))
                    .map(|(before, after)| after.saturating_sub(before)),
                pit_counter_port_reads: pit_counter_port_reads_before
                    .zip(pit.as_ref().map(Pit8254Handle::counter_port_reads))
                    .map(|(before, after)| after.saturating_sub(before)),
                stop_reason,
            });
        }
    }
}

/// Validate `image`, fill ROM, copy it to the RAM shadow, build the temporary
/// page tables and the handoff block, and return the entry state.
pub fn load_firmware_image(
    image: &[u8],
    config: &FirmwareBoardConfig,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    // The board declares no PCI function: bus 0 stays empty.
    load_firmware_image_with_pci(image, config, PciEcam::new())
}

/// Experimental display PCI candidate for the unified Windows runner.
/// Single-screen boards accept one to four PCI NVMe controllers; the dual-screen laboratory board
/// remains restricted to two controllers.
#[cfg(feature = "s8-20-nvme-fixture")]
pub fn load_firmware_image_display_pci_candidate(
    image: &[u8],
    config: &FirmwareBoardConfig,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    if !is_display_pci_candidate_config(config) {
        return Err(FirmwareBoardError::Config(
            "display PCI candidate needs one to four PCI NVMe, Linux profile, ECAM, display, and 2 or 4 vCPUs; dual-screen lab needs exactly two NVMe",
        ));
    }
    load_firmware_image_inner_with_display_profile(
        image,
        config,
        PciEcam::new(),
        None,
        None,
        true,
        true,
    )
}

#[cfg(any(test, feature = "s8-20-nvme-fixture"))]
fn is_display_pci_candidate_config(config: &FirmwareBoardConfig) -> bool {
    (if config.second_screen {
        config.nvme.len() == 2
    } else {
        (1..=4).contains(&config.nvme.len())
    }) && config.nvme_pci
        && config.linux_profile
        && config.pci_ecam
        && config.display_enabled
        && matches!(config.vcpu_count, 2 | 4)
}

/// Experimental S8-20 candidate loader. It uses normal ROM validation and
/// board assembly, with the multi-controller guard opened only for this call.
#[cfg(feature = "s8-20-nvme-fixture")]
pub fn load_firmware_image_multi_candidate(
    image: &[u8],
    config: &FirmwareBoardConfig,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    if !is_multi_nvme_candidate_config(config) {
        return Err(FirmwareBoardError::Config(
            "S8-20 candidate needs multiple PCI NVMe, Linux profile and 1..=4 firmware vCPUs",
        ));
    }
    load_firmware_image_inner_with_display_profile(
        image,
        config,
        PciEcam::new(),
        None,
        None,
        false,
        true,
    )
}

#[cfg(any(test, feature = "s8-20-nvme-fixture"))]
fn is_multi_nvme_candidate_config(config: &FirmwareBoardConfig) -> bool {
    config.nvme.len() >= 2
        && config.linux_profile
        && config.nvme_pci
        && (1..=MAX_VCPUS).contains(&config.vcpu_count)
}

/// Shared loader. `pci` is registered only when `config.pci_ecam` is set; the
/// public entry point passes an empty one, tests pass a diagnostic endpoint.
fn load_firmware_image_with_pci(
    image: &[u8],
    config: &FirmwareBoardConfig,
    pci: PciEcam,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    load_firmware_image_inner(image, config, pci, None, None)
}

/// A board that is assembled but not loaded (S4-37L4): the memory map, bus and
/// devices, the handoff block and the boot page tables exist as values, but no
/// byte has been written to guest memory and no ROM is filled. The firmware loader
/// ([`AssembledBoard::load_firmware`]) and the Linux direct boot reuse it.
pub(crate) struct AssembledBoard {
    bus: MachineBus,
    uart: Uart16550Handle,
    agent_channel: Option<AgentChannel>,
    display: DisplayHandle,
    display_mmio: Option<DisplayDevice>,
    display_pci: Option<crate::pci_ecam::DisplayPciHandle>,
    nvme_mmio: Option<NvmeDevice>,
    nvme_extra_mmio: Vec<(u64, NvmeDevice)>,
    nvme: Option<NvmeHandle>,
    nvme_extra: Vec<NvmeHandle>,
    tools_nvme: Option<NvmeHandle>,
    xhci_mmio: Option<XhciDevice>,
    nic_mmio: Option<NicDevice>,
    audio_mmio: Option<HdaDevice>,
    ecam_mmio: Option<crate::pci_ecam::SharedPciEcam>,
    xhci: Option<XhciHandle>,
    nic: Option<NicHandle>,
    audio: Option<HdaHandle>,
    hid: Option<HidDevices>,
    nvram: Option<NvramHandle>,
    tpm: Option<TpmCrbHandle>,
    acpi_pm: Option<AcpiPmHandle>,
    pit: Option<Pit8254Handle>,
    pic_master: Option<Pic8259Handle>,
    lapic: LocalApicHandle,
    clock: VirtualClockHandle,
    /// See `LoadedFirmwareBoard::foreign_timer_clock`.
    foreign_timer_clock: bool,
    /// Handoff block bytes, to be written at [`FIRMWARE_HANDOFF_GPA`].
    handoff: Vec<u8>,
    /// Temporary identity tables, to be written at `page_table_root`.
    tables: Vec<u8>,
    page_table_bytes: u64,
    /// GPA of the PML4 and the `CR3` the paged interpreter uses.
    page_table_root: u64,
    rdtsc_tick: Option<Arc<AtomicBool>>,
}

struct FirmwareLayout {
    devices: Vec<DeviceEntry>,
    map: MachineMemoryMap,
    table_pages: u64,
    security_features: u32,
    handoff: Vec<u8>,
    nvram: Option<NvramDevice>,
}

impl FirmwareLayout {
    fn for_config(
        config: &FirmwareBoardConfig,
        secure_boot_minor: u16,
    ) -> Result<Self, FirmwareBoardError> {
        validate_config(config)?;
        let mut devices = configured_board_devices(config);
        let map = board_map(config, &devices)?;
        let table_pages = boot_page_table_count(&map);
        let page_table_bytes = table_pages * PAGE;
        let low_end = config.ram_bytes.min(FIRMWARE_LOW_RAM_LIMIT);
        debug_assert_eq!(FIRMWARE_BOOT_PAGE_TABLES_GPA, SHADOW_END);
        let tables_end = FIRMWARE_BOOT_PAGE_TABLES_GPA + page_table_bytes;
        if tables_end > low_end {
            return Err(FirmwareBoardError::BootTablesDoNotFit {
                required_end: tables_end,
                ram_end: low_end,
            });
        }
        let regions = handoff_regions(&map, &devices, page_table_bytes);
        if regions.len() > MAX_REGIONS {
            return Err(FirmwareBoardError::TooManyRegions(regions.len()));
        }
        let nvram = match config.nvram.as_ref() {
            None => None,
            Some(NvramConfig::Empty) => Some(NvramDevice::new()),
            Some(NvramConfig::Snapshot(bytes)) => {
                Some(NvramDevice::for_firmware_boot(bytes).map_err(FirmwareBoardError::Nvram)?)
            }
        };
        let protected_store = nvram.as_ref().is_some_and(NvramDevice::has_protected_store);
        let secure_boot_enabled = protected_store
            && !nvram
                .as_ref()
                .is_some_and(NvramDevice::secure_boot_disabled);
        let protected_secure_boot = nvram
            .as_ref()
            .is_some_and(|device| device.has_protected_store() && !device.secure_boot_disabled());
        let security_features = if protected_secure_boot {
            HANDOFF_FEATURE_ENFORCE_PE
                | if secure_boot_minor >= HANDOFF_MINOR_PKCS7 {
                    HANDOFF_FEATURE_PKCS7_VERIFY
                } else {
                    0
                }
        } else {
            0
        };
        let selected_minor = if config.nvme.len() > 1 {
            HANDOFF_MINOR_MULTI_NVME
        } else if config.agent_channel {
            HANDOFF_MINOR_COM2
        } else if secure_boot_enabled {
            secure_boot_minor
        } else {
            handoff_minor(config, &devices)
        };
        let minor = if config.vcpu_count > 1 {
            selected_minor.max(HANDOFF_MINOR_SMP)
        } else {
            selected_minor
        };
        if minor == HANDOFF_MINOR_SMP && protected_store {
            devices[DEV_NVRAM].param1 = if secure_boot_enabled {
                HANDOFF_NVRAM_FLAG_SECURE_BOOT
                    | if secure_boot_minor >= HANDOFF_MINOR_PKCS7 {
                        HANDOFF_NVRAM_FLAG_PKCS7_VERIFY
                    } else {
                        0
                    }
            } else {
                0
            };
        }
        let handoff = build_handoff(config, &devices, &regions, minor, security_features);
        Ok(Self {
            devices,
            map,
            table_pages,
            security_features,
            handoff,
            nvram,
        })
    }
}

/// Serialize the board's handoff without a ROM. Use the baseline Secure Boot version
/// until a specific ROM advertises the optional PKCS#7 transport. Multi-NVMe blocks describe
/// the future v1.20 board; assembling or executing that board is not yet supported.
pub fn firmware_handoff_block(config: &FirmwareBoardConfig) -> Result<Vec<u8>, FirmwareBoardError> {
    Ok(FirmwareLayout::for_config(config, HANDOFF_MINOR_SECURE_BOOT)?.handoff)
}

/// Assemble the board without touching guest memory (S4-37L4): validate the
/// configuration, build the memory map, handoff block, boot tables, devices and
/// bus.
///
/// `pit_clock` replaces the clock of the Linux-profile PIT. Production code always
/// passes `None` (the PIT then reads the board clock); only a test injects another
/// handle, to prove that the binding really follows the board clock (S4-37a1).
/// `apic_timer_clock` does the same for the Linux-profile LAPIC timer (S4-37a4).
pub(crate) fn assemble_board(
    config: &FirmwareBoardConfig,
    pci: PciEcam,
    pit_clock: Option<VirtualClockHandle>,
    apic_timer_clock: Option<VirtualClockHandle>,
) -> Result<AssembledBoard, FirmwareBoardError> {
    let layout = FirmwareLayout::for_config(config, HANDOFF_MINOR_SECURE_BOOT)?;
    if layout
        .nvram
        .as_ref()
        .is_some_and(|device| device.has_protected_store() && !device.secure_boot_disabled())
    {
        return Err(FirmwareBoardError::Nvram(
            NvramContentsError::ProtectionRequiresFirmware,
        ));
    }
    assemble_board_with_layout(
        config,
        pci,
        pit_clock,
        apic_timer_clock,
        layout,
        false,
        #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
        false,
    )
}

/// Host-only test board used to exercise the parallel path with two PCI controllers.
/// It deliberately bypasses only the production assembly guard, never ROM validation.
#[cfg(any(test, feature = "s8-20-nvme-fixture"))]
pub(crate) fn test_parallel_two_nvme_board(
    nvme: [NvmeConfig; 2],
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    test_parallel_two_nvme_board_with_vcpus(nvme, 2)
}

#[cfg(any(test, feature = "s8-20-nvme-fixture"))]
pub(crate) fn test_parallel_two_nvme_board_with_vcpus(
    nvme: [NvmeConfig; 2],
    vcpu_count: usize,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    let config = FirmwareBoardConfig {
        vcpu_count,
        pci_ecam: true,
        acpi_pm: true,
        acpi_tables: true,
        linux_profile: true,
        nvme_pci: true,
        nvme: nvme.into_iter().collect(),
        ..FirmwareBoardConfig::default()
    };
    let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT)?;
    let mut board =
        assemble_board_with_layout(&config, PciEcam::new(), None, None, layout, false, true)?
            .into_linux_board(0x1000, 0x1000)?;
    board.bus_mut().enable_apic_mmio_windows();
    board.enable_clock_owner()?;
    Ok(board)
}

/// Build each configured NVMe endpoint independently. The caller still refuses multi-controller
/// boards until all execution paths can service them; this helper also handles the legacy one.
fn bind_nvme_devices(
    config: &FirmwareBoardConfig,
    devices: &[DeviceEntry],
    lapic: &LocalApicHandle,
    pci: &mut PciEcam,
    bus_devices: &mut Vec<Box<dyn crate::BusDevice>>,
    mmio: &mut Vec<MmioBinding>,
) -> Result<(Vec<NvmeHandle>, Vec<(u64, NvmeDevice)>), FirmwareBoardError> {
    if devices
        .iter()
        .filter(|entry| entry.code == DEVICE_CODE_NVME)
        .count()
        != config.nvme.len()
    {
        return Err(FirmwareBoardError::Config(
            "NVMe device table does not match configuration",
        ));
    }
    let mut handles = Vec::with_capacity(config.nvme.len());
    let mut fixed_endpoints = Vec::new();
    for (nvme_config, entry) in config
        .nvme
        .iter()
        .zip(devices.iter().filter(|d| d.code == DEVICE_CODE_NVME))
    {
        let (device, handle) = if config.nvme_pci {
            let (device, handle, function) = if entry.base == NVME_PCI_BAR_BASE {
                NvmeDevice::new_pci(nvme_config.clone(), lapic.clone())
            } else {
                NvmeDevice::new_pci_at(nvme_config.clone(), lapic.clone(), entry.base)
            }
            .map_err(FirmwareBoardError::Nvme)?;
            pci.add_function(0, entry.param0 as u8, 0, Box::new(function))
                .map_err(|_| FirmwareBoardError::Config("NVMe PCI slot is occupied"))?;
            (device, handle)
        } else {
            let (device, handle) = NvmeDevice::new_with_handle(nvme_config.clone())
                .map_err(FirmwareBoardError::Nvme)?;
            if !config.linux_profile {
                fixed_endpoints.push((entry.base, device.mmio_endpoint()));
            }
            (device, handle)
        };
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(entry.base),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        handles.push(handle);
    }
    Ok((handles, fixed_endpoints))
}

fn assemble_board_with_layout(
    config: &FirmwareBoardConfig,
    mut pci: PciEcam,
    pit_clock: Option<VirtualClockHandle>,
    apic_timer_clock: Option<VirtualClockHandle>,
    layout: FirmwareLayout,
    display_pci_test_profile: bool,
    #[cfg(any(test, feature = "s8-20-nvme-fixture"))] allow_multi_for_test: bool,
) -> Result<AssembledBoard, FirmwareBoardError> {
    #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
    let allow_multi = allow_multi_for_test;
    #[cfg(not(any(test, feature = "s8-20-nvme-fixture")))]
    let allow_multi = false;
    if config.nvme.len() > 1 && !allow_multi {
        return Err(FirmwareBoardError::Config(
            "multiple NVMe controllers are not implemented",
        ));
    }
    #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
    let multi_display_candidate = allow_multi_for_test && is_display_pci_candidate_config(config);
    #[cfg(not(any(test, feature = "s8-20-nvme-fixture")))]
    let multi_display_candidate = false;
    if display_pci_test_profile
        && (!config.pci_ecam
            || !config.display_enabled
            || (config.vcpu_count != 1 && !multi_display_candidate))
    {
        return Err(FirmwareBoardError::Config(
            "test PCI display requires ECAM, display, and a supported vCPU count",
        ));
    }
    let FirmwareLayout {
        devices,
        map,
        table_pages,
        handoff,
        nvram,
        ..
    } = layout;
    let foreign_timer_clock = pit_clock.is_some() || apic_timer_clock.is_some();
    let page_table_bytes = table_pages * PAGE;
    let page_table_root = FIRMWARE_BOOT_PAGE_TABLES_GPA;
    let tables = build_boot_tables(&map, page_table_root, table_pages)?;

    let (uart_device, uart) = Uart16550PollingTx::new_with_handle();
    // One clock for the whole board: the PM timer, the PIT and (Linux profile) the
    // LAPIC timer observe it; the board advances it itself unless a `ClockOwner` takes it over
    // (`enable_clock_owner`, S4-23j), in which case the owner is the only advancer.
    let clock = VirtualClockHandle::new(config.tsc_hz).map_err(FirmwareBoardError::Clock)?;
    // Under `linux_profile` the LAPIC has a timer on the board clock (S4-37a4). The
    // timer only reads the clock; delivery of its IRQ is S4-38.
    let lapic = if config.linux_profile {
        LocalApic::with_shared_timers(
            apic_timer_clock.unwrap_or_else(|| clock.clone()),
            FIRMWARE_APIC_TIMER_HZ,
            config.vcpu_count,
        )
        // `validate_config` has accepted `vcpu_count`, so only the frequency can be refused.
        .map_err(|_| FirmwareBoardError::Config("apic timer needs a nonzero frequency"))?
    } else {
        LocalApic::with_cpus(config.vcpu_count).expect("validate_config checked vcpu_count")
    };
    let lapic_handle = lapic.handle();
    let ioapic = IoApic::new(lapic.handle());
    let (display_device, display) = if config.second_screen {
        DisplayDevice::new_two_screens_with_handle()
    } else {
        DisplayDevice::new_with_handle()
    };
    let display_mmio = config.display_enabled.then(|| display_device.clone());
    let display_pci = if display_pci_test_profile {
        let (handle, function) = crate::pci_ecam::DisplayPciHandle::new(config.second_screen);
        pci.add_function(0, 3, 0, function)
            .map_err(|_| FirmwareBoardError::Config("test display PCI slot is occupied"))?;
        Some(handle)
    } else {
        None
    };
    // Bus order: COM1, LAPIC, IOAPIC, optional display, then NVMe,
    // the optional PCI configuration device and the optional ACPI PM block, then the optional
    // COM2 agent channel (S11-21), the RTC (or the absent CMOS) and the 0x80..; the
    // `linux_profile` devices (PIT, port B, 8259 pair, CMOS, 0xED, 0x80) are appended
    // at the very end of the list.
    let mut bus_devices: Vec<Box<dyn crate::BusDevice>> =
        vec![Box::new(uart_device), Box::new(lapic), Box::new(ioapic)];
    if config.display_enabled {
        bus_devices.push(Box::new(display_device));
    }
    let mut mmio: Vec<MmioBinding> = [DEV_LAPIC, DEV_IOAPIC]
        .iter()
        .map(|&index| MmioBinding {
            region_start: GuestPhysicalAddress::new(devices[index].base),
            device_index: index,
        })
        .collect();
    if config.display_enabled {
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(devices[DEV_DISPLAY].base),
            device_index: DEV_DISPLAY,
        });
    }
    let nvram = if let Some(device) = nvram {
        let handle = device.handle();
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(devices[DEV_NVRAM].base),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        Some(handle)
    } else {
        None
    };
    let tpm = if let Some(initial) = &config.tpm {
        let device = TpmCrb::new(&initial.entropy, initial.snapshot.as_deref(), clock.clone())
            .map_err(FirmwareBoardError::Tpm)?;
        let handle = device.handle();
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(devices[DEV_TPM].base),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        Some(handle)
    } else {
        None
    };
    let (handles, fixed_endpoints) = bind_nvme_devices(
        config,
        &devices,
        &lapic_handle,
        &mut pci,
        &mut bus_devices,
        &mut mmio,
    )?;
    // Production callers keep the multi-controller guard; unit tests can exercise the wiring.
    let mut handles = handles.into_iter();
    let nvme = handles.next();
    let mut nvme_extra: Vec<_> = handles.collect();
    let tools_nvme = if let Some(identity) = config
        .tools_nvme
        .as_ref()
        .map(|tools| &tools.identity)
        .or(config.tools_nvme_empty.as_ref())
    {
        let (device, handle, function) =
            NvmeDevice::new_pci_at(identity.clone(), lapic_handle.clone(), EXTRA_NVME_BASES[0])
                .map_err(FirmwareBoardError::Nvme)?;
        if let Some(tools) = &config.tools_nvme {
            handle.enforce_read_only();
            handle
                .attach_backend(Box::new(crate::nvme::ReadOnlyBytes(tools.bytes.clone())))
                .map_err(|_| FirmwareBoardError::Config("invalid tools NVMe backend"))?;
        } else {
            handle.reserve_read_only(identity.namespace_sectors);
        }
        pci.add_function(0, EXTRA_NVME_PCI_SLOTS[0] as u8, 0, Box::new(function))
            .map_err(|_| FirmwareBoardError::Config("tools NVMe PCI slot is occupied"))?;
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(EXTRA_NVME_BASES[0]),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        nvme_extra.push(handle.clone());
        Some(handle)
    } else {
        None
    };
    let mut fixed_endpoints = fixed_endpoints.into_iter();
    let nvme_mmio = fixed_endpoints.next().map(|(_, device)| device);
    let nvme_extra_mmio = fixed_endpoints.collect();
    // The xHCI function (S8-42): PCI 00:05.0, BAR0 on the bus, the keyboard and the pointer
    // behind its ports; it reads the board clock for the port reset and MFINDEX.
    let mut xhci = None;
    let mut xhci_mmio = None;
    let mut hid = None;
    if let Some(xhci_config) = config.xhci {
        let (device, handle, function) = XhciDevice::new_pci(xhci_config, clock.clone());
        pci.add_function(0, XHCI_PCI_SLOT, 0, Box::new(function))
            .map_err(|_| FirmwareBoardError::Config("xHCI PCI slot is occupied"))?;
        hid = Some(handle.attach_hid_devices());
        xhci_mmio = Some(device.mmio_endpoint());
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(XHCI_PCI_BAR_BASE),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        xhci = Some(handle);
    }
    // The NIC function (S11-32): PCI 00:06.0 with BAR0 on the bus; the backend is attached by the
    // host afterwards.
    let mut nic = None;
    let mut nic_mmio = None;
    let mut nic_pio_device_index = None;
    if let Some(nic_config) = config.nic {
        let (device, handle, function) = NicDevice::new_pci(nic_config).map_err(|_| {
            FirmwareBoardError::Config("nic mac must be unicast, non-zero and not the gateway")
        })?;
        pci.add_function(0, NIC_PCI_SLOT, 0, Box::new(function))
            .map_err(|_| FirmwareBoardError::Config("NIC PCI slot is occupied"))?;
        nic_mmio = Some(device.mmio_endpoint());
        nic_pio_device_index = Some(bus_devices.len());
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(NIC_PCI_BAR_BASE),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        nic = Some(handle);
    }
    // The audio function (S11-42): PCI 00:07.0 with BAR0 on the bus; it reads the board clock
    // for the stream position and the wall clock. The sink is attached by the host afterwards.
    let mut audio = None;
    let mut audio_mmio = None;
    if config.audio {
        let (device, handle, function) = HdaDevice::new_pci(clock.clone());
        pci.add_function(0, HDA_PCI_SLOT, 0, Box::new(function))
            .map_err(|_| FirmwareBoardError::Config("audio PCI slot is occupied"))?;
        audio_mmio = Some(device.mmio_endpoint());
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(HDA_PCI_BAR_BASE),
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        audio = Some(handle);
        // INTIN19 gets the level/active-low rules only on a board with the controller; without
        // the option it stays an input without a line, as it always was.
        IoApic::new(lapic_handle.clone())
            .handle()
            .connect_audio_line();
    }
    let com1 = PortRange::new(
        PortAddress::new(devices[DEV_COM1].base as u16),
        devices[DEV_COM1].length as u32,
    )
    .map_err(|_| FirmwareBoardError::BusBuild(BusBuildError::InvalidPortRange))?;
    let mut ports = vec![PortRegionBinding {
        range: com1,
        device_index: DEV_COM1,
    }];
    // The agent channel: COM2 with the host queues (S11-21). Opt-in; without it `0x2F8` is unbound.
    let mut agent_channel = None;
    if config.agent_channel {
        let (device, channel) = AgentChannel::new();
        ports.push(PortRegionBinding {
            range: PortRange::new(
                PortAddress::new(UartPortSpec::COM2.base_port),
                UartPortSpec::PORT_BYTES,
            )
            .map_err(FirmwareBoardError::BusBuild)?,
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        agent_channel = Some(channel);
        // The COM2 line is connected to the IOAPIC input INTIN3; without the option INTIN3 stays
        // an input without a line, as it always was.
        IoApic::new(lapic_handle.clone())
            .handle()
            .connect_com2_line();
    }
    // A configured RTC is part of the firmware board as well as the Linux
    // profile. Without an explicit UTC base, Linux-profile boards retain the
    // S4-29 absent-port behavior; the ordinary firmware board leaves these
    // ports unmapped. Never invent a host date or epoch.
    if let Some(base_unix_seconds) = config.rtc_base_unix_seconds {
        let rtc = RtcCmos::new(clock.clone(), base_unix_seconds)
            .map_err(|_| FirmwareBoardError::Config("RTC base time is out of range"))?;
        ports.push(PortRegionBinding {
            range: PortRange::new(PortAddress::new(CMOS_INDEX_PORT), CMOS_PORT_BYTES)
                .map_err(FirmwareBoardError::BusBuild)?,
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(rtc));
    } else if config.linux_profile {
        ports.push(PortRegionBinding {
            range: PortRange::new(PortAddress::new(CMOS_INDEX_PORT), CMOS_PORT_BYTES)
                .map_err(FirmwareBoardError::BusBuild)?,
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(AbsentPorts::new(AbsentPortRegion::Cmos)));
    }
    // One PCI configuration device, two bindings (ECAM MMIO + conf1 PIO) with the
    // same device index, so both front ends share one function table.
    let mut ecam_mmio = None;
    if devices[DEV_ECAM_TABLE].present() {
        let device_index = bus_devices.len();
        let shared = crate::pci_ecam::SharedPciEcam::new(pci);
        bus_devices.push(Box::new(shared.clone()));
        ecam_mmio = Some(shared);
        mmio.push(MmioBinding {
            region_start: GuestPhysicalAddress::new(devices[DEV_ECAM_TABLE].base),
            device_index,
        });
        ports.push(PortRegionBinding {
            range: PortRange::new(PortAddress::new(PCI_CONF1_BASE_PORT), PCI_CONF1_PORT_BYTES)
                .map_err(FirmwareBoardError::BusBuild)?,
            device_index,
        });
    }
    // The PM timer reads the board's clock; the board advances it unless a `ClockOwner` took it.
    let mut acpi_pm = None;
    let mut pit_handle = None;
    let mut pic_master_handle = None;
    if config.acpi_pm {
        let (device, handle) = AcpiPm::new_with_handle(clock.clone());
        ports.push(PortRegionBinding {
            range: PortRange::new(
                PortAddress::new(ACPI_PM_DESCRIPTOR.base_port),
                ACPI_PM_DESCRIPTOR.port_bytes,
            )
            .map_err(FirmwareBoardError::BusBuild)?,
            device_index: bus_devices.len(),
        });
        bus_devices.push(Box::new(device));
        acpi_pm = Some(handle);
    }
    if config.linux_profile {
        let mut bind = |base: u16, bytes: u32, device: Box<dyn crate::BusDevice>| {
            ports.push(PortRegionBinding {
                range: PortRange::new(PortAddress::new(base), bytes)
                    .map_err(FirmwareBoardError::BusBuild)?,
                device_index: bus_devices.len(),
            });
            bus_devices.push(device);
            Ok::<(), FirmwareBoardError>(())
        };
        // The PIT and port B read the same clock as the PM timer.
        // Counter reads (0x42) tick like port B reads (S4-37a3).
        let pit = Pit8254Devices::new_with_counter_tick(pit_clock.unwrap_or_else(|| clock.clone()));
        pit_handle = Some(pit.handle.clone());
        bind(PIT_BASE_PORT, PIT_PORT_BYTES, Box::new(pit.pit))?;
        bind(PIT_PORT_B, PIT_PORT_B_BYTES, Box::new(pit.port_b))?;
        let pair = Pic8259Pair::new();
        pic_master_handle = Some(pair.master_handle.clone());
        bind(PIC_MASTER_BASE_PORT, PIC_PORT_BYTES, Box::new(pair.master))?;
        bind(PIC_SLAVE_BASE_PORT, PIC_PORT_BYTES, Box::new(pair.slave))?;
        bind(PIC_ELCR_BASE_PORT, PIC_ELCR_PORT_BYTES, Box::new(pair.elcr))?;
        // COM3 and COM4 (and COM2 unless the agent channel owns it) are not declared by the board:
        // absent UARTs read 0xFF (S7-31j). The VMware backdoor `0x5658..0x5660` is absent too and
        // reads all ones at widths 1, 2 and 4 (S7-32 slice T, ISSUE-714: `pvscsii.sys` probes it).
        for region in [
            AbsentPortRegion::IoDelay,
            AbsentPortRegion::Post,
            AbsentPortRegion::Uart2,
            AbsentPortRegion::Uart3,
            AbsentPortRegion::Uart4,
            AbsentPortRegion::VmwareBackdoor,
        ]
        .into_iter()
        .filter(|region| !(config.agent_channel && *region == AbsentPortRegion::Uart2))
        {
            bind(
                region.base_port(),
                region.port_bytes(),
                Box::new(AbsentPorts::new(region)),
            )?;
        }
        // The DMA page register the kernel probes in `i8237A_init_ops` (S4-38L9w).
        bind(
            DMA_PAGE_0_PORT,
            DMA_PAGE_0_PORT_BYTES,
            Box::new(DmaPage0::new()),
        )?;
    }
    let mut bus = MachineBus::new(
        map,
        RamLimits::new(config.ram_bytes),
        bus_devices,
        mmio,
        ports,
    )
    .map_err(FirmwareBoardError::BusBuild)?;
    bus.set_local_apic(lapic_handle.clone());
    if let Some(device_index) = nic_pio_device_index {
        bus.register_nic_pio_slot(
            device_index,
            nic.as_ref().expect("NIC slot has a handle").clone(),
        )
        .map_err(FirmwareBoardError::BusBuild)?;
    }
    if display_pci_test_profile {
        let enabled = bus
            .update_display_bar_decode(0xFC00_0000, 0xF800_0000, 0xF400_0000, false)
            .map_err(|_| FirmwareBoardError::Config("test display BAR map is unavailable"))?;
        if let Some(display_device) = &display_mmio {
            display_device.set_pci_bases(0xFC00_0000, 0xF800_0000, 0xF400_0000, enabled);
        }
    }
    let shared_display =
        if display_pci_test_profile && !config.second_screen && multi_display_candidate {
            bus.attach_display_decode()
        } else {
            None
        };
    if let Some(shared) = &shared_display {
        display_pci
            .as_ref()
            .expect("display PCI candidate has its PCI function")
            .attach_shared_decode(
                Arc::clone(shared),
                display_mmio
                    .as_ref()
                    .expect("display PCI candidate has its display device")
                    .clone(),
            );
    }
    if config.nvme_pci {
        bus.enable_nvme_pci_mmio_window();
        if config.tools_nvme.is_some() || config.tools_nvme_empty.is_some() {
            bus.enable_nvme_pci_mmio_window_at((EXTRA_NVME_BASES[0], NVME_PCI_BAR_BYTES));
        }
        for entry in devices
            .iter()
            .filter(|entry| entry.code == DEVICE_CODE_NVME)
            .skip(1)
        {
            bus.enable_nvme_pci_mmio_window_at((entry.base, entry.length));
        }
    }
    Ok(AssembledBoard {
        bus,
        uart,
        agent_channel,
        display,
        display_mmio,
        display_pci,
        nvme_mmio,
        nvme_extra_mmio,
        nvme,
        nvme_extra,
        tools_nvme,
        xhci_mmio,
        nic_mmio,
        audio_mmio,
        ecam_mmio,
        xhci,
        nic,
        audio,
        hid,
        nvram,
        tpm,
        acpi_pm,
        pit: pit_handle,
        pic_master: pic_master_handle,
        lapic: lapic_handle,
        clock,
        foreign_timer_clock,
        handoff,
        tables,
        page_table_bytes,
        page_table_root,
        rdtsc_tick: config
            .linux_profile
            .then(|| Arc::new(AtomicBool::new(false))),
    })
}

/// The polling UART rejects THR writes until 8N1 and a divisor are set; the
/// machine presents it configured (as the flat probe does). The firmware's
/// own initialisation (FIRMWARE_BOOT.md 11) writes the same values.
fn configure_com1(bus: &mut MachineBus) -> Result<(), FirmwareBoardError> {
    for (offset, value) in [(3, 0x83), (0, 0x01), (1, 0x00), (3, 0x03)] {
        bus.write_port(
            PortAddress::new(FIRMWARE_COM1_PORT + offset),
            AccessWidth::Byte,
            value,
        )
        .map_err(FirmwareBoardError::Bus)?;
    }
    Ok(())
}

impl AssembledBoard {
    /// Fill ROM, copy the image to the RAM shadow, write the boot page tables and
    /// the handoff block, configure COM1 and build the direct Long64 entry state.
    fn load_firmware(
        self,
        image: &[u8],
        entry_offset: u64,
    ) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
        let AssembledBoard {
            mut bus,
            uart,
            agent_channel,
            display,
            display_mmio,
            display_pci,
            nvme_mmio,
            nvme_extra_mmio,
            nvme,
            nvme_extra,
            tools_nvme,
            xhci_mmio,
            nic_mmio,
            audio_mmio,
            ecam_mmio,
            xhci,
            nic,
            audio,
            hid,
            nvram,
            tpm,
            acpi_pm,
            pit,
            pic_master,
            lapic,
            clock,
            foreign_timer_clock,
            handoff,
            tables,
            page_table_bytes,
            page_table_root,
            rdtsc_tick,
        } = self;

        // ROM is the source of truth; the shadow is a copy read back from ROM.
        let rom = GuestPhysicalAddress::new(FIRMWARE_ROM_BASE);
        bus.load_rom_bytes(rom, image)
            .map_err(FirmwareBoardError::Bus)?;
        let mut shadow = vec![0u8; FIRMWARE_IMAGE_BYTES];
        bus.read_flat_bytes(rom, &mut shadow)
            .map_err(FirmwareBoardError::Bus)?;
        bus.write_flat_bytes(
            GuestPhysicalAddress::new(FIRMWARE_LINK_BASE),
            &shadow,
            |_| {},
        )
        .map_err(FirmwareBoardError::Bus)?;
        bus.write_flat_bytes(GuestPhysicalAddress::new(page_table_root), &tables, |_| {})
            .map_err(FirmwareBoardError::Bus)?;
        bus.write_flat_bytes(
            GuestPhysicalAddress::new(FIRMWARE_HANDOFF_GPA),
            &handoff,
            |_| {},
        )
        .map_err(FirmwareBoardError::Bus)?;
        configure_com1(&mut bus)?;

        let mut state = LongModeState {
            cr3: None,
            rip: FIRMWARE_LINK_BASE + entry_offset,
            rflags: 2,
            cr0: Some(FIRMWARE_CR0),
            xcr0: None,
            cr4: Some(FIRMWARE_CR4),
            sti_shadow: Some(StiShadow::Clear),
            activity: Some(CpuActivity::Running),
            ..LongModeState::default()
        };
        state.gpr[Register::Rsp as usize] = FIRMWARE_BOOT_STACK_TOP;
        state.gpr[Register::Rdi as usize] = FIRMWARE_HANDOFF_GPA;
        let reset_source = ResetSource {
            tables,
            root: page_table_root,
            entry: state.clone(),
        };
        let vcpus = vcpu_set(state.clone(), lapic.cpu_count());
        let turbo = (0..vcpus.len()).map(|_| None).collect();
        Ok(LoadedFirmwareBoard {
            bus,
            rdrand_source: None,
            entry_state: Some(state.clone()),
            vcpus,
            uart,
            agent_channel,
            display,
            display_mmio,
            display_pci,
            nvme_mmio,
            nvme_extra_mmio,
            nvme,
            nvme_extra,
            tools_nvme,
            xhci_mmio,
            nic_mmio,
            audio_mmio,
            ecam_mmio,
            xhci,
            xhci_intx: None,
            nic_intx: None,
            idle_pacing: crate::IdlePacing::default(),
            idle_poll: crate::DEFAULT_IDLE_POLL,
            host_wake: Arc::new(crate::HostWake::new()),
            nic,
            audio,
            hid,
            nvram,
            tpm,
            acpi_pm,
            pit,
            lapic,
            clock,
            handoff,
            page_table_bytes,
            page_table_root,
            reset_source: Some(reset_source),
            pci_config_address: 0,
            pci_config_pending: false,
            com1_log: Com1Log::default(),
            console_context_parser: None,
            console_context_snapshots: Vec::new(),
            uart_output_context: None,
            rdtsc_tick,
            host_stop: None,
            host_stop_honoured: false,
            unified_progress: None,
            irq_source: Box::new(NoIrqSource),
            pic_master,
            pit_pic_source: None,
            uart_irq_source: None,
            uart_ioapic_source: None,
            pit_ioapic_source: None,
            clock_driver: BoardClock::Standalone,
            linux_interleaved_policy: None,
            checkpoints: None,
            fetch_cache_report_enabled: false,
            fetch_cache_report: None,
            fetch_cache_sweep_configs: None,
            fetch_cache_tag: FetchCacheTag::Page4K,
            cr0_journal: None,
            turbo,
            turbo_disabled: false,
            fetch_cache_sweep_report: None,
            foreign_timer_clock,
            #[cfg(test)]
            suppress_pm_tick: false,
            #[cfg(test)]
            suppress_rdtsc_tick: false,
        })
    }

    /// The handoff block of the assembled board (not written anywhere under the Linux profile);
    /// the Linux loader compares its region table with the E820 map (S4-37L6).
    pub(crate) fn handoff_block(&self) -> &[u8] {
        &self.handoff
    }

    /// Turn the assembled board into a loaded board for the Linux direct boot (S4-37L5)
    /// without writing a byte of guest RAM or ROM: no firmware shadow, no firmware tables, no
    /// handoff block (`handoff_block` is empty, `boot_page_table_bytes` is the Linux table
    /// size). COM1 is configured as for the firmware boot. `page_table_root` / `page_table_bytes` describe the tables the Linux loader writes
    /// itself, and the CPU state starts as `LongModeState::default()`; the caller writes
    /// memory through `bus_mut` and sets the entry state through `state_mut`.
    pub(crate) fn into_linux_board(
        self,
        page_table_root: u64,
        page_table_bytes: u64,
    ) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
        let AssembledBoard {
            mut bus,
            uart,
            agent_channel,
            display,
            display_mmio,
            display_pci,
            nvme,
            nvme_extra,
            tools_nvme,
            xhci,
            nic,
            audio,
            hid,
            nvram,
            tpm,
            acpi_pm,
            pit,
            pic_master,
            lapic,
            clock,
            foreign_timer_clock,
            rdtsc_tick,
            ..
        } = self;
        configure_com1(&mut bus)?;
        let vcpus = vcpu_set(LongModeState::default(), lapic.cpu_count());
        let turbo = (0..vcpus.len()).map(|_| None).collect();
        let mut board = LoadedFirmwareBoard {
            bus,
            rdrand_source: None,
            entry_state: None,
            vcpus,
            uart,
            agent_channel,
            display,
            display_mmio,
            display_pci,
            nvme_mmio: None,
            nvme_extra_mmio: Vec::new(),
            nvme,
            nvme_extra,
            tools_nvme,
            xhci_mmio: None,
            nic_mmio: None,
            audio_mmio: None,
            ecam_mmio: None,
            xhci,
            xhci_intx: None,
            nic_intx: None,
            idle_pacing: crate::IdlePacing::default(),
            idle_poll: crate::DEFAULT_IDLE_POLL,
            host_wake: Arc::new(crate::HostWake::new()),
            nic,
            audio,
            hid,
            nvram,
            tpm,
            acpi_pm,
            pit,
            lapic,
            clock,
            handoff: Vec::new(),
            page_table_bytes,
            page_table_root,
            reset_source: None,
            pci_config_address: 0,
            pci_config_pending: false,
            com1_log: Com1Log::default(),
            console_context_parser: None,
            console_context_snapshots: Vec::new(),
            uart_output_context: None,
            rdtsc_tick,
            host_stop: None,
            host_stop_honoured: false,
            unified_progress: None,
            irq_source: Box::new(NoIrqSource),
            pic_master,
            pit_pic_source: None,
            uart_irq_source: None,
            uart_ioapic_source: None,
            pit_ioapic_source: None,
            clock_driver: BoardClock::Standalone,
            linux_interleaved_policy: None,
            checkpoints: None,
            fetch_cache_report_enabled: false,
            fetch_cache_report: None,
            fetch_cache_sweep_configs: None,
            fetch_cache_tag: FetchCacheTag::Page4K,
            cr0_journal: None,
            turbo,
            turbo_disabled: false,
            fetch_cache_sweep_report: None,
            foreign_timer_clock,
            #[cfg(test)]
            suppress_pm_tick: false,
            #[cfg(test)]
            suppress_rdtsc_tick: false,
        };
        // S6-18a: the application processors of a Linux board read the CPUID of the target
        // profile in their legacy models (the kernel's `verify_cpu` needs it); one vCPU has none.
        board.set_cpuid_profile(LINUX_AP_CPUID_PROFILE);
        Ok(board)
    }
}

/// Validate `image` and the configuration, assemble the board and load the image
/// into it. The image is checked first, so its errors keep precedence over
/// configuration errors. See [`assemble_board`] for the injected clocks.
fn load_firmware_image_inner(
    image: &[u8],
    config: &FirmwareBoardConfig,
    pci: PciEcam,
    pit_clock: Option<VirtualClockHandle>,
    apic_timer_clock: Option<VirtualClockHandle>,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    load_firmware_image_inner_with_display_profile(
        image,
        config,
        pci,
        pit_clock,
        apic_timer_clock,
        false,
        false,
    )
}

#[cfg(test)]
pub(crate) fn load_firmware_image_with_display_pci_test_profile(
    image: &[u8],
    config: &FirmwareBoardConfig,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    load_firmware_image_inner_with_display_profile(
        image,
        config,
        PciEcam::new(),
        None,
        None,
        true,
        false,
    )
}

fn load_firmware_image_inner_with_display_profile(
    image: &[u8],
    config: &FirmwareBoardConfig,
    pci: PciEcam,
    pit_clock: Option<VirtualClockHandle>,
    apic_timer_clock: Option<VirtualClockHandle>,
    display_pci_test_profile: bool,
    allow_multi_candidate: bool,
) -> Result<LoadedFirmwareBoard, FirmwareBoardError> {
    #[cfg(not(any(test, feature = "s8-20-nvme-fixture")))]
    let _ = allow_multi_candidate;
    let devices = configured_board_devices(config);
    let mut required_minor = handoff_minor(config, &devices);
    if display_pci_test_profile && !config.second_screen && config.vcpu_count > 1 {
        required_minor = required_minor.max(HANDOFF_MINOR_MULTI_NVME);
    }
    // Minor 17 has two historical meanings (main-branch SMP and stage11 COM2). The merged ROM
    // advertises the new unambiguous COM2 marker at 19, so only such ROMs may launch SMP boards.
    if config.vcpu_count > 1 {
        required_minor = required_minor.max(HANDOFF_MINOR_COM2);
    }
    let entry_offset = validate_image(image, required_minor)?;
    // S7-32: `nvme_pci` (validated with `linux_profile` by `validate_config`) is served to a ROM
    // as well: the firmware finds the function through ECAM (handoff v1.3 entry with the slot).
    let advertised = le_u16(image, 0x2A)?;
    let secure_boot_minor = if advertised >= HANDOFF_MINOR_PKCS7 {
        HANDOFF_MINOR_PKCS7
    } else {
        HANDOFF_MINOR_SECURE_BOOT
    };
    let layout = FirmwareLayout::for_config(config, secure_boot_minor)?;
    if layout.security_features & HANDOFF_FEATURE_ENFORCE_PE != 0
        && advertised < HANDOFF_MINOR_SECURE_BOOT
    {
        return Err(FirmwareBoardError::Nvram(
            NvramContentsError::ProtectionRequiresFirmware,
        ));
    }
    assemble_board_with_layout(
        config,
        pci,
        pit_clock,
        apic_timer_clock,
        layout,
        display_pci_test_profile,
        #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
        {
            allow_multi_candidate
                && cfg!(any(test, feature = "s8-20-nvme-fixture"))
                && (is_multi_nvme_candidate_config(config)
                    || is_display_pci_candidate_config(config))
        },
    )?
    .load_firmware(image, entry_offset)
}

#[cfg(test)]
mod secure_boot_pcr7_tests;

#[cfg(test)]
mod tcg_log_replay_tests;

#[cfg(test)]
mod failure_smoke_tests;

#[cfg(test)]
mod tests {
    mod audio_board;
    mod nic_board;
    mod pci_intx_table;
    mod single_step_trap;
    mod xhci_board;
    mod xhci_smp;
    use super::*;
    use crate::{
        ACPI_PM_TMR_BLK, ACPI_PM1_CNT_SCI_EN, ACPI_PM1_CNT_SLP_EN, ACPI_PM1A_CNT_BLK,
        ACPI_PM1A_EVT_BLK, ACPI_RESET_REG, ACPI_RESET_VALUE, ACPI_SLP_TYP_S5, DeviceError,
        PCI_CONF1_BASE_PORT, PCI_CONF1_PORT_BYTES, Type0Config,
    };
    use od_isa::memory::ArchitecturalFault;

    #[test]
    #[ignore = "requires a locally built firmware ROM and TPM absence probe ESP"]
    fn firmware_boot_continues_after_tpm_startup_failure() {
        let rom =
            std::fs::read(std::env::var_os("OD_TPM_FAILURE_ROM").expect("OD_TPM_FAILURE_ROM"))
                .unwrap();
        let esp =
            std::fs::read(std::env::var_os("OD_TPM_FAILURE_ESP").expect("OD_TPM_FAILURE_ESP"))
                .unwrap();
        let setup = NvramDevice::with_secure_boot_keys(crate::SecureBootKeys::SetupMode)
            .unwrap()
            .nvram_snapshot();
        let config = FirmwareBoardConfig {
            acpi_pm: true,
            acpi_tables: true,
            nvme: vec![NvmeConfig::default()],
            nvram: Some(NvramConfig::Snapshot(setup)),
            tpm: Some(TpmConfig {
                entropy: vec![0x55; 48],
                snapshot: None,
            }),
            ..FirmwareBoardConfig::default()
        };
        let mut board = load_firmware_image(&rom, &config).unwrap();
        board.tpm.as_ref().unwrap().fail_startup();
        board
            .nvme()
            .unwrap()
            .attach_backend(Box::new(crate::InMemoryBackend::from_bytes(esp).unwrap()))
            .unwrap();
        let report = board.run_boot(20_000_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        let serial = String::from_utf8_lossy(&report.com1);
        assert_eq!(
            serial
                .matches("OD-FW TPM unavailable: TPM2_Startup returned TPM_RC_FAILURE\r\n")
                .count(),
            1,
            "{serial}"
        );
        assert!(
            serial.ends_with(concat!(
                "OD-UEFI TPM unavailable: no TCG2 protocol or final events\r\n",
                "OD-FW no bootable option\r\n",
                "OD-FW STOP code=0x21 detail=0x0000000000000001\r\n",
            )),
            "{serial}"
        );
        let acpi = board.read_acpi_reservations().unwrap();
        assert!(acpi.starts_with(b"RSD PTR "));
        assert!(acpi.windows(4).any(|bytes| bytes == b"FACP"));
        for hidden in [b"TPM2".as_slice(), b"TPM0", b"MSFT0101"] {
            assert!(!acpi.windows(hidden.len()).any(|bytes| bytes == hidden));
        }
        let crb = |offset| GuestPhysicalAddress::new(TPM_CRB_BASE + offset);
        let bus = board.bus_mut();
        assert_eq!(bus.read_physical(crb(0x0c), AccessWidth::Dword).unwrap(), 0);
        bus.write_physical(crb(0x08), AccessWidth::Dword, 1, |_| {})
            .unwrap();
        assert_eq!(bus.read_physical(crb(0x44), AccessWidth::Dword).unwrap(), 2);
        bus.write_physical(crb(0x08), AccessWidth::Dword, 2, |_| {})
            .unwrap();
        println!(
            "TPM absent after {} instructions, {} quanta",
            report.retired, report.quanta
        );
    }

    // Independent reference for `reference_config()`, generated by a separate
    // script straight from the tables of FIRMWARE_BOOT.md sections 2, 4 and 6
    // (12 regions, `N = 91`, total_size 0x370).
    const REFERENCE_HANDOFF_HEX: &str = concat!(
        "4f4448414e444f4601000000a000000070030000544ffedf000000000100000000ca9a3b000000000100000000000000",
        "a00000000c00000020000000200200000700000030000000101112131415161718191a1b1c1d1e1f0700000000000000",
        "4f442d303030310000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        "00000000000000000000000000000000010000000000000000000000000000000000100000000000ffffffff00000000",
        "070000000000000000001000000000000000010000000000ffffffff0000000008000000000000000000110000000000",
        "0000040000000000ffffffff000000000100000000000000000015000000000000000b0000000000ffffffff00000000",
        "090000000000000000002000000000000000400000000000ffffffff000000000a000000000000000000600000000000",
        "00b0050000000000ffffffff00000000010000000000000000b065000000000000509a0700000000ffffffff00000000",
        "0600000000000000000000f800000000000040020000000003000000000000000300000000000000000000fc00000000",
        "0010000000000000030000000000000003000000000000000000c0fe0000000000100000000000000200000000000000",
        "03000000000000000000e0fe000000000010000000000000010000000000000004000000000000000000c0ff00000000",
        "0000400000000000ffffffff000000000100000003000000f80300000000000008000000000000000400000000000000",
        "0100000000000000000000000000000002000000010000000000e0fe000000000010000000000000ffffffff00000000",
        "0000000000000000000000000000000003000000010000000000c0fe000000000010000000000000ffffffff00000000",
        "000000000000000000000000000000000400000001000000000000fc000000000010000000000000ffffffff00000000",
        "00000000000000000000000000000000050000000000000000000000000000000000000000000000ffffffff00000000",
        "00000000000000000000000000000000060000000000000000000000000000000000000000000000ffffffff00000000",
        "00000000000000000000000000000000070000000000000000000000000000000000000000000000ffffffff00000000",
        "00000000000000000000000000000000"
    );

    fn reference_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            system_uuid: std::array::from_fn(|index| 0x10 + index as u8),
            serial: b"OD-0001".to_vec(),
            ..FirmwareBoardConfig::default()
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A valid `ODFWIMG1` image whose code starts at `entry_offset = 0x40`.
    fn test_image(code: &[u8], patches: &[(usize, &[u8])]) -> Vec<u8> {
        let mut image = vec![0u8; FIRMWARE_IMAGE_BYTES];
        image[..8].copy_from_slice(IMAGE_MAGIC);
        image[0x08..0x0C].copy_from_slice(&1u32.to_le_bytes());
        image[0x0C..0x10].copy_from_slice(&0x40u32.to_le_bytes());
        image[0x10..0x18].copy_from_slice(&(FIRMWARE_IMAGE_BYTES as u64).to_le_bytes());
        image[0x18..0x20].copy_from_slice(&FIRMWARE_LINK_BASE.to_le_bytes());
        image[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        image[0x28..0x2A].copy_from_slice(&1u16.to_le_bytes());
        image[0x40..0x40 + code.len()].copy_from_slice(code);
        for (offset, bytes) in patches {
            image[*offset..*offset + bytes.len()].copy_from_slice(bytes);
        }
        seal(&mut image);
        image
    }

    fn seal(image: &mut [u8]) {
        image[IMAGE_CRC_OFFSET..IMAGE_CRC_OFFSET + 4].copy_from_slice(&[0; 4]);
        let crc = crc32_ieee(&[image]);
        image[IMAGE_CRC_OFFSET..IMAGE_CRC_OFFSET + 4].copy_from_slice(&crc.to_le_bytes());
    }

    fn hlt_image() -> Vec<u8> {
        test_image(&[0xf4], &[])
    }

    fn smp_image(mut image: Vec<u8>) -> Vec<u8> {
        image[0x2A..0x2C].copy_from_slice(&HANDOFF_MINOR_COM2.to_le_bytes());
        seal(&mut image);
        image
    }

    fn load(image: &[u8]) -> LoadedFirmwareBoard {
        load_firmware_image(image, &reference_config()).unwrap()
    }

    #[test]
    fn crc32_matches_the_contract_check_value() {
        assert_eq!(crc32_ieee(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32_ieee(&[b"1234", b"56789"]), 0xCBF4_3926);
    }

    #[test]
    fn handoff_block_is_byte_identical_to_the_reference() {
        let mut board = load(&hlt_image());
        assert_eq!(hex(board.handoff_block()), REFERENCE_HANDOFF_HEX);
        assert_eq!(le_u32(board.handoff_block(), 0x1C).unwrap(), 1);
        assert_eq!(board.boot_page_table_bytes(), 91 * 4096);
        // The guest sees exactly these bytes at GPA 0x0010_0000.
        let mut ram = vec![0u8; board.handoff_block().len()];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(FIRMWARE_HANDOFF_GPA), &mut ram)
            .unwrap();
        assert_eq!(ram, board.handoff_block());
    }

    #[test]
    fn smp_handoff_v1_17_records_the_configured_cpu_count() {
        let max_minor = HANDOFF_MINOR_COM2;
        let image = test_image(&[0xf4], &[(0x2A, &max_minor.to_le_bytes())]);
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..reference_config()
        };
        let board = load_firmware_image(&image, &config).unwrap();
        let handoff = board.handoff_block();
        assert_eq!(le_u16(handoff, 0x0A).unwrap(), HANDOFF_MINOR_SMP);
        assert_eq!(le_u32(handoff, 0x1C).unwrap(), 2);
        assert!(crc_is_valid(handoff));
    }

    #[test]
    fn merged_handoff_minor_admission_disambiguates_smp_com2_and_multi_nvme() {
        let two_cpu = FirmwareBoardConfig {
            vcpu_count: 2,
            ..reference_config()
        };
        for old_minor in [17u16, 18] {
            let image = test_image(&[0xf4], &[(0x2A, &old_minor.to_le_bytes())]);
            assert!(matches!(
                load_firmware_image(&image, &two_cpu),
                Err(FirmwareBoardError::ImageHeader {
                    field: "handoff_minor_max",
                    value,
                }) if value == u64::from(old_minor)
            ));
        }

        let com2 = FirmwareBoardConfig {
            agent_channel: true,
            ..reference_config()
        };
        for old_minor in [17u16, 18] {
            let image = test_image(&[0xf4], &[(0x2A, &old_minor.to_le_bytes())]);
            assert!(matches!(
                load_firmware_image(&image, &com2),
                Err(FirmwareBoardError::ImageHeader {
                    field: "handoff_minor_max",
                    value,
                }) if value == u64::from(old_minor)
            ));
        }

        let mut second_nvme = NvmeConfig::default();
        second_nvme.serial[0] = b'X';
        second_nvme.subsystem_uuid[0] ^= 1;
        second_nvme.namespace_uuid[0] ^= 1;
        let combinations = [
            (two_cpu, HANDOFF_MINOR_COM2, HANDOFF_MINOR_SMP, 2, true),
            (com2, HANDOFF_MINOR_COM2, HANDOFF_MINOR_COM2, 1, true),
            (
                FirmwareBoardConfig {
                    vcpu_count: 2,
                    agent_channel: true,
                    ..reference_config()
                },
                HANDOFF_MINOR_COM2,
                HANDOFF_MINOR_COM2,
                2,
                true,
            ),
            (
                FirmwareBoardConfig {
                    nvme: vec![NvmeConfig::default(), second_nvme],
                    vcpu_count: 2,
                    ..reference_config()
                },
                HANDOFF_MINOR_MULTI_NVME,
                HANDOFF_MINOR_MULTI_NVME,
                2,
                false,
            ),
        ];
        for (config, image_minor, handoff_minor, cpu_count, load_board) in combinations {
            let image = test_image(&[0xf4], &[(0x2A, &image_minor.to_le_bytes())]);
            let handoff = if load_board {
                load_firmware_image(&image, &config)
                    .unwrap()
                    .handoff_block()
                    .to_vec()
            } else {
                firmware_handoff_block(&config).unwrap()
            };
            assert_eq!(le_u16(&handoff, 0x0A), Ok(handoff_minor));
            assert_eq!(le_u32(&handoff, 0x1C), Ok(cpu_count));
        }
    }

    #[test]
    fn smp_handoff_keeps_nvram_capabilities_independent_of_cpu_count() {
        use od_uefi_security::protected::{Flags, HEADER_BYTES, Image};

        let protected_snapshot = |secure_boot_disabled| {
            let mut store = [0; HEADER_BYTES];
            Image::write_header(
                &mut store,
                Flags {
                    secure_boot_disabled,
                    vendor_keys_modified: false,
                },
            )
            .unwrap();
            NvramDevice::with_protected_store(&store)
                .unwrap()
                .nvram_snapshot()
        };
        let protected_enabled = protected_snapshot(false);
        let protected_disabled = protected_snapshot(true);

        for vcpu_count in [1, 2] {
            let max_minor = if vcpu_count == 1 {
                HANDOFF_MINOR_PKCS7
            } else {
                HANDOFF_MINOR_COM2
            };
            let image = test_image(&[0xf4], &[(0x2A, &max_minor.to_le_bytes())]);
            for profile in 0..4 {
                let nvram = match profile {
                    0 => None,
                    1 => Some(NvramConfig::Empty),
                    2 => Some(NvramConfig::Snapshot(protected_enabled.clone())),
                    3 => Some(NvramConfig::Snapshot(protected_disabled.clone())),
                    _ => unreachable!(),
                };
                let config = FirmwareBoardConfig {
                    vcpu_count,
                    nvram,
                    ..reference_config()
                };
                let board = load_firmware_image(&image, &config).unwrap();
                let handoff = board.handoff_block();
                let expected_minor = if vcpu_count == 2 {
                    HANDOFF_MINOR_SMP
                } else {
                    [
                        0,
                        HANDOFF_MINOR_NVRAM,
                        HANDOFF_MINOR_PKCS7,
                        HANDOFF_MINOR_PROTECTED_NVRAM,
                    ][profile]
                };
                assert_eq!(le_u16(handoff, 0x0A).unwrap(), expected_minor);
                assert_eq!(le_u32(handoff, 0x1C).unwrap(), vcpu_count as u32);
                let nvram_at =
                    le_u32(handoff, 0x3C).unwrap() as usize + DEV_NVRAM * DEVICE_ENTRY_BYTES;
                let expected_param0 = if profile >= 2 { 2 } else { 0 };
                let expected_param1 = if vcpu_count == 2 && profile == 2 {
                    HANDOFF_NVRAM_FLAG_SECURE_BOOT | HANDOFF_NVRAM_FLAG_PKCS7_VERIFY
                } else {
                    0
                };
                if profile == 0 {
                    assert_eq!(le_u32(handoff, nvram_at).unwrap(), DEVICE_CODE_NVRAM);
                    assert_eq!(le_u32(handoff, nvram_at + 4).unwrap(), 0);
                } else {
                    assert_eq!(le_u32(handoff, nvram_at + 4).unwrap(), DEVICE_PRESENT);
                    assert_eq!(le_u64(handoff, nvram_at + 0x20).unwrap(), expected_param0);
                    assert_eq!(le_u64(handoff, nvram_at + 0x28).unwrap(), expected_param1);
                }
                if vcpu_count == 2 && profile == 2 {
                    let parsed =
                        od_firmware::handoff::Handoff::parse_for_boot(handoff, HANDOFF_MINOR_SMP)
                            .unwrap();
                    assert!(parsed.enforces_secure_boot());
                    assert!(parsed.supports_pkcs7_verify());
                }
                assert!(crc_is_valid(handoff));
            }
        }
        let protected_board = FirmwareBoardConfig {
            vcpu_count: 2,
            nvram: Some(NvramConfig::Snapshot(protected_enabled)),
            ..reference_config()
        };
        assert!(matches!(
            assemble_board(&protected_board, PciEcam::new(), None, None),
            Err(FirmwareBoardError::Nvram(
                NvramContentsError::ProtectionRequiresFirmware
            ))
        ));
    }

    #[test]
    fn entry_state_follows_the_contract() {
        let board = load(&hlt_image());
        let state = board.state();
        assert_eq!(state.rip, 0x0020_0040);
        assert_eq!(state.cr0, Some(0x8001_0033));
        assert_eq!(state.cr4, Some(0x20));
        assert_eq!(state.cr3, None);
        assert_eq!(board.cr3(), 0x0060_0000);
        assert_eq!(board.efer(), 0xd00);
        assert_eq!(state.rflags, 2);
        assert_eq!(state.gpr[Register::Rsp as usize], 0x0015_0000);
        assert_eq!(state.gpr[Register::Rdi as usize], 0x0010_0000);
        for (index, value) in state.gpr.iter().enumerate() {
            if index != Register::Rsp as usize && index != Register::Rdi as usize {
                assert_eq!(*value, 0, "gpr {index}");
            }
        }
        assert_eq!(state.activity, Some(CpuActivity::Running));
        assert_eq!(state.sti_shadow, Some(StiShadow::Clear));
    }

    /// S6-32: one execution-mode switch, on the board; the board starts interleaved and the
    /// switch reaches the memory the vCPU adapters share.
    #[test]
    fn the_board_has_one_execution_mode_switch_and_starts_interleaved() {
        let mut board = load(&hlt_image());
        assert_eq!(board.execution_mode(), crate::ExecutionMode::Interleaved);
        assert_eq!(
            board.bus.physical_memory().execution_mode(),
            crate::ExecutionMode::Interleaved
        );
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        assert_eq!(board.execution_mode(), crate::ExecutionMode::Parallel);
        assert_eq!(
            board.bus.physical_memory().execution_mode(),
            crate::ExecutionMode::Parallel
        );
        board.set_execution_mode(crate::ExecutionMode::Interleaved);
        assert_eq!(board.execution_mode(), crate::ExecutionMode::Interleaved);
    }

    #[test]
    fn board_has_exactly_one_vcpu_with_index_zero_and_state_is_read_through_it() {
        let mut board = load(&hlt_image());
        assert_eq!(board.vcpus.len(), 1);
        assert_eq!(board.vcpus[0].index, 0);
        assert_eq!(board.vcpus[0].guest_efer, FIRMWARE_EFER);
        assert_eq!(board.guest_efer(), FIRMWARE_EFER);
        assert_eq!(board.vcpus[0].guest_cr2, None);
        assert_eq!(board.vcpus[0].guest_fp, GuestFpState::initial());
        // The public accessors read and write element 0.
        assert!(std::ptr::eq(board.state(), &board.vcpus[0].state));
        board.set_guest_lstar(0x1234);
        assert_eq!(board.vcpus[0].guest_lstar, 0x1234);
        board.state_mut().rip = 0x55;
        assert_eq!(board.vcpus[0].state.rip, 0x55);
    }

    #[test]
    fn map_regions_are_disjoint_and_the_handoff_table_covers_exactly_the_map() {
        for (ram_bytes, second_screen) in [
            (FIRMWARE_MIN_RAM_BYTES, false),
            (FIRMWARE_MIN_RAM_BYTES, true),
            (4 << 30, true),
            (FIRMWARE_MAX_RAM_BYTES, true),
        ] {
            let config = FirmwareBoardConfig {
                ram_bytes,
                second_screen,
                ..FirmwareBoardConfig::default()
            };
            let devices = board_devices(false, false, false, true);
            // `MachineMemoryMap::new` itself rejects overlaps and width overflow.
            let map = board_map(&config, &devices).unwrap();
            let table_bytes = boot_page_table_count(&map) * PAGE;
            let table = handoff_regions(&map, &devices, table_bytes);
            assert!(table.len() <= MAX_REGIONS);
            for pair in table.windows(2) {
                assert!(pair[0].base + pair[0].length <= pair[1].base, "{pair:?}");
            }
            // Merge adjacent handoff entries per map region and compare.
            for region in map.regions() {
                let start = region.range.start().get();
                let end = start + region.range.len();
                let covered: u64 = table
                    .iter()
                    .filter(|entry| entry.base >= start && entry.base + entry.length <= end)
                    .map(|entry| entry.length)
                    .sum();
                assert_eq!(covered, end - start, "region {start:#x}");
            }
            let total: u64 = table.iter().map(|entry| entry.length).sum();
            assert_eq!(
                total,
                map.regions().iter().map(|r| r.range.len()).sum::<u64>()
            );
            let low_ram_end = map
                .regions()
                .iter()
                .filter(|r| r.kind == MemoryRegionKind::Ram && r.range.start().get() == 0)
                .map(|r| r.range.len())
                .next()
                .unwrap();
            assert!(low_ram_end <= 0xF400_0000);
            assert!(
                FIRMWARE_BOOT_PAGE_TABLES_GPA + table_bytes <= low_ram_end,
                "boot tables fit in low RAM"
            );
            // Windows of FIRMWARE_BOOT.md section 15 never intersect.
            for entry in &table {
                if entry.kind == REGION_ROM {
                    assert_eq!(entry.base + entry.length, 1 << 32);
                }
                if entry.kind == REGION_RAM && entry.base < (1 << 32) {
                    assert!(entry.base + entry.length <= 0xF400_0000);
                }
            }
        }
    }

    #[test]
    fn page_table_count_matches_the_documented_values() {
        // FIRMWARE_BOOT.md section 4: both screens, NVRAM and TPM CRB present.
        let count = |ram_bytes: u64| {
            let low_end = ram_bytes.min(FIRMWARE_LOW_RAM_LIMIT);
            let mut specs = vec![MemoryRegionSpec::new(
                range(0, low_end).unwrap(),
                MemoryRegionKind::Ram,
            )];
            if ram_bytes > low_end {
                specs.push(MemoryRegionSpec::new(
                    range(FIRMWARE_HIGH_RAM_BASE, ram_bytes - low_end).unwrap(),
                    MemoryRegionKind::Ram,
                ));
            }
            for (base, len, kind) in [
                (0xF400_0000, 0x0240_0000, MemoryRegionKind::Framebuffer),
                (0xF800_0000, 0x0240_0000, MemoryRegionKind::Framebuffer),
                (0xFC00_0000, 0x1000, MemoryRegionKind::Mmio),
                (0xFEC0_0000, 0x1000, MemoryRegionKind::Mmio),
                (0xFED4_0000, 0x5000, MemoryRegionKind::Mmio),
                (0xFEE0_0000, 0x1000, MemoryRegionKind::Mmio),
                (0xFF00_0000, 0x4_1000, MemoryRegionKind::Mmio),
                (0xFFC0_0000, 0x40_0000, MemoryRegionKind::Rom),
            ] {
                specs.push(MemoryRegionSpec::new(range(base, len).unwrap(), kind));
            }
            boot_page_table_count(&MachineMemoryMap::new(36, specs).unwrap())
        };
        assert_eq!(count(128 << 20), 110);
        assert_eq!(count(4 << 30), 2097);
        assert_eq!(count(FIRMWARE_MAX_RAM_BYTES), 32780);
    }

    #[test]
    fn boot_tables_are_4k_identity_with_the_documented_leaf_flags() {
        let mut board = load(&hlt_image());
        let mut read = |address: u64| {
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(address), AccessWidth::Qword)
                .unwrap()
        };
        // Walk: only present, non-PS entries; return the leaf (None if not present).
        let mut walk = |address: u64| {
            let mut table = FIRMWARE_BOOT_PAGE_TABLES_GPA;
            for shift in [39u32, 30, 21, 12] {
                let entry = read(table + ((address >> shift) & 511) * 8);
                if entry & 1 == 0 {
                    return None;
                }
                if shift == 12 {
                    return Some(entry);
                }
                assert_eq!(entry & !0x000f_ffff_ffff_f000, 0x3, "intermediate P|RW");
                table = entry & 0x000f_ffff_ffff_f000;
            }
            unreachable!()
        };
        assert_eq!(walk(0x0020_0000), Some(0x0020_0000 | 0x3));
        assert_eq!(walk(0x0010_0000), Some(0x0010_0000 | 0x3));
        assert_eq!(walk(0x0800_0000 - 0x1000), Some(0x0800_0000 - 0x1000 + 0x3));
        assert_eq!(walk(0x0800_0000), None, "hole above RAM");
        assert_eq!(walk(0xF800_0000), Some(0xF800_0000 | 0x3 | NX));
        assert_eq!(walk(0xFC00_0000), Some(0xFC00_0000 | 0x3 | NX));
        assert_eq!(walk(0xFEC0_0000), Some(0xFEC0_0000 | 0x3 | NX));
        assert_eq!(walk(0xFEE0_0000), Some(0xFEE0_0000 | 0x3 | NX));
        assert_eq!(walk(0xFFC0_0000), Some(0xFFC0_0000 | 0x1 | NX));
        assert_eq!(walk(0xFFFF_F000), Some(0xFFFF_F000 | 0x1 | NX));
        assert_eq!(
            walk(0xFF00_0000),
            None,
            "NVRAM window is absent until S7-10"
        );
        assert_eq!(
            walk(0xF400_0000),
            None,
            "second screen absent in this config"
        );
        assert_eq!(walk(0xFED4_0000), None, "TPM CRB absent until S7-22");
    }

    #[test]
    fn rom_holds_the_image_and_the_shadow_is_a_copy() {
        let image = test_image(&[0xf4], &[(0x1234, &[0xde, 0xad, 0xbe, 0xef])]);
        let mut board = load(&image);
        let bus = board.bus_mut();
        let mut rom = vec![0u8; FIRMWARE_IMAGE_BYTES];
        bus.read_flat_bytes(GuestPhysicalAddress::new(FIRMWARE_ROM_BASE), &mut rom)
            .unwrap();
        assert!(rom == image, "ROM bytes equal the image");
        let mut shadow = vec![0u8; FIRMWARE_IMAGE_BYTES];
        bus.read_flat_bytes(GuestPhysicalAddress::new(FIRMWARE_LINK_BASE), &mut shadow)
            .unwrap();
        assert!(shadow == image, "shadow equals ROM");
        assert_eq!(
            bus.read_physical(
                GuestPhysicalAddress::new(FIRMWARE_ROM_BASE + 0x1234),
                AccessWidth::Dword
            )
            .unwrap(),
            0xefbe_adde
        );
        // Guest writes to ROM are a backend error, never silently ignored.
        for width in [AccessWidth::Byte, AccessWidth::Qword] {
            assert!(matches!(
                bus.write_physical(
                    GuestPhysicalAddress::new(FIRMWARE_ROM_BASE + 0x1234),
                    width,
                    0,
                    |_| {}
                ),
                Err(BusAccessError::Memory(MemoryAccessError::ReadOnlyRegion(
                    MemoryRegionKind::Rom
                )))
            ));
        }
        assert!(matches!(
            bus.write_flat_bytes(GuestPhysicalAddress::new(FIRMWARE_ROM_BASE), &[0], |_| {}),
            Err(BusAccessError::Memory(MemoryAccessError::ReadOnlyRegion(
                MemoryRegionKind::Rom
            )))
        ));
        assert_eq!(
            bus.read_physical(
                GuestPhysicalAddress::new(FIRMWARE_ROM_BASE + 0x1234),
                AccessWidth::Dword
            )
            .unwrap(),
            0xefbe_adde
        );
    }

    #[test]
    fn short_buffers_return_an_error_instead_of_panicking() {
        assert_eq!(le_u16(&[1, 2], 0), Ok(0x0201));
        assert_eq!(le_u32(&[1, 2, 3, 4], 0), Ok(0x0403_0201));
        assert_eq!(
            le_u32(&[1, 2, 3], 0),
            Err(FirmwareBoardError::ImageTruncated { offset: 0, len: 3 })
        );
        assert_eq!(
            le_u64(&[0; 8], 1),
            Err(FirmwareBoardError::ImageTruncated { offset: 1, len: 8 })
        );
        assert_eq!(
            le_u16(&[0; 4], usize::MAX),
            Err(FirmwareBoardError::ImageTruncated {
                offset: usize::MAX,
                len: 4
            })
        );
    }

    #[test]
    fn invalid_images_and_configs_are_rejected_before_any_guest_runs() {
        let config = FirmwareBoardConfig::default();
        let expect = |image: &[u8], error: FirmwareBoardError| {
            assert_eq!(load_firmware_image(image, &config).err(), Some(error));
        };
        expect(
            &vec![0; FIRMWARE_IMAGE_BYTES - 1],
            FirmwareBoardError::ImageSize {
                expected: FIRMWARE_IMAGE_BYTES,
                actual: FIRMWARE_IMAGE_BYTES - 1,
            },
        );
        expect(
            &vec![0; FIRMWARE_IMAGE_BYTES + 1],
            FirmwareBoardError::ImageSize {
                expected: FIRMWARE_IMAGE_BYTES,
                actual: FIRMWARE_IMAGE_BYTES + 1,
            },
        );
        let field = |image: Vec<u8>, name: &'static str| {
            let mut image = image;
            seal(&mut image);
            match load_firmware_image(&image, &config).err() {
                Some(FirmwareBoardError::ImageHeader { field, .. }) => assert_eq!(field, name),
                other => panic!("{name}: {other:?}"),
            }
        };
        let mutate = |offset: usize, bytes: &[u8]| {
            let mut image = hlt_image();
            image[offset..offset + bytes.len()].copy_from_slice(bytes);
            image
        };
        field(mutate(0, b"ODFWIMG2"), "magic");
        field(mutate(0x08, &2u32.to_le_bytes()), "format_version");
        field(mutate(0x0C, &0x80u32.to_le_bytes()), "header_size");
        field(mutate(0x10, &0x1000u64.to_le_bytes()), "image_size");
        field(mutate(0x18, &0x0030_0000u64.to_le_bytes()), "link_base");
        field(mutate(0x20, &0x3fu64.to_le_bytes()), "entry_offset");
        field(
            mutate(0x20, &(FIRMWARE_IMAGE_BYTES as u64).to_le_bytes()),
            "entry_offset",
        );
        field(mutate(0x28, &2u16.to_le_bytes()), "handoff_major");
        field(mutate(0x2C, &1u32.to_le_bytes()), "flags");
        field(mutate(0x3F, &[1]), "reserved");
        // CRC mismatch: corrupt a payload byte without resealing.
        let mut corrupt = hlt_image();
        corrupt[0x1000] ^= 1;
        assert!(matches!(
            load_firmware_image(&corrupt, &config).err(),
            Some(FirmwareBoardError::ImageCrc { .. })
        ));
        let bad_config = |config: FirmwareBoardConfig| {
            assert!(matches!(
                load_firmware_image(&hlt_image(), &config).err(),
                Some(FirmwareBoardError::Config(_))
            ));
        };
        bad_config(FirmwareBoardConfig {
            ram_bytes: 127 << 20,
            ..FirmwareBoardConfig::default()
        });
        bad_config(FirmwareBoardConfig {
            ram_bytes: (128 << 20) + 0x1000,
            ..FirmwareBoardConfig::default()
        });
        bad_config(FirmwareBoardConfig {
            ram_bytes: FIRMWARE_MAX_RAM_BYTES + (2 << 20),
            ..FirmwareBoardConfig::default()
        });
        bad_config(FirmwareBoardConfig {
            tsc_hz: 0,
            ..FirmwareBoardConfig::default()
        });
        bad_config(FirmwareBoardConfig {
            serial: vec![b'x'; 65],
            ..FirmwareBoardConfig::default()
        });
        bad_config(FirmwareBoardConfig {
            serial: vec![0x7f],
            ..FirmwareBoardConfig::default()
        });
    }

    #[test]
    fn instruction_fetch_from_rom_is_a_page_fault_by_nx() {
        let mut board = load(&hlt_image());
        board.state_mut().rip = FIRMWARE_ROM_BASE + 0x40;
        let report = board.run(1, || false, |_| {});
        assert_eq!(report.instructions_executed, 0);
        assert_eq!(
            report.exit,
            PagedProbeExit::Fault(ArchitecturalFault {
                vector: 14,
                error_code: Some(0x11),
                linear_address: Some(FIRMWARE_ROM_BASE + 0x40),
            })
        );
        assert!(report.memory_error.is_none(), "not a backend error");
        assert!(report.page_fault.is_some());
    }

    #[test]
    fn shadow_image_runs_and_com1_bytes_reach_the_transcript_across_quanta() {
        // MOV RAX,[RBX]; OUT DX,AL x3; HLT. The registers are test-seeded
        // because the entry contract zeroes every GPR except RSP and RDI.
        let image = test_image(
            &[0x48, 0x8b, 0x03, 0xee, 0xee, 0xee, 0xf4],
            &[(0x100, b"X\0\0\0\0\0\0\0")],
        );
        let mut board = load(&image);
        board.state_mut().gpr[Register::Rbx as usize] = FIRMWARE_LINK_BASE + 0x100;
        board.state_mut().gpr[Register::Rdx as usize] = u64::from(FIRMWARE_COM1_PORT);
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 5);
        assert_eq!(report.quanta, 4, "one quantum per THR write plus the HLT");
        assert_eq!(report.com1, b"XXX");
        assert_eq!(report.virtual_ns, 5, "retired * 1 ns");
        assert_eq!(report.tsc_hz, 1_000_000_000);
        assert_eq!(board.clock().now_ns(), 5);
    }

    #[test]
    fn boot_observer_counts_before_fetch_across_quantum_boundaries() {
        let image = out_byte_image(FIRMWARE_COM1_PORT, b'X');
        let mut board = load(&image);
        let entry = board.state().rip;
        let mut samples = Vec::new();
        let observed = board
            .run_boot_observed(4, |rip, retired, quanta| {
                samples.push((rip, retired, quanta))
            })
            .unwrap();
        assert_eq!(
            samples,
            [
                (entry, 0, 0),
                (entry + 2, 1, 0),
                (entry + 6, 2, 0),
                (entry + 7, 3, 1),
            ]
        );
        assert_eq!(observed.com1, b"X");
        assert_eq!(observed, load(&image).run_boot(4).unwrap());

        let mut board = load(&image);
        assert_eq!(
            board
                .run_boot_observed(0, |_, _, _| panic!("zero budget"))
                .unwrap()
                .retired,
            0
        );
    }

    #[test]
    fn budget_exhaustion_is_reported_and_time_still_advances() {
        // Endless `OUT DX,AL` loop is not expressible; use a two-OUT image and a budget of 2.
        let image = test_image(
            &[0x48, 0x8b, 0x03, 0xee, 0xee, 0xf4],
            &[(0x100, b"Y\0\0\0\0\0\0\0")],
        );
        let mut board = load(&image);
        board.state_mut().gpr[Register::Rbx as usize] = FIRMWARE_LINK_BASE + 0x100;
        board.state_mut().gpr[Register::Rdx as usize] = u64::from(FIRMWARE_COM1_PORT);
        let report = board.run_boot(2).unwrap();
        assert_eq!(report.exit, PagedProbeExit::BudgetExhausted);
        assert_eq!(report.retired, 2);
        assert_eq!(report.com1, b"Y");
        assert_eq!(report.virtual_ns, 2);
    }

    /// S7-03: the base paged probe admits `MOV r8,imm8` (`B0+r ib`) and
    /// `66 MOV r16,imm16` (`66 B8+r iw`), so the smoke image can set AL and DX
    /// itself from the all-zero GPR entry state and print `X` on COM1.
    #[test]
    fn com1_bytes_survive_a_failed_run() {
        // OUT DX,AL; HLT: the byte is recorded, then the clock overflows.
        let mut board = load(&test_image(&[0xee, 0xf4], &[]));
        board.state_mut().gpr[Register::Rax as usize] = u64::from(b'Z');
        board.state_mut().gpr[Register::Rdx as usize] = u64::from(FIRMWARE_COM1_PORT);
        board.advance_time_ns(u64::MAX).unwrap();
        assert!(matches!(
            board.run_boot(100),
            Err(FirmwareBoardError::Clock(_))
        ));
        assert_eq!(board.com1_transcript(), b"Z");
    }

    #[test]
    fn smoke_code_writes_x_to_com1_with_zero_gprs_at_entry() {
        let image = test_image(&[0xb0, b'X', 0x66, 0xba, 0xf8, 0x03, 0xee, 0xf4], &[]);
        let mut board = load(&image);
        for (index, value) in board.state().gpr.iter().enumerate() {
            if index != Register::Rsp as usize && index != Register::Rdi as usize {
                assert_eq!(*value, 0, "gpr {index} must be zero at entry");
            }
        }
        let report = board.run_boot(10).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 4);
        assert_eq!(report.com1, b"X");
        assert_eq!(report.virtual_ns, 4);
    }

    #[test]
    fn run_boot_selects_the_narrow_handoff_cpu_profile() {
        // MOV ECX,4; CALL rel32 to HLT, skipping the return-site NOP.
        let image = test_image(&[0xb9, 4, 0, 0, 0, 0xe8, 1, 0, 0, 0, 0x90, 0xf4], &[]);
        let mut board = load(&image);

        let diagnostic = board.run(1, || false, |_| {});
        assert_eq!(
            diagnostic.exit,
            PagedProbeExit::Unsupported { opcode: 0xb9 }
        );
        assert_eq!(diagnostic.instructions_executed, 0);

        let report = board.run_boot(3).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 3);
        assert_eq!(board.state().gpr[Register::Rcx as usize], 4);
        assert_eq!(board.state().rip, FIRMWARE_LINK_BASE + 0x4c);
        assert_eq!(
            board.state().gpr[Register::Rsp as usize],
            FIRMWARE_BOOT_STACK_TOP - 8
        );
    }

    fn firmware_cr3_test_image(root: u64, next: u8) -> Vec<u8> {
        let mut code = [0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0x0f, 0x22, 0xd8, next];
        code[2..10].copy_from_slice(&root.to_le_bytes());
        test_image(&code, &[])
    }

    #[test]
    fn firmware_mov_cr3_changes_the_next_fetch_in_whole_and_split_quanta() {
        const ROOT: u64 = 0x15_0000;
        const CODE_PAGE: u64 = ROOT + 0x4000;
        let image = firmware_cr3_test_image(ROOT, 0xcc);
        for split in [false, true] {
            let mut board = load(&image);
            for (address, value) in [
                (ROOT, (ROOT + 0x1000) | 3),
                (ROOT + 0x1000, (ROOT + 0x2000) | 3),
                (ROOT + 0x2000 + 8, (ROOT + 0x3000) | 3),
                (ROOT + 0x3000, CODE_PAGE | 3),
            ] {
                board
                    .bus_mut()
                    .write_physical(
                        GuestPhysicalAddress::new(address),
                        crate::AccessWidth::Qword,
                        value,
                        |_| {},
                    )
                    .unwrap();
            }
            board
                .bus_mut()
                .write_physical(
                    GuestPhysicalAddress::new(CODE_PAGE + 0x4d),
                    crate::AccessWidth::Byte,
                    0xf4,
                    |_| {},
                )
                .unwrap();

            if split {
                let first = board.run_boot(2).unwrap();
                assert_eq!(first.exit, PagedProbeExit::BudgetExhausted);
                assert_eq!(first.retired, 2);
                assert_eq!(board.state().rip, FIRMWARE_LINK_BASE + 0x4d);
                assert_eq!(board.cr3(), ROOT);
                assert_eq!(board.state().cr3, Some(ROOT));
            }
            let halted = board.run_boot(if split { 1 } else { 3 }).unwrap();
            assert_eq!(halted.exit, PagedProbeExit::Halted);
            assert_eq!(halted.retired, if split { 1 } else { 3 });
            assert_eq!(board.state().rip, FIRMWARE_LINK_BASE + 0x4e);
            assert_eq!(board.cr3(), ROOT);
            assert_eq!(board.state().cr3, Some(ROOT));
        }
    }

    #[test]
    fn firmware_mov_cr3_commits_only_a_valid_write_and_keeps_it_on_a_later_fault() {
        let mut board = load(&firmware_cr3_test_image(1 << 36, 0xf4));
        let boot_root = board.cr3();
        let invalid = board.run_boot(3).unwrap();
        assert_eq!(invalid.retired, 1);
        assert_eq!(board.state().rip, FIRMWARE_LINK_BASE + 0x4a);
        assert_eq!(
            invalid.exit,
            PagedProbeExit::Fault(ArchitecturalFault {
                vector: 13,
                error_code: Some(0),
                linear_address: None,
            })
        );
        assert_eq!(board.state().cr3, None);
        assert_eq!(board.cr3(), boot_root);

        let mut board = load(&firmware_cr3_test_image(boot_root, 0xf4));
        assert_eq!(board.run_boot(3).unwrap().exit, PagedProbeExit::Halted);
        assert_eq!(board.state().cr3, Some(boot_root));

        const EMPTY_ROOT: u64 = 0x16_0000;
        let mut board = load(&firmware_cr3_test_image(EMPTY_ROOT, 0xf4));
        let faulted = board.run_boot(3).unwrap();
        assert_eq!(faulted.retired, 2);
        assert_eq!(board.state().rip, FIRMWARE_LINK_BASE + 0x4d);
        let expected = ArchitecturalFault {
            vector: 14,
            error_code: Some(0x10),
            linear_address: Some(FIRMWARE_LINK_BASE + 0x4d),
        };
        assert_eq!(faulted.exit, PagedProbeExit::Fault(expected.clone()));
        let page_fault = faulted.page_fault.expect("tracked fetch fault");
        assert_eq!(page_fault.fault(), &expected);
        assert_eq!(page_fault.access(), od_isa::AccessKind::Fetch);
        assert_eq!(board.state().cr3, Some(EMPTY_ROOT));
        assert_eq!(board.cr3(), EMPTY_ROOT);
    }

    #[test]
    fn second_screen_adds_a_framebuffer_region_and_still_builds_the_bus() {
        let config = FirmwareBoardConfig {
            second_screen: true,
            ..reference_config()
        };
        let board = load_firmware_image(&hlt_image(), &config).unwrap();
        let block = board.handoff_block();
        assert_eq!(
            le_u32(block, 0x34).unwrap(),
            13,
            "13 regions with two screens"
        );
        assert_eq!(le_u32(block, 0x3C).unwrap(), 0xA0 + 32 * 13);
        let region = |index: usize| &block[0xA0 + 32 * index..0xA0 + 32 * (index + 1)];
        let framebuffers: Vec<(u64, u32)> = (0..13)
            .filter(|&i| le_u32(region(i), 0).unwrap() == REGION_FRAMEBUFFER)
            .map(|i| (le_u64(region(i), 8).unwrap(), le_u32(region(i), 4).unwrap()))
            .collect();
        assert_eq!(
            framebuffers,
            vec![(0xF400_0000, 1), (0xF800_0000, 0)],
            "attrs carry the screen number"
        );
    }

    fn nvme_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            nvme: vec![NvmeConfig::default()],
            ..reference_config()
        }
    }

    /// An image that declares support for handoff minor 1.
    fn nvme_image(code: &[u8]) -> Vec<u8> {
        test_image(code, &[(0x2A, &1u16.to_le_bytes())])
    }

    #[test]
    fn s5_nvme_stand_omits_display_and_keeps_fixed_nvme_slot_and_window() {
        let config = FirmwareBoardConfig::s5_nvme_stand();
        assert_eq!(config.ram_bytes, 128 << 20);
        assert!(!config.nvme.is_empty());
        assert!(config.acpi_pm);
        assert!(!config.pci_ecam && !config.acpi_tables && !config.linux_profile);
        assert!(!config.display_enabled && !config.second_screen);

        let devices = configured_board_devices(&config);
        let map = board_map(&config, &devices).unwrap();
        let window = map
            .regions()
            .iter()
            .find(|region| region.range.start().get() == NVME_MMIO_BASE)
            .expect("stand maps the fixed NVMe window");
        assert_eq!(window.range.len(), NVME_MMIO_BYTES);
        for region in map.regions() {
            if region.range.start().get() == NVME_MMIO_BASE {
                continue;
            }
            let start = region.range.start().get();
            let end = start + region.range.len();
            assert!(
                end <= NVME_MMIO_BASE || start >= NVME_MMIO_BASE + NVME_MMIO_BYTES,
                "NVMe window overlaps {region:?}"
            );
        }
        for display_range in [
            (DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES),
            (DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
            (DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
        ] {
            assert!(!map.regions().iter().any(|region| {
                region.range.start().get() == display_range.0
                    && region.range.len() == display_range.1
            }));
        }
        let nvme_start = NVME_MMIO_BASE;
        let nvme_end = NVME_MMIO_BASE + NVME_MMIO_BYTES;
        for (base, length) in [
            (u64::from(FIRMWARE_COM1_PORT), 8),
            (
                u64::from(PCI_CONF1_BASE_PORT),
                u64::from(PCI_CONF1_PORT_BYTES),
            ),
            (
                u64::from(ACPI_PM_DESCRIPTOR.base_port),
                u64::from(ACPI_PM_DESCRIPTOR.port_bytes),
            ),
        ] {
            assert!(nvme_end <= base || base + length <= nvme_start);
        }

        let board = load_firmware_image(&nvme_image(&[0xf4]), &config).unwrap();
        let handoff = board.handoff_block();
        assert_eq!(le_u32(handoff, 0x40).unwrap(), 8);
        assert_eq!(le_u32(device_entry(handoff, DEV_DISPLAY), 0).unwrap(), 4);
        assert_eq!(le_u32(device_entry(handoff, DEV_DISPLAY), 4).unwrap(), 0);
        assert_eq!(le_u64(device_entry(handoff, DEV_DISPLAY), 8).unwrap(), 0);
        assert_eq!(le_u32(device_entry(handoff, DEV_NVME_TABLE), 0).unwrap(), 8);
        assert_eq!(
            le_u64(device_entry(handoff, DEV_NVME_TABLE), 8).unwrap(),
            NVME_MMIO_BASE
        );
        assert!(!board.nvme().unwrap().is_ready());
    }

    #[test]
    fn s5_stand_without_nvme_keeps_seven_base_entries_and_default_display_is_compatible() {
        let image = nvme_image(&[0xf4]);
        let mut no_nvme = FirmwareBoardConfig::s5_nvme_stand();
        no_nvme.nvme.clear();
        let board = load_firmware_image(&image, &no_nvme).unwrap();
        assert_eq!(le_u32(board.handoff_block(), 0x40).unwrap(), 7);
        assert!(board.nvme().is_none());
        assert_eq!(
            le_u32(device_entry(board.handoff_block(), DEV_DISPLAY), 4).unwrap(),
            0
        );

        let default_board = load(&hlt_image());
        assert!(FirmwareBoardConfig::default().display_enabled);
        assert_eq!(
            le_u32(device_entry(default_board.handoff_block(), DEV_DISPLAY), 4).unwrap(),
            DEVICE_PRESENT
        );
    }

    #[test]
    fn nvme_entry_extends_the_handoff_to_v1_1_and_binds_the_window() {
        let mut board = load_firmware_image(&nvme_image(&[0xf4]), &nvme_config()).unwrap();
        let block = board.handoff_block().to_vec();
        assert_eq!(le_u16(&block, 0x0A).unwrap(), 1, "version_minor");
        assert_eq!(le_u32(&block, 0x34).unwrap(), 13, "one more MMIO region");
        assert_eq!(le_u32(&block, 0x40).unwrap(), 8, "device_count");
        let device_table = le_u32(&block, 0x3C).unwrap() as usize;
        assert_eq!(device_table, 0xA0 + 32 * 13);
        assert_eq!(
            le_u32(&block, 0x10).unwrap() as usize,
            device_table + 48 * 8
        );
        assert_eq!(block.len(), device_table + 48 * 8);
        let entry = &block[device_table + 7 * 48..device_table + 8 * 48];
        assert_eq!(le_u32(entry, 0x00).unwrap(), 8, "device code");
        assert_eq!(le_u32(entry, 0x04).unwrap(), 1, "PRESENT, MMIO");
        assert_eq!(le_u64(entry, 0x08).unwrap(), 0xFC00_1000);
        assert_eq!(le_u64(entry, 0x10).unwrap(), 0x2000);
        assert_eq!(le_u32(entry, 0x18).unwrap(), 0xFFFF_FFFF, "no IRQ route");
        assert_eq!(le_u32(entry, 0x1C).unwrap(), 0);
        // The window is an MMIO region owned by the new entry.
        let regions: Vec<&[u8]> = (0..13)
            .map(|i| &block[0xA0 + 32 * i..0xA0 + 32 * (i + 1)])
            .collect();
        let window = regions
            .iter()
            .find(|region| le_u64(region, 8).unwrap() == NVME_MMIO_BASE)
            .expect("NVMe window region");
        assert_eq!(le_u32(window, 0).unwrap(), REGION_MMIO);
        assert_eq!(le_u64(window, 0x10).unwrap(), NVME_MMIO_BYTES);
        assert_eq!(le_u32(window, 0x18).unwrap(), 7, "owner_device");
        // The block is self-consistent: CRC over the whole block with the field zeroed.
        let mut zeroed = block.clone();
        zeroed[0x14..0x18].copy_from_slice(&[0; 4]);
        assert_eq!(le_u32(&block, 0x14).unwrap(), crc32_ieee(&[&zeroed]));
        // The device is on the bus and reads CAP.MQES.
        assert!(board.nvme().is_some());
        let cap = board
            .bus_mut()
            .read_physical(
                GuestPhysicalAddress::new(NVME_MMIO_BASE),
                AccessWidth::Qword,
            )
            .unwrap();
        assert_eq!(cap & 0xFFFF, 1023);
    }

    #[test]
    fn without_the_nvme_entry_the_window_is_not_mapped() {
        let mut board = load(&hlt_image());
        assert!(board.nvme().is_none());
        assert!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(NVME_MMIO_BASE),
                    AccessWidth::Dword
                )
                .is_err()
        );
    }

    #[test]
    fn ordered_nvme_config_validates_identity_and_refuses_unimplemented_multi_board() {
        let first = NvmeConfig::default();
        let mut second = first.clone();
        second.serial[0] = b'X';
        second.subsystem_uuid[0] ^= 1;
        second.namespace_uuid[0] ^= 1;
        let mut config = FirmwareBoardConfig {
            nvme: vec![first.clone(), second.clone()],
            ..FirmwareBoardConfig::default()
        };
        assert!(validate_config(&config).is_ok());
        assert!(matches!(
            assemble_board(&config, PciEcam::new(), None, None),
            Err(FirmwareBoardError::Config(
                "multiple NVMe controllers are not implemented"
            ))
        ));
        for duplicate in 0..3 {
            let mut other = second.clone();
            match duplicate {
                0 => other.serial = first.serial,
                1 => other.subsystem_uuid = first.subsystem_uuid,
                _ => other.namespace_uuid = first.namespace_uuid,
            }
            config.nvme[1] = other;
            assert!(matches!(
                validate_config(&config),
                Err(FirmwareBoardError::Config(
                    "NVMe identities must be distinct"
                ))
            ));
        }
        config.nvme = vec![first; 5];
        assert!(matches!(
            validate_config(&config),
            Err(FirmwareBoardError::Config("at most four NVMe controllers"))
        ));
    }

    #[test]
    fn nvme_binding_creates_independent_devices_for_fixed_and_pci_profiles() {
        use crate::{BusDevice, DeviceAccess, IoSpace};
        let make = |id| {
            let mut config = NvmeConfig::default();
            config.serial[0] = b'A' + id;
            config.subsystem_uuid[0] = id + 1;
            config.namespace_uuid[0] = id + 1;
            config
        };
        for pci_profile in [false, true] {
            let config = FirmwareBoardConfig {
                nvme: (0..3).map(make).collect(),
                nvme_pci: pci_profile,
                linux_profile: pci_profile,
                pci_ecam: pci_profile,
                acpi_pm: pci_profile,
                acpi_tables: pci_profile,
                ..FirmwareBoardConfig::default()
            };
            validate_config(&config).unwrap();
            let entries = configured_board_devices(&config);
            let lapic = LocalApic::new().handle();
            let mut pci = PciEcam::new();
            let mut devices = Vec::new();
            let mut bindings = Vec::new();
            let (handles, endpoints) = bind_nvme_devices(
                &config,
                &entries,
                &lapic,
                &mut pci,
                &mut devices,
                &mut bindings,
            )
            .unwrap();
            assert_eq!(handles.len(), 3);
            assert_eq!(endpoints.len(), if pci_profile { 0 } else { 3 });
            assert_eq!(bindings.len(), 3);
            let access = |offset| DeviceAccess {
                space: IoSpace::Mmio,
                offset,
                width: AccessWidth::Dword,
            };
            if pci_profile {
                for (ordinal, slot) in [4u64, 8, 9].into_iter().enumerate() {
                    let address = |reg| access((slot << 15) + reg);
                    assert_eq!(pci.read(address(8)).unwrap() >> 8, 0x010802);
                    let base = if ordinal == 0 {
                        NVME_PCI_BAR_BASE
                    } else {
                        EXTRA_NVME_BASES[ordinal - 1]
                    };
                    assert_eq!(pci.read(address(0x10)).unwrap(), base | 4);
                    pci.write(address(4), 6).unwrap();
                }
            }
            devices[0].write(access(0xc), 3).unwrap();
            devices[1].write(access(0xc), 4).unwrap();
            assert_eq!(devices[0].read(access(0xc)).unwrap(), 3);
            assert_eq!(devices[1].read(access(0xc)).unwrap(), 4);
            assert_eq!(devices[2].read(access(0xc)).unwrap(), 0);
            handles[0].platform_reset();
            assert_eq!(devices[0].read(access(0xc)).unwrap(), 0);
            assert_eq!(devices[1].read(access(0xc)).unwrap(), 4);
            for (ordinal, binding) in bindings.iter().enumerate() {
                let expected = if ordinal == 0 {
                    if pci_profile {
                        NVME_PCI_BAR_BASE
                    } else {
                        NVME_MMIO_BASE
                    }
                } else {
                    EXTRA_NVME_BASES[ordinal - 1]
                };
                assert_eq!(binding.region_start.get(), expected);
                assert_eq!(binding.device_index, ordinal);
            }
        }
    }

    fn tools_profile() -> FirmwareBoardConfig {
        let mut identity = NvmeConfig::default();
        identity.serial[0] = b'T';
        identity.namespace_uuid[0] ^= 1;
        identity.subsystem_uuid[0] ^= 1;
        FirmwareBoardConfig {
            nvme: vec![NvmeConfig::default()],
            tools_nvme: Some(ToolsNvmeConfig {
                identity,
                bytes: Arc::from(vec![0u8; 1 << 20]),
            }),
            nvme_pci: true,
            linux_profile: true,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            ..FirmwareBoardConfig::default()
        }
    }

    #[test]
    fn empty_tools_controller_reserves_size_and_seals_first_attachment() {
        let mut config = tools_profile();
        let mut identity = config.tools_nvme.take().unwrap().identity;
        identity.namespace_sectors = 2048;
        config.tools_nvme_empty = Some(identity);
        let image = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
        let board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
        let tools = board.tools_nvme().unwrap();
        let wrong = crate::nvme::InMemoryBackend::new(2049).unwrap();
        let (error, wrong) = tools.try_attach_backend_read_only(wrong).unwrap_err();
        assert_eq!(error, crate::nvme::NvmeAttachError::UnexpectedReadOnlySize);
        // The refused backend is still usable on the independent primary controller.
        board
            .nvme()
            .unwrap()
            .try_attach_backend_read_only(wrong)
            .unwrap();
        let disk = crate::nvme::InMemoryBackend::new(2048).unwrap();
        tools.try_attach_backend_read_only(disk).unwrap();
        tools.platform_reset();
        let next = crate::nvme::InMemoryBackend::new(2048).unwrap();
        let (error, _) = tools.try_attach_backend_read_only(next).unwrap_err();
        assert_eq!(error, crate::nvme::NvmeAttachError::BackendSealed);
    }

    #[test]
    fn empty_tools_controller_without_primary_and_conflicting_configs() {
        let mut config = tools_profile();
        let mut identity = config.tools_nvme.as_ref().unwrap().identity.clone();
        identity.namespace_sectors = 2048;
        config.tools_nvme_empty = Some(identity);
        assert!(validate_config(&config).is_err());
        config.tools_nvme = None;
        config.nvme.clear();
        let image = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
        let board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
        assert!(board.nvme().is_none());
        let tools = board.tools_nvme().unwrap();
        tools
            .try_attach_backend_read_only(crate::nvme::InMemoryBackend::new(2048).unwrap())
            .unwrap();
    }

    #[test]
    fn tools_pci_board_has_one_firmware_nvme_and_independent_extra_controller() {
        use crate::bus::SetStepMmio;
        let config = tools_profile();
        let entries = configured_board_devices(&config);
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.code == DEVICE_CODE_NVME)
                .count(),
            1
        );
        let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
        let mut primary_config = config.clone();
        primary_config.tools_nvme = None;
        let primary_layout =
            FirmwareLayout::for_config(&primary_config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
        let image = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
        let mut board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
        let block = &layout.handoff;
        assert!(le_u16(block, 0x0a).unwrap() <= 17);
        assert!(le_u16(block, 0x0a).unwrap() >= HANDOFF_MINOR_NVME_PCI);
        let device_count = le_u32(block, 0x40).unwrap() as usize;
        let primary_block = &primary_layout.handoff;
        let primary_device_count = le_u32(primary_block, 0x40).unwrap() as usize;
        let nvme_entries: Vec<_> = (0..device_count)
            .map(|i| device_entry(block, i))
            .filter(|entry| le_u32(entry, 0) == Ok(DEVICE_CODE_NVME))
            .collect();
        let primary_nvme_entries: Vec<_> = (0..primary_device_count)
            .map(|i| device_entry(primary_block, i))
            .filter(|entry| le_u32(entry, 0) == Ok(DEVICE_CODE_NVME))
            .collect();
        assert_eq!(nvme_entries.len(), 1);
        assert_eq!(primary_nvme_entries.len(), 1);
        let nvme = nvme_entries[0];
        assert_eq!(nvme, primary_nvme_entries[0]);
        assert_eq!(le_u32(nvme, 4), Ok(DEVICE_PRESENT));
        assert_eq!(le_u64(nvme, 8), Ok(NVME_PCI_BAR_BASE));
        assert_eq!(le_u64(nvme, 16), Ok(NVME_PCI_BAR_BYTES));
        assert_eq!(le_u32(nvme, 28), Ok(0b11));
        assert_eq!(le_u64(nvme, 32), Ok(u64::from(NVME_PCI_SLOT)));
        for i in 0..device_count {
            let entry = device_entry(block, i);
            assert_ne!(le_u64(entry, 8), Ok(EXTRA_NVME_BASES[0]));
            if le_u32(entry, 0) == Ok(DEVICE_CODE_NVME) {
                assert_ne!(le_u64(entry, 32), Ok(EXTRA_NVME_PCI_SLOTS[0]));
            }
        }
        let region_offset = le_u32(block, 0x30).unwrap() as usize;
        let count = le_u32(block, 0x34).unwrap() as usize;
        let tools_region = (0..count)
            .map(|i| &block[region_offset + i * 32..region_offset + (i + 1) * 32])
            .find(|r| le_u64(r, 8) == Ok(EXTRA_NVME_BASES[0]))
            .unwrap();
        assert_eq!(le_u32(tools_region, 0), Ok(REGION_MMIO));
        assert_eq!(le_u32(tools_region, 24), Ok(u32::MAX));
        assert_eq!(le_u64(tools_region, 16), Ok(NVME_PCI_BAR_BYTES));
        let phys = GuestPhysicalAddress::new;
        let read = |board: &mut LoadedFirmwareBoard, addr| {
            board
                .bus_mut()
                .read_physical(phys(addr), AccessWidth::Dword)
                .unwrap()
        };
        assert_eq!(
            read(&mut board, PCI_ECAM_DESCRIPTOR.base + (4 << 15) + 8) >> 8,
            0x010802
        );
        assert_eq!(
            read(&mut board, PCI_ECAM_DESCRIPTOR.base + (8 << 15) + 8) >> 8,
            0x010802
        );
        assert_eq!(
            read(&mut board, PCI_ECAM_DESCRIPTOR.base + (8 << 15) + 0x10),
            EXTRA_NVME_BASES[0] | 4
        );
        assert!(
            board
                .bus
                .split_for_set_step_of_vcpu(0)
                .1
                .windows()
                .contains(&(EXTRA_NVME_BASES[0], NVME_PCI_BAR_BYTES))
        );
        assert!(
            !board.has_opt_in_pci_function(),
            "extra NVMe controllers are serviced by the shared quantum path"
        );
        assert!(board.nvme_at(0).is_some() && board.nvme_at(1).is_some());
    }

    #[test]
    fn tools_pci_io_keeps_primary_writable_and_tools_sealed() {
        use crate::nvme::InMemoryBackend;

        let mut config = tools_profile();
        let tools_bytes: Arc<[u8]> = Arc::from(vec![0x72; 1 << 20]);
        config.tools_nvme.as_mut().unwrap().bytes = tools_bytes.clone();
        let image = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
        let mut board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
        board
            .nvme()
            .unwrap()
            .attach_backend(Box::new(
                InMemoryBackend::from_bytes(vec![0x31; 1 << 20]).unwrap(),
            ))
            .unwrap();
        let phys = GuestPhysicalAddress::new;
        let bases = [NVME_PCI_BAR_BASE, EXTRA_NVME_BASES[0]];
        for (index, slot) in [4u64, 8].into_iter().enumerate() {
            let cfg = PCI_ECAM_DESCRIPTOR.base + (slot << 15);
            assert_eq!(
                board
                    .bus_mut()
                    .read_physical(phys(cfg + 0x10), AccessWidth::Dword)
                    .unwrap(),
                bases[index] | 4
            );
            board
                .bus_mut()
                .write_physical(phys(cfg + 4), AccessWidth::Dword, 6, |_| {})
                .unwrap();
        }
        let init = |board: &mut LoadedFirmwareBoard, index: usize| {
            let base = bases[index];
            let mem = 0x30_0000 + index as u64 * 0x1_0000;
            let (asq, acq, iosq, iocq) = (mem, mem + 0x1000, mem + 0x2000, mem + 0x3000);
            for (offset, width, value) in [
                (0x24, AccessWidth::Dword, 0x000f_000f),
                (0x28, AccessWidth::Qword, asq),
                (0x30, AccessWidth::Qword, acq),
                (0x14, AccessWidth::Dword, 0x0046_0001),
            ] {
                board
                    .bus_mut()
                    .write_physical(phys(base + offset), width, value, |_| {})
                    .unwrap();
            }
            let mut admin = [0u8; 128];
            for (at, opcode, cid, prp, cdw11) in
                [(0, 5u32, 1u32, iocq, 1u32), (64, 1, 2, iosq, 1 | (1 << 16))]
            {
                admin[at..at + 4].copy_from_slice(&(opcode | (cid << 16)).to_le_bytes());
                admin[at + 24..at + 32].copy_from_slice(&prp.to_le_bytes());
                admin[at + 40..at + 44].copy_from_slice(&(1u32 | (15 << 16)).to_le_bytes());
                admin[at + 44..at + 48].copy_from_slice(&cdw11.to_le_bytes());
            }
            board
                .bus_mut()
                .write_flat_bytes(phys(asq), &admin, |_| {})
                .unwrap();
            board
                .bus_mut()
                .write_physical(phys(base + 0x1000), AccessWidth::Dword, 2, |_| {})
                .unwrap();
            assert_eq!(
                board
                    .nvme_at(index)
                    .unwrap()
                    .service(board.bus_mut(), |_| {})
                    .completions,
                2
            );
            for n in 0..2u64 {
                let mut cqe = [0u8; 16];
                board
                    .bus_mut()
                    .read_flat_bytes(phys(acq + n * 16), &mut cqe)
                    .unwrap();
                let status = u32::from_le_bytes(cqe[12..16].try_into().unwrap());
                assert_eq!(status & 0xffff, n as u32 + 1);
                assert_eq!((status >> 16) & 0x7fff, 1);
            }
        };
        let io = |board: &mut LoadedFirmwareBoard,
                  index: usize,
                  sequence: u32,
                  opcode: u32,
                  lba: u64,
                  value: u8,
                  expected_status: u32| {
            let base = bases[index];
            let mem = 0x30_0000 + index as u64 * 0x1_0000;
            let data = mem + 0x4000;
            board
                .bus_mut()
                .write_flat_bytes(
                    phys(data),
                    &[if opcode == 2 { !value } else { value }; 512],
                    |_| {},
                )
                .unwrap();
            let mut command = [0u8; 64];
            command[..4].copy_from_slice(&(opcode | ((sequence + 3) << 16)).to_le_bytes());
            command[4..8].copy_from_slice(&1u32.to_le_bytes());
            command[24..32].copy_from_slice(&data.to_le_bytes());
            command[40..48].copy_from_slice(&lba.to_le_bytes());
            board
                .bus_mut()
                .write_flat_bytes(
                    phys(mem + 0x2000 + u64::from(sequence) * 64),
                    &command,
                    |_| {},
                )
                .unwrap();
            board
                .bus_mut()
                .write_physical(
                    phys(base + 0x1008),
                    AccessWidth::Dword,
                    u64::from(sequence + 1),
                    |_| {},
                )
                .unwrap();
            assert_eq!(
                board
                    .nvme_at(index)
                    .unwrap()
                    .service(board.bus_mut(), |_| {})
                    .completions,
                1
            );
            let mut cqe = [0u8; 16];
            board
                .bus_mut()
                .read_flat_bytes(phys(mem + 0x3000 + u64::from(sequence) * 16), &mut cqe)
                .unwrap();
            let status = u32::from_le_bytes(cqe[12..16].try_into().unwrap());
            assert_eq!(status & 0xffff, sequence + 3);
            assert_eq!((status >> 16) & 1, 1);
            assert_eq!((status >> 17) & 0x7ff, expected_status);
            if opcode == 2 {
                let mut result = [0u8; 512];
                board
                    .bus_mut()
                    .read_flat_bytes(phys(data), &mut result)
                    .unwrap();
                assert_eq!(result, [value; 512]);
            }
        };
        for index in 0..2 {
            init(&mut board, index);
        }
        io(&mut board, 0, 0, 1, 1, 0x53, 0);
        io(&mut board, 1, 0, 1, 1, 0x95, 0x20);
        for (index, written, neighbor) in [(0, 0x53, 0x31), (1, 0x72, 0x72)] {
            io(&mut board, index, 1, 2, 1, written, 0);
            io(&mut board, index, 2, 2, 0, neighbor, 0);
            io(&mut board, index, 3, 2, 2, neighbor, 0);
        }
        for index in 0..2 {
            board.nvme_at(index).unwrap().platform_reset();
            assert!(!board.nvme_at(index).unwrap().is_ready());
            assert!(board.nvme_at(1 - index).unwrap().is_ready());
            init(&mut board, index);
            io(
                &mut board,
                index,
                0,
                2,
                1,
                if index == 0 { 0x53 } else { 0x72 },
                0,
            );
        }
        board.tools_nvme().unwrap().platform_reset();
        assert!(board.nvme().unwrap().is_ready());
        let replacement = InMemoryBackend::new(2048).unwrap();
        let (error, _) = board
            .tools_nvme()
            .unwrap()
            .try_attach_backend_read_only(replacement)
            .unwrap_err();
        assert_eq!(error, crate::nvme::NvmeAttachError::BackendSealed);
        assert!(tools_bytes.iter().all(|&byte| byte == 0x72));
    }

    #[test]
    fn tools_pci_profile_accepts_no_primary_nvme() {
        let mut config = tools_profile();
        config.nvme.clear();
        let entries = configured_board_devices(&config);
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.code == DEVICE_CODE_NVME)
                .count(),
            0
        );
        let image = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
        let mut board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
        assert!(board.nvme().is_none());
        assert!(board.nvme_at(1).is_some());
        let cfg = PCI_ECAM_DESCRIPTOR.base + (8 << 15);
        assert_eq!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(cfg + 8), AccessWidth::Dword)
                .unwrap()
                >> 8,
            0x010802
        );
    }

    #[test]
    fn tools_pci_intx_reaches_gsi_twenty() {
        let config = tools_profile();
        let image = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
        let mut board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
        assert!(board.enable_pit_ioapic_irq());
        assert!(board.enable_uart_ioapic_irq4());
        let phys = GuestPhysicalAddress::new;
        for (address, width, value) in [
            (LOCAL_APIC_MMIO_BASE + 0xf0, AccessWidth::Dword, 0x1ff),
            (
                PCI_ECAM_DESCRIPTOR.base + (8 << 15) + 4,
                AccessWidth::Dword,
                6,
            ),
            (EXTRA_NVME_BASES[0] + 0x24, AccessWidth::Dword, 0x000f_000f),
            (EXTRA_NVME_BASES[0] + 0x28, AccessWidth::Qword, 0x60_0000),
            (EXTRA_NVME_BASES[0] + 0x30, AccessWidth::Qword, 0x60_1000),
            (EXTRA_NVME_BASES[0] + 0x14, AccessWidth::Dword, 0x0046_0001),
            (IO_APIC_MMIO_BASE, AccessWidth::Dword, 0x10 + 2 * 20),
            (
                IO_APIC_MMIO_BASE + 0x10,
                AccessWidth::Dword,
                u64::from(crate::apic_pair::SCI_LEVEL_LOW) | 0x51,
            ),
        ] {
            board
                .bus_mut()
                .write_physical(phys(address), width, value, |_| {})
                .unwrap();
        }
        let mut command = [0u8; 64];
        command[0] = 0x0a;
        command[40] = 7;
        board
            .bus_mut()
            .write_flat_bytes(phys(0x60_0000), &command, |_| {})
            .unwrap();
        board
            .bus_mut()
            .write_physical(
                phys(EXTRA_NVME_BASES[0] + 0x1000),
                AccessWidth::Dword,
                1,
                |_| {},
            )
            .unwrap();
        assert_eq!(
            board
                .nvme_at(1)
                .unwrap()
                .service(board.bus_mut(), |_| {})
                .completions,
            1
        );
        board.irq_source.refresh_device_lines();
        assert_eq!(board.lapic.acknowledge(), Some(0x51));
    }

    #[test]
    fn tools_pci_profile_rejects_bad_inputs_before_assembly() {
        let config = tools_profile();
        assert!(validate_config(&config).is_ok());
        for mutate in 0..8 {
            let mut bad = config.clone();
            match mutate {
                0 => bad.tools_nvme.as_mut().unwrap().bytes = Arc::from(vec![0u8; (1 << 20) - 512]),
                1 => {
                    bad.tools_nvme.as_mut().unwrap().bytes = Arc::from(vec![0u8; (128 << 20) + 512])
                }
                2 => bad.tools_nvme.as_mut().unwrap().identity.serial = bad.nvme[0].serial,
                3 => {
                    bad.tools_nvme.as_mut().unwrap().identity.subsystem_uuid =
                        bad.nvme[0].subsystem_uuid
                }
                4 => {
                    bad.tools_nvme.as_mut().unwrap().identity.namespace_uuid =
                        bad.nvme[0].namespace_uuid
                }
                5 => bad.nvme_pci = false,
                6 => bad.vcpu_count = 2,
                _ => bad.linux_profile = false,
            }
            assert!(validate_config(&bad).is_err(), "case {mutate}");
        }
    }

    #[test]
    fn test_only_pci_board_routes_each_extra_nvme_intx_independently() {
        use crate::bus::SetStepMmio;
        let make = |id| {
            let mut cfg = NvmeConfig::default();
            cfg.serial[0] = b'A' + id;
            cfg.subsystem_uuid[0] = id + 1;
            cfg.namespace_uuid[0] = id + 1;
            cfg
        };
        let config = FirmwareBoardConfig {
            nvme: (0..4).map(make).collect(),
            nvme_pci: true,
            linux_profile: true,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            ..FirmwareBoardConfig::default()
        };
        let image = test_image(&[0xf4], &[(0x2a, &18u16.to_le_bytes())]);
        let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
        let mut board =
            assemble_board_with_layout(&config, PciEcam::new(), None, None, layout, false, true)
                .unwrap()
                .load_firmware(&image, 0x40)
                .unwrap();
        assert!(board.enable_pit_ioapic_irq());
        assert!(board.enable_uart_ioapic_irq4());
        let windows = board.bus.split_for_set_step_of_vcpu(0).1.windows().to_vec();
        for base in [
            NVME_PCI_BAR_BASE,
            EXTRA_NVME_BASES[0],
            EXTRA_NVME_BASES[1],
            EXTRA_NVME_BASES[2],
        ] {
            assert!(windows.contains(&(base, NVME_PCI_BAR_BYTES)));
        }
        let phys = GuestPhysicalAddress::new;
        board
            .bus_mut()
            .write_physical(
                phys(LOCAL_APIC_MMIO_BASE + 0xf0),
                AccessWidth::Dword,
                0x1ff,
                |_| {},
            )
            .unwrap();
        for (ordinal, (slot, gsi, vector, base)) in [
            (8u64, 20u64, 0x51u64, EXTRA_NVME_BASES[0]),
            (9, 21, 0x61, EXTRA_NVME_BASES[1]),
            (10, 22, 0x71, EXTRA_NVME_BASES[2]),
        ]
        .into_iter()
        .enumerate()
        {
            let cfg = PCI_ECAM_DESCRIPTOR.base + (slot << 15);
            let asq = 0x60_0000 + ordinal as u64 * 0x1_0000;
            let acq = asq + 0x1000;
            for (address, width, value) in [
                (cfg + 4, AccessWidth::Dword, 6),
                (base + 0x24, AccessWidth::Dword, 0x000f_000f),
                (base + 0x28, AccessWidth::Qword, asq),
                (base + 0x30, AccessWidth::Qword, acq),
                (base + 0x14, AccessWidth::Dword, 0x0046_0001),
                (IO_APIC_MMIO_BASE, AccessWidth::Dword, 0x10 + 2 * gsi),
                (
                    IO_APIC_MMIO_BASE + 0x10,
                    AccessWidth::Dword,
                    u64::from(crate::apic_pair::SCI_LEVEL_LOW) | vector,
                ),
            ] {
                board
                    .bus_mut()
                    .write_physical(phys(address), width, value, |_| {})
                    .unwrap();
            }
            let mut cmd = [0u8; 64];
            cmd[0] = 0x0a;
            cmd[40] = 7;
            board
                .bus_mut()
                .write_flat_bytes(phys(asq), &cmd, |_| {})
                .unwrap();
            board
                .bus_mut()
                .write_physical(phys(base + 0x1000), AccessWidth::Dword, 1, |_| {})
                .unwrap();
            assert_eq!(
                board
                    .nvme_at(ordinal + 1)
                    .unwrap()
                    .service(board.bus_mut(), |_| {})
                    .completions,
                1
            );
            board.irq_source.refresh_device_lines();
            assert_eq!(board.lapic.acknowledge(), Some(vector as u8));
            let low = board
                .bus_mut()
                .read_physical(phys(IO_APIC_MMIO_BASE + 0x10), AccessWidth::Dword)
                .unwrap();
            assert_ne!(low & u64::from(crate::apic_pair::REMOTE_IRR), 0);
            board
                .bus_mut()
                .write_physical(phys(base + 0x1004), AccessWidth::Dword, 1, |_| {})
                .unwrap();
            board.irq_source.refresh_device_lines();
            board
                .bus_mut()
                .write_physical(
                    phys(LOCAL_APIC_MMIO_BASE + 0xb0),
                    AccessWidth::Dword,
                    0,
                    |_| {},
                )
                .unwrap();
            assert_eq!(board.lapic.pending(), None);
            let cleared = board
                .bus_mut()
                .read_physical(phys(IO_APIC_MMIO_BASE + 0x10), AccessWidth::Dword)
                .unwrap();
            assert_eq!(
                cleared & u64::from(crate::apic_pair::REMOTE_IRR),
                0,
                "EOI clears the selected route"
            );
        }
        // Enable MSI-X only for ordinal 2 and send its next admin completion on vector 0x59.
        let cfg = PCI_ECAM_DESCRIPTOR.base + (9u64 << 15);
        let base = EXTRA_NVME_BASES[1];
        for (address, value) in [
            (cfg + 0x50, 0x8000_0000u64),
            (base + 0x2000, 0xfee0_0000),
            (base + 0x2004, 0),
            (base + 0x2008, 0x59),
            (base + 0x200c, 0),
        ] {
            board
                .bus_mut()
                .write_physical(phys(address), AccessWidth::Dword, value, |_| {})
                .unwrap();
        }
        for slot in [8u64, 10] {
            let control = board
                .bus_mut()
                .read_physical(
                    phys(PCI_ECAM_DESCRIPTOR.base + (slot << 15) + 0x50),
                    AccessWidth::Dword,
                )
                .unwrap();
            assert_eq!(
                control & 0x8000_0000,
                0,
                "MSI-X enable belongs to each function"
            );
        }
        let mut cmd = [0u8; 64];
        cmd[0] = 0x0a;
        cmd[40] = 7;
        board
            .bus_mut()
            .write_flat_bytes(phys(0x61_0000 + 64), &cmd, |_| {})
            .unwrap();
        board
            .bus_mut()
            .write_physical(phys(base + 0x1000), AccessWidth::Dword, 2, |_| {})
            .unwrap();
        assert_eq!(
            board
                .nvme_at(2)
                .unwrap()
                .service(board.bus_mut(), |_| {})
                .completions,
            1
        );
        assert_eq!(board.lapic.acknowledge(), Some(0x59));
        board
            .bus_mut()
            .write_physical(
                phys(LOCAL_APIC_MMIO_BASE + 0xb0),
                AccessWidth::Dword,
                0,
                |_| {},
            )
            .unwrap();
    }

    #[test]
    fn test_only_four_fixed_controllers_service_guest_doorbells_before_next_load() {
        let make = |id| {
            let mut cfg = NvmeConfig::default();
            cfg.serial[0] = b'A' + id;
            cfg.subsystem_uuid[0] = id + 1;
            cfg.namespace_uuid[0] = id + 1;
            cfg
        };
        let config = FirmwareBoardConfig {
            nvme: (0..4).map(make).collect(),
            ..FirmwareBoardConfig::default()
        };
        let mut code = Vec::new();
        let bases = [
            NVME_MMIO_BASE,
            EXTRA_NVME_BASES[0],
            EXTRA_NVME_BASES[1],
            EXTRA_NVME_BASES[2],
        ];
        for (i, base) in bases.iter().copied().enumerate() {
            let acq = 0x30_1000u32 + i as u32 * 0x1_0000;
            let result = 0x40_0000u32 + i as u32 * 4;
            code.push(0xb8);
            code.extend_from_slice(&(base as u32).to_le_bytes()); // mov eax, BAR
            code.extend_from_slice(&[0xb9, 1, 0, 0, 0]); // mov ecx, 1
            code.extend_from_slice(&[0x89, 0x88, 0, 0x10, 0, 0]); // mov [rax+doorbell], ecx
            code.push(0xbe);
            code.extend_from_slice(&acq.to_le_bytes()); // mov esi, CQ
            code.extend_from_slice(&[0x8b, 0x56, 0x0c]); // mov edx, [rsi+12]
            code.push(0xbb);
            code.extend_from_slice(&result.to_le_bytes()); // mov ebx, result
            code.extend_from_slice(&[0x89, 0x13]); // mov [rbx], edx
        }
        code.push(0xf4);
        let image = test_image(&code, &[(0x2a, &18u16.to_le_bytes())]);
        let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
        let mut board =
            assemble_board_with_layout(&config, PciEcam::new(), None, None, layout, false, true)
                .unwrap()
                .load_firmware(&image, 0x40)
                .unwrap();
        let phys = GuestPhysicalAddress::new;
        for (i, base) in bases.iter().copied().enumerate() {
            let asq = 0x30_0000 + i as u64 * 0x1_0000;
            let acq = asq + 0x1000;
            let data = asq + 0x2000;
            for (offset, width, value) in [
                (0x24, AccessWidth::Dword, 0x000f_000f),
                (0x28, AccessWidth::Qword, asq),
                (0x30, AccessWidth::Qword, acq),
                (0x14, AccessWidth::Dword, 0x0046_0001),
            ] {
                board
                    .bus_mut()
                    .write_physical(phys(base + offset), width, value, |_| {})
                    .unwrap();
            }
            let cid = 0x41u32 + i as u32;
            let mut command = [0u8; 64];
            command[..4].copy_from_slice(&(6u32 | cid << 16).to_le_bytes());
            command[24..32].copy_from_slice(&data.to_le_bytes());
            command[40..44].copy_from_slice(&1u32.to_le_bytes());
            board
                .bus_mut()
                .write_flat_bytes(phys(asq), &command, |_| {})
                .unwrap();
        }
        let report = board.run_boot(128).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        for i in 0..4usize {
            let mut value = [0u8; 4];
            board
                .bus_mut()
                .read_flat_bytes(phys(0x40_0000 + i as u64 * 4), &mut value)
                .unwrap();
            assert_eq!(
                u32::from_le_bytes(value),
                0x0001_0041 + i as u32,
                "completion before next guest load for ordinal {i}"
            );
            assert!(!board.nvme_at(i).unwrap().doorbell_pending());
        }
    }

    #[test]
    fn test_only_multi_board_keeps_three_backends_and_resets_independent() {
        use crate::nvme::InMemoryBackend;
        let make = |id| {
            let mut cfg = NvmeConfig::default();
            cfg.serial[0] = b'A' + id;
            cfg.subsystem_uuid[0] = id + 1;
            cfg.namespace_uuid[0] = id + 1;
            cfg
        };
        for pci_profile in [false, true] {
            let config = FirmwareBoardConfig {
                nvme: (0..3).map(make).collect(),
                nvme_pci: pci_profile,
                linux_profile: pci_profile,
                pci_ecam: pci_profile,
                acpi_pm: pci_profile,
                acpi_tables: pci_profile,
                ..FirmwareBoardConfig::default()
            };
            let layout = FirmwareLayout::for_config(&config, HANDOFF_MINOR_SECURE_BOOT).unwrap();
            let image = test_image(&[0xf4], &[(0x2a, &18u16.to_le_bytes())]);
            let mut board = assemble_board_with_layout(
                &config,
                PciEcam::new(),
                None,
                None,
                layout,
                false,
                true,
            )
            .unwrap()
            .load_firmware(&image, 0x40)
            .unwrap();
            let phys = |addr| GuestPhysicalAddress::new(addr);
            let mut bases = Vec::new();
            for ordinal in 0..3usize {
                let handle = board.nvme_at(ordinal).unwrap();
                let disk = InMemoryBackend::from_bytes(vec![0xa0 + ordinal as u8; 4096]).unwrap();
                if ordinal == 0 {
                    handle.attach_backend_read_only(Box::new(disk)).unwrap();
                } else {
                    handle.attach_backend(Box::new(disk)).unwrap();
                }
                let base = if ordinal == 0 {
                    if pci_profile {
                        NVME_PCI_BAR_BASE
                    } else {
                        NVME_MMIO_BASE
                    }
                } else {
                    EXTRA_NVME_BASES[ordinal - 1]
                };
                bases.push(base);
                if pci_profile {
                    let cfg = PCI_ECAM_DESCRIPTOR.base + ([4u64, 8, 9][ordinal] << 15);
                    assert_eq!(
                        board
                            .bus_mut()
                            .read_physical(phys(cfg + 8), AccessWidth::Dword)
                            .unwrap()
                            >> 8,
                        0x010802
                    );
                    assert_eq!(
                        board
                            .bus_mut()
                            .read_physical(phys(cfg + 0x10), AccessWidth::Dword)
                            .unwrap(),
                        base | 4
                    );
                    board
                        .bus_mut()
                        .write_physical(phys(cfg + 4), AccessWidth::Dword, 6, |_| {})
                        .unwrap();
                }
                let mem = 0x30_0000 + ordinal as u64 * 0x1_0000;
                let (asq, acq, iosq, iocq, data) =
                    (mem, mem + 0x1000, mem + 0x2000, mem + 0x3000, mem + 0x4000);
                for (offset, width, value) in [
                    (0x24, AccessWidth::Dword, 0x000f_000f),
                    (0x28, AccessWidth::Qword, asq),
                    (0x30, AccessWidth::Qword, acq),
                    (0x14, AccessWidth::Dword, 0x0046_0001),
                ] {
                    board
                        .bus_mut()
                        .write_physical(phys(base + offset), width, value, |_| {})
                        .unwrap();
                }
                let mut admin = [0u8; 128];
                for (at, opcode, cid, prp, cdw11) in
                    [(0, 5u32, 1u32, iocq, 1u32), (64, 1, 2, iosq, 1 | (1 << 16))]
                {
                    admin[at..at + 4].copy_from_slice(&(opcode | (cid << 16)).to_le_bytes());
                    admin[at + 24..at + 32].copy_from_slice(&prp.to_le_bytes());
                    admin[at + 40..at + 44].copy_from_slice(&(1u32 | (3 << 16)).to_le_bytes());
                    admin[at + 44..at + 48].copy_from_slice(&cdw11.to_le_bytes());
                }
                board
                    .bus_mut()
                    .write_flat_bytes(phys(asq), &admin, |_| {})
                    .unwrap();
                board
                    .bus_mut()
                    .write_physical(phys(base + 0x1000), AccessWidth::Dword, 2, |_| {})
                    .unwrap();
                assert_eq!(handle.service(board.bus_mut(), |_| {}).completions, 2);
                let payload = vec![0x51 + ordinal as u8; 512];
                board
                    .bus_mut()
                    .write_flat_bytes(phys(data), &payload, |_| {})
                    .unwrap();
                let mut write = [0u8; 64];
                write[..4].copy_from_slice(&(1u32 | (3 << 16)).to_le_bytes());
                write[4..8].copy_from_slice(&1u32.to_le_bytes());
                write[24..32].copy_from_slice(&data.to_le_bytes());
                board
                    .bus_mut()
                    .write_flat_bytes(phys(iosq), &write, |_| {})
                    .unwrap();
                board
                    .bus_mut()
                    .write_physical(phys(base + 0x1008), AccessWidth::Dword, 1, |_| {})
                    .unwrap();
            }
            assert!(board.nvme_at(3).is_none());
            board.run_boot(1).unwrap();
            for (ordinal, base) in bases.iter().copied().enumerate() {
                let mem = 0x30_0000 + ordinal as u64 * 0x1_0000;
                let mut cqe = [0u8; 16];
                board
                    .bus_mut()
                    .read_flat_bytes(phys(mem + 0x3000), &mut cqe)
                    .unwrap();
                let status = u32::from_le_bytes(cqe[12..16].try_into().unwrap());
                assert_eq!(status & 0xffff, 3, "write completion CID");
                assert_eq!((status >> 16) & 1, 1, "write completion phase");
                assert!(
                    !board.nvme_at(ordinal).unwrap().doorbell_pending(),
                    "run_boot must drain every doorbell"
                );
                assert_eq!((status >> 17) & 0xff, if ordinal == 0 { 0x20 } else { 0 });
                let mut read = [0u8; 64];
                read[..4].copy_from_slice(&(2u32 | (4 << 16)).to_le_bytes());
                read[4..8].copy_from_slice(&1u32.to_le_bytes());
                read[24..32].copy_from_slice(&(mem + 0x5000).to_le_bytes());
                board
                    .bus_mut()
                    .write_flat_bytes(phys(mem + 0x2000 + 64), &read, |_| {})
                    .unwrap();
                board
                    .bus_mut()
                    .write_physical(phys(base + 0x1008), AccessWidth::Dword, 2, |_| {})
                    .unwrap();
                board
                    .nvme_at(ordinal)
                    .unwrap()
                    .service(board.bus_mut(), |_| {});
                let mut data = [0u8; 512];
                board
                    .bus_mut()
                    .read_flat_bytes(phys(mem + 0x5000), &mut data)
                    .unwrap();
                assert_eq!(
                    data,
                    [if ordinal == 0 {
                        0xa0
                    } else {
                        0x51 + ordinal as u8
                    }; 512]
                );
            }
            board.nvme_at(0).unwrap().platform_reset();
            assert!(!board.nvme_at(0).unwrap().is_ready());
            assert!(board.nvme_at(1).unwrap().is_ready());
            assert!(board.nvme_at(2).unwrap().is_ready());
            if !pci_profile {
                board.platform_reset(PlatformResetKind::Warm).unwrap();
                for (ordinal, base) in bases.iter().copied().enumerate() {
                    let handle = board.nvme_at(ordinal).unwrap();
                    assert!(
                        !handle.is_ready(),
                        "board reset must reset every controller"
                    );
                    let mem = 0x38_0000 + ordinal as u64 * 0x1_0000;
                    let (asq, acq, iosq, iocq, data) =
                        (mem, mem + 0x1000, mem + 0x2000, mem + 0x3000, mem + 0x4000);
                    for (offset, width, value) in [
                        (0x24, AccessWidth::Dword, 0x000f_000f),
                        (0x28, AccessWidth::Qword, asq),
                        (0x30, AccessWidth::Qword, acq),
                        (0x14, AccessWidth::Dword, 0x0046_0001),
                    ] {
                        board
                            .bus_mut()
                            .write_physical(phys(base + offset), width, value, |_| {})
                            .unwrap();
                    }
                    let mut admin = [0u8; 128];
                    for (at, opcode, cid, prp, cdw11) in
                        [(0, 5u32, 1u32, iocq, 1u32), (64, 1, 2, iosq, 1 | (1 << 16))]
                    {
                        admin[at..at + 4].copy_from_slice(&(opcode | (cid << 16)).to_le_bytes());
                        admin[at + 24..at + 32].copy_from_slice(&prp.to_le_bytes());
                        admin[at + 40..at + 44].copy_from_slice(&(1u32 | (3 << 16)).to_le_bytes());
                        admin[at + 44..at + 48].copy_from_slice(&cdw11.to_le_bytes());
                    }
                    board
                        .bus_mut()
                        .write_flat_bytes(phys(asq), &admin, |_| {})
                        .unwrap();
                    board
                        .bus_mut()
                        .write_physical(phys(base + 0x1000), AccessWidth::Dword, 2, |_| {})
                        .unwrap();
                    assert_eq!(handle.service(board.bus_mut(), |_| {}).completions, 2);
                    let mut read = [0u8; 64];
                    read[..4].copy_from_slice(&(2u32 | (5 << 16)).to_le_bytes());
                    read[4..8].copy_from_slice(&1u32.to_le_bytes());
                    read[24..32].copy_from_slice(&data.to_le_bytes());
                    board
                        .bus_mut()
                        .write_flat_bytes(phys(iosq), &read, |_| {})
                        .unwrap();
                    board
                        .bus_mut()
                        .write_physical(phys(base + 0x1008), AccessWidth::Dword, 1, |_| {})
                        .unwrap();
                    assert_eq!(handle.service(board.bus_mut(), |_| {}).completions, 1);
                    let mut result = [0u8; 512];
                    board
                        .bus_mut()
                        .read_flat_bytes(phys(data), &mut result)
                        .unwrap();
                    assert_eq!(
                        result,
                        [if ordinal == 0 {
                            0xa0
                        } else {
                            0x51 + ordinal as u8
                        }; 512],
                        "backend survives board reset"
                    );
                }
            } else {
                assert!(
                    board.platform_reset(PlatformResetKind::Warm).is_err(),
                    "Linux-profile reset is refused"
                );
                assert!(
                    board.nvme_at(1).unwrap().is_ready() && board.nvme_at(2).unwrap().is_ready()
                );
            }
        }
    }

    #[test]
    fn multi_nvme_handoff_encodes_ordered_records_and_owned_regions_but_cannot_boot() {
        let make_nvme = |id: u8| {
            let mut nvme = NvmeConfig::default();
            nvme.serial[0] = b'A' + id;
            nvme.subsystem_uuid[0] = id + 1;
            nvme.namespace_uuid[0] = id + 1;
            nvme
        };
        for count in 2..=4 {
            for pci in [false, true] {
                for com2 in [false, true] {
                    let config = FirmwareBoardConfig {
                        nvme: (0..count).map(make_nvme).collect(),
                        nvme_pci: pci,
                        linux_profile: pci,
                        acpi_pm: pci,
                        acpi_tables: pci,
                        pci_ecam: pci,
                        agent_channel: com2,
                        ..FirmwareBoardConfig::default()
                    };
                    let block = firmware_handoff_block(&config).unwrap();
                    assert_eq!(le_u16(&block, 0x0a), Ok(HANDOFF_MINOR_MULTI_NVME));
                    assert_eq!(le_u32(&block, 0x0c), Ok(0xb8));
                    assert_eq!(le_u32(&block, 0xb0), Ok(0));
                    let device_count = le_u32(&block, 0x40).unwrap() as usize;
                    assert_eq!(
                        device_count,
                        7 + count as usize + usize::from(pci) + usize::from(com2)
                    );
                    let entries: Vec<_> = (0..device_count)
                        .filter(|&i| {
                            le_u32(device_entry(&block, i), 0).unwrap() == DEVICE_CODE_NVME
                        })
                        .collect();
                    assert_eq!(entries.len(), count as usize);
                    assert_eq!(entries[0], 7);
                    let region_offset = le_u32(&block, 0x30).unwrap() as usize;
                    let region_count = le_u32(&block, 0x34).unwrap() as usize;
                    for (ordinal, index) in entries.into_iter().enumerate() {
                        let entry = device_entry(&block, index);
                        let base = if ordinal == 0 {
                            if pci {
                                NVME_PCI_BAR_BASE
                            } else {
                                NVME_MMIO_BASE
                            }
                        } else {
                            EXTRA_NVME_BASES[ordinal - 1]
                        };
                        let len = if pci {
                            NVME_PCI_BAR_BYTES
                        } else {
                            NVME_MMIO_BYTES
                        };
                        let gsi = if pci {
                            [16, 20, 21, 22][ordinal]
                        } else {
                            NO_GSI
                        };
                        let slot = if pci { [4, 8, 9, 10][ordinal] } else { 0 };
                        assert_eq!(le_u32(entry, 4), Ok(DEVICE_PRESENT));
                        assert_eq!(le_u64(entry, 8), Ok(base));
                        assert_eq!(le_u64(entry, 16), Ok(len));
                        assert_eq!(le_u32(entry, 24), Ok(gsi));
                        assert_eq!(le_u32(entry, 28), Ok(if pci { 3 } else { 0 }));
                        assert_eq!(le_u64(entry, 32), Ok(slot));
                        assert_eq!(le_u64(entry, 40), Ok(0));
                        let owned: Vec<_> = (0..region_count)
                            .map(|r| &block[region_offset + r * 32..region_offset + (r + 1) * 32])
                            .filter(|r| le_u32(r, 24).unwrap() == index as u32)
                            .collect();
                        assert_eq!(owned.len(), 1);
                        assert_eq!(le_u32(owned[0], 0), Ok(REGION_MMIO));
                        assert_eq!(le_u64(owned[0], 8), Ok(base));
                        assert_eq!(le_u64(owned[0], 16), Ok(len));
                    }
                    let mut zeroed = block.clone();
                    zeroed[0x14..0x18].fill(0);
                    assert_eq!(le_u32(&block, 0x14), Ok(crc32_ieee(&[&zeroed])));
                    let old = test_image(&[0xf4], &[(0x2a, &17u16.to_le_bytes())]);
                    assert!(matches!(
                        load_firmware_image(&old, &config),
                        Err(FirmwareBoardError::ImageHeader {
                            field: "handoff_minor_max",
                            value: 17
                        })
                    ));
                    let synthetic = test_image(&[0xf4], &[(0x2a, &18u16.to_le_bytes())]);
                    assert!(matches!(
                        load_firmware_image(&synthetic, &config),
                        Err(FirmwareBoardError::ImageHeader {
                            field: "handoff_minor_max",
                            value: 18
                        })
                    ));
                    let current =
                        test_image(&[0xf4], &[(0x2a, &HANDOFF_MINOR_MULTI_NVME.to_le_bytes())]);
                    assert!(matches!(
                        load_firmware_image(&current, &config),
                        Err(FirmwareBoardError::Config(
                            "multiple NVMe controllers are not implemented"
                        ))
                    ));
                }
            }
        }
        let full = FirmwareBoardConfig {
            nvme: (0..4).map(make_nvme).collect(),
            nvme_pci: true,
            linux_profile: true,
            acpi_pm: true,
            acpi_tables: true,
            pci_ecam: true,
            agent_channel: true,
            rtc_base_unix_seconds: Some(1_700_000_000),
            ..FirmwareBoardConfig::default()
        };
        let block = firmware_handoff_block(&full).unwrap();
        assert_eq!(le_u32(&block, 0x40), Ok(14));
        assert_eq!(
            (7..14)
                .map(|i| le_u32(device_entry(&block, i), 0).unwrap())
                .collect::<Vec<_>>(),
            vec![8, 9, 10, 11, 8, 8, 8]
        );
        assert!(crc_is_valid(&block));
    }

    #[test]
    fn nvme_needs_an_image_that_understands_handoff_minor_1_and_a_valid_config() {
        assert_eq!(
            load_firmware_image(&hlt_image(), &nvme_config()).err(),
            Some(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 0
            })
        );
        let config = FirmwareBoardConfig {
            nvme: vec![NvmeConfig {
                namespace_sectors: 0,
                ..NvmeConfig::default()
            }],
            ..reference_config()
        };
        assert_eq!(
            load_firmware_image(&nvme_image(&[0xf4]), &config).err(),
            Some(FirmwareBoardError::Nvme(NvmeConfigError::EmptyNamespace))
        );
    }

    // ---- S4-30c: PCI configuration device on the board (opt-in) ----

    fn ecam_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            pci_ecam: true,
            ..reference_config()
        }
    }

    fn ecam_at(offset: u64) -> GuestPhysicalAddress {
        GuestPhysicalAddress::new(PCI_ECAM_DESCRIPTOR.base + offset)
    }

    fn ecam_off(device: u64, function: u64, register: u64) -> u64 {
        (device << 15) | (function << 12) | register
    }

    fn device_entry(block: &[u8], index: usize) -> &[u8] {
        let table = le_u32(block, 0x3C).unwrap() as usize;
        &block[table + index * 48..table + (index + 1) * 48]
    }

    fn regions_of(block: &[u8]) -> Vec<&[u8]> {
        let count = le_u32(block, 0x34).unwrap() as usize;
        (0..count)
            .map(|i| &block[0xA0 + 32 * i..0xA0 + 32 * (i + 1)])
            .collect()
    }

    /// Diagnostic-only endpoint at 00:03.0 (not declared by the board).
    fn pci_with_diagnostic_endpoint() -> PciEcam {
        let mut pci = PciEcam::new();
        pci.add_function(
            0,
            3,
            0,
            Box::new(Type0Config::new(0xD1A6, 1, 1, 0xFF_0000, Some(4096)).unwrap()),
        )
        .unwrap();
        pci
    }

    #[test]
    fn pci_ecam_is_off_by_default_and_the_default_handoff_is_unchanged() {
        assert!(!FirmwareBoardConfig::default().pci_ecam);
        let mut board = load(&hlt_image());
        // Byte for byte the reference of the previous slices (golden test above).
        assert_eq!(hex(board.handoff_block()), REFERENCE_HANDOFF_HEX);
        let absent = device_entry(board.handoff_block(), DEV_ECAM_TABLE).to_vec();
        assert_eq!(le_u32(&absent, 0).unwrap(), 7);
        assert_eq!(le_u32(&absent, 4).unwrap(), 0, "PRESENT = 0");
        assert!(absent[8..0x18].iter().all(|&b| b == 0));
        assert_eq!(le_u32(&absent, 0x18).unwrap(), NO_GSI);
        // No window and no conf1 ports without the flag.
        assert!(
            board
                .bus_mut()
                .read_physical(ecam_at(0), AccessWidth::Dword)
                .is_err()
        );
        assert!(
            board
                .bus_mut()
                .read_port(PortAddress::new(PCI_CONF1_BASE_PORT), AccessWidth::Dword)
                .is_err()
        );
    }

    #[test]
    fn pci_ecam_flag_makes_code_7_present_inside_handoff_v1_0() {
        let off = load(&hlt_image());
        let on = load_firmware_image(&hlt_image(), &ecam_config()).unwrap();
        let (a, b) = (off.handoff_block(), on.handoff_block());
        // Still v1.0: the code-7 slot exists since the first minor.
        assert_eq!(le_u16(b, 0x0A).unwrap(), 0, "version_minor");
        assert_eq!(le_u32(b, 0x40).unwrap(), 7, "device_count");
        assert_eq!(le_u32(b, 0x34).unwrap(), le_u32(a, 0x34).unwrap() + 1);
        assert_eq!(le_u32(b, 0x10).unwrap() as usize, b.len());
        assert_eq!(b.len(), a.len() + 32);
        // Entry 7: PRESENT, MMIO, base/length of the descriptor, segment 0, buses 0..=0.
        let entry = device_entry(b, DEV_ECAM_TABLE);
        let mut expected = [0u8; 48];
        expected[0..4].copy_from_slice(&7u32.to_le_bytes());
        expected[4..8].copy_from_slice(&1u32.to_le_bytes());
        expected[8..16].copy_from_slice(&0xFC10_0000u64.to_le_bytes());
        expected[16..24].copy_from_slice(&0x10_0000u64.to_le_bytes());
        expected[24..28].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert_eq!(hex(entry), hex(&expected), "param0 = 0, param1 = 0");
        // The other six entries are unchanged.
        for index in (0..7).filter(|&i| i != DEV_ECAM_TABLE) {
            assert_eq!(device_entry(a, index), device_entry(b, index), "{index}");
        }
        // One extra MMIO region owned by the entry (index 6); the rest is identical.
        let (ra, rb) = (regions_of(a), regions_of(b));
        let added: Vec<_> = rb.iter().filter(|r| !ra.contains(r)).collect();
        assert_eq!(added.len(), 1);
        let region = added[0];
        assert_eq!(le_u32(region, 0).unwrap(), REGION_MMIO);
        assert_eq!(le_u64(region, 8).unwrap(), 0xFC10_0000);
        assert_eq!(le_u64(region, 0x10).unwrap(), 0x10_0000);
        assert_eq!(le_u32(region, 0x18).unwrap(), DEV_ECAM_TABLE as u32);
        assert!(ra.iter().all(|r| rb.contains(r)));
        // The same 2 MiB page-table block as the display registers: N is unchanged.
        assert_eq!(on.boot_page_table_bytes(), off.boot_page_table_bytes());
        let mut zeroed = b.to_vec();
        zeroed[0x14..0x18].copy_from_slice(&[0; 4]);
        assert_eq!(le_u32(b, 0x14).unwrap(), crc32_ieee(&[&zeroed]));
        // An image that only knows minor 0 is enough: no minor bump.
        assert!(load_firmware_image(&hlt_image(), &ecam_config()).is_ok());
    }

    #[test]
    fn pci_ecam_with_nvme_keeps_both_entries_and_distinct_bus_indices() {
        let config = FirmwareBoardConfig {
            pci_ecam: true,
            ..nvme_config()
        };
        let mut board = load_firmware_image(&nvme_image(&[0xf4]), &config).unwrap();
        let block = board.handoff_block().to_vec();
        assert_eq!(le_u16(&block, 0x0A).unwrap(), 1);
        assert_eq!(le_u32(&block, 0x40).unwrap(), 8);
        assert_eq!(le_u32(device_entry(&block, 6), 4).unwrap(), 1);
        assert_eq!(le_u64(device_entry(&block, 7), 8).unwrap(), NVME_MMIO_BASE);
        let cap = board
            .bus_mut()
            .read_physical(
                GuestPhysicalAddress::new(NVME_MMIO_BASE),
                AccessWidth::Qword,
            )
            .unwrap();
        assert_eq!(cap & 0xFFFF, 1023, "NVMe still answers");
        assert_eq!(
            board
                .bus_mut()
                .read_physical(ecam_at(0), AccessWidth::Dword),
            Ok(0xFFFF_FFFF)
        );
    }

    #[test]
    fn linux_nvme_msix_masks_completions_and_routes_the_io_vector_to_the_ap() {
        const ASQ: u64 = 0x10_0000;
        const ACQ: u64 = 0x11_0000;
        const IO_SQ: u64 = 0x12_0000;
        const IO_CQ: u64 = 0x13_0000;
        const MSE: u64 = 1 << 1;
        const BME: u64 = 1 << 2;
        const ADMIN_VECTOR: u8 = 0x59;
        const IO_VECTOR: u8 = 0x5a;
        let config = FirmwareBoardConfig {
            linux_profile: true,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            nvme: vec![NvmeConfig::default()],
            nvme_pci: true,
            vcpu_count: 2,
            ..FirmwareBoardConfig::default()
        };
        let mut board = assemble_board(&config, PciEcam::new(), None, None).unwrap();
        let bsp = board.lapic.clone();
        let ap = bsp.for_cpu(1).unwrap();
        let nvme = board.nvme.as_ref().unwrap().clone();
        let bus = &mut board.bus;
        let cfg = |reg| {
            GuestPhysicalAddress::new(
                PCI_ECAM_DESCRIPTOR.base + (u64::from(NVME_PCI_SLOT) << 15) + reg,
            )
        };
        let bar = |off| GuestPhysicalAddress::new(NVME_PCI_BAR_BASE + off);
        let read = |bus: &mut MachineBus, addr, width| bus.read_physical(addr, width).unwrap();
        let write = |bus: &mut MachineBus, addr, width, value| {
            bus.write_physical(addr, width, value, |_| {}).unwrap();
        };
        let dword = AccessWidth::Dword;
        let qword = AccessWidth::Qword;
        assert_ne!(read(bus, cfg(4), dword) & (1 << 20), 0);
        assert_eq!(read(bus, cfg(0x34), AccessWidth::Byte), 0x50);
        assert_eq!(read(bus, cfg(0x50), dword), 0x0004_0011);
        assert_eq!(read(bus, cfg(0x54), dword), 0x2000);
        assert_eq!(read(bus, cfg(0x58), dword), 0x3000);
        write(bus, cfg(0x54), dword, 0x1000);
        assert_eq!(read(bus, cfg(0x54), dword), 0x2000);

        write(bus, cfg(4), dword, MSE | BME);
        write(bus, cfg(0x53), AccessWidth::Byte, 0xc0);
        assert_eq!(read(bus, cfg(0x52), AccessWidth::Word), 0xc004);
        for (offset, destination, vector) in [(0x2000, 0, ADMIN_VECTOR), (0x2010, 1, IO_VECTOR)] {
            assert_eq!(read(bus, bar(offset + 12), dword), 1);
            write(bus, bar(offset), qword, 0xfee0_0000 | (destination << 12));
            write(bus, bar(offset + 8), dword, u64::from(vector));
        }
        write(bus, bar(0x200c), dword, 0xffff_fffe);
        assert_eq!(read(bus, bar(0x200c), dword), 0);
        write(bus, bar(0x24), dword, 0x000f_000f);
        write(bus, bar(0x28), qword, ASQ);
        write(bus, bar(0x30), qword, ACQ);
        write(bus, bar(0x14), dword, 1 | (6 << 16) | (4 << 20));
        let put_command =
            |bus: &mut MachineBus, address, opcode, prp1: u64, cdw10: u32, cdw11: u32| {
                let mut command = [0; 64];
                command[0] = opcode;
                command[24..32].copy_from_slice(&prp1.to_le_bytes());
                command[40..44].copy_from_slice(&cdw10.to_le_bytes());
                command[44..48].copy_from_slice(&cdw11.to_le_bytes());
                bus.write_flat_bytes(GuestPhysicalAddress::new(address), &command, |_| {})
                    .unwrap();
            };
        put_command(bus, ASQ, 0x05, IO_CQ, 1 | (3 << 16), 3 | (1 << 16));
        put_command(bus, ASQ + 64, 0x01, IO_SQ, 1 | (3 << 16), 1 | (1 << 16));
        put_command(
            bus,
            ASQ + 128,
            0x05,
            IO_CQ + 4096,
            2 | (3 << 16),
            3 | (5 << 16),
        );
        put_command(bus, ASQ + 192, 0x09, 0, 9, (1 << 16) | 1);
        put_command(bus, ASQ + 256, 0x0a, 0, 9, 1);
        put_command(bus, ASQ + 320, 0x09, 0, 9, (1 << 16) | 4);
        write(bus, bar(0x1000), dword, 6);
        assert_eq!(nvme.service(bus, |_| {}).completions, 6);
        // Failed commands report More because they generate Error Information entries.
        let status = GuestPhysicalAddress::new(ACQ + 2 * 16 + 14);
        assert_eq!(read(bus, status, AccessWidth::Word) >> 1, 0x6108);
        let features = GuestPhysicalAddress::new(ACQ + 4 * 16);
        assert_eq!(read(bus, features, dword), 0x0001_0001);
        let status = GuestPhysicalAddress::new(ACQ + 5 * 16 + 14);
        assert_eq!(read(bus, status, AccessWidth::Word) >> 1, 0x6002);
        assert_eq!(read(bus, cfg(4), dword) & (1 << 19), 0, "INTx suppressed");
        assert_eq!(
            read(bus, bar(0x3000), qword),
            1,
            "function mask latches admin events"
        );
        assert!(!bsp.vector_state(ADMIN_VECTOR).0);

        write(bus, cfg(4), dword, MSE);
        write(bus, cfg(0x52), AccessWidth::Word, 0x8000);
        assert_eq!(
            read(bus, bar(0x3000), qword),
            1,
            "BME clear blocks MSI-X delivery"
        );
        write(bus, cfg(4), dword, MSE | BME);
        assert_eq!(read(bus, bar(0x3000), qword), 0);
        assert!(bsp.vector_state(ADMIN_VECTOR).0);
        assert!(!ap.vector_state(ADMIN_VECTOR).0);

        put_command(bus, IO_SQ, 0xff, 0, 0, 0);
        write(bus, bar(0x1008), dword, 1);
        assert_eq!(nvme.service(bus, |_| {}).completions, 1);
        assert_eq!(
            read(bus, bar(0x3000), qword),
            2,
            "vector mask latches I/O events"
        );
        assert!(!ap.vector_state(IO_VECTOR).0);
        write(bus, bar(0x100c), dword, 1);
        write(bus, bar(0x3000), qword, 0);
        assert_eq!(
            read(bus, bar(0x3000), qword),
            2,
            "read-only PBA is independent of CQ head"
        );
        ap.set_global_enabled(false).unwrap();
        write(bus, bar(0x201c), dword, 0);
        assert_eq!(
            read(bus, bar(0x3000), qword),
            2,
            "a refused LAPIC edge remains pending"
        );
        ap.set_global_enabled(true).unwrap();
        assert!(!nvme.sample_pci_interrupts());
        assert_eq!(read(bus, bar(0x3000), qword), 0);
        assert!(ap.vector_state(IO_VECTOR).0);
        assert!(!bsp.vector_state(IO_VECTOR).0);

        write(bus, bar(0x201c), dword, 1);
        write(bus, bar(0x2018), dword, u64::from(IO_VECTOR + 1));
        write(bus, bar(0x201c), dword, 0);
        put_command(bus, IO_SQ + 64, 0xff, 0, 0, 0);
        write(bus, bar(0x1008), dword, 2);
        assert_eq!(nvme.service(bus, |_| {}).completions, 1);
        assert!(
            ap.vector_state(IO_VECTOR + 1).0,
            "unmasked CQE routes without BSP polling"
        );
        assert_eq!(read(bus, bar(0x3000), qword), 0);
        write(bus, bar(0x100c), dword, 2);

        write(bus, cfg(0x53), AccessWidth::Byte, 0);
        assert_ne!(
            read(bus, cfg(4), dword) & (1 << 19),
            0,
            "unacknowledged admin CQ resumes INTx"
        );
        write(bus, bar(0x1004), dword, 6);
        assert_eq!(read(bus, cfg(4), dword) & (1 << 19), 0);
    }

    #[test]
    fn linux_nvme_pci_bar_decode_bus_master_and_intx_follow_guest_register_writes() {
        use crate::bus::SetStepMmio;
        use crate::{AccessWidth, GuestPhysicalAddress};
        const ASQ: u64 = 0x10_0000;
        const ACQ: u64 = 0x11_0000;
        const MSE: u64 = 1 << 1;
        const BME: u64 = 1 << 2;
        const PCI_INTERRUPT_STATUS: u64 = 1 << 19;
        const VECTOR: u8 = 0x51;
        let local = |off| GuestPhysicalAddress::new(crate::LOCAL_APIC_MMIO_BASE + off);
        let io = |off| GuestPhysicalAddress::new(crate::IO_APIC_MMIO_BASE + off);
        let config = FirmwareBoardConfig {
            linux_profile: true,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            nvme: vec![NvmeConfig::default()],
            nvme_pci: true,
            ..FirmwareBoardConfig::default()
        };
        let mut board = assemble_board(&config, PciEcam::new(), None, None).unwrap();
        assert_eq!(le_u16(board.handoff_block(), 0x0a).unwrap(), 3);
        // Generated by the independent firmware ACPI builder for this board.
        assert_eq!(
            hex(&config.acpi_manifest_hash().unwrap()),
            "94ddada367e48ff19c2b79879797829214b533fa97e4ba20a8128c222e6c615a",
        );
        let apic = board.lapic.clone();
        let bus = &mut board.bus;
        let cfg = |reg| {
            GuestPhysicalAddress::new(
                PCI_ECAM_DESCRIPTOR.base + (u64::from(NVME_PCI_SLOT) << 15) + reg,
            )
        };
        let bar = |off| GuestPhysicalAddress::new(NVME_PCI_BAR_BASE + off);
        let read =
            |bus: &mut MachineBus, addr| bus.read_physical(addr, AccessWidth::Dword).unwrap();
        let write = |bus: &mut MachineBus, addr, value| {
            bus.write_physical(addr, AccessWidth::Dword, value, |_| {})
                .unwrap();
        };
        assert_eq!(read(bus, cfg(8)) >> 8, 0x01_08_02);
        assert_eq!(read(bus, cfg(0x3c)) & 0xff00, 0x100);
        assert_eq!(read(bus, cfg(0x10)), NVME_PCI_BAR_BASE | 4);
        assert_eq!(read(bus, bar(0)), u64::from(u32::MAX));
        write(bus, bar(0x14), 1);

        // Probe both halves of the BAR and restore it as firmware would.
        write(bus, cfg(0x10), u64::from(u32::MAX));
        write(bus, cfg(0x14), u64::from(u32::MAX));
        assert_eq!(read(bus, cfg(0x10)), 0xffff_c004);
        assert_eq!(read(bus, cfg(0x14)), u64::from(u32::MAX));
        write(bus, cfg(4), MSE);
        assert_eq!(read(bus, bar(0)), u64::from(u32::MAX));
        write(bus, cfg(0x10), NVME_PCI_BAR_BASE);

        // ECAM and conf1 program the same address, including the high half.
        let conf1_bar_high = (1 << 31) | (u32::from(NVME_PCI_SLOT) << 11) | 0x14;
        bus.write_port(
            PortAddress::new(PCI_CONF1_BASE_PORT),
            AccessWidth::Dword,
            conf1_bar_high,
        )
        .unwrap();
        bus.write_port(
            PortAddress::new(PCI_CONF1_BASE_PORT + 4),
            AccessWidth::Dword,
            0,
        )
        .unwrap();
        assert_eq!(read(bus, bar(0)) & 0xffff, 1023);
        assert_eq!(
            read(bus, bar(0x14)),
            0,
            "the disabled CC write was discarded"
        );
        let (_, set_step_io) = bus.split_for_set_step();
        assert!(
            set_step_io
                .windows()
                .contains(&(NVME_PCI_BAR_BASE, NVME_PCI_BAR_BYTES))
        );

        write(bus, bar(0x24), 0x000f_000f);
        bus.write_physical(bar(0x28), AccessWidth::Qword, ASQ, |_| {})
            .unwrap();
        bus.write_physical(bar(0x30), AccessWidth::Qword, ACQ, |_| {})
            .unwrap();
        write(bus, bar(0x14), 1 | (6 << 16) | (4 << 20));
        let mut get_features = [0; 64];
        get_features[0] = 0x0a; // Get Features.
        get_features[40] = 0x07; // Number of Queues.
        bus.write_flat_bytes(GuestPhysicalAddress::new(ASQ), &get_features, |_| {})
            .unwrap();
        write(bus, bar(0x1000), 1);
        let nvme = board.nvme.as_ref().unwrap();

        assert!(!nvme.doorbell_pending());
        assert_eq!(
            nvme.service(bus, |_| {}),
            crate::NvmeServiceReport::default()
        );
        assert_eq!(read(bus, cfg(4)) & PCI_INTERRUPT_STATUS, 0);

        let source = NvmeIoapicIrqSource::new(
            Box::new(NoIrqSource),
            nvme.clone(),
            IoApic::new(apic.clone()).handle(),
        );
        write(bus, local(0xf0), 0x1ff);
        write(bus, io(0), (0x10 + 2 * crate::apic_pair::NVME_PIN) as u64);
        write(
            bus,
            io(0x10),
            u64::from(crate::apic_pair::SCI_LEVEL_LOW) | u64::from(VECTOR),
        );

        write(
            bus,
            cfg(4),
            MSE | BME | u64::from(crate::pci_ecam::COMMAND_INTX_DISABLE),
        );
        assert!(
            nvme.doorbell_pending(),
            "disabled DMA must retain queued work"
        );
        assert_eq!(nvme.service(bus, |_| {}).completions, 1);
        assert_eq!(
            read(bus, cfg(4)) & PCI_INTERRUPT_STATUS,
            PCI_INTERRUPT_STATUS
        );
        source.pending_vector();
        assert_eq!(apic.pending(), None, "PCI Command disables the wire");

        write(bus, bar(0x0c), 1); // INTMS masks vector 0.
        assert_eq!(read(bus, cfg(4)) & PCI_INTERRUPT_STATUS, 0);
        write(bus, cfg(4), MSE | BME);
        source.pending_vector();
        assert_eq!(apic.pending(), None, "INTMS masks the interrupt");

        write(bus, bar(0x10), 1); // INTMC unmasks it while a CQE is still pending.
        assert_eq!(
            read(bus, cfg(4)) & PCI_INTERRUPT_STATUS,
            PCI_INTERRUPT_STATUS
        );
        source.pending_vector();
        assert_eq!(apic.acknowledge(), Some(VECTOR));
        assert_ne!(
            read(bus, io(0x10)) & u64::from(crate::apic_pair::REMOTE_IRR),
            0
        );
        write(bus, local(0xb0), 0); // EOI with CQE still pending.
        assert_eq!(
            apic.acknowledge(),
            Some(VECTOR),
            "level re-delivered while asserted"
        );

        write(bus, bar(0x1004), 1); // CQ head acknowledges the completion.
        assert_eq!(read(bus, cfg(4)) & PCI_INTERRUPT_STATUS, 0);
        source.pending_vector();
        write(bus, local(0xb0), 0);
        assert_eq!(
            read(bus, io(0x10)) & u64::from(crate::apic_pair::REMOTE_IRR),
            0
        );
        assert_eq!(apic.pending(), None);

        // Identify reports the same vendor IDs as Function 0's Type-0 header.
        const IDENTIFY_DATA: u64 = 0x12_0000;
        let mut identify = [0u8; 64];
        identify[0] = 0x06; // Identify.
        identify[24..32].copy_from_slice(&IDENTIFY_DATA.to_le_bytes());
        identify[40] = 0x01; // Identify Controller.
        bus.write_flat_bytes(GuestPhysicalAddress::new(ASQ + 64), &identify, |_| {})
            .unwrap();
        write(bus, bar(0x1000), 2);
        assert_eq!(nvme.service(bus, |_| {}).completions, 1);
        assert_eq!(read(bus, GuestPhysicalAddress::new(ACQ + 16 + 12)) >> 17, 0);
        let vendor = read(bus, cfg(0x00)) & 0xFFFF;
        let subsystem_vendor = read(bus, cfg(0x2c)) & 0xFFFF;
        assert_ne!(vendor, 0);
        assert_eq!(
            read(bus, GuestPhysicalAddress::new(IDENTIFY_DATA)),
            vendor | (subsystem_vendor << 16)
        );
    }

    #[test]
    fn ecam_window_is_non_ram_mmio_and_disjoint_from_every_other_region() {
        let config = FirmwareBoardConfig {
            second_screen: true,
            nvme: vec![NvmeConfig::default()],
            ram_bytes: FIRMWARE_MAX_RAM_BYTES,
            pci_ecam: true,
            ..FirmwareBoardConfig::default()
        };
        let devices = board_devices(true, true, false, true);
        let map = board_map(&config, &devices).unwrap();
        let ecam = PCI_ECAM_DESCRIPTOR;
        let (start, end) = (ecam.base, ecam.base + ecam.size);
        assert!(end <= 1 << 32, "below 4 GiB");
        assert!(
            end <= 1u64 << map.physical_address_width(),
            "inside physical36"
        );
        let mut found = 0;
        for region in map.regions() {
            let r_start = region.range.start().get();
            let r_end = r_start + region.range.len();
            if r_start == start {
                found += 1;
                assert_eq!(region.kind, MemoryRegionKind::Mmio);
                assert_eq!(r_end, end);
            } else {
                assert!(r_end <= start || r_start >= end, "{region:?} overlaps ECAM");
            }
        }
        assert_eq!(found, 1);
        // Explicit neighbours named by the contract.
        for (base, len) in [
            (DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES),
            (DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
            (DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
            (NVME_MMIO_BASE, NVME_MMIO_BYTES),
            (IO_APIC_MMIO_BASE, IO_APIC_MMIO_SIZE),
            (LOCAL_APIC_MMIO_BASE, LOCAL_APIC_MMIO_SIZE),
            (FIRMWARE_ROM_BASE, FIRMWARE_IMAGE_BYTES as u64),
        ] {
            assert!(base + len <= start || base >= end, "{base:#x}");
        }
        assert!(
            map.regions()
                .iter()
                .filter(|r| r.kind == MemoryRegionKind::Ram)
                .all(|r| r.range.start().get() + r.range.len() <= start
                    || r.range.start().get() >= end)
        );
    }

    #[test]
    fn patch_physical_ram_on_the_ecam_window_is_rejected() {
        let mut board = load_firmware_image(&hlt_image(), &ecam_config()).unwrap();
        let before = board
            .bus_mut()
            .read_physical(ecam_at(0), AccessWidth::Dword)
            .unwrap();
        for offset in [0, 0x1000, 0xF_FFFC] {
            assert!(
                matches!(
                    board
                        .bus_mut()
                        .patch_physical_ram(ecam_at(offset), &[0, 0, 0, 0]),
                    Err(MemoryAccessError::ReadOnlyRegion(MemoryRegionKind::Mmio))
                ),
                "{offset:#x}"
            );
        }
        assert_eq!(
            board
                .bus_mut()
                .read_physical(ecam_at(0), AccessWidth::Dword)
                .unwrap(),
            before
        );
    }

    #[test]
    fn empty_bus_0_reads_all_ones_for_all_32_devices_through_the_board_bus() {
        let mut board = load_firmware_image(&hlt_image(), &ecam_config()).unwrap();
        for device in 0..32u64 {
            for function in [0u64, 1, 7] {
                let at = ecam_at(ecam_off(device, function, 0));
                for (width, ones) in [
                    (AccessWidth::Dword, 0xFFFF_FFFFu64),
                    (AccessWidth::Word, 0xFFFF),
                    (AccessWidth::Byte, 0xFF),
                ] {
                    assert_eq!(
                        board.bus_mut().read_physical(at, width),
                        Ok(ones),
                        "{device}:{function}"
                    );
                }
            }
            // Writes to an absent function are accepted and dropped.
            let at = ecam_at(ecam_off(device, 0, 4));
            board
                .bus_mut()
                .write_physical(at, AccessWidth::Word, 7, |_| {})
                .unwrap();
            assert_eq!(
                board.bus_mut().read_physical(at, AccessWidth::Word),
                Ok(0xFFFF)
            );
        }
        // The last byte of the window is device 31 function 7 register 0xFFF.
        assert_eq!(
            board
                .bus_mut()
                .read_physical(ecam_at(0xF_FFFF), AccessWidth::Byte),
            Ok(0xFF)
        );
        // An address past the last byte of the 1 MiB window is not routed to the device.
        assert!(
            board
                .bus_mut()
                .read_physical(ecam_at(0x10_0000), AccessWidth::Byte)
                .is_err()
        );
    }

    fn inl(bus: &mut MachineBus, port: u16) -> u32 {
        bus.read_port(PortAddress::new(port), AccessWidth::Dword)
            .unwrap()
    }

    fn outl(bus: &mut MachineBus, port: u16, value: u32) {
        bus.write_port(PortAddress::new(port), AccessWidth::Dword, value)
            .unwrap();
    }

    fn conf1(device: u32, register: u32) -> u32 {
        0x8000_0000 | (device << 11) | (register & 0xFC)
    }

    #[test]
    fn linux_type1_and_type2_probes_on_the_board_instance() {
        let mut board = load_firmware_image(&hlt_image(), &ecam_config()).unwrap();
        let bus = board.bus_mut();
        let outb = |bus: &mut MachineBus, port: u16, value: u32| {
            bus.write_port(PortAddress::new(port), AccessWidth::Byte, value)
                .unwrap();
        };
        // pci_check_type1: outb 0xCFB, save latch, write 0x80000000, read back, restore.
        outb(bus, 0xCFB, 1);
        let saved = inl(bus, 0xCF8);
        assert_eq!(saved, 0);
        outl(bus, 0xCF8, 0x8000_0000);
        assert_eq!(inl(bus, 0xCF8), 0x8000_0000, "latch reads back");
        // The latch readback above is all this test proves for type1. Sanity
        // inputs, 00:00.0 class and vendor words, are all ones: with no function
        // of class 0x0600/0x0300 and no DMI year >= 2001 pci_sanity_check
        // (direct.c:204-216) rejects conf1 and Linux moves on to type2, which
        // also fails below (MACHINE_CONTRACT.md, S4-30c). That is expected here.
        outl(bus, 0xCF8, conf1(0, 0x0A));
        assert_eq!(
            bus.read_port(PortAddress::new(0xCFC + 2), AccessWidth::Word),
            Ok(0xFFFF)
        );
        outl(bus, 0xCF8, conf1(0, 0));
        assert_eq!(
            bus.read_port(PortAddress::new(0xCFC), AccessWidth::Word),
            Ok(0xFFFF)
        );
        outl(bus, 0xCF8, saved);
        assert_eq!(inl(bus, 0xCF8), 0);
        // pci_check_type2: three outb(0), then both bytes must read 0.
        outb(bus, 0xCFB, 0);
        outb(bus, 0xCF8, 0);
        outb(bus, 0xCFA, 0);
        let gate = bus.read_port(PortAddress::new(0xCF8), AccessWidth::Byte) == Ok(0)
            && bus.read_port(PortAddress::new(0xCFA), AccessWidth::Byte) == Ok(0);
        assert!(!gate, "type2 is rejected");
        // 0xCF9 stays an explicit device error (reset is S7-14a), never a silent success.
        assert!(
            bus.write_port(PortAddress::new(0xCF9), AccessWidth::Byte, 0x0E)
                .is_err()
        );
    }

    #[test]
    fn conf1_write_is_visible_through_ecam_on_the_diagnostic_endpoint() {
        let mut board = load_firmware_image_with_pci(
            &hlt_image(),
            &ecam_config(),
            pci_with_diagnostic_endpoint(),
        )
        .unwrap();
        let bus = board.bus_mut();
        // The function exists in both views; neighbours stay absent.
        assert_eq!(
            bus.read_physical(ecam_at(ecam_off(3, 0, 0)), AccessWidth::Dword),
            Ok(0x0001_D1A6)
        );
        outl(bus, 0xCF8, conf1(3, 0));
        assert_eq!(inl(bus, 0xCFC), 0x0001_D1A6);
        for device in [0u64, 2, 4, 31] {
            assert_eq!(
                bus.read_physical(ecam_at(ecam_off(device, 0, 0)), AccessWidth::Dword),
                Ok(0xFFFF_FFFF)
            );
        }
        // Command and BAR0 through conf1, seen through ECAM.
        outl(bus, 0xCF8, conf1(3, 0x04));
        bus.write_port(PortAddress::new(0xCFC), AccessWidth::Word, 0xFFFF)
            .unwrap();
        assert_eq!(
            bus.read_physical(ecam_at(ecam_off(3, 0, 4)), AccessWidth::Word),
            Ok(7)
        );
        outl(bus, 0xCF8, conf1(3, 0x10));
        outl(bus, 0xCFC, 0xFFFF_FFFF);
        assert_eq!(
            bus.read_physical(ecam_at(ecam_off(3, 0, 0x10)), AccessWidth::Dword),
            Ok(0xFFFF_F000)
        );
        // And back: ECAM write, conf1 read.
        bus.write_physical(
            ecam_at(ecam_off(3, 0, 0x10)),
            AccessWidth::Dword,
            0x1234_5678,
            |_| {},
        )
        .unwrap();
        assert_eq!(inl(bus, 0xCFC), 0x1234_5000);
    }

    #[test]
    fn without_the_flag_a_supplied_pci_device_is_not_registered() {
        let mut board = load_firmware_image_with_pci(
            &hlt_image(),
            &reference_config(),
            pci_with_diagnostic_endpoint(),
        )
        .unwrap();
        assert_eq!(hex(board.handoff_block()), REFERENCE_HANDOFF_HEX);
        assert!(
            board
                .bus_mut()
                .read_physical(ecam_at(ecam_off(3, 0, 0)), AccessWidth::Dword)
                .is_err()
        );
    }

    #[test]
    fn run_boot_executes_commands_submitted_before_the_guest_starts() {
        const ASQ: u64 = 0x0100_0000;
        const ACQ: u64 = 0x0100_1000;
        const DATA: u64 = 0x0100_2000;
        let mut board = load_firmware_image(&nvme_image(&[0xf4]), &nvme_config()).unwrap();
        let mmio = |offset: u64| GuestPhysicalAddress::new(NVME_MMIO_BASE + offset);
        let bus = board.bus_mut();
        let mut program = |offset: u64, width: AccessWidth, value: u64| {
            bus.write_physical(mmio(offset), width, value, |_| {})
                .unwrap();
        };
        program(0x24, AccessWidth::Dword, 0x000F_000F); // AQA: 16 entries each
        program(0x28, AccessWidth::Qword, ASQ);
        program(0x30, AccessWidth::Qword, ACQ);
        program(0x14, AccessWidth::Dword, 0x0046_0001); // CC: EN, IOSQES 6, IOCQES 4
        // Identify Controller, cid 0x42, then the admin SQ tail doorbell.
        let mut sqe = [0u8; 64];
        sqe[0..4].copy_from_slice(&(0x06u32 | (0x42 << 16)).to_le_bytes());
        sqe[24..32].copy_from_slice(&DATA.to_le_bytes());
        sqe[40..44].copy_from_slice(&1u32.to_le_bytes());
        bus.write_flat_bytes(GuestPhysicalAddress::new(ASQ), &sqe, |_| {})
            .unwrap();
        bus.write_physical(mmio(0x1000), AccessWidth::Dword, 1, |_| {})
            .unwrap();
        let nvme = board.nvme().unwrap();
        assert!(nvme.doorbell_pending());
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 1);
        assert!(!nvme.doorbell_pending());
        let mut cqe = [0u8; 16];
        let bus = board.bus_mut();
        bus.read_flat_bytes(GuestPhysicalAddress::new(ACQ), &mut cqe)
            .unwrap();
        let dw3 = u32::from_le_bytes([cqe[12], cqe[13], cqe[14], cqe[15]]);
        assert_eq!(dw3 & 0xFFFF, 0x42, "CID");
        assert_eq!((dw3 >> 16) & 1, 1, "phase tag");
        assert_eq!(dw3 >> 17, 0, "success");
        let mut serial = [0u8; 12];
        bus.read_flat_bytes(GuestPhysicalAddress::new(DATA + 4), &mut serial)
            .unwrap();
        assert_eq!(&serial, b"OD-NVME-0001");
    }

    #[test]
    fn doorbell_pending_stops_quantum_then_host_services_before_the_next_quantum() {
        const ASQ: u64 = 0x0100_0000;
        const ACQ: u64 = 0x0100_1000;
        const DATA: u64 = 0x0100_2000;
        let mut board = load_firmware_image(&nvme_image(&[0xF4]), &nvme_config()).unwrap();
        let nvme = board.nvme().unwrap();
        let mmio = |offset: u64| GuestPhysicalAddress::new(NVME_MMIO_BASE + offset);
        {
            let bus = board.bus_mut();
            for (offset, width, value) in [
                (0x24, AccessWidth::Dword, 0x000F_000F),
                (0x28, AccessWidth::Qword, ASQ),
                (0x30, AccessWidth::Qword, ACQ),
                (0x14, AccessWidth::Dword, 0x0046_0001),
            ] {
                bus.write_physical(mmio(offset), width, value, |_| {})
                    .unwrap();
            }
            let mut sqe = [0u8; 64];
            sqe[0..4].copy_from_slice(&(0x06u32 | (0x42 << 16)).to_le_bytes());
            sqe[24..32].copy_from_slice(&DATA.to_le_bytes());
            sqe[40..44].copy_from_slice(&1u32.to_le_bytes());
            bus.write_flat_bytes(GuestPhysicalAddress::new(ASQ), &sqe, |_| {})
                .unwrap();
            bus.write_physical(mmio(0x1000), AccessWidth::Dword, 1, |_| {})
                .unwrap();
        }
        assert!(nvme.doorbell_pending(), "32-bit MMIO doorbell sets pending");

        let mut stop_checks = 0;
        let first = board.run(
            100,
            || {
                stop_checks += 1;
                nvme.doorbell_pending()
            },
            |_| {},
        );
        assert_eq!(first.exit, PagedProbeExit::Stopped);
        assert_eq!(stop_checks, 1, "the stop was requested by doorbell_pending");
        assert_eq!(
            first.instructions_executed, 0,
            "pending doorbell stops the quantum"
        );
        assert!(nvme.doorbell_pending());
        assert_eq!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(ACQ + 12), AccessWidth::Dword)
                .unwrap(),
            0,
            "CQE must not exist before host service"
        );

        let serviced = nvme.service(board.bus_mut(), |_| {});
        assert_eq!((serviced.commands, serviced.completions), (1, 1));
        assert!(!nvme.doorbell_pending());
        let cqe = board
            .bus_mut()
            .read_physical(GuestPhysicalAddress::new(ACQ + 12), AccessWidth::Dword)
            .unwrap() as u32;
        assert_eq!(cqe & 0xFFFF, 0x42, "CID");
        assert_eq!((cqe >> 16) & 1, 1, "phase tag");
        assert_eq!(cqe >> 17, 0, "success");

        let second = board.run(100, || nvme.doorbell_pending(), |_| {});
        assert_eq!(second.exit, PagedProbeExit::Halted);
        assert_eq!(second.instructions_executed, 1);
    }

    // ---- S7-14a: ACPI fixed hardware on the board (opt-in) ----

    fn pm_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            acpi_pm: true,
            ..reference_config()
        }
    }

    fn io_port(port: u16) -> PortAddress {
        PortAddress::new(port)
    }

    /// `MOV AL,imm8; MOV DX,imm16; OUT DX,AL; HLT`.
    fn out_byte_image(port: u16, value: u8) -> Vec<u8> {
        let [lo, hi] = port.to_le_bytes();
        test_image(&[0xb0, value, 0x66, 0xba, lo, hi, 0xee, 0xf4], &[])
    }

    #[test]
    fn acpi_pm_is_off_by_default_and_the_handoff_never_changes() {
        assert!(!FirmwareBoardConfig::default().acpi_pm);
        let mut off = load(&hlt_image());
        assert_eq!(hex(off.handoff_block()), REFERENCE_HANDOFF_HEX);
        let on = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        assert_eq!(
            on.handoff_block(),
            off.handoff_block(),
            "the PM block is not in the handoff"
        );
        assert!(off.acpi_pm().is_none() && on.acpi_pm().is_some());
        for port in [
            ACPI_PM1A_EVT_BLK,
            ACPI_PM1A_CNT_BLK,
            ACPI_PM_TMR_BLK,
            ACPI_RESET_REG,
        ] {
            assert!(
                matches!(
                    off.bus_mut().read_port(io_port(port), AccessWidth::Byte),
                    Err(BusAccessError::UnmappedPort(_))
                ),
                "{port:#x}"
            );
        }
    }

    #[test]
    fn acpi_pm_registers_answer_through_the_board_bus() {
        let mut board = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        let bus = board.bus_mut();
        assert_eq!(
            bus.read_port(io_port(ACPI_PM1A_CNT_BLK), AccessWidth::Word),
            Ok(u32::from(ACPI_PM1_CNT_SCI_EN)),
            "SCI_EN is set from reset"
        );
        assert_eq!(
            bus.read_port(io_port(ACPI_PM1A_EVT_BLK), AccessWidth::Word),
            Ok(0)
        );
        board.advance_time_ns(1_000_000_000).unwrap();
        assert_eq!(
            board
                .bus_mut()
                .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword),
            Ok(3_579_545),
            "the PM timer follows the board clock"
        );
        assert_eq!(board.acpi_pm().unwrap().stop_request(), None);
    }

    #[test]
    fn s5_nvme_stand_exposes_pm_tmr_on_board_clock_without_linux_profile() {
        let config = FirmwareBoardConfig::s5_nvme_stand();
        assert!(!config.linux_profile);
        let mut board = load_firmware_image(&nvme_image(&[0xf4]), &config).unwrap();
        assert!(board.nvme().is_some());
        assert!(board.acpi_pm().is_some());

        board.advance_time_ns(1_000_000_000).unwrap();
        assert_eq!(
            board
                .bus_mut()
                .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword),
            Ok(3_579_545),
            "S5 PM_TMR follows the board clock"
        );
        assert_eq!(board.acpi_pm().unwrap().stop_request(), None);
    }

    #[test]
    fn acpi_pm_ports_avoid_com1_conf1_and_0xcf9_on_the_fully_populated_board() {
        let d = ACPI_PM_DESCRIPTOR;
        let pm = d.base_port..d.base_port + d.port_bytes as u16;
        let com1 = FIRMWARE_COM1_PORT..FIRMWARE_COM1_PORT + 8;
        let conf1 = PCI_CONF1_BASE_PORT..PCI_CONF1_BASE_PORT + PCI_CONF1_PORT_BYTES as u16;
        for port in pm.clone() {
            assert!(!com1.contains(&port) && !conf1.contains(&port), "{port:#x}");
        }
        assert!(!pm.contains(&0xCF9));
        // The bus refuses overlapping port regions, so a successful build with
        // every optional device proves the map; behaviour is checked below.
        let config = FirmwareBoardConfig {
            second_screen: true,
            nvme: vec![NvmeConfig::default()],
            pci_ecam: true,
            acpi_pm: true,
            ..reference_config()
        };
        let mut board = load_firmware_image(&nvme_image(&[0xf4]), &config).unwrap();
        let bus = board.bus_mut();
        // COM1 line status (THR empty + transmitter empty) still answers.
        assert_eq!(
            bus.read_port(io_port(FIRMWARE_COM1_PORT + 5), AccessWidth::Byte)
                .map(|v| v & 0x60),
            Ok(0x60)
        );
        // conf1 still reaches the PCI device, and 0xCF9 is still UnknownOffset.
        assert_eq!(
            bus.read_port(io_port(PCI_CONF1_BASE_PORT), AccessWidth::Dword),
            Ok(0)
        );
        assert!(matches!(
            bus.read_port(io_port(0xCF9), AccessWidth::Byte),
            Err(BusAccessError::Device {
                source: DeviceError::UnknownOffset,
                ..
            })
        ));
        assert!(matches!(
            bus.write_port(io_port(0xCF9), AccessWidth::Byte, 0x06),
            Err(BusAccessError::Device {
                source: DeviceError::UnknownOffset,
                ..
            })
        ));
        // Writing the PCI reset-like value to 0xCF9 does not stop the machine.
        assert_eq!(board.acpi_pm().unwrap().stop_request(), None);
        // The PM block is on its own device, not on the PCI one.
        assert_eq!(
            board
                .bus_mut()
                .read_port(io_port(ACPI_PM1A_CNT_BLK), AccessWidth::Word),
            Ok(1)
        );
    }

    #[test]
    fn acpi_pm_does_not_alias_mmio_windows_of_the_board() {
        // Ports and MMIO are separate spaces: the PM block adds no MMIO region,
        // so the memory map and the handoff regions are identical to the default.
        let devices = board_devices(true, true, false, true);
        let plain = FirmwareBoardConfig {
            ram_bytes: FIRMWARE_MAX_RAM_BYTES,
            nvme: vec![NvmeConfig::default()],
            pci_ecam: true,
            ..FirmwareBoardConfig::default()
        };
        let with_pm = FirmwareBoardConfig {
            acpi_pm: true,
            ..plain.clone()
        };
        assert_eq!(
            board_map(&plain, &devices).unwrap().regions(),
            board_map(&with_pm, &devices).unwrap().regions()
        );
        // No MMIO device sits at a numerically equal address either.
        for entry in devices.iter().filter(|d| d.is_mmio()) {
            assert!(entry.base > u64::from(u16::MAX));
        }
    }

    #[test]
    fn guest_s5_write_stops_the_run_with_shutdown() {
        // OUT to the high byte of PM1_CNT: SLP_TYP = 5 (bits 10..12) and SLP_EN (bit 13).
        let slp = ((u16::from(ACPI_SLP_TYP_S5) << 10) | ACPI_PM1_CNT_SLP_EN) >> 8;
        let image = out_byte_image(ACPI_PM1A_CNT_BLK + 1, slp as u8);
        let mut board = load_firmware_image(&image, &pm_config()).unwrap();
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Stopped);
        assert_eq!(report.stop_reason, Some(MachineStopReason::Shutdown));
        assert_eq!(report.retired, 3, "MOV, MOV, OUT; the HLT never runs");
        assert_eq!(report.virtual_ns, 3);
        // The stop is latched: running again executes nothing.
        let again = board.run_boot(100).unwrap();
        assert_eq!(again.exit, PagedProbeExit::Stopped);
        assert_eq!(again.stop_reason, Some(MachineStopReason::Shutdown));
        assert_eq!(again.retired, 0);
    }

    #[test]
    fn guest_reset_write_stops_the_run_with_reset() {
        let image = out_byte_image(ACPI_RESET_REG, ACPI_RESET_VALUE);
        let mut board = load_firmware_image(&image, &pm_config()).unwrap();
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Stopped);
        assert_eq!(report.stop_reason, Some(MachineStopReason::Reset));
        assert_eq!(report.retired, 3);
        assert_ne!(Some(MachineStopReason::Shutdown), report.stop_reason);
    }

    #[test]
    fn reset_backend_move_keeps_lease_and_read_only_attachment() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct LeaseProbe(Arc<AtomicUsize>);
        impl Drop for LeaseProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl crate::NvmeBackend for LeaseProbe {
            fn sector_count(&self) -> u64 {
                8
            }
            fn read_sectors(&mut self, _: u64, _: &mut [u8]) -> Result<(), crate::BackendError> {
                Ok(())
            }
            fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), crate::BackendError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), crate::BackendError> {
                Ok(())
            }
        }
        let drops = Arc::new(AtomicUsize::new(0));
        let mut config = pm_config();
        config.nvme = vec![NvmeConfig::default()];
        let image = smp_image(out_byte_image(ACPI_RESET_REG, ACPI_RESET_VALUE));
        let mut board = load_firmware_image(&image, &config).unwrap();
        board
            .nvme()
            .unwrap()
            .attach_backend_read_only(Box::new(LeaseProbe(drops.clone())))
            .unwrap();
        assert!(board.run_boot(100).unwrap().stop_reason == Some(MachineStopReason::Reset));
        let (backend, read_only) = board.into_reset_nvme_backend().ok().flatten().unwrap();
        assert!(read_only);
        assert_eq!(
            drops.load(Ordering::SeqCst),
            0,
            "ownership must survive board destruction"
        );
        let next = load_firmware_image(&image, &config).unwrap();
        next.nvme()
            .unwrap()
            .attach_backend_read_only(backend)
            .unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(next);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    // ---- S4-21e: restart of the processors after a stop ----

    fn two_vcpu_pm_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            vcpu_count: 2,
            ..pm_config()
        }
    }

    #[test]
    fn restart_after_a_guest_reset_returns_the_processors_to_the_entry_state() {
        let image = smp_image(out_byte_image(ACPI_RESET_REG, ACPI_RESET_VALUE));
        let mut board = load_firmware_image(&image, &two_vcpu_pm_config()).unwrap();
        let entry = board.state().clone();
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.stop_reason, Some(MachineStopReason::Reset));
        assert_ne!(*board.state(), entry, "the run moved the boot processor");
        // Events the old run left for the processors: a fixed interrupt and an NMI in the
        // boot processor's Local APIC, an INIT for the application processor.
        board.local_apic().request_fixed_edge(0x41).unwrap();
        let ap_apic = board.local_apic_of(1).unwrap();
        ap_apic.write_icr(1, 0, 4 << 8).unwrap();
        assert!(board.local_apic().pending_nmi());
        board
            .local_apic()
            .write_icr(0, 1, (5 << 8) | (3 << 14))
            .unwrap();
        let ram = board.ram_sha256().unwrap();
        let clock = board.clock();
        assert_eq!(
            board.acpi_pm().unwrap().stop_request(),
            Some(MachineStopReason::Reset)
        );

        assert_eq!(
            board.restart_vcpus(),
            Ok(Some(MachineStopReason::Reset)),
            "the acknowledged stop is the reset"
        );

        assert_eq!(*board.state(), entry);
        let boot = board.vcpu(0).unwrap();
        assert_eq!(boot.guest_efer, FIRMWARE_EFER);
        assert_eq!(boot.guest_cr2, None);
        assert!(boot.legacy.is_none());
        let ap = board.vcpu(1).unwrap();
        assert_eq!(ap.activity(), CpuActivity::WaitForSipi);
        assert!(ap.real_mode().is_some());
        // No old pending event survives, for any vCPU, and the stop is acknowledged.
        for index in 0..2 {
            let apic = board.local_apic_of(index).unwrap();
            assert_eq!(apic.pending(), None, "vCPU {index}");
            assert!(!apic.pending_nmi(), "vCPU {index}");
            assert_eq!(apic.take_startup().unwrap(), Default::default());
        }
        assert_eq!(board.acpi_pm().unwrap().stop_request(), None);
        // Neither RAM nor virtual time moved.
        assert_eq!(board.ram_sha256().unwrap(), ram);
        assert_eq!(board.clock(), clock);

        // The restarted processors run the entry code again on the RAM the guest left.
        let again = board.run_boot(100).unwrap();
        assert_eq!(again.exit, PagedProbeExit::Stopped);
        assert_eq!(again.stop_reason, Some(MachineStopReason::Reset));
        assert_eq!(again.retired, 3);
    }

    #[test]
    fn restart_acknowledges_a_shutdown_once_and_any_other_end_of_a_run_returns_none() {
        let slp = ((u16::from(ACPI_SLP_TYP_S5) << 10) | ACPI_PM1_CNT_SLP_EN) >> 8;
        let image = out_byte_image(ACPI_PM1A_CNT_BLK + 1, slp as u8);
        let mut board = load_firmware_image(&image, &pm_config()).unwrap();
        assert_eq!(
            board.run_boot(100).unwrap().stop_reason,
            Some(MachineStopReason::Shutdown)
        );
        assert_eq!(board.restart_vcpus(), Ok(Some(MachineStopReason::Shutdown)));
        // The stop was taken: a second restart has nothing to acknowledge.
        assert_eq!(board.restart_vcpus(), Ok(None));

        // A halted guest (no stop request) is restartable too and runs again from the entry.
        let mut halted = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        let entry = halted.state().clone();
        let report = halted.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(halted.state().activity, Some(CpuActivity::Halted));
        assert_eq!(halted.restart_vcpus(), Ok(None));
        assert_eq!(*halted.state(), entry);
        assert_eq!(halted.state().activity, Some(CpuActivity::Running));
        assert_eq!(halted.run_boot(100).unwrap().exit, PagedProbeExit::Halted);

        // Without the PM block there is nothing to acknowledge either.
        let mut plain = load(&hlt_image());
        plain.run_boot(100).unwrap();
        assert_eq!(plain.restart_vcpus(), Ok(None));
    }

    #[test]
    fn restart_leaves_the_host_stop_flag_to_the_host() {
        let image = out_byte_image(ACPI_RESET_REG, ACPI_RESET_VALUE);
        let mut board = load_firmware_image(&image, &pm_config()).unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        board.set_host_stop(Arc::clone(&flag));
        board.run_boot(100).unwrap();
        flag.store(true, Ordering::Relaxed);
        board.restart_vcpus().unwrap();
        assert!(
            flag.load(Ordering::Relaxed),
            "the host's STOP request stays"
        );
    }

    #[test]
    fn a_stop_on_the_last_budgeted_instruction_is_not_a_budget_exhaustion() {
        let image = out_byte_image(ACPI_RESET_REG, ACPI_RESET_VALUE);
        let mut board = load_firmware_image(&image, &pm_config()).unwrap();
        let report = board.run_boot(3).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Stopped);
        assert_eq!(report.stop_reason, Some(MachineStopReason::Reset));
    }

    /// A board that ran `MOV AL,imm8; MOV DX,imm16; OUT DX,AL; HLT` on the reset register to its
    /// reset stop.
    fn reset_stopped_board(config: FirmwareBoardConfig) -> LoadedFirmwareBoard {
        let [lo, hi] = ACPI_RESET_REG.to_le_bytes();
        let code = [0xb0, ACPI_RESET_VALUE, 0x66, 0xba, lo, hi, 0xee, 0xf4];
        // `handoff_minor_max` 13: the image takes the TPM handoff of the device test.
        let image = test_image(&code, &[(0x2A, &13u16.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.stop_reason, Some(MachineStopReason::Reset));
        board
    }

    fn ram_at(board: &mut LoadedFirmwareBoard, address: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(address), &mut bytes)
            .unwrap();
        bytes
    }

    fn put_ram(board: &mut LoadedFirmwareBoard, address: u64, bytes: &[u8]) {
        board
            .bus_mut()
            .write_flat_bytes(GuestPhysicalAddress::new(address), bytes, |_| {})
            .unwrap();
    }

    fn mmio32(board: &mut LoadedFirmwareBoard, address: u64) -> u64 {
        board
            .bus_mut()
            .read_physical(GuestPhysicalAddress::new(address), AccessWidth::Dword)
            .unwrap()
    }

    fn put_mmio32(board: &mut LoadedFirmwareBoard, address: u64, value: u64) {
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(address),
                AccessWidth::Dword,
                value,
                |_| {},
            )
            .unwrap();
    }

    #[test]
    fn platform_reset_runs_the_same_firmware_again_on_the_same_board() {
        let mut board = reset_stopped_board(pm_config());
        for cycle in 1..=3u64 {
            board.platform_reset(PlatformResetKind::Cold).unwrap();
            assert_eq!(board.acpi_pm().unwrap().stop_request(), None);
            let report = board.run_boot(100).unwrap();
            assert_eq!(report.exit, PagedProbeExit::Stopped);
            assert_eq!(report.stop_reason, Some(MachineStopReason::Reset));
            assert_eq!(report.retired, 3, "the same instructions every cycle");
            // The virtual clock is not reset: three nanoseconds per run, cumulative.
            assert_eq!(report.virtual_ns, 3 * (cycle + 1));
        }
    }

    /// A platform reset resets the turbo engine: the engine forgets what it derived from guest
    /// memory, including the writes to watched code pages logged before (here one to a page the
    /// test watches, made before the reset).
    #[test]
    fn platform_reset_resets_the_turbo_engine() {
        for kind in [PlatformResetKind::Cold, PlatformResetKind::Warm] {
            let mut board = reset_stopped_board(pm_config());
            if !crate::turbo::test_arena().is_some_and(|arena| board.enable_turbo(arena)) {
                // A host without the engine: nothing to reset (on macOS/aarch64 it must exist).
                assert!(
                    !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                    "no turbo engine"
                );
                return;
            }
            let page = GuestPhysicalAddress::new(0x20_0000);
            board.bus().physical_memory().set_code_watch(page, true);
            board
                .bus_mut()
                .write_flat_bytes(page, &[0x90], |_| {})
                .unwrap();
            board.platform_reset(kind).unwrap();
            assert!(board.turbo_engine().is_some(), "{kind:?}: the engine stays");
            assert_eq!(
                board.bus().physical_memory().take_code_watch_hits(),
                None,
                "{kind:?}: the logged writes were dropped by the reset"
            );
        }
    }

    #[test]
    fn enable_turbo_parts_uses_distinct_arenas_and_init_resets_only_its_engine() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..pm_config()
        };
        let image = test_image(&[0xf4], &[(0x2A, &HANDOFF_MINOR_COM2.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        assert!(!board.enable_turbo_compatibility32());
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "the test host must provide MAP_JIT"
            );
            return;
        };
        let bases: Vec<_> = arenas.iter().map(|arena| arena.base()).collect();
        assert_eq!(bases.len(), 2);
        assert_ne!(bases[0], bases[1]);
        if !board.enable_turbo_parts(arenas) {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "the two turbo engines must be available on macOS/aarch64"
            );
            return;
        }
        assert!(!board.turbo_engine_for(0).unwrap().compatibility32_enabled);
        assert!(!board.turbo_engine_for(1).unwrap().compatibility32_enabled);
        assert!(board.enable_turbo_compatibility32());
        assert!(board.turbo_engine_for(0).unwrap().compatibility32_enabled);
        assert!(board.turbo_engine_for(1).unwrap().compatibility32_enabled);
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        assert_eq!(
            board.thread_parts().err(),
            Some(FirmwareBoardError::Config(
                "thread_parts: parallel execution requires TSO turbo engines"
            ))
        );
        for vcpu in 0..2 {
            assert_eq!(
                board.turbo_engine_for(vcpu).unwrap().memory_order(),
                crate::turbo::MemoryOrder::Relaxed,
                "refused thread parts must preserve the Relaxed engine"
            );
        }
        assert!(
            !board.enable_turbo_parts_with_order(Vec::new(), crate::turbo::MemoryOrder::Tso),
            "a Parallel board's existing Relaxed engines cannot be reused as Tso"
        );
        board.set_execution_mode(crate::ExecutionMode::Interleaved);

        assert_eq!(board.vcpu_count(), 2);
        assert_eq!(
            board.turbo_engine_for(0).unwrap().arena_base_for_test(),
            bases[0]
        );
        assert_eq!(
            board.turbo_engine_for(1).unwrap().arena_base_for_test(),
            bases[1]
        );

        // Seed both per-engine write journals, then apply an architectural INIT to vCPU 1. Its
        // engine must discard its journal while vCPU 0's journal remains untouched.
        let page = GuestPhysicalAddress::new(0x20_0000);
        board
            .bus()
            .physical_memory()
            .set_code_watch_for(0, page, true);
        board
            .bus()
            .physical_memory()
            .set_code_watch_for(1, page, true);
        board
            .bus_mut()
            .write_flat_bytes(page, &[0x90], |_| {})
            .unwrap();

        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, (5 << 8) | (3 << 14))
            .unwrap();
        assert!(board.apply_pending_startup(1).unwrap().init);
        assert!(board.turbo_engine_for(0).unwrap().compatibility32_enabled);
        assert!(board.turbo_engine_for(1).unwrap().compatibility32_enabled);
        assert!(
            board
                .bus()
                .physical_memory()
                .take_code_watch_hits_for(1)
                .is_none()
        );
        assert!(
            board
                .bus()
                .physical_memory()
                .take_code_watch_hits_for(0)
                .is_some(),
            "INIT for vCPU 1 must not reset vCPU 0's engine"
        );
    }

    #[test]
    fn tso_turbo_parts_require_parallel_mode_for_multiple_vcpus() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..pm_config()
        };
        let image = test_image(&[0xf4], &[(0x2A, &HANDOFF_MINOR_COM2.to_le_bytes())]);
        let mut interleaved = load_firmware_image(&image, &config).unwrap();
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
            return;
        };

        assert!(!interleaved.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        assert!(interleaved.turbo_engine_for(0).is_none());
        assert!(interleaved.turbo_engine_for(1).is_none());

        let mut parallel = load_firmware_image(&image, &config).unwrap();
        parallel.set_execution_mode(crate::ExecutionMode::Parallel);
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
            return;
        };
        assert!(parallel.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        assert!(parallel.enable_turbo_compatibility32());
        parallel.enable_clock_owner().unwrap();
        drop(
            parallel
                .thread_parts()
                .expect("Parallel mode admits TSO turbo engines"),
        );
        for vcpu in 0..2 {
            assert_eq!(
                parallel.turbo_engine_for(vcpu).unwrap().memory_order(),
                crate::turbo::MemoryOrder::Tso
            );
            assert!(
                parallel
                    .turbo_engine_for(vcpu)
                    .unwrap()
                    .compatibility32_enabled
            );
        }

        // The public mode switch can change a board after engine creation. Admission must reject
        // another TSO request before the existing-engine fast path, and the interleaved quantum
        // must refuse the now-incompatible engines before exposing thread parts.
        parallel.set_execution_mode(crate::ExecutionMode::Interleaved);
        assert!(
            !parallel.enable_turbo_parts_with_order(Vec::new(), crate::turbo::MemoryOrder::Tso)
        );
        for vcpu in 0..2 {
            assert_eq!(
                parallel.turbo_engine_for(vcpu).unwrap().memory_order(),
                crate::turbo::MemoryOrder::Tso,
                "the rejected re-admission must not replace an engine"
            );
        }
        assert_eq!(
            parallel.windows_interleaved_quantum_parts().err(),
            Some(FirmwareBoardError::Config(
                "interleaved quantum parts: TSO turbo engines require parallel execution"
            ))
        );

        let single_config = FirmwareBoardConfig {
            vcpu_count: 1,
            ..pm_config()
        };
        let mut single = load_firmware_image(&image, &single_config).unwrap();
        let Some(arena) = crate::turbo::test_arena() else {
            assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
            return;
        };
        assert!(single.enable_turbo_parts_with_order(vec![arena], crate::turbo::MemoryOrder::Tso));
        assert_eq!(
            single.turbo_engine().unwrap().memory_order(),
            crate::turbo::MemoryOrder::Tso,
            "single-vCPU TSO remains available for diagnostics"
        );
    }

    #[test]
    fn cold_reset_zeroes_ram_warm_reset_keeps_it_and_both_restore_the_entry_contract() {
        for kind in [PlatformResetKind::Cold, PlatformResetKind::Warm] {
            let mut board = reset_stopped_board(pm_config());
            // Markers in low RAM and far above the tables, garbage over the shadow, the handoff
            // block and the boot page tables, the way a running firmware leaves them.
            let markers = [0x2_0000u64, 0x0100_0000];
            for at in markers {
                put_ram(&mut board, at, &[0xA5; 64]);
            }
            let root = board.page_table_root;
            for at in [
                FIRMWARE_LINK_BASE + 0x100,
                FIRMWARE_HANDOFF_GPA + 8,
                root + 8,
            ] {
                put_ram(&mut board, at, &[0xCC; 8]);
            }
            // The firmware's `MOV CR3` moved the walk root to its own tables.
            board.page_table_root = 0x0015_0000;
            board.vcpus[0].state.cr3 = Some(0x0015_0000);
            board.vcpus[0].state.rip = 0x1234;
            board.vcpus[0].state.gpr[Register::Rsp as usize] = 0x5678;

            board.platform_reset(kind).unwrap();

            let expected = if kind == PlatformResetKind::Cold {
                0
            } else {
                0xA5
            };
            for at in markers {
                assert_eq!(ram_at(&mut board, at, 64), vec![expected; 64], "{kind:?}");
            }
            let mut rom = vec![0; FIRMWARE_IMAGE_BYTES];
            board
                .bus_mut()
                .read_flat_bytes(GuestPhysicalAddress::new(FIRMWARE_ROM_BASE), &mut rom)
                .unwrap();
            assert_eq!(ram_at(&mut board, FIRMWARE_LINK_BASE, rom.len()), rom);
            let handoff = board.handoff_block().to_vec();
            assert_eq!(
                ram_at(&mut board, FIRMWARE_HANDOFF_GPA, handoff.len()),
                handoff
            );
            let tables = board.reset_source.as_ref().unwrap().tables.clone();
            assert_eq!(ram_at(&mut board, root, tables.len()), tables);
            assert_eq!(
                board.page_table_root, root,
                "{kind:?}: the walk root is the boot one"
            );
            let state = board.state();
            assert_eq!(state.rip, FIRMWARE_LINK_BASE + 0x40);
            assert_eq!(state.gpr[Register::Rsp as usize], FIRMWARE_BOOT_STACK_TOP);
            assert_eq!(state.gpr[Register::Rdi as usize], FIRMWARE_HANDOFF_GPA);
            // No CR3 of the vCPU's own: the interpreter walks from the boot tables again (the
            // `#PF` of the first Warm run came from a stale root).
            assert_eq!(state.cr3, None, "{kind:?}");
            assert_eq!(board.guest_efer(), FIRMWARE_EFER);
        }
    }

    #[test]
    fn platform_reset_takes_the_devices_to_power_on_and_keeps_the_clock() {
        let config = FirmwareBoardConfig {
            acpi_pm: true,
            acpi_tables: true,
            nvram: Some(NvramConfig::Empty),
            nvme: vec![NvmeConfig::default()],
            tpm: Some(TpmConfig {
                entropy: vec![0x55; 48],
                snapshot: None,
            }),
            ..reference_config()
        };
        let mut board = reset_stopped_board(config);
        // PM block: an enabled event.
        let pm_en = ACPI_PM1A_EVT_BLK + 2;
        board
            .bus_mut()
            .write_port(io_port(pm_en), AccessWidth::Word, 1)
            .unwrap();
        // COM1: a byte in the holding register.
        board
            .bus_mut()
            .write_port(io_port(FIRMWARE_COM1_PORT), AccessWidth::Byte, 0x41)
            .unwrap();
        assert!(board.uart.holding_occupied());
        // NVMe: the admin queue size the driver programmed.
        put_mmio32(&mut board, NVME_MMIO_BASE + 0x24, 0x001f_001f);
        assert_eq!(mmio32(&mut board, NVME_MMIO_BASE + 0x24), 0x001f_001f);
        // NVRAM: a transfer address, and a committed bank that must survive.
        let nvram =
            crate::nvram_device::NVRAM_MMIO_BASE + crate::nvram_device::NVRAM_STORE_BYTES as u64;
        put_mmio32(&mut board, nvram, 0x1234);
        let committed = board.nvram_snapshot().unwrap();
        // TPM CRB: a granted locality.
        let crb_loc_ctrl = TPM_CRB_BASE + 0x08;
        let crb_loc_sts = TPM_CRB_BASE + 0x0c;
        put_mmio32(&mut board, crb_loc_ctrl, 1);
        assert_eq!(mmio32(&mut board, crb_loc_sts), 1);
        let before = board.clock().now_ns();
        assert!(before > 0);

        board.platform_reset(PlatformResetKind::Cold).unwrap();

        assert_eq!(board.acpi_pm().unwrap().stop_request(), None);
        let pm_en_value = board
            .bus_mut()
            .read_port(io_port(pm_en), AccessWidth::Word)
            .unwrap();
        assert_eq!(pm_en_value, 0);
        assert!(!board.uart.holding_occupied());
        assert_eq!(mmio32(&mut board, NVME_MMIO_BASE + 0x24), 0);
        assert_eq!(mmio32(&mut board, nvram), 0);
        assert_eq!(board.nvram_snapshot().unwrap(), committed);
        assert_eq!(mmio32(&mut board, crb_loc_sts), 0);
        assert_eq!(board.clock().now_ns(), before, "time does not move");
        // COM1 is configured again as at load, and the firmware runs to its reset again.
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.stop_reason, Some(MachineStopReason::Reset));
    }

    #[test]
    fn platform_reset_refuses_a_linux_board_and_changes_nothing() {
        let mut board = linux_board();
        let rip = board.state().rip;
        assert!(matches!(
            board.platform_reset(PlatformResetKind::Cold),
            Err(FirmwareBoardError::Config(_))
        ));
        assert_eq!(board.state().rip, rip);
    }

    #[test]
    fn reboot_app_needs_tpm_and_nvram() {
        let config = FirmwareBoardConfig {
            fv_app: Some(FirmwareFvApp::Reboot),
            acpi_pm: true,
            acpi_tables: true,
            ..reference_config()
        };
        assert!(matches!(
            validate_config(&config),
            Err(FirmwareBoardError::Config(_))
        ));
        let full = FirmwareBoardConfig {
            nvram: Some(NvramConfig::Empty),
            tpm: Some(TpmConfig {
                entropy: vec![0; 48],
                snapshot: None,
            }),
            ..config
        };
        assert!(validate_config(&full).is_ok());
        let block = firmware_handoff_block(&full).unwrap();
        assert_eq!(u16::from_le_bytes([block[0x0a], block[0x0b]]), 13);
        assert_eq!(
            u32::from_le_bytes(block[0xa0..0xa4].try_into().unwrap()),
            10
        );
    }

    #[test]
    fn other_reset_values_and_a_board_without_the_flag_do_not_stop() {
        let mut board =
            load_firmware_image(&out_byte_image(ACPI_RESET_REG, 0x05), &pm_config()).unwrap();
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.stop_reason, None);
        // Without the flag the port does not exist: a bus error, not a stop.
        let mut off = load(&out_byte_image(ACPI_RESET_REG, ACPI_RESET_VALUE));
        let report = off.run_boot(100).unwrap();
        assert!(
            matches!(report.exit, PagedProbeExit::PortIo(_)),
            "{:?}",
            report.exit
        );
        assert_eq!(report.stop_reason, None);
    }

    #[test]
    fn the_pm_timer_follows_the_board_clock() {
        let mut board = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        board.advance_time_ns(2_000_000_000).unwrap();
        let first = board
            .bus_mut()
            .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword)
            .unwrap();
        board.advance_time_ns(1_000_000).unwrap();
        let second = board
            .bus_mut()
            .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword)
            .unwrap();
        assert_eq!(first, 7_159_090);
        assert_eq!(second - first, 3_579);
        assert_eq!(board.clock().now_ns(), 2_001_000_000);
    }

    #[test]
    fn run_boot_advances_the_clock_by_retired_instructions_and_pm_tmr_sees_it() {
        let mut board = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        // One tick of the PM timer (3.579545 MHz) completes at exactly 1 s.
        board.advance_time_ns(999_999_999).unwrap();
        let tmr = |board: &mut LoadedFirmwareBoard| {
            board
                .bus_mut()
                .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword)
                .unwrap()
        };
        assert_eq!(tmr(&mut board), 3_579_544);
        let report = board.run_boot(10).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 1, "HLT");
        assert_eq!(report.virtual_ns, 1_000_000_000);
        assert_eq!(board.clock().now_ns(), 1_000_000_000);
        assert_eq!(
            tmr(&mut board),
            3_579_545,
            "the retired HLT moved the timer"
        );
    }

    /// MOV AL,'X'; MOV DX,0x3F8; OUT DX,AL; MOV AL,'Y'; OUT DX,AL; MOV AL,'Z'; OUT DX,AL; HLT.
    fn com1_xyz_image() -> Vec<u8> {
        test_image(
            &[
                0xb0, b'X', 0x66, 0xba, 0xf8, 0x03, 0xee, 0xb0, b'Y', 0xee, 0xb0, b'Z', 0xee, 0xf4,
            ],
            &[],
        )
    }

    #[test]
    fn com1_lf_trace_keeps_unified_execution_and_records_boundary() {
        // OUT LF ends a Turbo port boundary; the following NOP and HLT must not be in the LF count.
        let image = minor2_image(&[0xb0, b'\n', 0x66, 0xba, 0xf8, 0x03, 0xee, 0x90, 0xf4]);
        let Some(arena_a) = crate::turbo::test_arena() else {
            return;
        };
        let Some(arena_b) = crate::turbo::test_arena() else {
            return;
        };
        let mut plain = load_firmware_image(&image, &linux_config()).unwrap();
        let mut traced = load_firmware_image(&image, &linux_config()).unwrap();
        assert!(plain.enable_turbo(arena_a));
        assert!(traced.enable_turbo(arena_b));
        assert!(traced.enable_com1_lf_trace());
        let initial = traced.vcpus[0].state.clone();
        let run = |board: &mut LoadedFirmwareBoard| {
            crate::run_firmware_unified_guest(
                board,
                1000,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap()
        };
        let left = run(&mut plain);
        let right = run(&mut traced);
        assert_eq!(left.run, right.run);
        assert_eq!(plain.state(), traced.state());
        assert_eq!(plain.com1_transcript(), traced.com1_transcript());
        assert_eq!(
            plain
                .turbo_engine_for(0)
                .unwrap()
                .generated_words_for_test(),
            traced
                .turbo_engine_for(0)
                .unwrap()
                .generated_words_for_test()
        );
        let trace = traced.com1_log.lf_trace.as_ref().unwrap();
        assert_eq!(trace.dropped, 0);
        assert!(!trace.clock_error);
        let &(offset, marker_retired, marker_ns) = trace.lines.last().expect("LF event");
        assert_eq!(traced.com1_transcript()[offset as usize], b'\n');
        let (final_retired, final_ns, _, final_bytes) = trace.final_event.as_ref().unwrap();
        assert_eq!(*final_retired, right.run.retired);
        assert_eq!(*final_retired - marker_retired, 2);
        assert!(*final_ns >= marker_ns);
        assert_eq!(*final_bytes, right.run.com1.len() as u64);
        traced.vcpus[0].state = initial;
        let again = run(&mut traced);
        let trace = traced.com1_log.lf_trace.as_ref().unwrap();
        assert_eq!(trace.lines.len(), 1);
        assert_eq!(trace.lines[0].0, offset);
        assert_eq!(trace.lines[0].1, marker_retired);
        assert_eq!(trace.final_event.as_ref().unwrap().0, again.run.retired);
    }

    #[test]
    fn com1_lf_trace_refuses_parallel_and_counts_overflow() {
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        assert!(!board.enable_com1_lf_trace());
        let mut trace = Com1LfTrace::new();
        for offset in 0..=COM1_LF_TRACE_LIMIT {
            trace.line(offset as u64, 0);
        }
        assert_eq!(trace.lines.len(), COM1_LF_TRACE_LIMIT);
        assert_eq!(trace.dropped, 1);
    }

    #[test]
    fn background_slow_window_respects_markers_deadlines_and_detaches() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-window-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("report.txt");
        assert!(board.enable_background_slow_window(path.clone()));
        board
            .com1_log
            .bytes
            .extend_from_slice(b"  Running Object Detection\n  Running Background Blur");
        board.com1_log.slow_window.as_mut().unwrap().observe_lines(
            &board.com1_log.bytes,
            std::time::Instant::now(),
            10,
        );
        board.poll_background_slow_window(10);
        assert!(
            board
                .com1_log
                .slow_window
                .as_ref()
                .unwrap()
                .marker
                .is_none()
        );
        board.com1_log.bytes.push(b'\n');
        board.com1_log.slow_window.as_mut().unwrap().observe_lines(
            &board.com1_log.bytes,
            std::time::Instant::now(),
            11,
        );
        board.poll_background_slow_window(11);
        let window = board.com1_log.slow_window.as_mut().unwrap();
        window.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(56),
            11,
            52,
        ));
        board.poll_background_slow_window(20);
        assert!(board.turbo[0].as_ref().unwrap().profile_is_enabled());
        let window = board.com1_log.slow_window.as_mut().unwrap();
        window.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(66),
            11,
            52,
        ));
        window.start = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(10),
            20,
        ));
        board.poll_background_slow_window(30);
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.contains("marker_retired=11 start_retired=20 end_retired=30"));
        assert!(report.contains("turbo profile:"));
        assert!(!board.enable_background_slow_window(path.clone()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hdr_slow_and_lf_trace_reject_both_enable_orders() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let path = std::env::temp_dir().join(format!(
            "od-hdr-lf-conflict-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        assert!(board.enable_com1_lf_trace());
        assert!(!board.enable_hdr_slow_window(path.clone()));
        board.com1_log.lf_trace = None;
        assert!(board.enable_hdr_slow_window(path.clone()));
        assert!(!board.enable_com1_lf_trace());
        board.com1_log.slow_window = None;
        assert!(board.enable_background_slow_window(path));
        assert!(board.enable_com1_lf_trace());
    }

    #[test]
    fn object_remover_slow_and_lf_trace_reject_both_enable_orders() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let path = std::env::temp_dir().join(format!(
            "od-object-remover-lf-conflict-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        assert!(board.enable_com1_lf_trace());
        assert!(!board.enable_object_remover_slow_window(path.clone()));
        board.com1_log.lf_trace = None;
        assert!(board.enable_object_remover_slow_window(path.clone()));
        assert!(!board.enable_com1_lf_trace());
        board.com1_log.slow_window = None;
        assert!(!path.exists());
    }

    #[test]
    fn object_remover_window_uses_ordered_marker_and_report_contract() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-object-remover-window-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("window.txt");
        assert!(board.enable_object_remover_slow_window(path.clone()));
        let marker_line = b"  Running Object Remover\n";
        let transcript = b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n";
        let marker_offset = transcript
            .windows(marker_line.len())
            .position(|line| line == marker_line)
            .unwrap()
            + marker_line.len()
            - 1;
        board.com1_log.bytes.extend_from_slice(transcript);
        let marker = std::time::Instant::now() - std::time::Duration::from_secs(56);
        board
            .com1_log
            .slow_window
            .as_mut()
            .unwrap()
            .observe_lines(transcript, marker, 11);
        assert_eq!(
            board.com1_log.slow_window.as_ref().unwrap().marker,
            Some((marker, 11, marker_offset as u64))
        );
        board.poll_background_slow_window(20);
        assert!(board.turbo[0].as_ref().unwrap().profile_is_enabled());

        let now = std::time::Instant::now();
        let window = board.com1_log.slow_window.as_mut().unwrap();
        window.marker = Some((
            now - std::time::Duration::from_secs(66),
            11,
            marker_offset as u64,
        ));
        window.start = Some((now - std::time::Duration::from_secs(10), 20));
        board.poll_background_slow_window(30);

        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.starts_with("object-remover-slow-window-v1\n"));
        assert!(report.contains(&format!(
            "run_id={} ",
            dir.file_name().unwrap().to_string_lossy()
        )));
        assert!(report.contains(&format!(
            "marker_offset={marker_offset} marker_retired=11 start_retired=20 end_retired=30"
        )));
        assert!(report.contains("turbo profile:"));
        assert!(report.contains("object-remover mxcsr controls"));
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn object_remover_retired_window_uses_first_boundaries() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-object-remover-retired-window-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("window.txt");
        assert!(!board.enable_object_remover_slow_retired_window(path.clone(), 0, 20, 30));
        assert!(board.enable_object_remover_slow_retired_window(path.clone(), 11, 20, 30));
        board.com1_log.slow_window.as_mut().unwrap().marker =
            Some((std::time::Instant::now(), 11, 52));
        board.poll_background_slow_window(19);
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        board.poll_background_slow_window(24);
        assert!(board.turbo[0].as_ref().unwrap().profile_is_enabled());
        board.poll_background_slow_window(29);
        assert!(board.turbo[0].as_ref().unwrap().profile_is_enabled());
        board.poll_background_slow_window(34);

        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.starts_with("object-remover-slow-retired-v1\n"));
        assert!(report.contains("marker_retired=11 start_retired=24 end_retired=34"));
        assert!(report.contains("start_ns="));
        assert!(report.contains("end_ns="));
        assert!(report.contains("duration_ns="));
        assert!(report.contains("turbo profile:"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn object_remover_retired_window_rejects_marker_mismatch_and_full_overshoot() {
        let dir = std::env::temp_dir().join(format!(
            "od-object-remover-retired-invalid-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, observed_marker, retired) in [("marker", 12, 20), ("overshoot", 11, 30)] {
            let Some(arena) = crate::turbo::test_arena() else {
                return;
            };
            let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
            assert!(board.enable_turbo(arena));
            let path = dir.join(format!("{name}.txt"));
            assert!(board.enable_object_remover_slow_retired_window(path.clone(), 11, 20, 30));
            board.com1_log.slow_window.as_mut().unwrap().marker =
                Some((std::time::Instant::now(), observed_marker, 52));
            board.poll_background_slow_window(retired);
            assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
            assert!(!path.exists());
            assert!(board.com1_log.slow_window.is_none());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hdr_slow_window_bounds_report_and_late_fail_closed() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-hdr-window-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("report.txt");
        assert!(board.enable_hdr_slow_window(path.clone()));
        let window = board.com1_log.slow_window.as_mut().unwrap();
        window.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(56),
            11,
            52,
        ));
        board.poll_background_slow_window(20);
        assert!(board.turbo[0].as_ref().unwrap().profile_is_enabled());
        let window = board.com1_log.slow_window.as_mut().unwrap();
        window.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(66),
            11,
            52,
        ));
        window.start = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(10),
            20,
        ));
        board.poll_background_slow_window(30);
        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.starts_with("hdr-slow-window-v1\n"));
        assert!(
            report.contains("marker_offset=52 marker_retired=11 start_retired=20 end_retired=30")
        );
        assert!(report.contains("hdr mxcsr controls"));
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        std::fs::remove_file(&path).unwrap();
        assert!(board.enable_hdr_slow_window(path.clone()));
        board.com1_log.slow_window.as_mut().unwrap().marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(59),
            1,
            2,
        ));
        board.poll_background_slow_window(3);
        assert!(!path.exists() && !board.turbo[0].as_ref().unwrap().profile_is_enabled());
        assert!(board.enable_hdr_slow_window(path.clone()));
        board.com1_log.slow_window.as_mut().unwrap().marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(56),
            1,
            2,
        ));
        board.poll_background_slow_window(3);
        board.com1_log.slow_window.as_mut().unwrap().marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(69),
            1,
            2,
        ));
        board.poll_background_slow_window(4);
        assert!(!path.exists() && !board.turbo[0].as_ref().unwrap().profile_is_enabled());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn horizon_pc_tracker_requires_order_and_complete_lines() {
        let now = std::time::Instant::now();
        assert!(pc_wall_pre_in_window(
            std::time::Duration::from_secs(55),
            60
        ));
        assert!(pc_wall_pre_in_window(
            std::time::Duration::from_secs(58),
            60
        ));
        assert!(!pc_wall_pre_in_window(
            std::time::Duration::from_millis(58_001),
            60
        ));
        let mut window = BackgroundSlowWindow::new("unused".into());
        window.section = PcSection::Horizon;
        let prefix =
            b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Det";
        window.observe_lines(prefix, now, 10);
        assert!(window.marker.is_none());
        let mut complete = prefix.to_vec();
        complete.extend_from_slice(b"ection\n");
        window.observe_lines(&complete, now, 20);
        assert_eq!(window.marker.unwrap().1, 20);
        assert_eq!(window.marker.unwrap().2, (complete.len() - 1) as u64);
        assert!(!window.finished);
        complete.extend_from_slice(b"  Running Object Remover\n");
        window.observe_lines(&complete, now, 21);
        assert!(window.finished);
        for bytes in [
            &b"  Running Object Detection\n  Running Horizon Detection\n"[..],
            &b"  Running Object Detection\n  Running Background Blur\n  Running Background Blur\n"
                [..],
        ] {
            let mut invalid = BackgroundSlowWindow::new("unused".into());
            invalid.section = PcSection::Horizon;
            invalid.observe_lines(bytes, now, 1);
            assert!(invalid.finished);
        }
    }

    #[test]
    fn object_remover_pc_tracker_requires_order_and_complete_lines() {
        let now = std::time::Instant::now();
        let prefix = b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Rem";
        let mut tracker = BackgroundSlowWindow::new("unused".into());
        tracker.section = PcSection::ObjectRemover;
        tracker.observe_lines(prefix, now, 10);
        assert!(tracker.marker.is_none());
        let mut complete = prefix.to_vec();
        complete.extend_from_slice(b"over\n");
        tracker.observe_lines(&complete, now, 20);
        assert_eq!(tracker.marker.unwrap().1, 20);
        assert_eq!(tracker.marker.unwrap().2, (complete.len() - 1) as u64);
        assert!(!tracker.finished);
        complete.extend_from_slice(b"  Running HDR\n");
        tracker.observe_lines(&complete, now, 21);
        assert!(tracker.finished);
        tracker.reset();
        assert!(tracker.section == PcSection::ObjectRemover);
        assert!(tracker.marker.is_none() && !tracker.finished && tracker.scanned == 0);
        tracker.observe_lines(
            &complete[..complete.len() - b"  Running HDR\n".len()],
            now,
            30,
        );
        assert_eq!(tracker.marker.unwrap().1, 30);
        let mut multi_core = BackgroundSlowWindow::new("unused".into());
        multi_core.section = PcSection::ObjectRemover;
        multi_core.observe_lines(
            b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Multi-Core\n",
            now,
            31,
        );
        assert!(multi_core.finished && multi_core.marker.is_some());
        for bytes in [
            &b"  Running Object Detection\n  Running Background Blur\n  Running Object Remover\n"[..],
            &b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Horizon Detection\n"[..],
            &b"  Running Object Detection\n  Running Other\n  Running Background Blur\n"[..],
            &b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Running Object Remover\n"[..],
        ] {
            let mut invalid = BackgroundSlowWindow::new("unused".into());
            invalid.section = PcSection::ObjectRemover;
            invalid.observe_lines(bytes, now, 1);
            assert!(invalid.finished);
        }
    }

    #[test]
    fn hdr_slow_tracker_requires_complete_order_and_resets() {
        let now = std::time::Instant::now();
        let mut window = BackgroundSlowWindow::new("unused".into());
        window.section = PcSection::Hdr;
        let prefix = b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Running HD";
        window.observe_lines(prefix, now, 7);
        assert!(window.marker.is_none() && !window.finished);
        let mut bytes = prefix.to_vec();
        bytes.extend_from_slice(b"R\n");
        window.observe_lines(&bytes, now, 9);
        assert_eq!(window.marker.unwrap().1, 9);
        assert_eq!(window.marker.unwrap().2, (bytes.len() - 1) as u64);
        bytes.extend_from_slice(b"  Running Unknown\n");
        window.observe_lines(&bytes, now, 10);
        assert!(window.finished);
        window.reset();
        assert!(window.section == PcSection::Hdr && !window.finished && window.marker.is_none());
        let partial = b"  Running Object Detection\n  Multi-Core\r";
        window.observe_lines(partial, now, 11);
        assert!(!window.finished);
        let mut complete = partial.to_vec();
        complete.push(b'\n');
        window.observe_lines(&complete, now, 12);
        assert!(window.finished);
        window.reset();
        for bytes in [
            &b"  Running Object Detection\n  Running Background Blur\n  Running HDR\n"[..],
            &b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Running Object Remover\n"[..],
            &b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Running HDR\n  Running HDR\n"[..],
            &b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Running HDR\n  Multi-Core\r\n"[..],
        ] {
            let mut invalid = BackgroundSlowWindow::new("unused".into());
            invalid.section = PcSection::Hdr;
            invalid.observe_lines(bytes, now, 1);
            assert!(invalid.finished);
        }
    }

    #[test]
    fn background_slow_window_rejects_marker_order() {
        let mut window = BackgroundSlowWindow::new("unused".into());
        let now = std::time::Instant::now();
        window.observe_lines(
            b"  Running Background Blur\n  Running Object Detection\n",
            now,
            1,
        );
        assert!(window.finished);
        let mut window = BackgroundSlowWindow::new("unused".into());
        window.observe_lines(
            b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n",
            now,
            2,
        );
        assert!(window.finished);
        let mut window = BackgroundSlowWindow::new("unused".into());
        window.observe_lines(
            b"  Running Horizon Detection\n  Running Object Detection\n  Running Background Blur\n",
            now,
            3,
        );
        assert!(window.finished);
        let mut window = BackgroundSlowWindow::new("unused".into());
        window.section = PcSection::ObjectRemover;
        window.observe_lines(
            b"  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n  Multi-Core\n",
            now,
            4,
        );
        assert!(window.finished && window.marker.is_some());
        for name in ["Ray Tracer", "Structure from Motion", "Unknown Future"] {
            let mut window = BackgroundSlowWindow::new("unused".into());
            window.observe_lines(format!("  Running {name}\n").as_bytes(), now, 4);
            assert!(window.finished, "{name}");
        }
    }

    #[test]
    fn background_slow_window_fails_closed_at_boundaries() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let path = std::env::temp_dir().join(format!(
            "od-window-reject-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let make_window = |seconds| {
            let mut window = BackgroundSlowWindow::new(path.clone());
            window.object_seen = true;
            window.marker = Some((
                std::time::Instant::now() - std::time::Duration::from_secs(seconds),
                1,
                2,
            ));
            window
        };
        board.com1_log.slow_window = Some(make_window(59));
        board.poll_background_slow_window(2);
        assert!(!path.exists());
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        board.com1_log.slow_window = Some(make_window(56));
        board.poll_background_slow_window(3);
        assert!(board.turbo[0].as_ref().unwrap().profile_is_enabled());
        let window = board.com1_log.slow_window.as_mut().unwrap();
        window.finished = true;
        board.poll_background_slow_window(4);
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        assert!(!path.exists());
        board.com1_log.slow_window = Some(make_window(56));
        board.poll_background_slow_window(5);
        board.com1_log.slow_window.as_mut().unwrap().marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(69),
            1,
            2,
        ));
        board.poll_background_slow_window(6);
        assert!(!board.turbo[0].as_ref().unwrap().profile_is_enabled());
        assert!(!path.exists());
    }

    #[test]
    fn background_slow_window_resets_scanner_on_board_reuse() {
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let image = minor2_image(&[0xb0, b'\n', 0x66, 0xba, 0xf8, 0x03, 0xee, 0xee, 0xf4]);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let path = std::env::temp_dir().join(format!(
            "od-window-reuse-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        assert!(board.enable_background_slow_window(path));
        let initial = board.vcpus[0].state.clone();
        for (budget, expected) in [(1000, 2), (3, 1)] {
            crate::run_firmware_unified_guest(
                &mut board,
                budget,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap();
            assert_eq!(
                board.com1_log.slow_window.as_ref().unwrap().scanned,
                expected
            );
            board.vcpus[0].state = initial.clone();
        }
    }

    #[test]
    fn background_pc_snapshot_is_atomic_and_preserves_engine_state() {
        if std::env::var_os("OD_PC_SNAPSHOT_TEST_CHILD").is_none() {
            for mode in ["wall", "retired", "remover"] {
                let mut command = std::process::Command::new(std::env::current_exe().unwrap());
                command.arg("--exact")
                .arg("firmware_board::tests::background_pc_snapshot_is_atomic_and_preserves_engine_state")
                .env("OD_PC_SNAPSHOT_TEST_CHILD", "1")
                .env("OD_PC_SNAPSHOT_TEST_MODE", mode)
                .env("OD_TURBO_PC_MAP_RUNNER_SHA256", "a".repeat(64))
                .env("OD_TURBO_PC_MAP_SOURCE_SHA256", "b".repeat(64))
                .env_remove("OD_TURBO_PC_DETAIL_RIP");
                if mode != "remover" {
                    command.env("OD_TURBO_PC_DETAIL_RIP", "0x4000");
                }
                assert!(command.status().unwrap().success());
            }
            return;
        }
        let mode = std::env::var("OD_PC_SNAPSHOT_TEST_MODE").unwrap();
        let retired_mode = mode == "retired";
        let remover_mode = mode == "remover";
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-pc-snapshot-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("snapshot");
        board.turbo[0]
            .as_mut()
            .unwrap()
            .enable_pc_map_for_test(dir.join("unused"));
        if !remover_mode {
            board.turbo[0].as_mut().unwrap().add_pc_detail_for_test();
        }
        let signal = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        if remover_mode {
            assert!(board.enable_object_remover_pc_snapshot(
                base.clone(),
                "a".repeat(64),
                "b".repeat(64),
                signal.clone(),
            ));
        } else {
            assert!(!board.enable_horizon_pc_snapshot(
                base.clone(),
                "a".repeat(64),
                "b".repeat(64),
                signal.clone(),
            ));
            assert!(!board.enable_object_remover_pc_snapshot(
                base.clone(),
                "a".repeat(64),
                "b".repeat(64),
                signal.clone(),
            ));
            assert!(board.enable_background_pc_snapshot(
                base.clone(),
                "a".repeat(64),
                "b".repeat(64),
                signal.clone(),
                retired_mode,
                315
            ));
        }
        let state = board.state().clone();
        let words = board.turbo[0].as_ref().unwrap().generated_words_for_test();
        let snapshot = board.com1_log.pc_snapshot.as_mut().unwrap();
        snapshot.tracker.object_seen = true;
        snapshot.tracker.marker = Some((
            std::time::Instant::now()
                - std::time::Duration::from_secs(if remover_mode { 56 } else { 311 }),
            11,
            50,
        ));
        let pre_retired = if retired_mode {
            11 + 20_750_000_000
        } else {
            20
        };
        if retired_mode {
            board.poll_background_pc_snapshot(pre_retired - 1);
            assert!(!base.with_extension("pre").exists());
        }
        board.poll_background_pc_snapshot(pre_retired);
        assert_eq!(signal.load(std::sync::atomic::Ordering::Acquire), 1);
        assert!(base.with_extension("pre").exists());
        signal.store(2, std::sync::atomic::Ordering::Release);
        board.com1_log.pc_snapshot.as_mut().unwrap().tracker.marker = Some((
            std::time::Instant::now()
                - std::time::Duration::from_secs(if remover_mode { 61 } else { 326 }),
            11,
            50,
        ));
        let post_retired = pre_retired + 2;
        board.poll_background_pc_snapshot(post_retired);
        assert_eq!(board.state(), &state);
        assert_eq!(
            board.turbo[0].as_ref().unwrap().generated_words_for_test(),
            words
        );
        assert!(board.turbo[0].as_ref().unwrap().has_profile_and_pc_map());
        let map = std::fs::read(base.with_extension("map")).unwrap();
        let ready = std::fs::read_to_string(base.with_extension("ready")).unwrap();
        let hash = crate::acpi_blob::sha256(&map)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert!(ready.contains(&format!(
            "marker_offset=50 marker_retired=11 snapshot_retired={post_retired}"
        )));
        if retired_mode {
            assert!(ready.contains("trigger=retired target_delta=20750000000 max_overshoot=10000000 post_limit=21089273976"));
            assert!(
                std::fs::read_to_string(base.with_extension("pre"))
                    .unwrap()
                    .contains("pre_overshoot=0")
            );
        }
        assert!(ready.contains(&format!("map_sha256={hash}")));
        if remover_mode {
            let pre = std::fs::read_to_string(base.with_extension("pre")).unwrap();
            assert!(pre.contains("section=object_remover"));
            assert!(ready.contains("section=object_remover"));
            assert!(!base.with_extension("detail").exists());
        } else {
            let detail = std::fs::read(base.with_extension("detail")).unwrap();
            let detail_hash = crate::acpi_blob::sha256(&detail)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert!(ready.contains(&format!("detail_target=0x4000 detail_sha256={detail_hash}")));
            assert!(
                String::from_utf8(detail)
                    .unwrap()
                    .contains("guest-bytes 90")
            );
        }
        let map = String::from_utf8(map).unwrap();
        assert!(map.contains("\nend wall_ns="));
        assert!(map.lines().next().unwrap().contains(&format!(
            "runner_sha256={} source_sha256={}",
            "a".repeat(64),
            "b".repeat(64)
        )));
        assert!(!board.enable_background_pc_snapshot(
            base.clone(),
            "a".repeat(64),
            "b".repeat(64),
            signal,
            false,
            315
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn background_pc_snapshot_rejects_overshoot_marker_and_collision() {
        assert!(!pc_wall_pre_in_window(
            std::time::Duration::from_nanos(444_999_999_999),
            450
        ));
        assert!(pc_wall_pre_in_window(
            std::time::Duration::from_secs(445),
            450
        ));
        assert!(pc_wall_pre_in_window(
            std::time::Duration::from_secs(448),
            450
        ));
        assert!(!pc_wall_pre_in_window(
            std::time::Duration::from_nanos(448_000_000_001),
            450
        ));
        assert!(!pc_wall_pre_in_window(
            std::time::Duration::from_nanos(174_999_999_999),
            180
        ));
        assert!(pc_wall_pre_in_window(
            std::time::Duration::from_secs(175),
            180
        ));
        assert!(pc_wall_pre_in_window(
            std::time::Duration::from_secs(178),
            180
        ));
        assert!(!pc_wall_pre_in_window(
            std::time::Duration::from_nanos(178_000_000_001),
            180
        ));
        if std::env::var_os("OD_PC_REJECT_TEST_CHILD").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("firmware_board::tests::background_pc_snapshot_rejects_overshoot_marker_and_collision")
                .env("OD_PC_REJECT_TEST_CHILD", "1")
                .env("OD_TURBO_PC_MAP_RUNNER_SHA256", "a".repeat(64))
                .env("OD_TURBO_PC_MAP_SOURCE_SHA256", "b".repeat(64))
                .status().unwrap();
            assert!(status.success());
            return;
        }
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-pc-reject-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("snapshot");
        board.turbo[0]
            .as_mut()
            .unwrap()
            .enable_pc_map_for_test(dir.join("unused"));
        for (seconds, invalid) in [(329, false), (326, true)] {
            let mut snapshot = BackgroundPcSnapshot::new(
                base.clone(),
                "a".repeat(64),
                "b".repeat(64),
                std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
            );
            snapshot.tracker.marker = Some((
                std::time::Instant::now() - std::time::Duration::from_secs(seconds),
                1,
                2,
            ));
            snapshot.tracker.finished = invalid;
            board.com1_log.pc_snapshot = Some(snapshot);
            board.poll_background_pc_snapshot(3);
            assert!(!base.with_extension("ready").exists());
            assert!(!base.with_extension("map").exists());
        }
        for (wall_offset, millis, expected) in [
            (180, 174_000, false),
            (180, 175_000, true),
            (180, 177_000, true),
            (180, 179_000, false),
            (450, 444_000, false),
            (450, 445_000, true),
            (450, 447_000, true),
            (450, 449_000, false),
            (60, 55_000, true),
            (60, 57_000, true),
            (60, 59_000, false),
        ] {
            let mut snapshot = BackgroundPcSnapshot::new(
                base.clone(),
                "a".repeat(64),
                "b".repeat(64),
                std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
            );
            snapshot.wall_offset = wall_offset;
            snapshot.tracker.section = if wall_offset == 60 {
                PcSection::Horizon
            } else {
                PcSection::Background
            };
            snapshot.tracker.marker = Some((
                std::time::Instant::now() - std::time::Duration::from_millis(millis),
                1,
                2,
            ));
            board.com1_log.pc_snapshot = Some(snapshot);
            board.poll_background_pc_snapshot(2);
            assert_eq!(base.with_extension("pre").exists(), expected, "{millis}");
            if expected {
                assert!(
                    std::fs::read_to_string(base.with_extension("pre"))
                        .unwrap()
                        .contains(&format!(
                            "trigger=wall sample_offset={wall_offset} pre_offset={}",
                            wall_offset - 5
                        ))
                );
                if wall_offset == 60 {
                    assert!(
                        std::fs::read_to_string(base.with_extension("pre"))
                            .unwrap()
                            .contains(" section=horizon")
                    );
                }
                std::fs::remove_file(base.with_extension("pre")).unwrap();
            }
        }
        let mut missed = BackgroundPcSnapshot::new(
            base.clone(),
            "a".repeat(64),
            "b".repeat(64),
            std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
        );
        missed.retired_trigger = true;
        missed.tracker.marker = Some((std::time::Instant::now(), 1, 2));
        board.com1_log.pc_snapshot = Some(missed);
        board.poll_background_pc_snapshot(1 + PC_RETIRED_TARGET + PC_RETIRED_OVERSHOOT + 1);
        assert!(!base.with_extension("pre").exists());
        let signal = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mut post_late =
            BackgroundPcSnapshot::new(base.clone(), "a".repeat(64), "b".repeat(64), signal.clone());
        post_late.retired_trigger = true;
        post_late.tracker.marker = Some((std::time::Instant::now(), 1, 2));
        board.com1_log.pc_snapshot = Some(post_late);
        board.poll_background_pc_snapshot(1 + PC_RETIRED_TARGET);
        assert!(base.with_extension("pre").exists());
        signal.store(2, std::sync::atomic::Ordering::Release);
        board.poll_background_pc_snapshot(1 + PC_RETIRED_POST_LIMIT + 1);
        assert!(!base.with_extension("ready").exists());
        std::fs::remove_file(base.with_extension("pre")).unwrap();
        let early_signal = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(2));
        let mut early =
            BackgroundPcSnapshot::new(base.clone(), "a".repeat(64), "b".repeat(64), early_signal);
        early.tracker.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(311),
            1,
            2,
        ));
        board.com1_log.pc_snapshot = Some(early);
        board.poll_background_pc_snapshot(2);
        assert!(!base.with_extension("pre").exists());
        assert!(!base.with_extension("ready").exists());
        let signal = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mut snapshot =
            BackgroundPcSnapshot::new(base.clone(), "a".repeat(64), "b".repeat(64), signal.clone());
        snapshot.tracker.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(311),
            1,
            2,
        ));
        board.com1_log.pc_snapshot = Some(snapshot);
        board.poll_background_pc_snapshot(2);
        signal.store(2, std::sync::atomic::Ordering::Release);
        board.com1_log.pc_snapshot.as_mut().unwrap().tracker.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(326),
            1,
            2,
        ));
        std::fs::write(base.with_extension("map"), b"existing").unwrap();
        board.poll_background_pc_snapshot(3);
        assert_eq!(
            std::fs::read(base.with_extension("map")).unwrap(),
            b"existing"
        );
        assert!(!base.with_extension("ready").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn background_pc_snapshot_disabled_and_armed_runs_match() {
        let Some(arena_a) = crate::turbo::test_arena() else {
            return;
        };
        let Some(arena_b) = crate::turbo::test_arena() else {
            return;
        };
        let image = minor2_image(&[0xb0, b'\n', 0x66, 0xba, 0xf8, 0x03, 0xee, 0x90, 0xf4]);
        let mut plain = load_firmware_image(&image, &linux_config()).unwrap();
        let mut armed = load_firmware_image(&image, &linux_config()).unwrap();
        assert!(plain.enable_turbo(arena_a));
        assert!(armed.enable_turbo(arena_b));
        let dir = std::env::temp_dir().join(format!(
            "od-pc-compare-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        plain.turbo[0]
            .as_mut()
            .unwrap()
            .enable_pc_map_for_test(dir.join("plain"));
        armed.turbo[0]
            .as_mut()
            .unwrap()
            .enable_pc_map_for_test(dir.join("armed"));
        assert!(armed.enable_horizon_pc_snapshot(
            dir.join("horizon"),
            "a".repeat(64),
            "b".repeat(64),
            std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
        ));
        armed.com1_log.pc_snapshot = None;
        assert!(armed.enable_background_pc_snapshot(
            dir.join("snapshot"),
            "a".repeat(64),
            "b".repeat(64),
            std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
            false,
            315
        ));
        let run = |board: &mut LoadedFirmwareBoard| {
            crate::run_firmware_unified_guest(
                board,
                1000,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap()
        };
        let left = run(&mut plain);
        let right = run(&mut armed);
        assert_eq!(left.run, right.run);
        assert_eq!(plain.state(), armed.state());
        assert_eq!(
            plain.turbo[0].as_ref().unwrap().generated_words_for_test(),
            armed.turbo[0].as_ref().unwrap().generated_words_for_test()
        );
        assert!(!dir.join("snapshot.ready").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn background_pc_snapshot_rejects_header_provenance_mismatch() {
        if std::env::var_os("OD_PC_MISMATCH_TEST_CHILD").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("firmware_board::tests::background_pc_snapshot_rejects_header_provenance_mismatch")
                .env("OD_PC_MISMATCH_TEST_CHILD", "1")
                .env("OD_TURBO_PC_MAP_RUNNER_SHA256", "c".repeat(64))
                .env("OD_TURBO_PC_MAP_SOURCE_SHA256", "b".repeat(64))
                .status().unwrap();
            assert!(status.success());
            return;
        }
        let Some(arena) = crate::turbo::test_arena() else {
            return;
        };
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(board.enable_turbo(arena));
        let dir = std::env::temp_dir().join(format!(
            "od-pc-mismatch-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("snapshot");
        board.turbo[0]
            .as_mut()
            .unwrap()
            .enable_pc_map_for_test(dir.join("unused"));
        let signal = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        assert!(board.enable_background_pc_snapshot(
            base.clone(),
            "a".repeat(64),
            "b".repeat(64),
            signal.clone(),
            false,
            315
        ));
        board.com1_log.pc_snapshot.as_mut().unwrap().tracker.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(311),
            1,
            2,
        ));
        board.poll_background_pc_snapshot(2);
        signal.store(2, std::sync::atomic::Ordering::Release);
        board.com1_log.pc_snapshot.as_mut().unwrap().tracker.marker = Some((
            std::time::Instant::now() - std::time::Duration::from_secs(326),
            1,
            2,
        ));
        board.poll_background_pc_snapshot(3);
        assert!(!base.with_extension("map").exists());
        assert!(!base.with_extension("ready").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quantum_hook_sees_each_boundary_and_leaves_the_run_unchanged() {
        let plain = load(&com1_xyz_image()).run_boot(1000).unwrap();
        assert_eq!(plain.com1, b"XYZ");
        assert!(plain.quanta > 1, "a COM1 write ends the quantum");

        let mut board = load(&com1_xyz_image());
        let mut seen = Vec::new();
        let hooked = board
            .run_boot_with_quantum_hook(1000, |board, progress| {
                // The transcript and the clock of the boundary are readable from the hook.
                seen.push((
                    progress,
                    board.com1_transcript().len(),
                    board.clock().now_ns(),
                ));
            })
            .unwrap();
        assert_eq!(hooked, plain, "the hook must not change the run");
        // Every quantum but the last (which ends the run) is reported, in order.
        assert_eq!(seen.len() as u64, plain.quanta - 1);
        assert!(seen.windows(2).all(|pair| {
            pair[0].0.quanta + 1 == pair[1].0.quanta && pair[0].0.retired < pair[1].0.retired
        }));
        assert!(seen.iter().all(|(progress, _, ns)| *ns == progress.retired));
        assert!(
            seen.last().unwrap().1 >= 2,
            "earlier bytes were already in the transcript"
        );
    }

    #[test]
    fn diagnostic_reads_follow_the_boot_page_tables_and_change_nothing() {
        let mut board = load(&hlt_image());
        let before = board.state().clone();
        let view = board.diagnostic_vcpu_state(BOOT_VCPU_INDEX).unwrap();
        assert_eq!(view.rip, before.rip);
        assert_eq!(view.cr3, Some(FIRMWARE_BOOT_PAGE_TABLES_GPA));
        assert_eq!(view.cr0, Some(FIRMWARE_CR0));
        assert_eq!(view.cr4, Some(FIRMWARE_CR4));
        assert_eq!(view.efer, FIRMWARE_EFER);
        assert!(view.long_mode_model);
        assert!(board.diagnostic_vcpu_state(board.vcpu_count()).is_none());

        // The entry code is readable through the identity-mapped boot tables.
        let mut code = [0u8; 4];
        board
            .diagnostic_read_virtual(BOOT_VCPU_INDEX, view.rip, &mut code)
            .unwrap();
        assert_eq!(code, [0xf4, 0, 0, 0]);

        // An address no boot table maps: the failure says why and how much was read.
        let unmapped = 0x0000_7fff_0000_0000;
        let failure = board
            .diagnostic_read_virtual(BOOT_VCPU_INDEX, unmapped, &mut code)
            .unwrap_err();
        assert_eq!(failure.read, 0);
        assert!(matches!(
            failure.error,
            DiagnosticReadError::Translate(DiagnosticTranslateError::NotPresent { .. })
        ));
        // MMIO is not read: the LAPIC window translates (identity) but has no readable backing.
        let failure = board
            .diagnostic_read_virtual(BOOT_VCPU_INDEX, LOCAL_APIC_MMIO_BASE, &mut code)
            .unwrap_err();
        assert!(matches!(
            failure.error,
            DiagnosticReadError::Physical { .. }
        ));
        let failure = board
            .diagnostic_read_virtual(board.vcpu_count(), view.rip, &mut code)
            .unwrap_err();
        assert!(matches!(
            failure.error,
            DiagnosticReadError::Translate(DiagnosticTranslateError::NoSuchVcpu)
        ));
        assert_eq!(
            board.state(),
            &before,
            "diagnostics do not change the CPU state"
        );
        assert_eq!(board.run_boot(10).unwrap().exit, PagedProbeExit::Halted);
    }

    #[test]
    fn firmware_rdtsc_counts_retirement_inside_and_across_quanta() {
        // RDTSC; MOV R8,RAX; STD; RDTSC; HLT.
        let image = test_image(&[0x0f, 0x31, 0x49, 0x89, 0xc0, 0xfd, 0x0f, 0x31, 0xf4], &[]);
        let config = FirmwareBoardConfig {
            tsc_hz: 625_000_000,
            ..reference_config()
        };
        for budget in [1, 16] {
            let mut board = load_firmware_image(&image, &config).unwrap();
            board.advance_time_ns(1).unwrap();
            let mut retired = 0;
            let mut quanta = 0;
            loop {
                let result = board.run_boot(budget).unwrap();
                retired += result.retired;
                quanta += result.quanta;
                if result.exit == PagedProbeExit::Halted {
                    break;
                }
                assert_eq!(result.exit, PagedProbeExit::BudgetExhausted);
                assert!(retired < 5);
            }
            assert_eq!(retired, 5);
            assert_eq!(quanta, if budget == 1 { 5 } else { 1 });
            // Absolute time advances from 1 ns to 4 ns before the second
            // sample. Independently rounding 3 ns forward would lose a tick.
            assert_eq!(board.state().gpr[Register::R8 as usize], 0);
            assert_eq!(board.state().gpr[Register::Rax as usize], 2);
            assert_eq!(board.state().gpr[Register::Rdx as usize], 0);
            assert_eq!(board.clock().now_ns(), 6);
            assert_eq!(board.clock().tsc(), 3);
        }
    }

    #[test]
    fn firmware_rdtsc_projection_overflow_preserves_the_faulting_instruction() {
        // STD; CLD; RDTSC; HLT. The sample would overflow after two retirees.
        let image = test_image(&[0xfd, 0xfc, 0x0f, 0x31, 0xf4], &[]);
        for (hz, now_ns, expected_error) in [
            (1, u64::MAX - 1, VirtualClockError::TimeOverflow),
            (
                2_000_000_000,
                u64::MAX / 2 - 1,
                VirtualClockError::TscOverflow,
            ),
        ] {
            let config = FirmwareBoardConfig {
                tsc_hz: hz,
                ..reference_config()
            };
            let mut board = load_firmware_image(&image, &config).unwrap();
            board.advance_time_ns(now_ns).unwrap();
            let clock = board.clock();
            let before = board.state().clone();
            assert!(matches!(
                board.run_boot(4),
                Err(FirmwareBoardError::Clock(error)) if error == expected_error
            ));
            assert_eq!(board.state().rip, before.rip + 2);
            assert_eq!(board.state().gpr, before.gpr);
            assert_eq!(board.state().rflags, before.rflags);
            assert_eq!(board.clock(), clock);
        }
    }

    // ---- S4-37a2: PM timer port tick (ISSUE-067) ----

    /// `MOV DX,0x609; IN AL,DX x reads; HLT`. The base paged probe has no compare
    /// and no jump, so a wait on the PM timer is a straight run of reads; the last
    /// one leaves bits 8..16 of the timer in AL. Only the byte form of IN is decoded.
    fn pm_tmr_reads_image(reads: usize) -> Vec<u8> {
        let [lo, hi] = (ACPI_PM_TMR_BLK + 1).to_le_bytes();
        let mut code = vec![0x66, 0xba, lo, hi];
        code.extend(std::iter::repeat_n(0xec, reads));
        code.push(0xf4);
        test_image(&code, &[])
    }

    #[test]
    fn a_guest_sees_the_pm_timer_advance_because_each_read_ticks_the_clock() {
        // Bits 8..16 become non-zero after 256 timer ticks (~71.5 us): 72 reads of
        // 1 us each are enough, 100 reads leave a safe margin.
        let mut board = load_firmware_image(&pm_tmr_reads_image(100), &pm_config()).unwrap();
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(board.acpi_pm().unwrap().timer_reads(), 100);
        assert_eq!(report.virtual_ns, report.retired + 100 * 1_000);
        assert_eq!(board.clock().now_ns(), report.virtual_ns);
        assert_eq!(board.state().gpr[0] & 0xff, 1, "AL: the timer moved");
    }

    #[test]
    fn without_the_pm_tick_the_same_guest_sees_a_frozen_timer() {
        let mut board = load_firmware_image(&pm_tmr_reads_image(100), &pm_config()).unwrap();
        board.suppress_pm_tick = true;
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(board.acpi_pm().unwrap().timer_reads(), 100);
        assert_eq!(
            report.virtual_ns, report.retired,
            "only instructions moved time"
        );
        assert_eq!(board.state().gpr[0] & 0xff, 0, "AL: the timer stood still");
    }

    #[test]
    fn n_guest_reads_of_pm_tmr_move_the_clock_by_n_microseconds() {
        // MOV DX,0x608; then three IN AL,DX; HLT.
        let [lo, hi] = ACPI_PM_TMR_BLK.to_le_bytes();
        let image = test_image(&[0x66, 0xba, lo, hi, 0xec, 0xec, 0xec, 0xf4], &[]);
        let mut board = load_firmware_image(&image, &pm_config()).unwrap();
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 5);
        assert_eq!(board.acpi_pm().unwrap().timer_reads(), 3);
        assert_eq!(report.virtual_ns, 5 + 3 * 1_000);
    }

    #[test]
    fn host_reads_through_bus_mut_do_not_move_the_clock_or_leak_into_a_run() {
        let mut board = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        for _ in 0..2 {
            board
                .bus_mut()
                .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword)
                .unwrap();
        }
        assert_eq!(board.clock().now_ns(), 0, "host reads never move the clock");
        // The queued host ticks are dropped when the run starts: only the HLT counts.
        let report = board.run_boot(10).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.virtual_ns, 1);
        assert_eq!(board.clock().now_ns(), 1);
    }

    // ---- S4-31c: ACPI tables manifest (opt-in `acpi_tables`, handoff v1.2) ----

    fn tables_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            acpi_pm: true,
            acpi_tables: true,
            ..reference_config()
        }
    }

    /// An image that declares support for handoff minor 2.
    fn minor2_image(code: &[u8]) -> Vec<u8> {
        test_image(code, &[(0x2A, &2u16.to_le_bytes())])
    }

    /// An image that declares support for handoff minor 4.
    fn minor4_image(code: &[u8]) -> Vec<u8> {
        test_image(code, &[(0x2A, &HANDOFF_MINOR_RTC.to_le_bytes())])
    }

    /// An image that declares support for the opt-in COM2 handoff extension.
    fn minor19_image(code: &[u8]) -> Vec<u8> {
        test_image(code, &[(0x2A, &HANDOFF_MINOR_COM2.to_le_bytes())])
    }

    #[test]
    fn handoff_com2_entry_is_opt_in_and_uses_the_shared_uart_port_spec() {
        let off = FirmwareBoardConfig::default();
        let off_devices = configured_board_devices(&off);
        assert!(
            !off_devices
                .iter()
                .any(|device| device.code == DEVICE_CODE_COM2)
        );
        assert_eq!(handoff_minor(&off, &off_devices), 0);
        let off_handoff = firmware_handoff_block(&off).unwrap();
        assert_eq!(le_u16(&off_handoff, 0x0A), Ok(0));
        assert_eq!(le_u32(&off_handoff, 0x0C), Ok(HANDOFF_HEADER_BYTES as u32));
        assert_eq!(le_u32(&off_handoff, 0x40), Ok(BASE_DEVICE_COUNT as u32));
        assert!(crc_is_valid(&off_handoff));

        let on = FirmwareBoardConfig {
            agent_channel: true,
            ..FirmwareBoardConfig::default()
        };
        let on_devices = configured_board_devices(&on);
        let entry = on_devices
            .iter()
            .find(|device| device.code == DEVICE_CODE_COM2)
            .unwrap();
        assert_eq!(
            (
                entry.flags,
                entry.base,
                entry.length,
                entry.gsi,
                entry.irq_flags,
                entry.param0,
                entry.param1
            ),
            (
                DEVICE_PRESENT | DEVICE_PIO,
                u64::from(UartPortSpec::COM2.base_port),
                u64::from(UartPortSpec::PORT_BYTES),
                u32::from(UartPortSpec::COM2.irq_line),
                0,
                2,
                0,
            )
        );
        assert_eq!(handoff_minor(&on, &on_devices), HANDOFF_MINOR_COM2);
        let on_handoff = firmware_handoff_block(&on).unwrap();
        assert_eq!(le_u16(&on_handoff, 0x0A), Ok(HANDOFF_MINOR_COM2));
        assert_eq!(
            le_u32(&on_handoff, 0x0C),
            Ok(COM2_HANDOFF_HEADER_BYTES as u32)
        );
        assert_eq!(le_u32(&on_handoff, 0x40), Ok(8));
        let device_table = le_u32(&on_handoff, 0x3C).unwrap() as usize;
        let com2_record = on_handoff[device_table..]
            .chunks_exact(DEVICE_ENTRY_BYTES)
            .find(|record| le_u32(record, 0).ok() == Some(DEVICE_CODE_COM2))
            .unwrap();
        assert_eq!(
            (
                le_u32(com2_record, 4),
                le_u64(com2_record, 8),
                le_u64(com2_record, 16),
                le_u32(com2_record, 24),
                le_u32(com2_record, 28),
                le_u64(com2_record, 32),
                le_u64(com2_record, 40),
            ),
            (
                Ok(DEVICE_PRESENT | DEVICE_PIO),
                Ok(u64::from(UartPortSpec::COM2.base_port)),
                Ok(u64::from(UartPortSpec::PORT_BYTES)),
                Ok(u32::from(UartPortSpec::COM2.irq_line)),
                Ok(0),
                Ok(2),
                Ok(0),
            )
        );
        assert!(crc_is_valid(&on_handoff));
    }

    #[test]
    fn v19_secure_boot_flags_are_composed_and_require_a_v19_rom() {
        use od_uefi_security::protected::{Flags, HEADER_BYTES, Image};

        let mut store = [0; HEADER_BYTES];
        Image::write_header(
            &mut store,
            Flags {
                secure_boot_disabled: false,
                vendor_keys_modified: false,
            },
        )
        .unwrap();
        let snapshot = NvramDevice::with_protected_store(&store)
            .unwrap()
            .nvram_snapshot();
        let config = FirmwareBoardConfig {
            agent_channel: true,
            nvram: Some(NvramConfig::Snapshot(snapshot)),
            ..reference_config()
        };
        let v16 = test_image(&[0xf4], &[(0x2A, &HANDOFF_MINOR_PKCS7.to_le_bytes())]);
        assert!(matches!(
            load_firmware_image(&v16, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: v,
            })
                if v == u64::from(HANDOFF_MINOR_PKCS7)
        ));

        let v19 = minor19_image(&[0xf4]);
        let board = load_firmware_image(&v19, &config).unwrap();
        let handoff = board.handoff_block();
        assert_eq!(le_u16(handoff, 0x0A), Ok(HANDOFF_MINOR_COM2));
        assert_eq!(le_u32(handoff, 0x0C), Ok(COM2_HANDOFF_HEADER_BYTES as u32));
        assert_eq!(
            le_u32(handoff, 0xB0),
            Ok(HANDOFF_FEATURE_ENFORCE_PE | HANDOFF_FEATURE_PKCS7_VERIFY)
        );
        assert_eq!(le_u32(handoff, 0xB4), Ok(0));
        assert!(crc_is_valid(handoff));
        assert!(matches!(
            assemble_board(&config, PciEcam::new(), None, None),
            Err(FirmwareBoardError::Nvram(
                NvramContentsError::ProtectionRequiresFirmware
            ))
        ));

        let com2_only = FirmwareBoardConfig {
            agent_channel: true,
            ..reference_config()
        };
        let board = load_firmware_image(&minor19_image(&[0xf4]), &com2_only).unwrap();
        assert_eq!(le_u16(board.handoff_block(), 0x0A), Ok(HANDOFF_MINOR_COM2));
        assert_eq!(le_u32(board.handoff_block(), 0xB0), Ok(0));
        assert_eq!(le_u32(board.handoff_block(), 0xB4), Ok(0));
        assert!(crc_is_valid(board.handoff_block()));
        assert!(assemble_board(&com2_only, PciEcam::new(), None, None).is_ok());
    }

    #[test]
    fn multi_nvme_handoff_preserves_security_features_without_requiring_com2() {
        use od_uefi_security::protected::{Flags, HEADER_BYTES, Image};
        let mut store = [0; HEADER_BYTES];
        Image::write_header(
            &mut store,
            Flags {
                secure_boot_disabled: false,
                vendor_keys_modified: false,
            },
        )
        .unwrap();
        let snapshot = NvramDevice::with_protected_store(&store)
            .unwrap()
            .nvram_snapshot();
        let first = NvmeConfig::default();
        let mut second = first.clone();
        second.serial[0] = b'X';
        second.subsystem_uuid[0] ^= 1;
        second.namespace_uuid[0] ^= 1;
        for com2 in [false, true] {
            let config = FirmwareBoardConfig {
                nvme: vec![first.clone(), second.clone()],
                nvram: Some(NvramConfig::Snapshot(snapshot.clone())),
                agent_channel: com2,
                ..FirmwareBoardConfig::default()
            };
            let baseline = firmware_handoff_block(&config).unwrap();
            assert_eq!(le_u16(&baseline, 0x0a), Ok(HANDOFF_MINOR_MULTI_NVME));
            assert_eq!(le_u32(&baseline, 0xb0), Ok(HANDOFF_FEATURE_ENFORCE_PE));
            let pkcs7 = FirmwareLayout::for_config(&config, HANDOFF_MINOR_PKCS7)
                .unwrap()
                .handoff;
            assert_eq!(le_u16(&pkcs7, 0x0a), Ok(HANDOFF_MINOR_MULTI_NVME));
            assert_eq!(
                le_u32(&pkcs7, 0xb0),
                Ok(HANDOFF_FEATURE_ENFORCE_PE | HANDOFF_FEATURE_PKCS7_VERIFY)
            );
            assert!(crc_is_valid(&pkcs7));
        }
    }

    fn crc_is_valid(block: &[u8]) -> bool {
        let mut zeroed = block.to_vec();
        zeroed[0x14..0x18].copy_from_slice(&[0; 4]);
        le_u32(block, 0x14).unwrap() == crc32_ieee(&[&zeroed])
    }

    fn region_tuple(region: &[u8]) -> (u32, u64, u64, u32) {
        (
            le_u32(region, 0).unwrap(),
            le_u64(region, 8).unwrap(),
            le_u64(region, 0x10).unwrap(),
            le_u32(region, 0x18).unwrap(),
        )
    }

    #[test]
    fn acpi_tables_is_off_by_default_and_every_default_handoff_is_unchanged() {
        assert!(!FirmwareBoardConfig::default().acpi_tables);
        // The golden reference (not edited by S4-31c): default, and the PM block alone.
        assert_eq!(
            hex(load(&hlt_image()).handoff_block()),
            REFERENCE_HANDOFF_HEX
        );
        let pm = load_firmware_image(&hlt_image(), &pm_config()).unwrap();
        assert_eq!(hex(pm.handoff_block()), REFERENCE_HANDOFF_HEX);
        // The two older flags keep their own shapes without the new one.
        let both = FirmwareBoardConfig {
            pci_ecam: true,
            acpi_pm: true,
            ..reference_config()
        };
        let both = load_firmware_image(&hlt_image(), &both).unwrap();
        assert_eq!(le_u16(both.handoff_block(), 0x0A).unwrap(), 0);
        assert_eq!(le_u32(both.handoff_block(), 0x40).unwrap(), 7);
        let nvme = load_firmware_image(&nvme_image(&[0xf4]), &nvme_config()).unwrap();
        assert_eq!(le_u16(nvme.handoff_block(), 0x0A).unwrap(), 1);
        assert_eq!(le_u32(nvme.handoff_block(), 0x40).unwrap(), 8);
    }

    #[test]
    fn acpi_tables_needs_the_pm_block_and_an_image_for_handoff_minor_2() {
        let without_pm = FirmwareBoardConfig {
            acpi_tables: true,
            ..reference_config()
        };
        assert_eq!(
            load_firmware_image(&minor2_image(&[0xf4]), &without_pm).err(),
            Some(FirmwareBoardError::Config(
                "acpi_tables describes the PM block and needs acpi_pm"
            ))
        );
        for max in [0u16, 1] {
            let image = test_image(&[0xf4], &[(0x2A, &max.to_le_bytes())]);
            assert_eq!(
                load_firmware_image(&image, &tables_config()).err(),
                Some(FirmwareBoardError::ImageHeader {
                    field: "handoff_minor_max",
                    value: u64::from(max)
                })
            );
        }
        let image = minor2_image(&[0xf4]);
        let board = load_firmware_image(&image, &tables_config()).unwrap();
        assert_eq!(le_u16(board.handoff_block(), 0x0A).unwrap(), 2);
        let smp_config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..tables_config()
        };
        assert!(matches!(
            load_firmware_image(&image, &smp_config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 2
            })
        ));
    }

    #[test]
    fn acpi_tables_adds_code_9_and_the_ram_split_to_a_v1_2_handoff() {
        let off = load(&hlt_image());
        let on = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        let (a, b) = (off.handoff_block(), on.handoff_block());
        assert_eq!(le_u16(b, 0x08).unwrap(), 1, "version_major");
        assert_eq!(le_u16(b, 0x0A).unwrap(), 2, "version_minor");
        assert_eq!(le_u32(b, 0x0C).unwrap(), 0xA0, "header_size");
        // 12 regions + 3 (one RAM region becomes four), 7 devices + 1.
        assert_eq!(le_u32(a, 0x34).unwrap(), 12);
        assert_eq!(le_u32(b, 0x34).unwrap(), 15);
        assert_eq!(le_u32(b, 0x40).unwrap(), 8);
        assert_eq!(le_u32(b, 0x3C).unwrap(), 0xA0 + 32 * 15);
        let total = 0xA0 + 32 * 15 + 48 * 8;
        assert_eq!(le_u32(b, 0x10).unwrap() as usize, total);
        assert_eq!(b.len(), total);
        assert_eq!(total % 8, 0);
        assert!(crc_is_valid(b));
        // Fields outside the counts, size, minor and CRC (tsc, uuid, serial) are the same.
        assert_eq!(a[0x18..0x34], b[0x18..0x34]);
        assert_eq!(a[0x48..0xA0], b[0x48..0xA0]);
        // Entry 7 is code 9, written out by hand in little-endian order.
        let expected: [u8; 48] = [
            0x09, 0x00, 0x00, 0x00, // type
            0x03, 0x00, 0x00, 0x00, // flags: PRESENT | PIO
            0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // base 0x0600
            0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // length 0x10
            0x09, 0x00, 0x00, 0x00, // gsi 9
            0x03, 0x00, 0x00, 0x00, // level, active-low
            0x00, 0x06, 0x04, 0x06, 0x08, 0x06, 0x0C,
            0x06, // param0: 0x600, 0x604, 0x608, 0x60C
            0x06, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, // param1: RESET_VALUE 6, SLP_TYP 5
        ];
        assert_eq!(device_entry(b, 7), expected);
        // The seven v1.0 entries are unchanged.
        for index in 0..7 {
            assert_eq!(device_entry(a, index), device_entry(b, index), "{index}");
        }
        // Fields come from the typed descriptor and the SCI decision.
        let d = ACPI_PM_DESCRIPTOR;
        let entry = device_entry(b, 7);
        assert_eq!(le_u64(entry, 0x08).unwrap(), u64::from(d.base_port));
        assert_eq!(le_u64(entry, 0x10).unwrap(), u64::from(d.port_bytes));
        assert_eq!(le_u32(entry, 0x18).unwrap(), 9, "SCI GSI");
        assert_eq!(le_u32(entry, 0x1C).unwrap(), 0b11, "level and active-low");
        assert_eq!(le_u64(entry, 0x20).unwrap(), d.handoff_param0());
        assert_eq!(le_u64(entry, 0x28).unwrap(), d.handoff_param1());
        assert_eq!(
            le_u64(entry, 0x20).unwrap() & 0xFFFF,
            u64::from(ACPI_PM1A_EVT_BLK)
        );
        assert_eq!(
            (le_u64(entry, 0x20).unwrap() >> 16) & 0xFFFF,
            u64::from(ACPI_PM1A_CNT_BLK)
        );
        assert_eq!(
            (le_u64(entry, 0x20).unwrap() >> 32) & 0xFFFF,
            u64::from(ACPI_PM_TMR_BLK)
        );
        assert_eq!(
            (le_u64(entry, 0x20).unwrap() >> 48) & 0xFFFF,
            u64::from(ACPI_RESET_REG)
        );
        assert_eq!(
            le_u64(entry, 0x28).unwrap(),
            u64::from(ACPI_RESET_VALUE) | u64::from(ACPI_SLP_TYP_S5) << 8
        );
    }

    #[test]
    fn fv_app_extends_only_selected_boots_and_requires_minor_five_support() {
        let current_image = test_image(&[0xf4], &[(0x2A, &5u16.to_le_bytes())]);
        let legacy = load_firmware_image(&current_image, &reference_config()).unwrap();
        assert_eq!(hex(legacy.handoff_block()), REFERENCE_HANDOFF_HEX);

        for app in [FirmwareFvApp::Hello, FirmwareFvApp::Ebs] {
            let config = FirmwareBoardConfig {
                fv_app: Some(app),
                ..reference_config()
            };
            assert!(matches!(
                load_firmware_image(&minor4_image(&[0xf4]), &config),
                Err(FirmwareBoardError::ImageHeader {
                    field: "handoff_minor_max",
                    value: 4
                })
            ));
            let board = load_firmware_image(&current_image, &config).unwrap();
            let bytes = board.handoff_block();
            assert_eq!(le_u16(bytes, 0x0A).unwrap(), 5);
            assert_eq!(le_u32(bytes, 0x0C).unwrap(), 0xA8);
            assert_eq!(le_u32(bytes, 0x30).unwrap(), 0xA8);
            assert_eq!(le_u32(bytes, 0xA0).unwrap(), app as u32);
            assert_eq!(le_u32(bytes, 0xA4).unwrap(), 0);
            assert!(crc_is_valid(bytes));
        }
    }

    #[test]
    fn acpi_selector_seals_the_same_handoff_for_dump_and_boot() {
        let legacy = test_image(&[0xf4], &[(0x2A, &8u16.to_le_bytes())]);
        let image = test_image(&[0xf4], &[(0x2A, &9u16.to_le_bytes())]);
        let config = FirmwareBoardConfig {
            fv_app: Some(FirmwareFvApp::Acpi),
            acpi_pm: true,
            acpi_tables: true,
            rtc_base_unix_seconds: Some(1_704_067_200),
            pci_ecam: true,
            tsc_hz: 700_000_000,
            ..reference_config()
        };
        assert!(matches!(
            load_firmware_image(&legacy, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 8
            })
        ));
        let board = load_firmware_image(&image, &config).unwrap();
        let block = firmware_handoff_block(&config).unwrap();
        assert_eq!(block, board.handoff_block());
        assert!(crc_is_valid(&block));
        assert_eq!(le_u16(&block, 0x0A).unwrap(), 9);
        assert_eq!(le_u32(&block, 0x0C).unwrap(), 0xB0);
        assert_eq!(le_u32(&block, 0xA0).unwrap(), 5);
        assert_eq!(le_u32(&block, 0xA8).unwrap(), 1000);
        assert_eq!(le_u64(&block, 0x20).unwrap(), 700_000_000);
        assert_eq!(le_u32(&block, 0xAC).unwrap(), 0);
        assert_eq!(le_u32(device_entry(&block, 4), 4).unwrap(), 0);
    }

    #[test]
    fn measured_firmware_can_read_rom_data_without_enabling_rom_fetch() {
        // MOV RAX,[RBX]; HLT. The image header occupies ROM at the same base.
        let image = test_image(&[0x48, 0x8b, 0x03, 0xf4], &[(0x2a, &13u16.to_le_bytes())]);
        let mut without_tpm = load_firmware_image(&image, &reference_config()).unwrap();
        without_tpm.state_mut().gpr[Register::Rbx as usize] = FIRMWARE_ROM_BASE;
        let report = without_tpm.run_boot(2).unwrap();
        assert_eq!(report.retired, 0);
        assert!(matches!(
            report.memory_error,
            Some(crate::TrackedAccessError::OperandPhysical {
                source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Rom),
                ..
            })
        ));

        let config = FirmwareBoardConfig {
            tpm: Some(TpmConfig {
                entropy: vec![0xf2; 48],
                snapshot: None,
            }),
            acpi_pm: true,
            acpi_tables: true,
            ..reference_config()
        };
        let mut with_tpm = load_firmware_image(&image, &config).unwrap();
        with_tpm.state_mut().gpr[Register::Rbx as usize] = FIRMWARE_ROM_BASE;
        let report = with_tpm.run_boot(3).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(
            with_tpm.state().gpr[Register::Rax as usize],
            u64::from_le_bytes(*b"ODFWIMG1")
        );

        let mut fetch = load_firmware_image(&image, &config).unwrap();
        fetch.state_mut().rip = FIRMWARE_ROM_BASE + 0x40;
        let report = fetch.run_boot(1).unwrap();
        assert_eq!(report.retired, 0);
        assert!(matches!(
            report.exit,
            PagedProbeExit::Fault(ArchitecturalFault { vector: 14, .. })
        ));

        let mut crossing = load_firmware_image(&image, &config).unwrap();
        crossing.state_mut().gpr[Register::Rbx as usize] = FIRMWARE_ROM_BASE + 0xffc;
        let report = crossing.run_boot(1).unwrap();
        assert_eq!(report.retired, 0);
        assert!(report.memory_error.is_some());

        let store_image = test_image(&[0x48, 0x89, 0x03, 0xf4], &[(0x2a, &13u16.to_le_bytes())]);
        let mut store = load_firmware_image(&store_image, &config).unwrap();
        store.state_mut().gpr[Register::Rbx as usize] = FIRMWARE_ROM_BASE;
        assert_eq!(store.run_boot(1).unwrap().retired, 0);
        assert_eq!(
            store
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(FIRMWARE_ROM_BASE),
                    AccessWidth::Qword
                )
                .unwrap(),
            u64::from_le_bytes(*b"ODFWIMG1")
        );
    }

    /// S7-32 slice W: the command log belongs to the board's TPM: a board without one has none,
    /// a board with one starts with an empty log.
    #[test]
    fn s7_32_w_only_a_board_with_a_tpm_has_a_command_log() {
        let image = test_image(&[0xf4], &[(0x2A, &13u16.to_le_bytes())]);
        let default = load_firmware_image(&image, &reference_config()).unwrap();
        assert!(default.tpm_command_log().is_none());
        let config = FirmwareBoardConfig {
            tpm: Some(TpmConfig {
                entropy: vec![0x63; 48],
                snapshot: None,
            }),
            acpi_pm: true,
            acpi_tables: true,
            ..reference_config()
        };
        let board = load_firmware_image(&image, &config).unwrap();
        assert_eq!(board.tpm_command_log(), Some(TpmCommandLog::default()));
    }

    #[test]
    fn tpm_is_opt_in_with_an_exact_owned_handoff_region_and_snapshot_restore() {
        let image = test_image(&[0xf4], &[(0x2A, &13u16.to_le_bytes())]);
        let old = test_image(&[0xf4], &[(0x2A, &12u16.to_le_bytes())]);
        let tpm = TpmConfig {
            entropy: vec![0x63; 48],
            snapshot: None,
        };
        let config = FirmwareBoardConfig {
            fv_app: Some(FirmwareFvApp::Tpm),
            tpm: Some(tpm),
            acpi_pm: true,
            acpi_tables: true,
            ..reference_config()
        };
        let default = load_firmware_image(&image, &reference_config()).unwrap();
        assert!(default.tpm_state_snapshot().is_none());
        assert!(matches!(
            load_firmware_image(&old, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 12
            })
        ));
        let mut board = load_firmware_image(&image, &config).unwrap();
        let block = board.handoff_block();
        assert_eq!(le_u16(block, 0x0a).unwrap(), 13);
        assert_eq!(le_u32(block, 0xa0).unwrap(), 9);
        let at = le_u32(block, 0x3c).unwrap() as usize + DEV_TPM * DEVICE_ENTRY_BYTES;
        assert_eq!(le_u32(block, at).unwrap(), DEVICE_CODE_TPM);
        assert_eq!(le_u32(block, at + 4).unwrap(), DEVICE_PRESENT);
        assert_eq!(le_u64(block, at + 8).unwrap(), TPM_CRB_BASE);
        assert_eq!(le_u64(block, at + 16).unwrap(), TPM_CRB_LEN);
        let start = le_u32(block, 0x30).unwrap() as usize;
        let count = le_u32(block, 0x34).unwrap() as usize;
        assert!(
            block[start..start + count * REGION_ENTRY_BYTES]
                .chunks_exact(REGION_ENTRY_BYTES)
                .any(|entry| region_tuple(entry)
                    == (REGION_MMIO, TPM_CRB_BASE, TPM_CRB_LEN, DEV_TPM as u32))
        );
        let reg = GuestPhysicalAddress::new(TPM_CRB_BASE + 8);
        let status = GuestPhysicalAddress::new(TPM_CRB_BASE + 12);
        board
            .bus_mut()
            .write_physical(reg, AccessWidth::Dword, 1, |_| {})
            .unwrap();
        assert_eq!(
            board
                .bus_mut()
                .read_physical(status, AccessWidth::Dword)
                .unwrap(),
            1
        );
        let snapshot = board.tpm_state_snapshot().unwrap();
        let restored = FirmwareBoardConfig {
            tpm: Some(TpmConfig {
                entropy: vec![0x64; 48],
                snapshot: Some(snapshot),
            }),
            ..config
        };
        let mut reopened = load_firmware_image(&image, &restored).unwrap();
        assert_eq!(
            reopened
                .bus_mut()
                .read_physical(status, AccessWidth::Dword)
                .unwrap(),
            0
        );
        let reopened_snapshot = zeroize::Zeroizing::new(reopened.tpm_state_snapshot().unwrap());
        assert!(
            Some(reopened_snapshot.as_slice())
                == restored.tpm.as_ref().unwrap().snapshot.as_deref()
        );
        let mut broken = restored.clone();
        broken.tpm.as_mut().unwrap().snapshot.as_mut().unwrap()[0] ^= 1;
        assert!(matches!(
            load_firmware_image(&image, &broken),
            Err(FirmwareBoardError::Tpm(_))
        ));
        // A snapshot of a newer build (ADR-0009, decision 6) is refused, not read as empty state.
        let mut newer = restored.clone();
        let newer_version = (od_tpm::SNAPSHOT_VERSION + 1).to_be_bytes();
        newer.tpm.as_mut().unwrap().snapshot.as_mut().unwrap()[8..10]
            .copy_from_slice(&newer_version);
        assert!(matches!(
            load_firmware_image(&image, &newer),
            Err(FirmwareBoardError::Tpm(od_tpm::StateError::UnsupportedVersion(v)))
                if v == od_tpm::SNAPSHOT_VERSION + 1
        ));
    }

    #[test]
    fn rt_selector_requires_v18_and_all_runtime_devices() {
        let legacy = test_image(&[0xf4], &[(0x2A, &7u16.to_le_bytes())]);
        let image = test_image(&[0xf4], &[(0x2A, &8u16.to_le_bytes())]);
        let config = FirmwareBoardConfig {
            fv_app: Some(FirmwareFvApp::Rt),
            acpi_pm: true,
            acpi_tables: true,
            rtc_base_unix_seconds: Some(1_704_067_200),
            nvram: Some(NvramConfig::Empty),
            ..reference_config()
        };
        assert!(matches!(
            load_firmware_image(&legacy, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 7,
            })
        ));
        for missing in [
            FirmwareBoardConfig {
                acpi_tables: false,
                ..config.clone()
            },
            FirmwareBoardConfig {
                rtc_base_unix_seconds: None,
                ..config.clone()
            },
            FirmwareBoardConfig {
                nvram: None,
                ..config.clone()
            },
        ] {
            assert!(matches!(
                load_firmware_image(&image, &missing),
                Err(FirmwareBoardError::Config(
                    "rt FV application needs ACPI fixed hardware, RTC and NVRAM"
                ))
            ));
        }
        let board = load_firmware_image(&image, &config).unwrap();
        let bytes = board.handoff_block();
        assert_eq!(le_u16(bytes, 0x0A).unwrap(), 8);
        assert_eq!(le_u32(bytes, 0x0C).unwrap(), 0xA8);
        assert_eq!(le_u32(bytes, 0xA0).unwrap(), 4);
        assert!(crc_is_valid(bytes));
    }

    #[test]
    fn vars_selector_requires_v16_and_encodes_selector_three() {
        let legacy_image = test_image(&[0xf4], &[(0x2A, &5u16.to_le_bytes())]);
        let image = test_image(&[0xf4], &[(0x2A, &6u16.to_le_bytes())]);
        let config = FirmwareBoardConfig {
            fv_app: Some(FirmwareFvApp::Vars),
            ..reference_config()
        };
        assert!(matches!(
            load_firmware_image(&legacy_image, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 5
            })
        ));
        let board = load_firmware_image(&image, &config).unwrap();
        let bytes = board.handoff_block();
        assert_eq!(le_u16(bytes, 0x0A).unwrap(), 6);
        assert_eq!(le_u32(bytes, 0x0C).unwrap(), 0xA8);
        assert_eq!(le_u32(bytes, 0xA0).unwrap(), 3);
        assert!(crc_is_valid(bytes));
    }

    #[test]
    fn firmware_without_protected_nvram_support_rejects_a_protected_snapshot() {
        use od_uefi_security::protected::{Flags, HEADER_BYTES, Image};

        let mut store = [0; HEADER_BYTES];
        Image::write_header(
            &mut store,
            Flags {
                secure_boot_disabled: false,
                vendor_keys_modified: false,
            },
        )
        .unwrap();
        let snapshot = NvramDevice::with_protected_store(&store)
            .unwrap()
            .nvram_snapshot();
        let config = FirmwareBoardConfig {
            nvram: Some(NvramConfig::Snapshot(snapshot)),
            ..reference_config()
        };
        let legacy = test_image(&[0xf4], &[(0x2A, &13u16.to_le_bytes())]);
        assert!(matches!(
            load_firmware_image(&legacy, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 13
            })
        ));
        let firmware = test_image(
            &[0xf4],
            &[(0x2A, &HANDOFF_MINOR_PROTECTED_NVRAM.to_le_bytes())],
        );
        assert!(matches!(
            load_firmware_image(&firmware, &config),
            Err(FirmwareBoardError::Nvram(
                NvramContentsError::ProtectionRequiresFirmware
            ))
        ));
        let enforcing_rom =
            test_image(&[0xf4], &[(0x2A, &HANDOFF_MINOR_SECURE_BOOT.to_le_bytes())]);
        let board = load_firmware_image(&enforcing_rom, &config).unwrap();
        assert_eq!(
            le_u16(board.handoff_block(), 0x0A).unwrap(),
            HANDOFF_MINOR_SECURE_BOOT
        );
        assert_eq!(le_u32(board.handoff_block(), 0x0C), Ok(0xB0));
        assert_eq!(
            firmware_handoff_block(&config).unwrap(),
            board.handoff_block()
        );
        let pkcs7_rom = test_image(&[0xf4], &[(0x2A, &HANDOFF_MINOR_PKCS7.to_le_bytes())]);
        let board = load_firmware_image(&pkcs7_rom, &config).unwrap();
        assert_eq!(
            le_u16(board.handoff_block(), 0x0A).unwrap(),
            HANDOFF_MINOR_PKCS7
        );
        assert_eq!(le_u32(board.handoff_block(), 0x0C), Ok(0xB0));
        assert!(matches!(
            assemble_board(&config, PciEcam::new(), None, None),
            Err(FirmwareBoardError::Nvram(
                NvramContentsError::ProtectionRequiresFirmware
            ))
        ));

        Image::write_header(
            &mut store,
            Flags {
                secure_boot_disabled: true,
                vendor_keys_modified: false,
            },
        )
        .unwrap();
        let snapshot = NvramDevice::with_protected_store(&store)
            .unwrap()
            .nvram_snapshot();
        let debug = FirmwareBoardConfig {
            nvram: Some(NvramConfig::Snapshot(snapshot)),
            ..config
        };
        let board = load_firmware_image(&firmware, &debug).unwrap();
        let block = board.handoff_block();
        assert_eq!(le_u16(block, 0x0A).unwrap(), HANDOFF_MINOR_PROTECTED_NVRAM);
        let device = le_u32(block, 0x3C).unwrap() as usize + DEV_NVRAM * DEVICE_ENTRY_BYTES;
        assert_eq!(le_u64(block, device + 0x20).unwrap(), 2);
        assert_eq!(le_u64(block, device + 0x28).unwrap(), 0);
    }

    #[test]
    fn nvram_is_opt_in_v17_owned_mmio_and_roundtrips_an_independent_board() {
        let config = FirmwareBoardConfig {
            nvram: Some(NvramConfig::Empty),
            ..reference_config()
        };
        let old = test_image(&[0xf4], &[(0x2A, &6u16.to_le_bytes())]);
        assert!(matches!(
            load_firmware_image(&old, &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 6
            })
        ));
        assert!(
            load_firmware_image(&old, &reference_config())
                .unwrap()
                .nvram_snapshot()
                .is_none()
        );
        let image = test_image(&[0xf4], &[(0x2A, &7u16.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let block = board.handoff_block();
        assert_eq!(le_u16(block, 0x0A).unwrap(), 7);
        assert_eq!(le_u32(block, 0x0C).unwrap(), 0xA8);
        assert_eq!(le_u32(block, 0xA0).unwrap(), 0);
        assert_eq!(le_u32(block, 0x40).unwrap(), 7);
        let device = le_u32(block, 0x3C).unwrap() as usize + DEV_NVRAM * DEVICE_ENTRY_BYTES;
        assert_eq!(le_u32(block, device).unwrap(), DEVICE_CODE_NVRAM);
        assert_eq!(le_u32(block, device + 4).unwrap(), DEVICE_PRESENT);
        assert_eq!(le_u64(block, device + 8).unwrap(), NVRAM_MMIO_BASE);
        let start = le_u32(block, 0x30).unwrap() as usize;
        let count = le_u32(block, 0x34).unwrap() as usize;
        let table = &block[start..start + count * REGION_ENTRY_BYTES];
        assert!(
            table
                .chunks_exact(REGION_ENTRY_BYTES)
                .any(|region| region_tuple(region)
                    == (
                        REGION_NVRAM,
                        NVRAM_MMIO_BASE,
                        NVRAM_MMIO_BYTES,
                        DEV_NVRAM as u32
                    ))
        );
        assert!(crc_is_valid(block));

        let register = NVRAM_MMIO_BASE + crate::NVRAM_STORE_BYTES as u64;
        let bus = board.bus_mut();
        for (address, width, value) in [
            (register + 4, AccessWidth::Dword, 4),
            (register + 8, AccessWidth::Dword, 2),
            (NVRAM_MMIO_BASE, AccessWidth::Dword, 0x7856_3412),
            (register + 8, AccessWidth::Dword, 3),
        ] {
            bus.write_physical(GuestPhysicalAddress::new(address), width, value, |_| {})
                .unwrap();
        }
        let bytes = board.nvram_snapshot().unwrap();
        let restored = FirmwareBoardConfig {
            nvram: Some(NvramConfig::Snapshot(bytes.clone())),
            ..config
        };
        let mut board = load_firmware_image(&image, &restored).unwrap();
        assert_eq!(board.nvram_snapshot().unwrap(), bytes);
        assert_eq!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(register + 16), AccessWidth::Dword)
                .unwrap(),
            4
        );
        assert_eq!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(register + 12), AccessWidth::Dword)
                .unwrap(),
            0
        );
    }

    #[test]
    fn rtc_base_time_adds_v14_device_entry_without_changing_older_handoffs() {
        let old = load(&hlt_image());
        assert_eq!(le_u16(old.handoff_block(), 0x0A).unwrap(), 0);
        assert_eq!(hex(old.handoff_block()), REFERENCE_HANDOFF_HEX);

        let config = FirmwareBoardConfig {
            rtc_base_unix_seconds: Some(1_700_000_000),
            ..reference_config()
        };
        let board = load_firmware_image(&minor4_image(&[0xf4]), &config).unwrap();
        let bytes = board.handoff_block();
        assert_eq!(le_u16(bytes, 0x0A).unwrap(), HANDOFF_MINOR_RTC);
        assert_eq!(le_u32(bytes, 0x40).unwrap(), 8);
        let rtc = le_u32(bytes, 0x3C).unwrap() as usize + 7 * DEVICE_ENTRY_BYTES;
        assert_eq!(le_u32(bytes, rtc).unwrap(), DEVICE_CODE_RTC_CMOS);
        assert_eq!(le_u32(bytes, rtc + 4).unwrap(), DEVICE_PRESENT | DEVICE_PIO);
        assert_eq!(le_u64(bytes, rtc + 8).unwrap(), 0x70);
        assert_eq!(le_u64(bytes, rtc + 0x10).unwrap(), 2);
        assert_eq!(le_u32(bytes, rtc + 0x18).unwrap(), NO_GSI);
        assert_eq!(le_u32(bytes, rtc + 0x1C).unwrap(), 0);
        assert_eq!(le_u64(bytes, rtc + 0x20).unwrap(), 1_700_000_000);
        assert_eq!(le_u64(bytes, rtc + 0x28).unwrap(), 0);
        assert!(crc_is_valid(bytes));

        assert!(matches!(
            load_firmware_image(&minor2_image(&[0xf4]), &config),
            Err(FirmwareBoardError::ImageHeader {
                field: "handoff_minor_max",
                value: 2
            })
        ));
        let invalid = FirmwareBoardConfig {
            rtc_base_unix_seconds: Some(MAX_RTC_BASE_UNIX_SECONDS + 1),
            ..reference_config()
        };
        assert_eq!(
            load_firmware_image(&minor4_image(&[0xf4]), &invalid).err(),
            Some(FirmwareBoardError::Config(
                "RTC base time must be a UTC Unix timestamp through 9999-12-31"
            ))
        );
    }

    #[test]
    fn acpi_tables_split_low_ram_into_reclaim_nvs_and_zero_ram() {
        let off = load(&hlt_image());
        let on = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        let before: Vec<_> = regions_of(off.handoff_block())
            .into_iter()
            .map(region_tuple)
            .collect();
        let after: Vec<_> = regions_of(on.handoff_block())
            .into_iter()
            .map(region_tuple)
            .collect();
        // Hand-written new region entries (first one, bytes in little-endian order).
        assert_eq!(
            regions_of(on.handoff_block())[1],
            [
                0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // type 11, attrs 0
                0x00, 0x00, 0x0E, 0x00, 0x00, 0x00, 0x00, 0x00, // base 0xE_0000
                0x00, 0xF0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // length 0xF000
                0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, // no owner
            ]
        );
        // The region table equals the old one with the first RAM piece cut in four.
        let mut expected = vec![
            (REGION_RAM, 0, 0xE_0000, NO_OWNER),
            (REGION_ACPI_TABLES, 0xE_0000, 0xF000, NO_OWNER),
            (REGION_ACPI_NVS, 0xE_F000, 0x1000, NO_OWNER),
            (REGION_RAM, 0xF_0000, 0x1_0000, NO_OWNER),
        ];
        expected.extend_from_slice(&before[1..]);
        assert_eq!(before[0], (REGION_RAM, 0, FIRMWARE_HANDOFF_GPA, NO_OWNER));
        assert_eq!(after, expected);
        // Sorted, disjoint, same total as before; no RAM piece covers the new ranges.
        for pair in after.windows(2) {
            assert!(pair[0].1 + pair[0].2 <= pair[1].1, "{pair:?}");
        }
        let sum = |table: &[(u32, u64, u64, u32)]| table.iter().map(|r| r.2).sum::<u64>();
        assert_eq!(sum(&before), sum(&after));
        let (tables_end, facs_end) = (
            FIRMWARE_ACPI_TABLES_BASE + FIRMWARE_ACPI_TABLES_BYTES,
            FIRMWARE_ACPI_FACS_BASE + FIRMWARE_ACPI_FACS_BYTES,
        );
        assert_eq!(tables_end, FIRMWARE_ACPI_FACS_BASE);
        assert_eq!(facs_end, 0xF_0000);
        assert!(facs_end <= FIRMWARE_HANDOFF_GPA, "below the handoff block");
        for r in after.iter().filter(|r| r.0 == REGION_RAM) {
            assert!(
                r.1 + r.2 <= FIRMWARE_ACPI_TABLES_BASE || r.1 >= facs_end,
                "{r:?}"
            );
        }
    }

    #[test]
    fn acpi_tables_leave_the_memory_map_and_page_tables_unchanged_and_ram_zero() {
        for ram_bytes in [FIRMWARE_MIN_RAM_BYTES, FIRMWARE_MAX_RAM_BYTES] {
            let base = FirmwareBoardConfig {
                ram_bytes,
                second_screen: true,
                nvme: vec![NvmeConfig::default()],
                pci_ecam: true,
                acpi_pm: true,
                ..FirmwareBoardConfig::default()
            };
            let with = FirmwareBoardConfig {
                acpi_tables: true,
                ..base.clone()
            };
            let map_without = board_map(&base, &board_devices(true, true, false, true)).unwrap();
            let map_with = board_map(&with, &board_devices(true, true, true, true)).unwrap();
            let shape = |map: &MachineMemoryMap| {
                map.regions()
                    .iter()
                    .map(|r| (r.range.start().get(), r.range.len(), r.kind))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                shape(&map_without),
                shape(&map_with),
                "the area is part of low RAM"
            );
            assert_eq!(
                boot_page_table_count(&map_without),
                boot_page_table_count(&map_with)
            );
            // The area is inside the single low RAM region and disjoint from
            // every other region of the real map (ROM, ECAM, NVMe, IOAPIC, LAPIC,
            // display registers and both framebuffers, high RAM).
            let (start, end) = (
                FIRMWARE_ACPI_TABLES_BASE,
                FIRMWARE_ACPI_FACS_BASE + FIRMWARE_ACPI_FACS_BYTES,
            );
            let mut inside = 0;
            for region in map_with.regions() {
                let r_start = region.range.start().get();
                let r_end = r_start + region.range.len();
                if r_start <= start && end <= r_end {
                    inside += 1;
                    assert_eq!(region.kind, MemoryRegionKind::Ram);
                    assert_eq!(r_start, 0);
                } else {
                    assert!(r_end <= start || r_start >= end, "{region:?}");
                }
            }
            assert_eq!(inside, 1);
            let ecam = PCI_ECAM_DESCRIPTOR;
            for (base, len) in [
                (ecam.base, ecam.size),
                (FIRMWARE_ROM_BASE, FIRMWARE_IMAGE_BYTES as u64),
                (DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES),
                (DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
                (DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
                (NVME_MMIO_BASE, NVME_MMIO_BYTES),
                (IO_APIC_MMIO_BASE, IO_APIC_MMIO_SIZE),
                (LOCAL_APIC_MMIO_BASE, LOCAL_APIC_MMIO_SIZE),
            ] {
                assert!(base >= end || base + len <= start, "{base:#x}");
            }
        }
        // The PM block is port I/O (a separate space) and the area is zero RAM
        // that the guest reads back as zero.
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        let mut area = vec![0xAAu8; 0x10_0000 - 0xE_0000];
        board
            .bus_mut()
            .read_flat_bytes(
                GuestPhysicalAddress::new(FIRMWARE_ACPI_TABLES_BASE),
                &mut area,
            )
            .unwrap();
        assert!(area.iter().all(|&byte| byte == 0));
        assert!(device_entry(board.handoff_block(), 7)[4] & 2 != 0, "PIO");
    }

    #[test]
    fn acpi_tables_with_every_other_flag_keep_indices_and_owners() {
        let config = FirmwareBoardConfig {
            second_screen: true,
            nvme: vec![NvmeConfig::default()],
            pci_ecam: true,
            ..tables_config()
        };
        let image = minor2_image(&[0xf4]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let block = board.handoff_block().to_vec();
        assert_eq!(le_u16(&block, 0x0A).unwrap(), 2);
        // 13 (two screens) + 1 (ECAM) + 1 (NVMe) + 3 (RAM split) regions, 9 devices.
        assert_eq!(le_u32(&block, 0x34).unwrap(), 18);
        assert_eq!(le_u32(&block, 0x40).unwrap(), 9);
        assert_eq!(block.len(), 0xA0 + 32 * 18 + 48 * 9);
        assert!(crc_is_valid(&block));
        let code = |index: usize| le_u32(device_entry(&block, index), 0).unwrap();
        assert_eq!((code(6), code(7), code(8)), (7, 8, 9), "ECAM, NVMe, ACPI");
        assert_eq!(
            le_u32(device_entry(&block, 6), 4).unwrap(),
            1,
            "ECAM PRESENT"
        );
        let owner_of = |base: u64| {
            regions_of(&block)
                .into_iter()
                .map(region_tuple)
                .find(|r| r.1 == base)
                .map(|r| r.3)
                .unwrap()
        };
        assert_eq!(owner_of(PCI_ECAM_DESCRIPTOR.base), 6);
        assert_eq!(owner_of(NVME_MMIO_BASE), 7);
        assert_eq!(owner_of(DISPLAY_FRAMEBUFFER_BASE), DEV_DISPLAY as u32);
        assert_eq!(
            owner_of(DISPLAY_SECOND_FRAMEBUFFER_BASE),
            DEV_DISPLAY as u32
        );
        assert_eq!(owner_of(FIRMWARE_ACPI_TABLES_BASE), NO_OWNER);
        // Without NVMe the ACPI entry takes index 7.
        let no_nvme = load_firmware_image(
            &image,
            &FirmwareBoardConfig {
                nvme: Vec::new(),
                ..config
            },
        )
        .unwrap();
        assert_eq!(
            le_u32(device_entry(no_nvme.handoff_block(), 7), 0).unwrap(),
            9
        );
        assert_eq!(le_u32(no_nvme.handoff_block(), 0x40).unwrap(), 8);
        // The devices behind the flags still work: PM block, ECAM window, NVMe.
        let pm = io_port(ACPI_PM1A_CNT_BLK);
        assert_eq!(
            board.bus_mut().read_port(pm, AccessWidth::Word),
            Ok(u32::from(ACPI_PM1_CNT_SCI_EN))
        );
        assert!(board.acpi_pm().is_some() && board.nvme().is_some());
        assert_eq!(
            board
                .bus_mut()
                .read_physical(ecam_at(0), AccessWidth::Dword),
            Ok(0xFFFF_FFFF)
        );
    }

    // ---- S4-37a1: Linux profile (opt-in `linux_profile`) ----

    fn linux_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            pci_ecam: true,
            linux_profile: true,
            ..tables_config()
        }
    }

    fn linux_board() -> LoadedFirmwareBoard {
        load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap()
    }

    /// S7-32: a ROM board with the Linux profile takes the NVMe controller on PCI. The loader accepts
    /// `nvme_pci`, the set loop then serves the BAR0 window and not the fixed firmware window (and
    /// the fixed board the other way round); without the Linux profile `nvme_pci` stays refused.
    #[test]
    fn a_rom_board_with_the_linux_profile_takes_the_nvme_controller_on_pci() {
        use crate::bus::SetStepMmio;
        let image = test_image(&[0xf4], &[(0x2A, &u16::MAX.to_le_bytes())]);
        let bar = (NVME_PCI_BAR_BASE, NVME_PCI_BAR_BYTES);
        let fixed = (crate::nvme::NVME_MMIO_BASE, crate::nvme::NVME_MMIO_BYTES);
        for (nvme_pci, served, not_served) in [(true, bar, fixed), (false, fixed, bar)] {
            let config = FirmwareBoardConfig {
                nvme: vec![NvmeConfig::default()],
                nvme_pci,
                ..linux_config()
            };
            let mut board = load_firmware_image(&image, &config).unwrap();
            board.serve_firmware_set_windows();
            let (_, io) = board.bus.split_for_set_step();
            assert!(io.windows().contains(&served), "nvme_pci {nvme_pci}");
            assert!(!io.windows().contains(&not_served), "nvme_pci {nvme_pci}");
        }
        let refused = FirmwareBoardConfig {
            nvme: vec![NvmeConfig::default()],
            nvme_pci: true,
            ..tables_config()
        };
        assert!(matches!(
            load_firmware_image(&image, &refused),
            Err(FirmwareBoardError::Config(
                "nvme_pci needs nvme and linux_profile"
            ))
        ));
    }

    #[test]
    fn unified_entry_descriptors_have_the_documented_values_and_a_second_call_changes_nothing() {
        let mut state = LongModeState::default();
        model_unified_entry_descriptors(&mut state);
        // GDTR: the value after reset (SDM Vol. 3A, Table 10-1).
        assert_eq!(
            state.gdtr,
            Some(od_isa::state::Gdtr {
                base: 0,
                limit: 0xffff
            })
        );
        // Flat caches: not reset values (reset gives limit 0xFFFF), the Linux entry values.
        let data = od_isa::DataSegmentDescriptorCache {
            base: 0,
            limit: 0xffff_ffff,
            access: 0x93,
            flags: 0xc,
        };
        assert_eq!(state.ss_cache, Some(data));
        assert_eq!(state.ds_cache, Some(data));
        assert_eq!(state.es_cache, Some(data));
        assert_eq!(state.ss_selector, Some(0));
        let flat = od_isa::FsDescriptorCache {
            limit: 0xffff_ffff,
            access: 0x93,
            flags: 0xc,
        };
        assert_eq!((state.fs_cache, state.gs_cache), (Some(flat), Some(flat)));
        // Nothing else of the entry state changes.
        let mut expected = LongModeState::default();
        (expected.gdtr, expected.ss_cache, expected.ss_selector) =
            (state.gdtr, state.ss_cache, state.ss_selector);
        (expected.ds_cache, expected.es_cache) = (state.ds_cache, state.es_cache);
        (expected.fs_cache, expected.gs_cache) = (state.fs_cache, state.gs_cache);
        assert_eq!(state, expected);
        let once = state.clone();
        model_unified_entry_descriptors(&mut state);
        assert_eq!(state, once);
        // A modeled value is never overwritten.
        let mut modeled = LongModeState::default();
        modeled.gdtr = Some(od_isa::state::Gdtr {
            base: 0x1000,
            limit: 0x17,
        });
        modeled.ss_selector = Some(0x10);
        model_unified_entry_descriptors(&mut modeled);
        assert_eq!(modeled.gdtr.map(|gdtr| gdtr.base), Some(0x1000));
        assert_eq!(modeled.ss_selector, Some(0x10));
    }

    #[test]
    fn a_marker_only_observes_the_unified_run() {
        // 40 NOPs, then HLT at IF = 0 (S7-31m: the set has the halt member; nothing can wake it).
        let mut code = vec![0x90u8; 40];
        code.push(0xf4);
        let image = minor2_image(&code);
        let mut plain = load_firmware_image(&image, &linux_config()).unwrap();
        let mut marked = load_firmware_image(&image, &linux_config()).unwrap();
        let entry = plain.state().rip;
        let without = crate::run_firmware_unified(&mut plain, 1_000).unwrap();
        let with =
            crate::run_firmware_unified_marked(&mut marked, 1_000, Some(entry + 10)).unwrap();
        // The marker is the boundary before the 11th instruction.
        assert_eq!(without.marker, None);
        assert_eq!(with.marker_rip, Some(entry + 10));
        assert_eq!(with.marker.as_ref().map(|marker| marker.retired), Some(10));
        // Retired, quanta, time, exit and the final state are those of the run without it.
        assert_eq!(with.run, without.run);
        assert_eq!(with.set_exit_detail, without.set_exit_detail);
        // The HLT retires, then the CPU stays halted: IF = 0 (SDM: only NMI, SMI or reset wake it).
        assert_eq!(with.run.retired, 41);
        assert_eq!(with.run.exit, PagedProbeExit::Halted);
        assert_eq!(marked.state(), plain.state());
        // S7-31m: the interrupt state of the stop is reported and observes only. The CPU is
        // halted with IF clear (the reason is recorded), the PIC is as reset (all masked, nothing
        // requested), channel 0 is unprogrammed, the PIT -> 8259 source is installed but has
        // nothing to deliver, and the CPUID profile declares no APIC.
        assert_eq!(with.interrupts, without.interrupts);
        let interrupts = &with.interrupts;
        assert!(!interrupts.interrupt_flag);
        assert_eq!(interrupts.activity.as_deref(), Some("Halted"));
        assert_eq!(interrupts.halt_stop, Some("if_clear"));
        assert_eq!(interrupts.source, "pit_pic");
        assert_eq!(
            (interrupts.pic_imr, interrupts.pic_irr, interrupts.pic_isr),
            (Some(0xff), Some(0), Some(0))
        );
        assert_eq!(interrupts.pit_channel0_programmed, Some(false));
        assert!(!interrupts.apic_declared);
        assert_eq!(
            (
                interrupts.irqs_delivered,
                interrupts.irq0_edges,
                interrupts.halt_wakes
            ),
            (0, 0, 0)
        );
        // The final RIP is reported with its raw paging-structure entries (S7-31e): the PML4E
        // first, present, at the board CR3.
        assert_eq!(with.rip_walk[0].level, "PML4E");
        assert_eq!(with.rip_walk[0].entry_gpa & !0xfff, marked.cr3());
        assert_eq!(with.rip_walk[0].raw & 1, 1);
        // A marker the run never reaches is reported as not reached.
        let mut unreached = load_firmware_image(&image, &linux_config()).unwrap();
        let never =
            crate::run_firmware_unified_marked(&mut unreached, 1_000, Some(0x1234)).unwrap();
        assert_eq!(never.marker, None);
        assert_eq!(never.run, without.run);
    }

    /// S7-31q: the call trace names a function, the GUID and the UCS-2 name its arguments point to
    /// (RDX and RCX, as the Microsoft x64 ABI passes the 2nd and 1st argument), and only observes.
    #[test]
    fn a_call_trace_records_the_call_with_its_guid_and_name_and_changes_nothing() {
        const FUNCTION: usize = 0x40;
        const GUID: usize = 0x80;
        const NAME: usize = 0xA0;
        let mut code = vec![0x90u8; 0xC0];
        let guid: [u8; 16] = [
            0x91, 0x6e, 0x57, 0x09, 0x3f, 0x6d, 0xd2, 0x11, 0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69,
            0x72, 0x3b,
        ];
        code[GUID..GUID + 16].copy_from_slice(&guid);
        code[NAME..NAME + 6].copy_from_slice(&[b'A', 0, b'b', 0, 0, 0]);
        code[FUNCTION] = 0xC3; // ret
        let image = minor2_image(&code);
        let entry = load_firmware_image(&image, &linux_config())
            .unwrap()
            .state()
            .rip;
        // mov edx, GUID; mov ecx, NAME; call FUNCTION; hlt
        let mut program = vec![0xBA];
        program.extend_from_slice(&((entry as u32) + GUID as u32).to_le_bytes());
        program.push(0xB9);
        program.extend_from_slice(&((entry as u32) + NAME as u32).to_le_bytes());
        program.push(0xE8);
        program.extend_from_slice(&((FUNCTION as i32) - 15).to_le_bytes());
        program.push(0xF4);
        let mut image = image;
        image[0x40..0x40 + program.len()].copy_from_slice(&program);
        seal(&mut image);
        let mut traced = load_firmware_image(&image, &linux_config()).unwrap();
        let mut plain = load_firmware_image(&image, &linux_config()).unwrap();
        let target = crate::CallTraceTarget {
            name: "svc".to_owned(),
            physical: entry + FUNCTION as u64,
            guid_arg: Some(1),
            name_arg: Some(0),
            rt_slot: None,
        };
        let with = crate::run_firmware_unified_traced(&mut traced, 1_000, None, vec![target], None)
            .unwrap();
        let without = crate::run_firmware_unified(&mut plain, 1_000).unwrap();
        let trace = with.call_trace.expect("a trace was asked for");
        assert_eq!(trace.total, 1);
        assert_eq!(trace.entries.len(), 1);
        let call = &trace.entries[0];
        assert_eq!((call.name.as_str(), call.cpl), ("svc", 0));
        assert_eq!(
            call.caller,
            Some(entry + 15),
            "the return address: the instruction after the call"
        );
        assert_eq!(call.guid, Some(guid));
        assert_eq!(call.variable_name.as_deref(), Some("Ab"));
        assert_eq!(
            call.retired, 3,
            "mov, mov, call retired before the first instruction of svc"
        );
        assert!(without.call_trace.is_none());
        // Observation only: retired, quanta, exit and the state are those of the run without it.
        assert_eq!(with.run, without.run);
        assert_eq!(traced.state(), plain.state());
    }

    #[test]
    fn persistent_windows_executor_keeps_state_and_honours_stop() {
        // Synthetic host fixture, not a firmware or OS boot.
        let code = [
            0xB9, 0x77, 0x02, 0x00, 0x00, // mov ecx, IA32_PAT
            0xB8, 0x06, 0x06, 0x06, 0x06, // mov eax, 0x06060606
            0xBA, 0x06, 0x06, 0x06, 0x06, // mov edx, 0x06060606
            0x0F, 0x30, // wrmsr
            0x0F, 0x32, // rdmsr
            0xF4,
        ];
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        image[0x40..0x40 + code.len()].copy_from_slice(&code);
        seal(&mut image);
        let board = load_firmware_image(&image, &linux_config()).unwrap();
        let entry = board.state().rip;
        let mut split = crate::FirmwareUnifiedExecutor::new(board).unwrap();
        assert_eq!(split.board().state().rip, entry);
        for _ in 0..5 {
            assert!(matches!(
                split.run_quantum(1),
                crate::FirmwareUnifiedQuantum::Run(FirmwareRunReport {
                    exit: PagedProbeExit::BudgetExhausted,
                    retired: 1,
                    ..
                })
            ));
        }
        assert_eq!(
            split.board().vcpus[BOOT_VCPU_INDEX].guest_pat,
            0x0606_0606_0606_0606
        );
        assert!(matches!(
            split.run_quantum(1),
            crate::FirmwareUnifiedQuantum::Run(FirmwareRunReport {
                exit: PagedProbeExit::Halted,
                ..
            })
        ));
        assert!(matches!(
            split.run_quantum(1),
            crate::FirmwareUnifiedQuantum::Terminal
        ));
        let mut whole = crate::FirmwareUnifiedExecutor::new(
            load_firmware_image(&image, &linux_config()).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            whole.run_quantum(100),
            crate::FirmwareUnifiedQuantum::Run(FirmwareRunReport {
                exit: PagedProbeExit::Halted,
                ..
            })
        ));
        assert_eq!(split.board().state(), whole.board().state());
        assert_eq!(
            split.board().clock().now_ns(),
            whole.board().clock().now_ns()
        );
        let mut stopped = crate::FirmwareUnifiedExecutor::new(
            load_firmware_image(&image, &linux_config()).unwrap(),
        )
        .unwrap();
        stopped.stop_handle().request();
        assert!(matches!(
            stopped.run_quantum(100),
            crate::FirmwareUnifiedQuantum::HostStopped {
                retired: 0,
                virtual_ns: 0
            }
        ));
        assert_eq!(stopped.board().state().rip, entry);
        assert!(matches!(
            stopped.run_quantum(1),
            crate::FirmwareUnifiedQuantum::Terminal
        ));
    }

    /// S7-32: the Windows guest of the unified loop runs on the xAPIC platform: CR8 is the TPR of
    /// the local APIC (`MOV CR8` from the ROM sets TPR = CR8 << 4 and reads back), the LAPIC and
    /// IOAPIC windows are served, the clock owner and IA32_APIC_BASE are members, and no 8259
    /// source is installed. The Linux guest keeps the 8259 source and has no CR8 member.
    #[test]
    fn windows_n1_irq_source_allows_multi_instruction_turbo_run() {
        let mut code = Vec::new();
        for _ in 0..64 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]); // inc rbx
        }
        code.push(0xf4); // hlt with IF=0
        let mut board = load_firmware_image(&minor2_image(&code), &linux_config()).unwrap();
        let Some(arena) = crate::turbo::test_arena() else {
            assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
            return;
        };
        assert!(board.enable_turbo(arena));
        let run = crate::run_firmware_unified_guest(
            &mut board,
            1_000,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        assert_eq!(run.run.exit, PagedProbeExit::Halted);
        assert_eq!(board.state().gpr[Register::Rbx as usize], 64);
        let stats = board.turbo_engine().unwrap().stats;
        assert!(stats.runs > 0 && stats.retired > stats.runs, "{stats:?}");
    }

    #[test]
    fn s7_32_the_windows_unified_run_binds_cr8_to_the_lapic_tpr() {
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        #[rustfmt::skip]
        let code = [
            0xB8, 0x0D, 0x00, 0x00, 0x00, // mov eax, 13
            0x44, 0x0F, 0x22, 0xC0,       // mov cr8, rax
            0x44, 0x0F, 0x20, 0xC3,       // mov rbx, cr8
            0xF4,                         // hlt (IF = 0: the run ends)
        ];
        image[0x40..0x40 + code.len()].copy_from_slice(&code);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(board.state().gpr[Register::Rbx as usize], 13);
        assert_eq!(board.lapic.for_cpu(BOOT_VCPU_INDEX).unwrap().tpr(), 0xd0);
        for member in ["cr8_tpr", "msr:apic_base", "clock_owner"] {
            assert!(
                run.members.iter().any(|m| m == member),
                "{member}: {:?}",
                run.members
            );
        }
        assert!(board.pit_ioapic_source.is_some() && board.pit_pic_source.is_none());
        assert!(board.clock_owner_enabled());

        // The Linux guest: `MOV CR8` has no member there and stops the run.
        let mut linux = load_firmware_image(&image, &linux_config()).unwrap();
        let linux_entry = linux.state().rip;
        let run = crate::run_firmware_unified(&mut linux, 100).unwrap();
        assert!(!run.members.iter().any(|m| m == "cr8_tpr"));
        // `mov eax, 13` retires; `mov cr8, rax` (opcode 0x22) is refused without the member.
        assert_eq!(
            run.run.exit,
            PagedProbeExit::Unsupported { opcode: 0x22 },
            "{run:?}"
        );
        assert_eq!(run.run.retired, 1);
        assert_eq!(linux.state().rip, linux_entry + 5);
        assert!(linux.pit_pic_source.is_some() && linux.pit_ioapic_source.is_none());
    }

    #[test]
    fn unified_quantum_hook_observes_charged_time_for_one_and_two_vcpus() {
        // Every RDTSC ends the quantum and charges 1000 ns in addition to its retirement.
        for count in [1, 2] {
            for turbo in [false, true] {
                let config = FirmwareBoardConfig {
                    vcpu_count: count,
                    ..linux_config()
                };
                let image = test_image(
                    &[0x0f, 0x31, 0x0f, 0x31, 0x0f, 0x31, 0xf4],
                    &[(0x2a, &u16::MAX.to_le_bytes())],
                );
                let mut board = load_firmware_image(&image, &config).unwrap();
                if turbo {
                    let Some(arenas) = crate::turbo::test_arena_parts(count) else {
                        assert!(
                            !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                            "test host must provide MAP_JIT"
                        );
                        continue;
                    };
                    assert!(board.enable_turbo_parts(arenas));
                }
                let mut boundaries = Vec::new();
                let report = crate::run_firmware_unified_guest_with_quantum_hook(
                    &mut board,
                    10,
                    None,
                    Vec::new(),
                    None,
                    false,
                    crate::UnifiedGuest::Windows,
                    |board, progress| boundaries.push((progress.retired, board.clock().now_ns())),
                )
                .unwrap();
                assert_eq!(report.run.exit, PagedProbeExit::Halted);
                assert_eq!(
                    boundaries,
                    [(1, 1001), (2, 2002), (3, 3003)],
                    "N={count}, turbo={turbo}"
                );
                if turbo {
                    assert!(board.turbo_engine_for(0).unwrap().stats.runs > 0);
                }
            }
        }
    }

    #[test]
    fn windows_smp_unified_cpl3_total_matches_vcpu_counters() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..linux_config()
        };
        let image = test_image(
            &[0xb8, 1, 0, 0, 0, 0xeb, 0xfe],
            &[(0x2a, &u16::MAX.to_le_bytes())],
        );
        let mut board = load_firmware_image(&image, &config).unwrap();
        let rip = board.state().rip;
        let mut table = board.cr3() & !0xfff;
        for shift in [39, 30, 21, 12] {
            let address = GuestPhysicalAddress::new(table + ((rip >> shift) & 0x1ff) * 8);
            let value = board
                .bus_mut()
                .read_physical(address, AccessWidth::Qword)
                .unwrap();
            board
                .bus_mut()
                .write_physical(address, AccessWidth::Qword, value | 4, |_| {})
                .unwrap();
            if shift == 12 || value & 0x80 != 0 {
                break;
            }
            table = value & 0x000f_ffff_ffff_f000;
        }
        let state = board.state_mut();
        state.cs_selector = Some(0x33);
        state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
            base: 0,
            limit: u32::MAX,
            access: 0xfb,
            flags: 2,
        });
        state.ss_selector = Some(0x2b);
        state.ss_cache = Some(od_isa::DataSegmentDescriptorCache {
            base: 0,
            limit: u32::MAX,
            access: 0xf3,
            flags: 0xc,
        });
        let run = crate::run_firmware_unified_guest(
            &mut board,
            8,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        let vcpus = run.vcpus.unwrap();
        assert!(vcpus[0].cpl3_retired > 0);
        assert_eq!(
            run.cpl3_retired,
            vcpus.iter().map(|cpu| cpu.cpl3_retired).sum::<u64>()
        );
    }

    #[test]
    fn windows_unified_two_vcpu_dispatch_uses_the_interleaved_runner() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..linux_config()
        };
        let image = test_image(&[0xF4], &[(0x2A, &u16::MAX.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();

        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(run.run.retired, 1);
        assert_eq!(run.run.quanta, 1);
        assert_eq!(run.set_exit_detail, "WindowsSmp(AllIdle)");
        assert_eq!(
            board.vcpu(0).unwrap().activity(),
            od_isa::CpuActivity::Halted
        );
        assert_eq!(
            board.vcpu(1).unwrap().activity(),
            od_isa::CpuActivity::WaitForSipi
        );
        assert_eq!(
            board.vcpu(1).unwrap().cpuid,
            VcpuCpuid::new(od_isa::cpuid::CpuidProfile::OdX8664V2Windows, 1, 2)
        );
        assert_eq!(board.vcpu(0).unwrap().state.cr3, Some(board.cr3()));
        assert_eq!(board.execution_mode(), crate::ExecutionMode::Interleaved);
    }

    #[test]
    fn windows_parallel_unified_joins_before_board_diagnostics() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..linux_config()
        };
        let image = test_image(&[0xF4], &[(0x2A, &u16::MAX.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        assert_eq!(run.run.exit, PagedProbeExit::Halted);
        assert_eq!(run.run.retired, 1);
        assert_eq!(run.vcpus.unwrap()[0].retired, 1);
        assert_eq!(
            board.diagnostic_vcpu_state(0).unwrap().activity,
            Some(od_isa::CpuActivity::Halted)
        );
        assert_eq!(
            board.diagnostic_vcpu_state(1).unwrap().activity,
            Some(od_isa::CpuActivity::WaitForSipi)
        );
    }

    #[test]
    fn windows_interleaved_pm_shutdown_and_reset_stop_after_charging_the_out() {
        let sleep_value = (((u16::from(ACPI_SLP_TYP_S5) << 10) | ACPI_PM1_CNT_SLP_EN) >> 8) as u8;
        for (port, value, reason) in [
            (
                ACPI_PM1A_CNT_BLK + 1,
                sleep_value,
                MachineStopReason::Shutdown,
            ),
            (ACPI_RESET_REG, ACPI_RESET_VALUE, MachineStopReason::Reset),
        ] {
            let mut code = vec![0xBA];
            code.extend(u32::from(port).to_le_bytes());
            code.extend([0xB0, value, 0xEE, 0xF4]); // mov edx; mov al; out; must not HLT
            let config = FirmwareBoardConfig {
                vcpu_count: 2,
                ..linux_config()
            };
            let image = test_image(&code, &[(0x2A, &u16::MAX.to_le_bytes())]);
            let mut board = load_firmware_image(&image, &config).unwrap();
            let entry = board.state().rip;
            let run = crate::run_firmware_unified_guest(
                &mut board,
                100,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap();

            assert_eq!(run.run.exit, PagedProbeExit::Stopped, "{reason:?}: {run:?}");
            assert_eq!(run.set_exit_detail, "WindowsSmp(Stopped)");
            assert_eq!((run.run.retired, run.run.virtual_ns), (3, 3));
            assert_eq!(run.run.stop_reason, Some(reason));
            assert_eq!(board.acpi_pm().unwrap().stop_request(), Some(reason));
            assert_eq!(board.vcpu(0).unwrap().state.rip, entry + 8);
        }
    }

    #[test]
    fn windows_interleaved_honors_a_preexisting_pm_stop_without_running_guest_code() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..linux_config()
        };
        let image = test_image(&[0xF4], &[(0x2A, &u16::MAX.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let entry = board.state().rip;
        board
            .bus_mut()
            .write_port(
                io_port(ACPI_RESET_REG),
                AccessWidth::Byte,
                u32::from(ACPI_RESET_VALUE),
            )
            .unwrap();

        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();

        assert_eq!(run.run.exit, PagedProbeExit::Stopped, "{run:?}");
        assert_eq!(run.set_exit_detail, "WindowsSmp(Stopped)");
        assert_eq!((run.run.retired, run.run.virtual_ns), (0, 0));
        assert_eq!(run.run.stop_reason, Some(MachineStopReason::Reset));
        assert_eq!(board.vcpu(0).unwrap().state.rip, entry);
    }

    #[test]
    fn windows_interleaved_syncs_cr3_and_pci_latch_from_the_vcpu_and_shared_bus() {
        let new_root = 0x01F0_0000;
        let mut code = vec![0xB8]; // mov eax, cloned root
        code.extend((new_root as u32).to_le_bytes());
        code.extend([0x0F, 0x22, 0xD8]); // mov cr3, rax
        code.push(0xB8); // mov eax, PCI CONFIG_ADDRESS
        code.extend(0x8000_1000u32.to_le_bytes());
        code.push(0xBA); // mov edx, 0xcf8
        code.extend(u32::from(PCI_CONF1_BASE_PORT).to_le_bytes());
        code.extend([0xEF, 0xF4]); // out dx,eax; hlt
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..linux_config()
        };
        let image = test_image(&code, &[(0x2A, &u16::MAX.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let entry = board.state().rip;
        let old_root = board.cr3();
        let (_, old_entry_gpa, old_entry) = board
            .raw_page_walk(entry)
            .into_iter()
            .next()
            .expect("the entry has a PML4E");
        let entry_offset = old_entry_gpa - old_root;
        let mut root_page = vec![0u8; 4096];
        let pml4_index = entry_offset as usize;
        root_page[pml4_index..pml4_index + 8].copy_from_slice(&old_entry.to_le_bytes());
        board
            .bus_mut()
            .patch_physical_ram(GuestPhysicalAddress::new(new_root), &root_page)
            .unwrap();

        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();

        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(run.run.retired, 6);
        assert_eq!(run.cr3_changes, 1);
        assert_eq!(board.vcpu(0).unwrap().state.cr3, Some(new_root));
        assert_eq!(board.cr3(), new_root);
        assert_eq!(board.pci_config_address(), 0x8000_1000);
        assert_eq!(run.rip_walk[0].entry_gpa, new_root + entry_offset);
        assert_eq!(run.rip_walk[0].raw, old_entry | (1 << 5));
    }

    #[test]
    fn windows_interleaved_rejects_diagnostics_it_does_not_collect() {
        let trace = crate::linux_checkpoints::CallTraceTarget {
            name: "unused".to_owned(),
            physical: 0,
            guid_arg: None,
            name_arg: None,
            rt_slot: None,
        };
        let options = [
            (Some(0xE000), Vec::new(), None, false),
            (None, vec![trace], None, false),
            (None, Vec::new(), Some(0x1000), false),
            (None, Vec::new(), None, true),
        ];
        for (marker, trace, system_table, histogram) in options {
            let config = FirmwareBoardConfig {
                vcpu_count: 2,
                ..linux_config()
            };
            let image = test_image(&[0xF4], &[(0x2A, &u16::MAX.to_le_bytes())]);
            let mut board = load_firmware_image(&image, &config).unwrap();
            let before = board.state().clone();
            let error = crate::run_firmware_unified_guest(
                &mut board,
                100,
                marker,
                trace,
                system_table,
                histogram,
                crate::UnifiedGuest::Windows,
            )
            .unwrap_err();
            assert!(matches!(
                error,
                FirmwareBoardError::Config(
                    "run_firmware_unified Windows SMP does not support marker, trace, or histogram diagnostics"
                )
            ));
            assert_eq!(board.state(), &before, "rejection leaves vCPU state intact");
            assert!(!board.clock_owner_enabled(), "rejection precedes setup");
        }
    }

    /// S7-32 slice F: one Windows unified run of `code` from a ROM (budget 100).
    fn windows_msr_run(code: &[u8]) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        image[0x40..0x40 + code.len()].copy_from_slice(code);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        (board, run)
    }

    /// S7-32 slice F: the Windows unified run binds the Windows MSR file: `RDMSR` of IA32_PAT reads
    /// the power-up value (SDM Vol. 3A 14.12.4), a `WRMSR` of IA32_PAT and of the writable bit of
    /// IA32_MISC_ENABLE are committed to the vCPU, IA32_TSC (10H) reads the board's TSC like `RDTSC`
    /// (the same source: each read ends the quantum and charges the RDTSC tick, so the reads are
    /// strictly increasing and the MSR read follows the `RDTSC` before it), IA32_PLATFORM_ID reads 0
    /// and IA32_BIOS_SIGN_ID reads its cell. The Linux guest has no such member.
    #[test]
    fn s7_32_the_windows_unified_run_binds_the_windows_msr_file() {
        #[rustfmt::skip]
        let code = [
            0xB9, 0x77, 0x02, 0x00, 0x00, // mov ecx, 0x277 (IA32_PAT)
            0x0F, 0x32,                   // rdmsr
            0x49, 0x89, 0xC0,             // mov r8, rax
            0x49, 0x89, 0xD1,             // mov r9, rdx
            0xB8, 0x06, 0x06, 0x06, 0x06, // mov eax, 0x06060606 (all WB)
            0xBA, 0x06, 0x06, 0x06, 0x06, // mov edx, 0x06060606
            0x0F, 0x30,                   // wrmsr
            0xB9, 0xA0, 0x01, 0x00, 0x00, // mov ecx, 0x1a0 (IA32_MISC_ENABLE)
            0xB8, 0x00, 0x18, 0x00, 0x00, // mov eax, 0x1800 (fast strings off)
            0x31, 0xD2,                   // xor edx, edx
            0x0F, 0x30,                   // wrmsr
            0x0F, 0x31,                   // rdtsc
            0x49, 0x89, 0xC4,             // mov r12, rax
            0x49, 0x89, 0xD5,             // mov r13, rdx
            0xB9, 0x10, 0x00, 0x00, 0x00, // mov ecx, 0x10 (IA32_TSC)
            0x0F, 0x32,                   // rdmsr
            0x49, 0x89, 0xC2,             // mov r10, rax
            0x49, 0x89, 0xD6,             // mov r14, rdx
            0x0F, 0x32,                   // rdmsr
            0x49, 0x89, 0xC3,             // mov r11, rax
            0xB9, 0x17, 0x00, 0x00, 0x00, // mov ecx, 0x17 (IA32_PLATFORM_ID)
            0x0F, 0x32,                   // rdmsr
            0x48, 0x89, 0xC3,             // mov rbx, rax
            0xB9, 0x8B, 0x00, 0x00, 0x00, // mov ecx, 0x8b (IA32_BIOS_SIGN_ID)
            0x0F, 0x32,                   // rdmsr
            0x49, 0x89, 0xD7,             // mov r15, rdx
            0xF4,                         // hlt (IF = 0: the run ends)
        ];
        let (board, run) = windows_msr_run(&code);
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert!(run.unsupported_msr.is_none());
        assert!(
            run.members.iter().any(|m| m == "msr:windows"),
            "{:?}",
            run.members
        );
        let gpr = board.state().gpr;
        assert_eq!(gpr[Register::R8 as usize], 0x0007_0406);
        assert_eq!(gpr[Register::R9 as usize], 0x0007_0406);
        assert_eq!(
            board.vcpus[BOOT_VCPU_INDEX].guest_pat,
            0x0606_0606_0606_0606
        );
        assert_eq!(board.vcpus[BOOT_VCPU_INDEX].guest_misc_enable, 0x1800);
        let rdtsc = (gpr[Register::R13 as usize] << 32) | gpr[Register::R12 as usize];
        let first = (gpr[Register::R14 as usize] << 32) | gpr[Register::R10 as usize];
        // The board's TSC is the clock at the read; every TSC read (RDTSC, and RDMSR 0x10 through
        // the same source) ends the quantum and charges `RDTSC_TICK_NS`, so each read is later
        // than the one before by at least that tick.
        assert!(
            // TSC ticks and ns agree at the board's default 1 GHz (`tsc_hz`).
            first >= rdtsc + RDTSC_TICK_NS,
            "{first:#x} after RDTSC {rdtsc:#x}"
        );
        assert!(gpr[Register::R11 as usize] >= gpr[Register::R10 as usize] + RDTSC_TICK_NS);
        assert_eq!(gpr[Register::Rbx as usize], 0, "IA32_PLATFORM_ID");
        assert_eq!(gpr[Register::R15 as usize], 0, "no microcode update loaded");

        // The Linux guest: no Windows MSR member, `RDMSR 0x277` is #GP(0) (delivered through the
        // ROM's IDT, which this image has none of: the run does not halt at the first HLT).
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        image[0x40..0x40 + code.len()].copy_from_slice(&code);
        seal(&mut image);
        let mut linux = load_firmware_image(&image, &linux_config()).unwrap();
        let run = crate::run_firmware_unified(&mut linux, 100).unwrap();
        assert!(!run.members.iter().any(|m| m == "msr:windows"));
        assert_eq!(
            linux.vcpus[BOOT_VCPU_INDEX].guest_pat,
            od_isa::msr::IA32_PAT_RESET
        );
        assert_ne!(linux.state().gpr[Register::R8 as usize], 0x0007_0406);
    }

    /// ADR-0013 addendum (2026-12-17): the Windows unified run reads IA32_FEATURE_CONTROL (`0x3A`)
    /// as locked with VMX/SMX disabled (`0x1`), as `winload.efi` of Windows Setup does.
    #[test]
    fn s7_32_the_windows_unified_run_reads_ia32_feature_control_locked() {
        #[rustfmt::skip]
        let code = [
            0xB9, 0x3A, 0x00, 0x00, 0x00, // mov ecx, 0x3a (IA32_FEATURE_CONTROL)
            0x0F, 0x32,                   // rdmsr
            0x49, 0x89, 0xC0,             // mov r8, rax
            0xF4,                         // hlt (IF = 0: the run ends)
        ];
        let (board, run) = windows_msr_run(&code);
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert!(run.unsupported_msr.is_none());
        assert_eq!(board.state().gpr[Register::R8 as usize], 1);
    }

    /// S7-32 slice I: the Windows unified run binds the MTRR and MCA files (IA32_MTRRCAP reads
    /// VCNT 8 | FIX | WC, IA32_MCG_CAP reads 4 banks; the DEF_TYPE and MC0_CTL writes are committed
    /// to the vCPU) and runs with CR4.DE | CR4.MCE and a CR0.CD round trip: the board's walker takes
    /// the new CR4 when the CR3 reload rebuilds it (before slice I it refused DE and MCE).
    #[test]
    fn s7_32_the_windows_unified_run_binds_the_mtrrs_the_mca_and_the_new_control_bits() {
        #[rustfmt::skip]
        let code = [
            0xB9, 0xFE, 0x00, 0x00, 0x00,       // mov ecx, 0xfe (IA32_MTRRCAP)
            0x0F, 0x32,                         // rdmsr
            0x49, 0x89, 0xC0,                   // mov r8, rax
            0xB9, 0xFF, 0x02, 0x00, 0x00,       // mov ecx, 0x2ff (IA32_MTRR_DEF_TYPE)
            0xB8, 0x06, 0x08, 0x00, 0x00,       // mov eax, 0x806 (E | WB)
            0x31, 0xD2,                         // xor edx, edx
            0x0F, 0x30,                         // wrmsr
            0xB9, 0x00, 0x04, 0x00, 0x00,       // mov ecx, 0x400 (IA32_MC0_CTL)
            0xB8, 0xFF, 0xFF, 0xFF, 0xFF,       // mov eax, 0xffffffff
            0xBA, 0xFF, 0xFF, 0xFF, 0xFF,       // mov edx, 0xffffffff
            0x0F, 0x30,                         // wrmsr
            0xB9, 0x79, 0x01, 0x00, 0x00,       // mov ecx, 0x179 (IA32_MCG_CAP)
            0x0F, 0x32,                         // rdmsr
            0x49, 0x89, 0xC1,                   // mov r9, rax
            0x0F, 0x20, 0xE0,                   // mov rax, cr4
            0x48, 0x83, 0xC8, 0x48,             // or rax, 0x48 (DE | MCE)
            0x0F, 0x22, 0xE0,                   // mov cr4, rax
            0x0F, 0x20, 0xC0,                   // mov rax, cr0
            0x48, 0x0D, 0x00, 0x00, 0x00, 0x40, // or rax, 0x40000000 (CD)
            0x0F, 0x22, 0xC0,                   // mov cr0, rax
            0x0F, 0x09,                         // wbinvd
            0x48, 0x25, 0xFF, 0xFF, 0xFF, 0xBF, // and rax, ~0x40000000
            0x0F, 0x22, 0xC0,                   // mov cr0, rax
            0x0F, 0x20, 0xD8,                   // mov rax, cr3
            0x0F, 0x22, 0xD8,                   // mov cr3, rax (the walker is rebuilt)
            0x90,                               // nop (fetched through the new walker)
            0xF4,                               // hlt (IF = 0: the run ends)
        ];
        let (board, run) = windows_msr_run(&code);
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert!(run.unsupported_msr.is_none());
        let state = board.state();
        assert_eq!(state.gpr[Register::R8 as usize], 0x508);
        assert_eq!(state.gpr[Register::R9 as usize], 4);
        assert_eq!(state.cr4.map(|cr4| cr4 & 0x48), Some(0x48));
        assert_eq!(state.cr0.map(|cr0| cr0 & (1 << 30)), Some(0));
        let vcpu = &board.vcpus[BOOT_VCPU_INDEX];
        assert_eq!(vcpu.guest_mtrr.def_type(), 0x806);
        assert_eq!(vcpu.guest_mca.bank_ctl(0), u64::MAX);
    }

    /// S7-32 slice F (decision M1): in the Windows unified run, `WRMSR 0x10` (no TSC offset in the
    /// model) and an MSR outside the modelled list (`RDMSR 0xCE`, MSR_PLATFORM_INFO) are stops, and
    /// the report names the index and the direction; nothing of the access is executed.
    #[test]
    fn s7_32_an_msr_the_model_lacks_stops_the_windows_run_and_is_named() {
        #[rustfmt::skip]
        let write_tsc = [
            0xB9, 0x10, 0x00, 0x00, 0x00, // mov ecx, 0x10
            0x31, 0xC0,                   // xor eax, eax
            0x31, 0xD2,                   // xor edx, edx
            0x0F, 0x30,                   // wrmsr
            0xF4,
        ];
        let (board, run) = windows_msr_run(&write_tsc);
        assert_eq!(
            run.run.exit,
            PagedProbeExit::Unsupported { opcode: 0x30 },
            "{run:?}"
        );
        assert_eq!(run.run.retired, 3);
        assert_eq!(
            run.unsupported_msr,
            Some(crate::UnsupportedMsr {
                index: 0x10,
                write: true
            })
        );
        assert_eq!(
            run.rip_bytes.get(..2),
            Some(&[0x0f, 0x30][..]),
            "RIP stays on the WRMSR"
        );
        assert_eq!(
            board.vcpus[BOOT_VCPU_INDEX].guest_pat,
            od_isa::msr::IA32_PAT_RESET
        );
        #[rustfmt::skip]
        let read_unknown = [
            0xB9, 0xCE, 0x00, 0x00, 0x00, // mov ecx, 0xce
            0x0F, 0x32,                   // rdmsr
            0xF4,
        ];
        let (board, run) = windows_msr_run(&read_unknown);
        assert_eq!(
            run.run.exit,
            PagedProbeExit::Unsupported { opcode: 0x32 },
            "{run:?}"
        );
        assert_eq!(run.run.retired, 1);
        assert_eq!(
            run.unsupported_msr,
            Some(crate::UnsupportedMsr {
                index: 0xce,
                write: false
            })
        );
        assert_eq!(
            board.state().gpr[Register::Rax as usize],
            0,
            "RDMSR did not write"
        );
    }

    /// S7-32: the Windows unified run with a guest IDT: a one-shot LAPIC timer (vector 0x40)
    /// whose initial count is written by `code` runs to the handler at `handler_offset`, which
    /// copies RBX and RCX into R8 and R9, writes EOI and halts at IF = 0. Returns the board and
    /// the report.
    fn windows_lapic_timer_run(
        code: &[u8],
        handler_offset: usize,
        budget: u64,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        #[rustfmt::skip]
        let handler = [
            0x49, 0x89, 0xD8,                                     // mov r8, rbx
            0x49, 0x89, 0xC9,                                     // mov r9, rcx
            0xC7, 0x80, 0xB0, 0x00, 0x00, 0x00, 0, 0, 0, 0,       // mov dword [rax+0xb0], 0 (EOI)
            0xF4,                                                 // hlt (IF = 0)
        ];
        windows_lapic_timer_run_with(code, handler_offset, &handler, budget, false)
    }

    /// [`windows_lapic_timer_run`] with the vector 0x40 handler `handler` at `handler_offset`, with
    /// the turbo engine (`turbo`, on a host that has one) or the general step alone.
    fn windows_lapic_timer_run_with(
        code: &[u8],
        handler_offset: usize,
        handler: &[u8],
        budget: u64,
        turbo: bool,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        let mut rom = code.to_vec();
        rom.resize(handler_offset, 0x90);
        rom.extend_from_slice(handler);
        windows_idt_run_inner(
            &linux_config(),
            &rom,
            handler_offset,
            0x40,
            budget,
            |_| {},
            turbo,
        )
    }

    /// The Windows unified run of `rom` on a board of `config` with a guest IDT whose gate for
    /// `vector` (64-bit interrupt gate, selector 8) points at `handler_offset` of the ROM. `prepare`
    /// gets the loaded board before the run (host-side device set-up). Returns the board and the
    /// report.
    fn windows_idt_run(
        config: &FirmwareBoardConfig,
        rom: &[u8],
        handler_offset: usize,
        vector: u8,
        budget: u64,
        prepare: impl FnOnce(&mut LoadedFirmwareBoard),
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        windows_idt_run_inner(config, rom, handler_offset, vector, budget, prepare, false)
    }

    fn windows_idt_run_inner(
        config: &FirmwareBoardConfig,
        rom: &[u8],
        handler_offset: usize,
        vector: u8,
        budget: u64,
        prepare: impl FnOnce(&mut LoadedFirmwareBoard),
        turbo: bool,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        const IDT: u64 = 0x2000;
        let mut board = load_firmware_image(&minor2_image(rom), config).unwrap();
        if turbo && let Some(arena) = crate::turbo::test_arena() {
            board.enable_turbo(arena);
        }
        let handler = board.state().rip + handler_offset as u64;
        let mut write = |address: u64, bytes: &[u8]| {
            for (index, byte) in bytes.iter().enumerate() {
                board
                    .bus_mut()
                    .write_physical(
                        GuestPhysicalAddress::new(address + index as u64),
                        AccessWidth::Byte,
                        u64::from(*byte),
                        |_| {},
                    )
                    .unwrap();
            }
        };
        write(8, &[0xFF, 0xFF, 0, 0, 0, 0x9B, 0xAF, 0]);
        let mut gate = [0u8; 16];
        gate[0..2].copy_from_slice(&(handler as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&8u16.to_le_bytes());
        gate[5] = 0x8E;
        gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
        gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
        write(IDT + u64::from(vector) * 16, &gate);
        let state = board.state_mut();
        state.idtr = Some(od_isa::state::Idtr {
            base: IDT,
            limit: 0xFFF,
        });
        state.cs_selector = Some(8);
        state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
            base: 0,
            limit: u32::MAX,
            access: 0x9B,
            flags: 0xA,
        });
        prepare(&mut board);
        let run = crate::run_firmware_unified_guest(
            &mut board,
            budget,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        (board, run)
    }

    /// The LAPIC set-up of the timer runs: base in RAX, software enable, LVT timer one-shot
    /// vector 0x40, initial count 0x10 (32 ticks of the 100 MHz LAPIC timer at the reset divide
    /// by 2: 320 ns).
    #[rustfmt::skip]
    const LAPIC_TIMER_SETUP: [u8; 40] = [
        0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0,       // mov rax, 0xfee00000
        0xC7, 0x80, 0xF0, 0x00, 0x00, 0x00, 0xFF, 0x01, 0, 0, // mov dword [rax+0xf0], 0x1ff
        0xC7, 0x80, 0x20, 0x03, 0x00, 0x00, 0x40, 0, 0, 0,    // mov dword [rax+0x320], 0x40
        0xC7, 0x80, 0x80, 0x03, 0x00, 0x00, 0x10, 0, 0, 0,    // mov dword [rax+0x380], 0x10
    ];

    /// S7-32: CR8 holds a pending LAPIC timer vector back through the real unified loop (Windows
    /// guest, general step): with CR8 = 15 the timer fires during a 4000-instruction loop at
    /// IF = 1 and nothing is delivered; `mov cr8, 0` releases vector 0x40 at the next boundary,
    /// so the handler sees RBX = 2, the value set just before CR8 was lowered.
    #[test]
    fn s7_32_cr8_holds_a_lapic_timer_vector_back_until_it_is_lowered() {
        let mut code = LAPIC_TIMER_SETUP.to_vec();
        #[rustfmt::skip]
        code.extend_from_slice(&[
            0xB9, 0x0F, 0, 0, 0,          // mov ecx, 15
            0x44, 0x0F, 0x22, 0xC1,       // mov cr8, rcx
            0xBB, 0x01, 0, 0, 0,          // mov ebx, 1
            0xFB,                         // sti
            0xB9, 0xD0, 0x07, 0, 0,       // mov ecx, 2000
            0xFF, 0xC9,                   // L: dec ecx
            0x75, 0xFC,                   // jnz L
            0xBB, 0x02, 0, 0, 0,          // mov ebx, 2
            0x31, 0xC9,                   // xor ecx, ecx
            0x44, 0x0F, 0x22, 0xC1,       // mov cr8, rcx
            0x90,                         // nop (the vector is delivered before it)
            0xF4,                         // hlt
        ]);
        let (board, run) = windows_lapic_timer_run(&code, 0x100, 100_000);
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(
            board.state().gpr[Register::R8 as usize],
            2,
            "delivered after CR8 = 0"
        );
        assert_eq!(run.interrupts.irqs_delivered, 1, "{run:?}");
    }

    /// S7-32: a guest write of a LAPIC timer register ends the quantum of the Windows unified run,
    /// so the clock owner cuts the next quantum at the programmed deadline: the one-shot timer
    /// (320 ns) interrupts a loop that has no device access, long before its end (the handler
    /// sees RCX far from 0).
    #[test]
    fn s7_32_a_lapic_timer_write_ends_the_quantum_and_the_deadline_is_honoured() {
        let mut code = vec![0xFB]; // sti
        code.extend_from_slice(&LAPIC_TIMER_SETUP);
        #[rustfmt::skip]
        code.extend_from_slice(&[
            0xB9, 0x40, 0x9C, 0, 0,       // mov ecx, 40000
            0xFF, 0xC9,                   // L: dec ecx
            0x75, 0xFC,                   // jnz L
            0xF4,                         // hlt
        ]);
        let (board, run) = windows_lapic_timer_run(&code, 0x100, 200_000);
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(run.interrupts.irqs_delivered, 1, "{run:?}");
        let rcx = board.state().gpr[Register::R9 as usize];
        assert!(
            rcx > 39_000,
            "delivered near the deadline, not after the loop: rcx = {rcx}"
        );
    }

    /// S7-32: a `MOV CR8` retired as the last instruction of a run (the budget ends the loop
    /// before the next boundary) still reaches the TPR.
    #[test]
    fn s7_32_a_cr8_write_at_the_end_of_the_budget_reaches_the_tpr() {
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        #[rustfmt::skip]
        let code = [
            0xB8, 0x07, 0x00, 0x00, 0x00, // mov eax, 7
            0x44, 0x0F, 0x22, 0xC0,       // mov cr8, rax
            0xF4,
        ];
        image[0x40..0x40 + code.len()].copy_from_slice(&code);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        let run = crate::run_firmware_unified_guest(
            &mut board,
            2,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        assert_eq!(run.run.exit, PagedProbeExit::BudgetExhausted, "{run:?}");
        assert_eq!(board.lapic.for_cpu(BOOT_VCPU_INDEX).unwrap().tpr(), 0x70);
    }

    /// S7-32 J1c: the general steps of the turbo engine of `board` (`None` without one).
    fn turbo_general_steps(board: &LoadedFirmwareBoard) -> Option<u64> {
        board
            .turbo_engine()
            .map(|engine| engine.stats.general_steps)
    }

    /// S7-32 J1c: the two runs of a board test, with the turbo engine and with the general step
    /// alone, end alike: the run report, its interrupt state and counters, the CPU state and the
    /// TPR.
    fn assert_turbo_run_equals_the_general_step(
        turbo: &(LoadedFirmwareBoard, crate::FirmwareUnifiedRun),
        general: &(LoadedFirmwareBoard, crate::FirmwareUnifiedRun),
    ) {
        assert_eq!(turbo.1.run, general.1.run);
        assert_eq!(turbo.1.set_exit_detail, general.1.set_exit_detail);
        assert_eq!(turbo.1.interrupts, general.1.interrupts);
        assert_eq!(turbo.1.final_state, general.1.final_state);
        assert_eq!(turbo.0.state(), general.0.state());
        let tpr = |board: &LoadedFirmwareBoard| board.lapic.for_cpu(BOOT_VCPU_INDEX).unwrap().tpr();
        assert_eq!(tpr(&turbo.0), tpr(&general.0));
    }

    /// S7-32 J1c: the CR8 hold-back of a LAPIC timer vector
    /// (`s7_32_cr8_holds_a_lapic_timer_vector_back_until_it_is_lowered`) with the turbo engine:
    /// the same delivery after `mov cr8, 0`, the same state, and the CR8 writes in generated code
    /// (the general steps are the MMIO-free rest: the handler's `HLT` and what the engine leaves).
    #[test]
    fn s7_32_cr8_holds_a_lapic_timer_vector_back_with_turbo_as_without() {
        let mut code = LAPIC_TIMER_SETUP.to_vec();
        #[rustfmt::skip]
        code.extend_from_slice(&[
            0xB9, 0x0F, 0, 0, 0,          // mov ecx, 15
            0x44, 0x0F, 0x22, 0xC1,       // mov cr8, rcx
            0xBB, 0x01, 0, 0, 0,          // mov ebx, 1
            0xFB,                         // sti
            0xB9, 0xD0, 0x07, 0, 0,       // mov ecx, 2000
            0xFF, 0xC9,                   // L: dec ecx
            0x75, 0xFC,                   // jnz L
            0xBB, 0x02, 0, 0, 0,          // mov ebx, 2
            0x31, 0xC9,                   // xor ecx, ecx
            0x44, 0x0F, 0x22, 0xC1,       // mov cr8, rcx
            0x90,                         // nop (the vector is delivered before it)
            0xF4,                         // hlt
        ]);
        #[rustfmt::skip]
        let handler = [
            0x49, 0x89, 0xD8,                                     // mov r8, rbx
            0x49, 0x89, 0xC9,                                     // mov r9, rcx
            0xC7, 0x80, 0xB0, 0x00, 0x00, 0x00, 0, 0, 0, 0,       // mov dword [rax+0xb0], 0 (EOI)
            0xF4,                                                 // hlt (IF = 0)
        ];
        let turbo = windows_lapic_timer_run_with(&code, 0x100, &handler, 100_000, true);
        let general = windows_lapic_timer_run_with(&code, 0x100, &handler, 100_000, false);
        assert_turbo_run_equals_the_general_step(&turbo, &general);
        assert_eq!(turbo.0.state().gpr[Register::R8 as usize], 2);
        assert_eq!(turbo.1.interrupts.irqs_delivered, 1);
        if let Some(steps) = turbo_general_steps(&turbo.0) {
            assert!(
                steps < 10,
                "the CR8 writes ran in generated code: {steps} general steps"
            );
        }
    }

    /// S7-32 J1c: a CR8 write retired as the last instruction of the budget reaches the TPR with
    /// the turbo engine too (`s7_32_a_cr8_write_at_the_end_of_the_budget_reaches_the_tpr`), and a
    /// TPR written through the device (0x2B) reads as CR8 = 2 in generated code; `mov cr8, 2`
    /// then clears TPR[3:0].
    #[test]
    fn s7_32_cr8_at_the_end_of_the_budget_and_after_a_tpr_write_with_turbo_as_without() {
        #[rustfmt::skip]
        let code = [
            0xB8, 0x07, 0x00, 0x00, 0x00, // mov eax, 7
            0x44, 0x0F, 0x22, 0xC0,       // mov cr8, rax
            0xF4,
        ];
        let run = |turbo: bool, budget: u64| {
            let mut image = minor2_image(&vec![0x90u8; 0x80]);
            image[0x40..0x40 + code.len()].copy_from_slice(&code);
            seal(&mut image);
            let mut board = load_firmware_image(&image, &linux_config()).unwrap();
            if turbo && let Some(arena) = crate::turbo::test_arena() {
                board.enable_turbo(arena);
            }
            let run = crate::run_firmware_unified_guest(
                &mut board,
                budget,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap();
            (board, run)
        };
        for budget in [1, 2, 3, 100] {
            let turbo = run(true, budget);
            let general = run(false, budget);
            assert_turbo_run_equals_the_general_step(&turbo, &general);
        }
        assert_eq!(
            run(true, 2).0.lapic.for_cpu(BOOT_VCPU_INDEX).unwrap().tpr(),
            0x70
        );
        let mut code = vec![
            0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0, // mov rax, 0xfee00000
            0xC7, 0x80, 0xF0, 0x00, 0x00, 0x00, 0xFF, 0x01, 0,
            0, // mov dword [rax+0xf0], 0x1ff
            0xC7, 0x80, 0x80, 0x00, 0x00, 0x00, 0x2B, 0, 0,
            0, // mov dword [rax+0x80], 0x2b (TPR)
        ];
        #[rustfmt::skip]
        code.extend_from_slice(&[
            0x44, 0x0F, 0x20, 0xC3,       // mov rbx, cr8
            0xB9, 0x02, 0, 0, 0,          // mov ecx, 2
            0x44, 0x0F, 0x22, 0xC1,       // mov cr8, rcx
            0x44, 0x0F, 0x20, 0xC6,       // mov rsi, cr8
            0x8B, 0xB8, 0x80, 0, 0, 0,    // mov edi, [rax+0x80] (TPR)
            0xF4,
        ]);
        let turbo = windows_lapic_timer_run_with(&code, 0x100, &[0xF4], 1_000, true);
        let general = windows_lapic_timer_run_with(&code, 0x100, &[0xF4], 1_000, false);
        assert_turbo_run_equals_the_general_step(&turbo, &general);
        let state = turbo.0.state();
        assert_eq!(state.gpr[Register::Rbx as usize], 2);
        assert_eq!(state.gpr[Register::Rsi as usize], 2);
        assert_eq!(state.gpr[Register::Rdi as usize], 0x20);
    }

    /// S7-32 J1c (plan J1c-6): 2000 times `mov cr8, 5; lock inc [m]; mov cr8, 0` at IF = 1 under a
    /// periodic LAPIC timer (vector 0x40, class 4: held back while CR8 = 5): the same deliveries,
    /// counters and state as the run of the general step alone; the engine ran the CR8 writes in
    /// generated code (far fewer general steps than writes). The handler counts in R10, writes EOI
    /// and returns without IRETQ (pop RIP, drop the rest of the frame, `sti; jmp`): the flags of
    /// the loop are not touched.
    #[test]
    fn s7_32_cr8_raise_lower_loop_with_a_lapic_timer_matches_without_turbo() {
        #[rustfmt::skip]
        let mut code = vec![
            0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0,       // mov rax, 0xfee00000
            0xC7, 0x80, 0xF0, 0x00, 0x00, 0x00, 0xFF, 0x01, 0, 0, // mov dword [rax+0xf0], 0x1ff
            0xC7, 0x80, 0x20, 0x03, 0x00, 0x00, 0x40, 0, 0x02, 0, // mov dword [rax+0x320], 0x20040
            0xC7, 0x80, 0x80, 0x03, 0x00, 0x00, 0x40, 0, 0, 0,    // mov dword [rax+0x380], 0x40
            0x45, 0x31, 0xD2,                                     // xor r10d, r10d
            0xBB, 0xD0, 0x07, 0, 0,                               // mov ebx, 2000
            0xFB,                                                 // sti
        ];
        #[rustfmt::skip]
        code.extend_from_slice(&[
            0xB9, 0x05, 0, 0, 0,                                  // L: mov ecx, 5
            0x44, 0x0F, 0x22, 0xC1,                               // mov cr8, rcx
            0xF0, 0xFF, 0x84, 0x24, 0x00, 0xF8, 0xFF, 0xFF,       // lock inc dword [rsp-0x800]
            0x31, 0xC9,                                           // xor ecx, ecx
            0x44, 0x0F, 0x22, 0xC1,                               // mov cr8, rcx
            0xFF, 0xCB,                                           // dec ebx
            0x75, 0xE5,                                           // jnz L
            0xFA,                                                 // cli
            0xF4,                                                 // hlt
        ]);
        #[rustfmt::skip]
        let handler = [
            0x4D, 0x8D, 0x52, 0x01,                               // lea r10, [r10+1]
            0xC7, 0x80, 0xB0, 0x00, 0x00, 0x00, 0, 0, 0, 0,       // mov dword [rax+0xb0], 0 (EOI)
            0x41, 0x5B,                                           // pop r11 (RIP)
            0x48, 0x8D, 0x64, 0x24, 0x20,                         // lea rsp, [rsp+0x20]
            0xFB,                                                 // sti
            0x41, 0xFF, 0xE3,                                     // jmp r11
        ];
        let turbo = windows_lapic_timer_run_with(&code, 0x100, &handler, 400_000, true);
        let general = windows_lapic_timer_run_with(&code, 0x100, &handler, 400_000, false);
        assert_turbo_run_equals_the_general_step(&turbo, &general);
        assert_eq!(
            general.1.run.exit,
            PagedProbeExit::Halted,
            "{:?}",
            general.1
        );
        let state = turbo.0.state();
        assert_eq!(state.gpr[Register::Rbx as usize], 0);
        let interrupts = state.gpr[Register::R10 as usize];
        assert!(
            interrupts >= 5,
            "the timer interrupted the loop: {interrupts}"
        );
        assert_eq!(turbo.1.interrupts.irqs_delivered, interrupts);
        let counted = |board: &LoadedFirmwareBoard| {
            let rsp = board.state().gpr[Register::Rsp as usize];
            let mut bytes = [0u8; 4];
            board
                .bus()
                .physical_memory()
                .load_bytes(GuestPhysicalAddress::new(rsp - 0x800), &mut bytes)
                .unwrap();
            u32::from_le_bytes(bytes)
        };
        assert_eq!(counted(&turbo.0), counted(&general.0));
        assert_eq!(counted(&turbo.0), 2000);
        if let Some(steps) = turbo_general_steps(&turbo.0) {
            assert!(
                steps < 1_000,
                "the 4000 CR8 writes ran in generated code: {steps} general steps"
            );
        }
    }

    /// PERF-20: the histogram alone leaves the call trace off (`call_trace` stays `None`, as in a
    /// run without it), counts every retired instruction and changes nothing else.
    #[test]
    fn an_op_histogram_without_a_call_trace_leaves_the_call_trace_none() {
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        image[0x40..0x43].copy_from_slice(&[0x90, 0x50, 0xF4]); // nop; push rax; hlt
        seal(&mut image);
        let mut counted = load_firmware_image(&image, &linux_config()).unwrap();
        let mut plain = load_firmware_image(&image, &linux_config()).unwrap();
        let with =
            crate::run_firmware_unified_profiled(&mut counted, 1_000, None, Vec::new(), None, true)
                .unwrap();
        let without = crate::run_firmware_unified(&mut plain, 1_000).unwrap();
        assert!(with.call_trace.is_none());
        assert!(without.call_trace.is_none());
        let histogram = with.op_histogram.expect("a histogram was asked for");
        assert!(without.op_histogram.is_none());
        assert_eq!(histogram.total, with.run.retired);
        assert_eq!(with.run, without.run);
        assert_eq!(counted.state(), plain.state());
    }

    /// ISSUE-837: the unified single-vCPU guest runs the `pci_config` member of its set through
    /// the port view, so conf1 (`OUT DX, EAX` at `0xCF8`, `IN EAX, DX` at `0xCFC`) reaches the
    /// board's PCI configuration device — the latch is observable through the conf1 port of the
    /// bus, and without the route it would stay in the fresh address cell of the run.
    #[test]
    fn the_unified_guest_routes_the_pci_config_ports_through_the_board_device() {
        // mov eax, 0x80001000; mov edx, 0xcf8; out dx, eax (`EF`, the dword form the member
        // admits); mov edx, 0xcfc; in eax, dx; hlt
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        let program = [
            0xB8, 0x00, 0x10, 0x00, 0x80, 0xBA, 0xF8, 0x0C, 0x00, 0x00, 0xEF, 0xBA, 0xFC, 0x0C,
            0x00, 0x00, 0xED, 0xF4,
        ];
        image[0x40..0x40 + program.len()].copy_from_slice(&program);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        // The conf1 front end of the bus latches the address (the sanity check of the assertion
        // below): a direct write through the port view and the read back.
        board
            .bus_mut()
            .write_port(
                PortAddress::new(PCI_CONF1_BASE_PORT),
                AccessWidth::Dword,
                0x8000_1000,
            )
            .unwrap();
        let sanity = board
            .bus_mut()
            .read_port(PortAddress::new(PCI_CONF1_BASE_PORT), AccessWidth::Dword)
            .unwrap();
        assert_eq!(sanity, 0x8000_1000);
        board
            .bus_mut()
            .write_port(PortAddress::new(PCI_CONF1_BASE_PORT), AccessWidth::Dword, 0)
            .unwrap();
        let run = crate::run_firmware_unified_guest(
            &mut board,
            100_000,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        assert!(
            matches!(run.run.exit, crate::PagedProbeExit::Halted),
            "{run:?}",
        );
        // The latched CONFIG_ADDRESS is on the device: the dword read of `0xCF8` returns it.
        let latch = board
            .bus_mut()
            .read_port(PortAddress::new(PCI_CONF1_BASE_PORT), AccessWidth::Dword)
            .unwrap();
        assert_eq!(latch, 0x8000_1000, "{run:?}");
    }

    /// The unified run goes through the turbo engine by default (on a host that has one) and
    /// retires the same instructions, ends in the same state and writes the same COM1 transcript
    /// as the run of the general step alone (`disable_turbo`, the runner's `--no-turbo`). The
    /// engine compiled the code it ran: its code page is watched, and `reset_turbo_engine` (what a
    /// platform reset, `restart_vcpus` and a snapshot restore call) forgets it.
    #[test]
    fn the_unified_run_with_turbo_equals_the_run_of_the_general_step() {
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        // mov edx, 0x3F8; mov eax, 0x40; add eax, 0x0B; out dx, al ('K'); xor eax, eax;
        // or eax, 0x4F; sub eax, 1; out dx, al ('N'); mov eax, 0x25; shl eax, 1; out dx, al ('J'); hlt
        let program = [
            0xBA, 0xF8, 0x03, 0x00, 0x00, 0xB8, 0x40, 0x00, 0x00, 0x00, 0x83, 0xC0, 0x0B, 0xEE,
            0x31, 0xC0, 0x83, 0xC8, 0x4F, 0x83, 0xE8, 0x01, 0xEE, 0xB8, 0x25, 0x00, 0x00, 0x00,
            0xD1, 0xE0, 0xEE, 0xF4,
        ];
        image[0x40..0x40 + program.len()].copy_from_slice(&program);
        seal(&mut image);
        let mut general = load_firmware_image(&image, &linux_config()).unwrap();
        general.disable_turbo();
        let without = crate::run_firmware_unified(&mut general, 1_000).unwrap();
        assert!(
            general.turbo_engine().is_none(),
            "disable_turbo keeps it off"
        );
        assert!(!crate::turbo::test_arena().is_some_and(|arena| general.enable_turbo(arena)));
        assert_eq!(general.com1_transcript(), b"KNJ");
        assert_eq!(without.run.retired, 12);
        let mut turbo = load_firmware_image(&image, &linux_config()).unwrap();
        if let Some(arena) = crate::turbo::test_arena() {
            turbo.enable_turbo(arena);
        }
        let with = crate::run_firmware_unified(&mut turbo, 1_000).unwrap();
        assert_eq!(with.run, without.run);
        assert_eq!(with.set_exit_detail, without.set_exit_detail);
        assert_eq!(turbo.state(), general.state());
        assert_eq!(turbo.com1_transcript(), general.com1_transcript());
        let Some(engine) = turbo.turbo_engine() else {
            // A host without the engine: the run was the general step's (on macOS/aarch64 the
            // engine must exist).
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "no turbo engine"
            );
            return;
        };
        assert!(engine.stats.retired > 0, "{:?}", engine.stats);
        let code = GuestPhysicalAddress::new(with.rip_physical.expect("the RIP translates"));
        assert!(turbo.bus().physical_memory().code_watch(code));
        turbo.reset_turbo_engine();
        assert!(!turbo.bus().physical_memory().code_watch(code));
        assert!(turbo.turbo_engine().is_some(), "a reset keeps the engine");
    }

    /// S7-32 diagnostic: the program of the device error log tests. Two refused LAPIC accesses
    /// (reserved offset 0x3F0: a write, then a read), a read of a port no device serves, two
    /// dword writes to a byte register of COM1, then `hlt`.
    #[rustfmt::skip]
    const DEVICE_ERROR_PROGRAM: [u8; 46] = [
        0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0,    //  0: mov rax, 0xfee00000
        0xC7, 0x80, 0xF0, 0x03, 0x00, 0x00, 0x5A, 0, 0, 0, // 10: mov dword [rax+0x3f0], 0x5a
        0x8B, 0x98, 0xF0, 0x03, 0x00, 0x00,                // 20: mov ebx, [rax+0x3f0]
        0x66, 0xBA, 0x34, 0x12,                            // 26: mov dx, 0x1234
        0xEC,                                              // 30: in al, dx
        0x0F, 0xB6, 0xC8,                                  // 31: movzx ecx, al
        0x66, 0xBA, 0xFC, 0x03,                            // 34: mov dx, 0x3fc
        0xB8, 0x44, 0x33, 0x22, 0x11,                      // 38: mov eax, 0x11223344
        0xEF,                                              // 43: out dx, eax
        0xEF,                                              // 44: out dx, eax
        0xF4,                                              // 45: hlt
    ];

    /// One Windows unified run of [`DEVICE_ERROR_PROGRAM`], with the log of `limit` accesses
    /// (`None`: stop, the default) and with or without the turbo engine.
    fn device_error_run(
        limit: Option<u64>,
        turbo: bool,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun, u64) {
        device_error_run_of(&DEVICE_ERROR_PROGRAM, limit, turbo)
    }

    /// [`device_error_run`] of any `code`.
    fn device_error_run_of(
        code: &[u8],
        limit: Option<u64>,
        turbo: bool,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun, u64) {
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        image[0x40..0x40 + code.len()].copy_from_slice(code);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        if turbo {
            if let Some(arena) = crate::turbo::test_arena() {
                board.enable_turbo(arena);
            }
        } else {
            board.disable_turbo();
        }
        if let Some(limit) = limit {
            board.bus_mut().enable_device_error_log(limit, 16);
        }
        let entry = board.state().rip;
        let run = crate::run_firmware_unified_guest(
            &mut board,
            100,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        (board, run, entry)
    }

    /// S7-32 diagnostic (`--device-errors log`): with the log each refused access of the unified
    /// loop is completed as an open bus — the LAPIC write is dropped, the LAPIC read and the read
    /// of an unserved port give all ones — and the program reaches its `hlt`; the groups come in
    /// the order of their first access with the RIP of that instruction and the instructions
    /// retired before it. The turbo engine gives the same run (its refused access goes to the
    /// general step, which logs it). Without the log the run stops on the first refusal as it
    /// always did.
    #[test]
    fn s7_32_the_device_error_log_completes_refused_accesses_and_groups_them() {
        let (stopped, stop_run, entry) = device_error_run(None, false);
        assert_eq!(stop_run.run.retired, 1, "{stop_run:?}");
        assert_eq!(
            stopped.state().rip,
            entry + 10,
            "stopped at the LAPIC write"
        );
        assert!(
            format!("{:?}", stop_run.run.exit)
                .contains("MMIO device 1 write failed: UnknownOffset"),
            "{stop_run:?}"
        );
        assert!(stopped.bus().device_error_log().is_none());
        let (stopped_turbo, stop_turbo_run, _) = device_error_run(None, true);
        assert_eq!(stop_turbo_run.run.retired, stop_run.run.retired);
        assert_eq!(stopped_turbo.state(), stopped.state());

        let (board, run, entry) = device_error_run(Some(100), false);
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(run.run.retired, 11);
        let gpr = board.state().gpr;
        assert_eq!(
            gpr[Register::Rbx as usize],
            0xffff_ffff,
            "a refused dword read"
        );
        assert_eq!(gpr[Register::Rcx as usize], 0xff, "an unserved port read");
        let report = board.bus().device_error_log().unwrap().report();
        assert_eq!((report.events, report.stopped), (5, None));
        let groups: Vec<_> = report
            .groups
            .iter()
            .map(|group| {
                (
                    group.key.space,
                    group.key.device_index,
                    group.key.address,
                    group.key.direction,
                    group.key.width,
                    group.key.kind.clone(),
                    group.count,
                    group.first_retired,
                    group.last_retired,
                    group.first_rip - entry,
                    group.first_cpl,
                    group.first_value,
                )
            })
            .collect();
        use crate::DeviceErrorDirection::{Read, Write};
        use crate::DeviceErrorKind::{Device, UnmappedPort};
        let width = |bytes| match bytes {
            1 => crate::AccessWidth::Byte,
            _ => crate::AccessWidth::Dword,
        };
        assert_eq!(
            groups,
            [
                (
                    crate::IoSpace::Mmio,
                    Some(DEV_LAPIC),
                    0xfee0_03f0,
                    Write,
                    width(4),
                    Device(crate::DeviceError::UnknownOffset),
                    1,
                    1,
                    1,
                    10,
                    0,
                    Some(0x5a)
                ),
                (
                    crate::IoSpace::Mmio,
                    Some(DEV_LAPIC),
                    0xfee0_03f0,
                    Read,
                    width(4),
                    Device(crate::DeviceError::UnknownOffset),
                    1,
                    2,
                    2,
                    20,
                    0,
                    None
                ),
                (
                    crate::IoSpace::Pio,
                    None,
                    0x1234,
                    Read,
                    width(1),
                    UnmappedPort,
                    1,
                    4,
                    4,
                    30,
                    0,
                    None
                ),
                (
                    crate::IoSpace::Pio,
                    Some(DEV_COM1),
                    0x3fc,
                    Write,
                    width(4),
                    Device(crate::DeviceError::UnsupportedWidth),
                    2,
                    8,
                    9,
                    43,
                    0,
                    Some(0x1122_3344)
                ),
            ]
        );
        assert_eq!(report.groups[0].region_base, Some(LOCAL_APIC_MMIO_BASE));
        assert_eq!(report.groups[3].region_base, Some(0x3f8));

        let (turbo, turbo_run, _) = device_error_run(Some(100), true);
        assert_eq!(turbo_run.run, run.run);
        assert_eq!(turbo.state(), board.state());
        assert_eq!(turbo.bus().device_error_log().unwrap().report(), report);
        // On a host with the engine the LAPIC accesses were first made by generated code: the
        // device refused them there too, so it was reached once more for each of them. The same
        // for the `IN AL, DX` of the unbound port (a byte form of the set; the dword
        // `OUT DX, EAX` forms are not): generated code reaches the port view first, the general
        // step runs the instruction again and the log absorbs its refusal.
        let accesses = |board: &LoadedFirmwareBoard| {
            board.bus().device_access_counter().load(Ordering::Relaxed)
        };
        if turbo.turbo_engine().is_some() {
            assert_eq!(accesses(&turbo), accesses(&board) + 3);
        } else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "no turbo engine"
            );
        }
    }

    /// S7-32 diagnostic: once the log has absorbed its limit the next refusal stops the run as
    /// without the log, and the log says that the limit stopped it.
    #[test]
    fn s7_32_the_device_error_log_stops_the_run_at_its_limit() {
        for turbo in [false, true] {
            let (board, run, entry) = device_error_run(Some(4), turbo);
            assert_eq!(
                run.run.exit,
                PagedProbeExit::PortIo(crate::BusAccessError::Device {
                    device_index: DEV_COM1,
                    source: crate::DeviceError::UnsupportedWidth,
                }),
                "{run:?}"
            );
            assert_eq!(run.run.retired, 9);
            assert_eq!(board.state().rip, entry + 44, "stopped at the second write");
            let report = board.bus().device_error_log().unwrap().report();
            assert_eq!(report.events, 4);
            assert_eq!(report.groups[3].count, 1);
            assert_eq!(report.stopped, Some(crate::DeviceErrorLogStop::EventLimit));
        }
        // A full log on an MMIO refusal: generated code makes the LAPIC read, the device refuses
        // it, the general step finds the log full and stops as without the log, with the engine
        // and without it.
        let (general, general_run, entry) = device_error_run(Some(1), false);
        let (turbo, turbo_run, _) = device_error_run(Some(1), true);
        assert_eq!(general_run.run.retired, 2, "{general_run:?}");
        assert_eq!(general.state().rip, entry + 20, "stopped at the LAPIC read");
        assert!(
            format!("{:?}", general_run.run.exit)
                .contains("MMIO device 1 read failed: UnknownOffset"),
            "{general_run:?}"
        );
        assert_eq!(turbo_run.run, general_run.run);
        assert_eq!(turbo.state(), general.state());
        for board in [&general, &turbo] {
            let report = board.bus().device_error_log().unwrap().report();
            assert_eq!(report.events, 1);
            assert_eq!(report.stopped, Some(crate::DeviceErrorLogStop::EventLimit));
        }
    }

    /// S7-32 diagnostic: a read-modify-write of a LAPIC register at CPL0 reads its operand with a
    /// plain read; when the log absorbed that read (all ones), the write of the same instruction
    /// does not reach the device and is logged as `SuppressedAfterAbsorbedRead`: `ADD` to a
    /// reserved register (the device would refuse the write too) and `OR` of the write-only EOI
    /// register (the device would accept a write derived from the invented all ones). With the
    /// engine and without it; without the log the run stops on the first read.
    #[test]
    fn s7_32_a_lapic_read_modify_write_after_an_absorbed_read_does_not_write_the_device() {
        #[rustfmt::skip]
        let code = [
            0x48, 0xB8, 0x00, 0x00, 0xE0, 0xFE, 0, 0, 0, 0, //  0: mov rax, 0xfee00000
            0x83, 0x80, 0xF0, 0x03, 0x00, 0x00, 0x01,       // 10: add dword [rax+0x3f0], 1
            0x83, 0x88, 0xB0, 0x00, 0x00, 0x00, 0x00,       // 17: or dword [rax+0xb0], 0
            0xF4,                                           // 24: hlt
        ];
        let (stopped, stop_run, entry) = device_error_run_of(&code, None, false);
        assert_eq!((stop_run.run.retired, stopped.state().rip), (1, entry + 10));
        assert!(
            format!("{:?}", stop_run.run.exit).contains("MMIO device 1 read failed: UnknownOffset"),
            "{stop_run:?}"
        );
        let accesses = |board: &LoadedFirmwareBoard| {
            board.bus().device_access_counter().load(Ordering::Relaxed)
        };
        let (general, general_run, _) = device_error_run_of(&code, Some(100), false);
        assert_eq!(
            general_run.run.exit,
            PagedProbeExit::Halted,
            "{general_run:?}"
        );
        assert_eq!(general_run.run.retired, 4);
        assert_eq!(
            accesses(&general),
            2,
            "the two reads; neither write reached the LAPIC"
        );
        let report = general.bus().device_error_log().unwrap().report();
        let groups: Vec<_> = report
            .groups
            .iter()
            .map(|group| {
                (
                    group.key.address,
                    group.key.direction,
                    group.key.kind.clone(),
                    group.count,
                    group.first_retired,
                    group.first_rip - entry,
                    group.first_value,
                )
            })
            .collect();
        use crate::DeviceErrorDirection::{Read, Write};
        use crate::DeviceErrorKind::{Device, SuppressedAfterAbsorbedRead as Suppressed};
        assert_eq!(
            groups,
            [
                (
                    0xfee0_03f0,
                    Read,
                    Device(crate::DeviceError::UnknownOffset),
                    1,
                    1,
                    10,
                    None
                ),
                (0xfee0_03f0, Write, Suppressed, 1, 1, 10, Some(0)),
                (
                    0xfee0_00b0,
                    Read,
                    Device(crate::DeviceError::WriteOnly),
                    1,
                    2,
                    17,
                    None
                ),
                (0xfee0_00b0, Write, Suppressed, 1, 2, 17, Some(0xffff_ffff)),
            ]
        );
        let (turbo, turbo_run, _) = device_error_run_of(&code, Some(100), true);
        assert_eq!(turbo_run.run, general_run.run);
        assert_eq!(turbo.state(), general.state());
        assert_eq!(turbo.bus().device_error_log().unwrap().report(), report);
        // The engine may make the plain reads first (refused there too, then again by the
        // general step); no write reaches the LAPIC either way.
        assert!(accesses(&turbo) >= accesses(&general));
    }

    /// S7-32 diagnostic: the retired count of an absorbed access stays that of the run after the
    /// turbo engine merged quanta at RDTSC ticks (the board moves the log's base at each merge):
    /// a refusal after a loop of `RDTSC` is logged with the count at which the run without the log
    /// stops on it, with the engine and without it.
    #[test]
    fn s7_32_the_device_error_log_counts_retired_across_merged_turbo_quanta() {
        #[rustfmt::skip]
        let code = [
            0xB9, 0x20, 0x00, 0x00, 0x00, //  0: mov ecx, 32
            0x0F, 0x31,                   //  5: L: rdtsc
            0xFF, 0xC9,                   //  7: dec ecx
            0x75, 0xFA,                   //  9: jnz L
            0x66, 0xBA, 0x34, 0x12,       // 11: mov dx, 0x1234
            0xEC,                         // 15: in al, dx (no device)
            0xF4,                         // 16: hlt
        ];
        let mut image = minor2_image(&vec![0x90u8; 0x80]);
        image[0x40..0x40 + code.len()].copy_from_slice(&code);
        seal(&mut image);
        let run = |limit: Option<u64>, turbo: bool| {
            let mut board = load_firmware_image(&image, &linux_config()).unwrap();
            if turbo {
                if let Some(arena) = crate::turbo::test_arena() {
                    board.enable_turbo(arena);
                }
            } else {
                board.disable_turbo();
            }
            if let Some(limit) = limit {
                board.bus_mut().enable_device_error_log(limit, 16);
            }
            let run = crate::run_firmware_unified(&mut board, 1_000).unwrap();
            (board, run)
        };
        let (_, stopped) = run(None, true);
        assert_eq!(
            stopped.run.exit,
            PagedProbeExit::PortIo(crate::BusAccessError::UnmappedPort(
                crate::PortAddress::new(0x1234)
            )),
            "{stopped:?}"
        );
        assert_eq!(stopped.run.retired, 1 + 32 * 3 + 1);
        for turbo in [true, false] {
            let (board, logged) = run(Some(10), turbo);
            assert_eq!(logged.run.exit, PagedProbeExit::Halted, "{logged:?}");
            let report = board.bus().device_error_log().unwrap().report();
            assert_eq!(report.events, 1);
            assert_eq!(
                report.groups[0].first_retired, stopped.run.retired,
                "turbo {turbo}"
            );
            if turbo {
                match board.turbo_engine() {
                    Some(engine) => assert!(
                        engine.stats.fast_transitions > 0,
                        "the loop merged no quanta: {:?}",
                        engine.stats
                    ),
                    None => assert!(
                        !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                        "no turbo engine"
                    ),
                }
            }
        }
    }

    /// S7-31q: a runtime services table slot is followed once a traced call refreshed it, a NULL
    /// GUID pointer is no GUID, and the function behind the slot is traced under the slot's name.
    #[test]
    fn a_call_trace_follows_a_runtime_services_slot_and_skips_a_null_guid() {
        let (service, dynamic, system_table, runtime_table) =
            (0x40usize, 0x60usize, 0x100usize, 0x140usize);
        let mut code = vec![0x90u8; 0x200];
        code[service] = 0xC3;
        code[dynamic] = 0xC3;
        code[0x1C0..0x1D0].copy_from_slice(&[7; 16]);
        code[0x1E0..0x1E6].copy_from_slice(&[b'A', 0, b'b', 0, 0, 0]);
        let image = minor2_image(&code);
        let entry = load_firmware_image(&image, &linux_config())
            .unwrap()
            .state()
            .rip;
        let put = |code: &mut Vec<u8>, at: usize, value: u64| {
            code[at..at + 8].copy_from_slice(&value.to_le_bytes())
        };
        put(&mut code, system_table + 0x58, entry + runtime_table as u64);
        put(&mut code, runtime_table + 72, entry + dynamic as u64);
        // mov edx, GUID; mov ecx, NAME; call service; call dynamic; xor edx, edx; call dynamic; hlt
        let mut program = vec![0xBA];
        program.extend_from_slice(&((entry as u32) + 0x1C0).to_le_bytes());
        program.push(0xB9);
        program.extend_from_slice(&((entry as u32) + 0x1E0).to_le_bytes());
        for (target, next) in [(service, 15usize), (dynamic, 20)] {
            program.push(0xE8);
            program.extend_from_slice(&((target as i32) - next as i32).to_le_bytes());
        }
        program.extend_from_slice(&[0x31, 0xD2, 0xE8]);
        program.extend_from_slice(&((dynamic as i32) - 27).to_le_bytes());
        program.push(0xF4);
        code[..program.len()].copy_from_slice(&program);
        let mut image = minor2_image(&code);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        let targets = vec![
            crate::CallTraceTarget {
                name: "service".into(),
                physical: entry + service as u64,
                guid_arg: None,
                name_arg: None,
                rt_slot: None,
            },
            crate::CallTraceTarget {
                name: "GetVariable".into(),
                physical: 0,
                guid_arg: Some(1),
                name_arg: Some(0),
                rt_slot: Some(72),
            },
        ];
        let run = crate::run_firmware_unified_traced(
            &mut board,
            1_000,
            None,
            targets,
            Some(entry + system_table as u64),
        )
        .unwrap();
        let trace = run.call_trace.unwrap();
        let calls: Vec<_> = trace
            .entries
            .iter()
            .map(|call| {
                (
                    call.name.as_str(),
                    call.guid.is_some(),
                    call.variable_name.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("service", false, None),
                ("GetVariable", true, Some("Ab")),
                ("GetVariable", false, Some("Ab"))
            ],
            "{trace:?}"
        );
        assert_eq!(trace.entries[1].guid, Some([7; 16]));
        assert_eq!(trace.total, 3);
    }

    /// S7-31m (ISSUE-640): the kernel's idle loop in miniature. The code programs the 8259
    /// (vector base 0x30, IR0 unmasked) and PIT channel 0 (mode 2, reload 1193), then runs
    /// `sti; hlt`. The unified loop wakes the halted CPU at the timer edge and delivers vector
    /// 0x30 through the guest IDT; the handler's own `hlt` runs at IF = 0 (an interrupt gate
    /// clears IF), so the run ends halted with the reason `if_clear`.
    #[test]
    fn unified_hlt_at_if_set_is_woken_by_the_pit_and_hlt_at_if_clear_ends_the_run() {
        const IDT: u64 = 0x2000;
        const HANDLER_OFFSET: usize = 0x80;
        // `mov al, imm8; out imm8, al` pairs: ICW1..ICW4 and OCW1 of the master 8259, then the
        // PIT control word (channel 0, LSB+MSB, mode 2) and the reload 0x04A9 (1193).
        let mut code = Vec::new();
        for (port, value) in [
            (0x20u8, 0x11u8),
            (0x21, 0x30),
            (0x21, 0x04),
            (0x21, 0x01),
            (0x21, 0xFE),
            (0x43, 0x34),
            (0x40, 0xA9),
            (0x40, 0x04),
        ] {
            code.extend_from_slice(&[0xB0, value, 0xE6, port]);
        }
        code.extend_from_slice(&[0xFB, 0xF4]); // sti; hlt
        let wake_rip_offset = code.len();
        code.resize(HANDLER_OFFSET, 0x90);
        // Handler: EOI to the master (`mov al, 0x20; out 0x20, al`), so IR0 can fire again, then
        // `hlt` at IF = 0: the source has the next edge, yet an interrupt gate cleared IF.
        code.extend_from_slice(&[0xB0, 0x20, 0xE6, 0x20, 0xF4]);
        let mut board = load_firmware_image(&minor2_image(&code), &linux_config()).unwrap();
        let entry = board.state().rip;
        let handler = entry + HANDLER_OFFSET as u64;
        let mut write = |address: u64, bytes: &[u8]| {
            for (index, byte) in bytes.iter().enumerate() {
                board
                    .bus_mut()
                    .write_physical(
                        GuestPhysicalAddress::new(address + index as u64),
                        AccessWidth::Byte,
                        u64::from(*byte),
                        |_| {},
                    )
                    .unwrap();
            }
        };
        // GDT entry 1: a 64-bit ring-0 code segment; IDT gate 0x30: an interrupt gate to it.
        write(8, &[0xFF, 0xFF, 0, 0, 0, 0x9B, 0xAF, 0]);
        let mut gate = [0u8; 16];
        gate[0..2].copy_from_slice(&(handler as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&8u16.to_le_bytes());
        gate[5] = 0x8E;
        gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
        gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
        write(IDT + 0x30 * 16, &gate);
        let state = board.state_mut();
        state.idtr = Some(od_isa::state::Idtr {
            base: IDT,
            limit: 0xFFF,
        });
        // The ROM loads CS from its own GDT; this entry state models the same segment.
        state.cs_selector = Some(8);
        state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
            base: 0,
            limit: u32::MAX,
            access: 0x9B,
            flags: 0xA,
        });
        let run = crate::run_firmware_unified(&mut board, 100_000).unwrap();
        let interrupts = &run.interrupts;
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(
            board.state().rip,
            handler + 5,
            "stopped after the handler's hlt"
        );
        assert!(wake_rip_offset < HANDLER_OFFSET);
        assert_eq!(interrupts.irqs_delivered, 1);
        assert_eq!(interrupts.halt_wakes, 1);
        assert!(interrupts.irq0_edges >= 1);
        assert!(!interrupts.interrupt_flag, "the interrupt gate cleared IF");
        assert_eq!(interrupts.halt_stop, Some("if_clear"));
        assert_eq!(interrupts.source, "pit_pic");
        assert_eq!(interrupts.pit_channel0_programmed, Some(true));
        // The handler's EOI cleared the in-service bit; the timer has a next edge (a wake is
        // available) and the run still ends: IF = 0 gives no delivery and no second wake.
        assert_eq!(interrupts.pic_isr, Some(0));
        assert!(board.irq_wake_ns().is_some());
        assert_eq!(interrupts.pic_icw2, Some(0x30));
    }

    /// PERF-05: the guest unmasks IR0 by a write to port 0x21 while the edge sits in the IRR; the
    /// vector is delivered at the very boundary after the `out`, not later: the instruction after
    /// it (`mov ebx, 0x1234`) has not run when the handler starts. The saved answer of the source
    /// (nothing pending while IR0 was masked) must not survive the write to the 8259.
    #[test]
    fn unmasking_ir0_by_a_port_write_delivers_at_the_boundary_after_the_out() {
        const IDT: u64 = 0x2000;
        const HANDLER_OFFSET: usize = 0x80;
        let mut code = Vec::new();
        // The master 8259 with every line masked (OCW1 0xFF), then PIT channel 0 in mode 2 with a
        // reload of 2 (an edge every ~1.7 us of virtual time).
        for (port, value) in [
            (0x20u8, 0x11u8),
            (0x21, 0x30),
            (0x21, 0x04),
            (0x21, 0x01),
            (0x21, 0xFF),
            (0x43, 0x34),
            (0x40, 0x02),
            (0x40, 0x00),
        ] {
            code.extend_from_slice(&[0xB0, value, 0xE6, port]);
        }
        code.push(0xFB); // sti
        // A delay of ~6000 instructions: `mov ecx, 3000; dec ecx; jnz -4`. Edges latch in the IRR.
        code.extend_from_slice(&[0xB9, 0xB8, 0x0B, 0x00, 0x00, 0xFF, 0xC9, 0x75, 0xFC]);
        code.extend_from_slice(&[0xB0, 0xFE, 0xE6, 0x21]); // unmask IR0
        code.extend_from_slice(&[0xBB, 0x34, 0x12, 0x00, 0x00]); // mov ebx, 0x1234
        code.push(0xF4); // hlt
        assert!(code.len() < HANDLER_OFFSET);
        code.resize(HANDLER_OFFSET, 0x90);
        code.extend_from_slice(&[0xB0, 0x20, 0xE6, 0x20, 0xF4]); // EOI; hlt at IF = 0
        let mut board = load_firmware_image(&minor2_image(&code), &linux_config()).unwrap();
        let entry = board.state().rip;
        let handler = entry + HANDLER_OFFSET as u64;
        let mut write = |address: u64, bytes: &[u8]| {
            for (index, byte) in bytes.iter().enumerate() {
                board
                    .bus_mut()
                    .write_physical(
                        GuestPhysicalAddress::new(address + index as u64),
                        AccessWidth::Byte,
                        u64::from(*byte),
                        |_| {},
                    )
                    .unwrap();
            }
        };
        write(8, &[0xFF, 0xFF, 0, 0, 0, 0x9B, 0xAF, 0]);
        let mut gate = [0u8; 16];
        gate[0..2].copy_from_slice(&(handler as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&8u16.to_le_bytes());
        gate[5] = 0x8E;
        gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
        gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
        write(IDT + 0x30 * 16, &gate);
        let state = board.state_mut();
        state.idtr = Some(od_isa::state::Idtr {
            base: IDT,
            limit: 0xFFF,
        });
        state.cs_selector = Some(8);
        state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
            base: 0,
            limit: u32::MAX,
            access: 0x9B,
            flags: 0xA,
        });
        let run = crate::run_firmware_unified(&mut board, 100_000).unwrap();
        let interrupts = &run.interrupts;
        assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
        assert_eq!(interrupts.irqs_delivered, 1, "{run:?}");
        assert_eq!(interrupts.halt_stop, Some("if_clear"));
        assert_eq!(
            board.state().rip,
            handler + 5,
            "stopped after the handler's hlt"
        );
        assert_eq!(
            board.state().gpr[od_isa::Register::Rbx as usize],
            0,
            "the delivery came before the instruction after the out"
        );
        assert_eq!(
            board.state().gpr[od_isa::Register::Rcx as usize],
            0,
            "the delay ran out"
        );
        assert!(interrupts.irq0_edges >= 1);
    }

    #[test]
    fn run_firmware_unified_refuses_boards_it_cannot_run_and_leaves_them_untouched() {
        const NEEDS_LINUX_PROFILE: &str =
            "run_firmware_unified needs a firmware board with the Linux profile";
        // A firmware board without the Linux profile.
        let mut firmware =
            load_firmware_image(&minor2_image(&[0xf4]), &tables_config_with_ecam()).unwrap();
        // A Linux board (Linux profile, no firmware entry).
        let mut linux = assemble_board(&linux_config(), PciEcam::new(), None, None)
            .unwrap()
            .into_linux_board(0x1000, 0x1000)
            .unwrap();
        // A firmware board with the Linux profile and two vCPUs.
        let mut two_cpus = load_firmware_image(
            &smp_image(minor2_image(&[0xf4])),
            &FirmwareBoardConfig {
                vcpu_count: 2,
                ..linux_config()
            },
        )
        .unwrap();
        // A firmware board with the Linux profile whose timer source is the IOAPIC one: the 8259
        // source cannot be installed (S7-31m).
        let mut ioapic = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        assert!(ioapic.enable_pit_ioapic_irq());
        for (board, expected) in [
            (&mut firmware, NEEDS_LINUX_PROFILE),
            (&mut linux, NEEDS_LINUX_PROFILE),
            (&mut two_cpus, "run_firmware_unified runs one vCPU"),
            (
                &mut ioapic,
                "run_firmware_unified needs the Linux-profile PIT and 8259",
            ),
        ] {
            let before = board.state().clone();
            for _ in 0..2 {
                assert_eq!(
                    crate::run_firmware_unified(board, 10).unwrap_err(),
                    FirmwareBoardError::Config(expected)
                );
                // A refusal models nothing and runs nothing.
                assert_eq!(board.state(), &before);
            }
        }
    }

    fn inb(board: &mut LoadedFirmwareBoard, port: u16) -> Result<u32, BusAccessError> {
        board.bus_mut().read_port(io_port(port), AccessWidth::Byte)
    }

    fn outb(board: &mut LoadedFirmwareBoard, port: u16, value: u32) -> Result<(), BusAccessError> {
        board
            .bus_mut()
            .write_port(io_port(port), AccessWidth::Byte, value)
    }

    /// Channel 0 in mode 0, LSB then MSB, reload 10000; returns the counter read
    /// as two bytes.
    fn pit_ch0_program_and_read(board: &mut LoadedFirmwareBoard) -> u32 {
        outb(board, 0x43, 0x30).unwrap();
        outb(board, 0x40, 10_000 & 0xFF).unwrap();
        outb(board, 0x40, 10_000 >> 8).unwrap();
        pit_ch0_read(board)
    }

    fn pit_ch0_read(board: &mut LoadedFirmwareBoard) -> u32 {
        let lo = inb(board, 0x40).unwrap();
        let hi = inb(board, 0x40).unwrap();
        (hi << 8) | lo
    }

    /// Ports the profile binds (or, without the flag, leaves as a trap).
    const LINUX_PROFILE_PORTS: [u16; 18] = [
        0x40, 0x41, 0x42, 0x43, 0x61, 0x20, 0x21, 0xA0, 0xA1, 0x70, 0x71, 0xED, 0x80, 0x60, 0x64,
        0x4D0, 0x4D1, 0x87,
    ];

    #[test]
    fn linux_profile_is_off_by_default_and_leaves_its_ports_unmapped() {
        assert!(!FirmwareBoardConfig::default().linux_profile);
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        for port in LINUX_PROFILE_PORTS {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
            assert_eq!(
                outb(&mut board, port, 0),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "write {port:#x}"
            );
        }
        // With the profile the PIC ELCR ports (S4-38L7bs) are mapped and read 0.
        let mut linux = linux_board();
        for port in [0x4D0u16, 0x4D1] {
            assert_eq!(inb(&mut linux, port), Ok(0), "linux read {port:#x}");
        }
        // The default board is unchanged byte for byte.
        let mut default = load(&hlt_image());
        assert_eq!(hex(default.handoff_block()), REFERENCE_HANDOFF_HEX);
        assert_eq!(
            inb(&mut default, 0x80),
            Err(BusAccessError::UnmappedPort(io_port(0x80)))
        );
    }

    #[test]
    fn linux_profile_does_not_change_the_handoff_or_the_manifest_hash() {
        let off_config = tables_config_with_ecam();
        let on_config = linux_config();
        let image = minor2_image(&[0xf4]);
        let off = load_firmware_image(&image, &off_config).unwrap();
        let on = load_firmware_image(&image, &on_config).unwrap();
        assert_eq!(on.handoff_block(), off.handoff_block());
        assert_eq!(
            on_config.acpi_manifest_hash().unwrap(),
            off_config.acpi_manifest_hash().unwrap()
        );
        assert_eq!(on.boot_page_table_bytes(), off.boot_page_table_bytes());
    }

    fn tables_config_with_ecam() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            pci_ecam: true,
            ..tables_config()
        }
    }

    #[test]
    fn linux_profile_needs_acpi_pm_acpi_tables_and_pci_ecam() {
        let wanted =
            || FirmwareBoardError::Config("linux_profile needs acpi_pm, acpi_tables and pci_ecam");
        let image = minor2_image(&[0xf4]);
        for (acpi_pm, acpi_tables, pci_ecam) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
            (false, false, true),
        ] {
            let config = FirmwareBoardConfig {
                acpi_pm,
                acpi_tables,
                pci_ecam,
                linux_profile: true,
                ..reference_config()
            };
            assert_eq!(
                load_firmware_image(&image, &config).err(),
                Some(wanted()),
                "pm={acpi_pm} tables={acpi_tables} ecam={pci_ecam}"
            );
            assert_eq!(config.acpi_manifest_hash().err(), Some(wanted()));
        }
        // `acpi_tables` without `acpi_pm` keeps its own, earlier error.
        let tables_no_pm = FirmwareBoardConfig {
            acpi_tables: true,
            pci_ecam: true,
            linux_profile: true,
            ..reference_config()
        };
        assert!(matches!(
            load_firmware_image(&image, &tables_no_pm),
            Err(FirmwareBoardError::Config(_))
        ));
        assert!(load_firmware_image(&image, &linux_config()).is_ok());
    }

    #[test]
    fn linux_profile_pit_counts_with_the_board_clock() {
        let mut board = linux_board();
        let first = pit_ch0_program_and_read(&mut board);
        assert!(first <= 10_000 && first > 9_000, "{first}");
        board.advance_time_ns(1_000_000).unwrap(); // 1193 PIT ticks
        let second = pit_ch0_read(&mut board);
        assert_eq!(first - second, 1_193);
        // Port B answers as well (refresh bit toggles, no error).
        assert!(inb(&mut board, 0x61).is_ok());
    }

    #[test]
    fn linux_profile_pit_on_a_foreign_clock_stands_still() {
        // Injection (test only): the PIT reads a clock the board never advances.
        let foreign = VirtualClockHandle::new(1_000_000_000).unwrap();
        let mut board = load_firmware_image_inner(
            &minor2_image(&[0xf4]),
            &linux_config(),
            PciEcam::new(),
            Some(foreign),
            None,
        )
        .unwrap();
        let first = pit_ch0_program_and_read(&mut board);
        board.advance_time_ns(1_000_000).unwrap();
        assert_eq!(pit_ch0_read(&mut board), first, "the counter must not move");
        // The same sequence on the board clock does move (previous test), so a
        // regression of the binding to a private clock is caught.
    }

    #[test]
    fn linux_profile_8259_pair_accepts_the_linux_check_timer_init() {
        use crate::Pic8259Role;
        let mut board = linux_board();
        // Master: ICW1, ICW2, ICW3, ICW4 = 0x03 (AEOI).
        outb(&mut board, 0x20, 0x11).unwrap();
        outb(&mut board, 0x21, u32::from(Pic8259Role::Master.icw2())).unwrap();
        outb(&mut board, 0x21, u32::from(Pic8259Role::Master.icw3())).unwrap();
        outb(&mut board, 0x21, 0x03).unwrap();
        // Slave: ICW4 = 0x01.
        outb(&mut board, 0xA0, 0x11).unwrap();
        outb(&mut board, 0xA1, u32::from(Pic8259Role::Slave.icw2())).unwrap();
        outb(&mut board, 0xA1, u32::from(Pic8259Role::Slave.icw3())).unwrap();
        outb(&mut board, 0xA1, 0x01).unwrap();
        // OCW1: the mask register reads back from both chips.
        outb(&mut board, 0x21, 0xFB).unwrap();
        outb(&mut board, 0xA1, 0xFF).unwrap();
        assert_eq!(inb(&mut board, 0x21), Ok(0xFB));
        assert_eq!(inb(&mut board, 0xA1), Ok(0xFF));
    }

    #[test]
    fn linux_profile_absent_ports_read_0xff_and_ignore_writes() {
        let mut board = linux_board();
        for port in [0x70u16, 0x71, 0xED, 0x80] {
            assert_eq!(inb(&mut board, port), Ok(0xFF), "read {port:#x}");
            for value in [0u32, 0x55, 0xFF] {
                outb(&mut board, port, value).unwrap();
                assert_eq!(
                    inb(&mut board, port),
                    Ok(0xFF),
                    "{port:#x} after {value:#x}"
                );
            }
        }
    }

    /// S4-38L9w: `i8237A_init_ops` reads `DMA_PAGE_0` (`0x87`) once; the
    /// register is a stored byte (0 from reset) and the other page registers and
    /// the DMA controller ports stay traps.
    #[test]
    fn linux_profile_dma_page_0_stores_a_byte_and_its_neighbours_stay_traps() {
        let mut board = linux_board();
        assert_eq!(inb(&mut board, 0x87), Ok(0));
        for value in [0x12u32, 0xFF, 0x00] {
            outb(&mut board, 0x87, value).unwrap();
            assert_eq!(inb(&mut board, 0x87), Ok(value), "after {value:#x}");
        }
        outb(&mut board, 0x87, 0x5A).unwrap();
        // The POST port still reads 0xFF, the other page registers and the
        // controllers are unbound, and none of them saw the write.
        assert_eq!(inb(&mut board, 0x80), Ok(0xFF));
        for port in [
            0x81u16, 0x82, 0x83, 0x86, 0x88, 0x89, 0x8A, 0x8B, 0x8F, 0x00, 0x0F, 0xC0, 0xDF,
        ] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
            assert_eq!(
                outb(&mut board, port, 0),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "write {port:#x}"
            );
        }
        assert_eq!(inb(&mut board, 0x87), Ok(0x5A));
        // Only byte accesses reach the register.
        assert!(
            board
                .bus_mut()
                .read_port(io_port(0x87), AccessWidth::Word)
                .is_err()
        );
        // Without the profile the port is a trap (covered by the off-by-default
        // test through LINUX_PROFILE_PORTS).
    }

    #[test]
    fn linux_profile_keeps_the_8042_and_neighbours_as_traps() {
        let mut board = linux_board();
        for port in [0x60u16, 0x64, 0x72, 0x81, 0xEC, 0xEE, 0x44, 0x62] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
        }
        // The older devices of the board still answer.
        assert_eq!(
            board
                .bus_mut()
                .read_port(io_port(ACPI_PM1A_CNT_BLK), AccessWidth::Word),
            Ok(u32::from(ACPI_PM1_CNT_SCI_EN))
        );
    }

    /// S7-31j: the three legacy UART positions the board does not declare read `0xFF` and ignore
    /// writes under the Linux profile (the kernel's 8250 driver probes all four); COM1 is the
    /// declared UART and answers as before; undeclared ports outside these stay traps. This is
    /// the board without the agent channel (the default, S11-21); with it COM2 is a real UART, see
    /// `linux_profile_with_the_agent_channel_binds_com2_and_keeps_com3_and_com4_absent`.
    #[test]
    fn linux_profile_absent_uarts_read_ff_ignore_writes_and_leave_com1_alone() {
        let mut board = linux_board();
        let com1_lsr = inb(&mut board, 0x3fd).expect("COM1 line status");
        assert_ne!(
            com1_lsr, 0xff,
            "COM1 is a declared UART, not an absent port"
        );
        for base in [0x2f8u16, 0x3e8, 0x2e8] {
            for offset in 0..8u16 {
                let port = base + offset;
                assert_eq!(inb(&mut board, port), Ok(0xff), "read {port:#x}");
                board
                    .bus_mut()
                    .write_port(io_port(port), AccessWidth::Byte, 0x5a)
                    .unwrap_or_else(|error| panic!("write {port:#x}: {error:?}"));
                assert_eq!(
                    inb(&mut board, port),
                    Ok(0xff),
                    "read after write {port:#x}"
                );
            }
        }
        // Not byte-wide: refused (the width policy of the absent-port devices), not 0xFFFF.
        assert!(
            board
                .bus_mut()
                .read_port(io_port(0x2f9), AccessWidth::Word)
                .is_err()
        );
        // The ports next to the absent UARTs stay unbound traps (the policy of this board).
        for port in [0x2f7u16, 0x300, 0x3e7, 0x3f0, 0x2e7] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
        }
        // COM1 unchanged by the new bindings.
        assert_eq!(inb(&mut board, 0x3fd), Ok(com1_lsr));
    }

    /// S7-32 slice T (ISSUE-714): the Linux-profile board (the board of the Windows and Linux unified
    /// runs) binds the VMware backdoor `0x5658..0x5660` as absent: reads of width 1, 2 and 4 give all
    /// ones, writes are ignored, a word or dword that leaves the binding crosses its end, and the
    /// neighbours stay traps; without the profile the ports are unbound.
    #[test]
    fn linux_profile_binds_the_vmware_backdoor_as_absent() {
        let mut board = linux_board();
        for port in 0x5658u16..0x5660 {
            assert_eq!(inb(&mut board, port), Ok(0xff), "byte {port:#x}");
        }
        for (port, width, ones) in [
            (0x5658u16, AccessWidth::Word, 0xffff),
            (0x5658, AccessWidth::Dword, 0xffff_ffff),
            (0x5659, AccessWidth::Dword, 0xffff_ffff),
            (0x565c, AccessWidth::Dword, 0xffff_ffff),
        ] {
            assert_eq!(
                board.bus_mut().read_port(io_port(port), width),
                Ok(ones),
                "{port:#x} {width:?}"
            );
            board
                .bus_mut()
                .write_port(io_port(port), width, 0x564d_5868)
                .unwrap();
        }
        for (port, width) in [(0x565fu16, AccessWidth::Word), (0x565d, AccessWidth::Dword)] {
            assert_eq!(
                board.bus_mut().read_port(io_port(port), width),
                Err(BusAccessError::CrossesRegion),
                "{port:#x} {width:?}"
            );
        }
        for port in [0x5657u16, 0x5660] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "{port:#x}"
            );
        }
        let mut plain = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        assert_eq!(
            inb(&mut plain, 0x5658),
            Err(BusAccessError::UnmappedPort(io_port(0x5658)))
        );
    }

    /// S7-32 slice T: the program of the turbo test of the slice. The probe of `pvscsii.sys` (`in
    /// eax, dx` from the VMware backdoor with EAX = `VMXh`), two modelled MSRs (`60DH` PC2
    /// residency, `606H` RAPL units) and, last, an MSR the virtual CPU lacks (`3FAH` PC7), which is
    /// #GP(0). The board has no guest IDT here, so the fault is not delivered: the run ends with
    /// the set's `Fault(#GP(0))` at the `rdmsr` (MACHINE_CONTRACT: without an IDT a fault stays
    /// the stop it was), the same exit for both engines. The results are kept in R8..R13. First a
    /// byte to COM1: the UART write ends the quantum, so the journal's retired count crosses a
    /// quantum boundary.
    #[rustfmt::skip]
    const SLICE_T_PROGRAM: [u8; 82] = [
        0x66, 0xBA, 0xF8, 0x03, 0xB0, 0x54, 0xEE,                   //  0: mov dx, 0x3f8; mov al, 'T'; out dx, al
        0x48, 0xB8, 0x68, 0x58, 0x4D, 0x56, 0x22, 0x22, 0x11, 0x11, //  7: mov rax, 0x11112222_564d5868
        0x48, 0xBB, 0x34, 0x12, 0x00, 0x00, 0x44, 0x44, 0x33, 0x33, // 17: mov rbx, 0x33334444_00001234
        0x48, 0xB9, 0xAA, 0x55, 0x00, 0x00, 0x66, 0x66, 0x55, 0x55, // 27: mov rcx, 0x55556666_000055aa
        0xBA, 0x58, 0x56, 0x00, 0x00,                               // 37: mov edx, 0x5658
        0xED,                                                       // 42: in eax, dx
        0x49, 0x89, 0xC0,                                           // 43: mov r8, rax
        0x49, 0x89, 0xD3,                                           // 46: mov r11, rdx
        0x49, 0x89, 0xCC,                                           // 49: mov r12, rcx
        0xB9, 0x0D, 0x06, 0x00, 0x00,                               // 52: mov ecx, 0x60d
        0x0F, 0x32,                                                 // 57: rdmsr
        0x49, 0x89, 0xC1,                                           // 59: mov r9, rax
        0x49, 0x89, 0xD5,                                           // 62: mov r13, rdx
        0xB9, 0x06, 0x06, 0x00, 0x00,                               // 65: mov ecx, 0x606
        0x0F, 0x32,                                                 // 70: rdmsr
        0x49, 0x89, 0xC2,                                           // 72: mov r10, rax
        0xB9, 0xFA, 0x03, 0x00, 0x00,                               // 75: mov ecx, 0x3fa
        0x0F, 0x32,                                                 // 80: rdmsr (#GP)
    ];

    /// S7-32 slice T: the Windows unified run of [`SLICE_T_PROGRAM`] through the turbo engine equals
    /// the run of the general step (run, exit, state, COM1), the absent port and the R3 MSRs give
    /// their values, the MSR the CPU lacks is #GP(0) and is journaled once with its RIP.
    #[test]
    fn s7_32_slice_t_the_windows_run_with_turbo_equals_the_general_step() {
        let (general, without, entry) = device_error_run_of(&SLICE_T_PROGRAM, None, false);
        let (turbo, with, _) = device_error_run_of(&SLICE_T_PROGRAM, None, true);
        assert_eq!(with.run, without.run);
        assert_eq!(with.set_exit_detail, without.set_exit_detail);
        assert_eq!(turbo.state(), general.state());
        assert_eq!(turbo.com1_transcript(), general.com1_transcript());
        let state = general.state();
        let gpr = |register: od_isa::Register| state.gpr[register as usize];
        // `in eax, dx` writes EAX and clears RAX[63:32]; RBX, RCX and RDX stay (no VMware).
        assert_eq!(gpr(od_isa::Register::R8), 0x0000_0000_ffff_ffff);
        assert_eq!(gpr(od_isa::Register::Rbx), 0x3333_4444_0000_1234);
        assert_eq!(gpr(od_isa::Register::R11), 0x5658);
        assert_eq!(gpr(od_isa::Register::R12), 0x5555_6666_0000_55aa);
        assert_eq!(gpr(od_isa::Register::R9), 0, "MSR_PKG_C2_RESIDENCY");
        assert_eq!(gpr(od_isa::Register::R13), 0);
        assert_eq!(
            gpr(od_isa::Register::R10),
            0x000a_0e08,
            "MSR_RAPL_POWER_UNIT"
        );
        assert_eq!(general.com1_transcript(), b"T");
        let rdmsr_rip = entry + 80;
        // The exit: #GP(0) of the `rdmsr 0x3fa`, not delivered (no IDT), nothing retired after the
        // 19 instructions before it.
        assert_eq!(
            without.run.exit,
            PagedProbeExit::Fault(ArchitecturalFault {
                vector: 13,
                error_code: Some(0),
                linear_address: None,
            }),
            "{}",
            without.set_exit_detail
        );
        assert_eq!(state.rip, rdmsr_rip);
        assert_eq!(without.run.retired, 19);
        for board in [&general, &turbo] {
            let journal = board
                .bus()
                .msr_gp_journal()
                .expect("the Windows run journals");
            assert_eq!(journal.count(), 1);
            let entries = journal.entries();
            assert_eq!(
                (
                    entries[0].index,
                    entries[0].write,
                    entries[0].rip,
                    entries[0].cpl
                ),
                (0x3fa, false, rdmsr_rip, 0)
            );
            assert_eq!(entries[0].retired, with.run.retired);
        }
    }

    /// S7-32 slice T: the Windows unified run of `code`, started at CPL3 without a kernel when
    /// `cpl3`: CS `0x33`/SS `0x2b` with DPL 3 caches set in the state (no segment load, no GDT
    /// access) and the user bit on every level of the walk of the code page.
    fn windows_run_at_cpl(
        code: &[u8],
        cpl3: bool,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        windows_run_at_cpl_with(code, cpl3, false, 100, false)
    }

    /// [`windows_run_at_cpl`] with the turbo engine (`turbo`, when the test arena exists), a budget and,
    /// with `user_stack`, the user bit on the walk of the stack page too.
    fn windows_run_at_cpl_with(
        code: &[u8],
        cpl3: bool,
        turbo: bool,
        budget: u64,
        user_stack: bool,
    ) -> (LoadedFirmwareBoard, crate::FirmwareUnifiedRun) {
        let mut image = minor2_image(&vec![0x90u8; 0x100]);
        image[0x40..0x40 + code.len()].copy_from_slice(code);
        seal(&mut image);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        match crate::turbo::test_arena() {
            Some(arena) if turbo => {
                board.enable_turbo(arena);
            }
            _ => board.disable_turbo(),
        }
        if cpl3 {
            let rip = board.state().rip;
            let rsp = board.state().gpr[od_isa::Register::Rsp as usize];
            let addresses: &[u64] = if user_stack {
                &[rip, rsp - 0x80]
            } else {
                &[rip]
            };
            for &linear in addresses {
                let mut table = board.cr3() & 0x000f_ffff_ffff_f000;
                for level in (0..4).rev() {
                    let entry = table + ((linear >> (12 + 9 * level)) & 0x1ff) * 8;
                    let address = GuestPhysicalAddress::new(entry);
                    let value = board
                        .bus_mut()
                        .read_physical(address, AccessWidth::Qword)
                        .unwrap();
                    board
                        .bus_mut()
                        .write_physical(address, AccessWidth::Qword, value | 4, |_| {})
                        .unwrap();
                    if level == 0 || value & 0x80 != 0 {
                        break;
                    }
                    table = value & 0x000f_ffff_ffff_f000;
                }
            }
            let state = board.state_mut();
            if user_stack {
                // The SSE forms of the program need CR4.OSFXSR (and OSXMMEXCPT), which the entry
                // state of the ROM leaves clear.
                state.cr4 = state.cr4.map(|cr4| cr4 | 0x600);
                // A TEB-like GS base on the user stack page (`mov rax, gs:[0x30]`).
                state.gs_base = (state.gpr[od_isa::Register::Rsp as usize] - 0x80) & !0xfff;
            }
            state.cs_selector = Some(0x33);
            state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
                base: 0,
                limit: 0xffff_ffff,
                access: 0xfb,
                flags: 0x2,
            });
            state.ss_selector = Some(0x2b);
            state.ss_cache = Some(od_isa::DataSegmentDescriptorCache {
                base: 0,
                limit: 0xffff_ffff,
                access: 0xf3,
                flags: 0xc,
            });
            (state.ds_selector, state.es_selector) = (0, 0);
            (state.fs_selector, state.gs_selector) = (0, 0);
        }
        let run = crate::run_firmware_unified_guest(
            &mut board,
            budget,
            None,
            Vec::new(),
            None,
            false,
            crate::UnifiedGuest::Windows,
        )
        .unwrap();
        (board, run)
    }

    /// ADR-0023 slice C2a-7 item 7: a CPL3 phase of the Windows unified run (`windows_run_at_cpl`:
    /// CS `0x33`, the user bit on the walk of the code page) with the turbo engine equals the run of the
    /// general step — exit, state, COM1 and `cpl3_retired` — over forms the allow-list refused before
    /// C2a: `mov rbx, rcx` (ISSUE-719), `add [rsp-0x40], eax`, `lock xadd [rsp-0x48], eax`, `movups
    /// [rsp-0x60], xmm0`, `mov rax, gs:[0x30]` (the TEB load of ntdll), a loop of `dec ecx; jnz`, and a
    /// `wrmsr` (#GP(0) at CPL3, the end of the run without an IDT). ADR-0023 slices C5a, C5b: the
    /// turbo engine runs CPL3 in generated code (the templates of class `Neutral`) and hands the
    /// general step its decode of the rest (`wrmsr`); the test pins that a CPL3 phase under the
    /// turbo hook equals the general step and that the engine retired CPL3 instructions there.
    /// The `SYSCALL`/`SYSRETQ` round trip of the plan needs a kernel this helper does not have (the
    /// CPL0 phases are the slice T test).
    #[test]
    fn a_cpl3_phase_with_turbo_equals_the_general_step() {
        #[rustfmt::skip]
        let code: &[u8] = &[
            0x48, 0x8B, 0xD9,                         // mov rbx, rcx
            0xB9, 0x10, 0x00, 0x00, 0x00,             // mov ecx, 16
            0x01, 0x44, 0x24, 0xC0,                   // loop: add [rsp-0x40], eax
            0xF0, 0x0F, 0xC1, 0x44, 0x24, 0xB8,       // lock xadd [rsp-0x48], eax
            0x0F, 0x11, 0x44, 0x24, 0xA0,             // movups [rsp-0x60], xmm0
            0x65, 0x48, 0x8B, 0x04, 0x25, 0x30, 0, 0, 0, // mov rax, gs:[0x30]
            0xFF, 0xC9,                               // dec ecx
            0x75, 0xE4,                               // jnz loop
            0x0F, 0x30,                               // wrmsr (#GP(0) at CPL3)
        ];
        let (general, without) = windows_run_at_cpl_with(code, true, false, 10_000, true);
        let (turbo, with) = windows_run_at_cpl_with(code, true, true, 10_000, true);
        assert_eq!(with.run, without.run);
        assert_eq!(with.set_exit_detail, without.set_exit_detail);
        assert_eq!(with.cpl3_retired, without.cpl3_retired);
        assert_eq!(turbo.state(), general.state());
        assert_eq!(turbo.com1_transcript(), general.com1_transcript());
        // 2 instructions, then 16 rounds of the six-instruction loop at CPL3, then the #GP(0) of
        // `wrmsr` (not delivered: no IDT).
        assert_eq!(
            without.cpl3_retired,
            2 + 16 * 6,
            "{}",
            without.set_exit_detail
        );
        assert!(
            matches!(without.run.exit, PagedProbeExit::Fault(fault) if fault.vector == 13),
            "{}",
            without.set_exit_detail
        );
        let Some(engine) = turbo.turbo_engine() else {
            // A host without the engine: the run was the general step's (on macOS/aarch64 the
            // engine must exist).
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "no turbo engine"
            );
            return;
        };
        // The phase has no CPL0 instruction: every run of the engine was a CPL3 one, and its
        // generated code retired CPL3 instructions (slice C5b), all of them counted in
        // `cpl3_retired` above (equal to the general step's).
        assert!(engine.stats.runs > 0, "{:?}", engine.stats);
        assert_eq!(
            engine.stats.cpl3_runs, engine.stats.runs,
            "{:?}",
            engine.stats
        );
        assert!(engine.stats.cpl3_retired > 0, "{:?}", engine.stats);
        assert_eq!(
            engine.stats.cpl3_retired, engine.stats.retired,
            "{:?}",
            engine.stats
        );
    }

    #[test]
    fn cpl3_rex_b_ldmxcsr_uses_the_general_fallback_with_turbo() {
        // Seed a valid MXCSR dword in the user stack page, then execute the recovered REX.B
        // addressing form. Turbo has no native emission for this REX form; its fallback must match the
        // ordinary CPL3 profile-set step before WRMSR supplies a bounded terminal #GP.
        let code: &[u8] = &[
            0x49, 0x89, 0xe0, // mov r8,rsp
            0x41, 0xc7, 0x40, 0xfc, 0xa0, 0x1f, 0x00, 0x00, // mov dword [r8-4],0x1fa0
            0x41, 0x0f, 0xae, 0x50, 0xfc, // ldmxcsr [r8-4]
            0x0f, 0x30, // wrmsr (#GP(0) at CPL3)
        ];
        let (general, without) = windows_run_at_cpl_with(code, true, false, 16, true);
        let (turbo, with) = windows_run_at_cpl_with(code, true, true, 16, true);
        assert_eq!(with.run, without.run);
        assert_eq!(with.set_exit_detail, without.set_exit_detail);
        assert_eq!(with.cpl3_retired, without.cpl3_retired);
        assert_eq!(turbo.state(), general.state());
        assert_eq!(without.cpl3_retired, 3, "{}", without.set_exit_detail);
        assert!(
            matches!(without.run.exit, PagedProbeExit::Fault(fault) if fault.vector == 13),
            "{}",
            without.set_exit_detail
        );
    }

    /// S7-32 slice T: the Windows set lets the bare `RDMSR` reach the step at CPL3 (the privilege
    /// layer of ADR-0023, class `Privileged`), where it is #GP(0) by the CPL rule — not
    /// because the CPU lacks the MSR — and the journal (`!cpl3` in the set loop) records nothing;
    /// the same `rdmsr 0x3fa` at CPL0 is journaled. No guest IDT: the #GP is the stop of the run.
    #[test]
    fn s7_32_slice_t_a_cpl3_rdmsr_of_an_absent_msr_is_gp0_and_not_journaled() {
        let code = [0xB9, 0xFA, 0x03, 0, 0, 0x0F, 0x32]; // mov ecx, 0x3fa; rdmsr
        for (cpl3, journaled) in [(true, 0), (false, 1)] {
            let (board, run) = windows_run_at_cpl(&code, cpl3);
            assert_eq!(
                run.run.exit,
                PagedProbeExit::Fault(ArchitecturalFault {
                    vector: 13,
                    error_code: Some(0),
                    linear_address: None,
                }),
                "cpl3 {cpl3}: {}",
                run.set_exit_detail
            );
            assert_eq!(run.run.retired, 1, "cpl3 {cpl3}");
            assert_eq!(run.cpl3_retired, u64::from(cpl3), "cpl3 {cpl3}");
            let journal = board
                .bus()
                .msr_gp_journal()
                .expect("the Windows run journals");
            assert_eq!(journal.count(), journaled, "cpl3 {cpl3}");
        }
    }

    /// S7-32 slice T: the journal records only an `RDMSR`/`WRMSR` the set refused because the CPU
    /// lacks the MSR. A `WRMSR` of a modelled read-only MSR (`606H`, rule R3) is #GP(0) but not
    /// journaled; a #GP(0) of another instruction (a non-canonical load) with an absent index in
    /// ECX is not journaled; the `RDMSR 3FAH` is. Each program ends in its #GP (no guest IDT). The
    /// CPL3 case is `s7_32_slice_t_a_cpl3_rdmsr_of_an_absent_msr_is_gp0_and_not_journaled`.
    #[test]
    fn s7_32_slice_t_the_journal_records_only_absent_msrs() {
        #[rustfmt::skip]
        let programs: [(&[u8], u64); 3] = [
            // mov ecx, 0x606; xor eax, eax; xor edx, edx; wrmsr
            (&[0xB9, 0x06, 0x06, 0, 0, 0x31, 0xC0, 0x31, 0xD2, 0x0F, 0x30], 0),
            // mov ecx, 0x3fa; mov rax, 0x8000_0000_0000_0000; mov al, [rax]
            (&[0xB9, 0xFA, 0x03, 0, 0, 0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0x80, 0x8A, 0x00], 0),
            // mov ecx, 0x3fa; rdmsr
            (&[0xB9, 0xFA, 0x03, 0, 0, 0x0F, 0x32], 1),
        ];
        for (code, journaled) in programs {
            let (board, run, _) = device_error_run_of(code, None, false);
            assert!(
                matches!(run.run.exit, PagedProbeExit::Fault(fault) if fault.vector == 13),
                "{code:02x?}: {}",
                run.set_exit_detail
            );
            let journal = board
                .bus()
                .msr_gp_journal()
                .expect("the Windows run journals");
            assert_eq!(journal.count(), journaled, "{code:02x?}");
        }
    }

    /// S7-31k: without the Linux profile the absent UARTs are not bound: COM2..COM4 stay traps
    /// (without the agent channel; with it COM2 is bound, see
    /// `the_agent_channel_exchanges_bytes_through_the_board_bus_without_the_linux_profile`).
    #[test]
    fn absent_uarts_are_not_bound_without_the_linux_profile() {
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        for port in [0x2f8u16, 0x2f9, 0x3e8, 0x2e8] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
        }
    }

    fn out_ok(board: &mut LoadedFirmwareBoard, port: u16, value: u8) {
        board
            .bus_mut()
            .write_port(io_port(port), AccessWidth::Byte, u32::from(value))
            .unwrap_or_else(|error| panic!("write {port:#x}: {error:?}"));
    }

    /// S11-21 (S7-31j with COM2): with the agent channel the Linux profile binds a real UART at
    /// `0x2F8..0x2FF` instead of the absent one, COM3 and COM4 stay absent (read `0xFF`, writes
    /// ignored), COM1 is not touched and the neighbours stay traps.
    #[test]
    fn linux_profile_with_the_agent_channel_binds_com2_and_keeps_com3_and_com4_absent() {
        let config = FirmwareBoardConfig {
            agent_channel: true,
            ..linux_config()
        };
        let mut board = load_firmware_image(&minor19_image(&[0xf4]), &config).unwrap();
        let com1_lsr = inb(&mut board, 0x3fd).expect("COM1 line status");
        // COM2 is a declared UART: THR and transmitter empty, not the absent `0xFF`.
        assert_eq!(inb(&mut board, 0x2fd), Ok(0x60));
        out_ok(&mut board, 0x2ff, 0x5a);
        assert_eq!(inb(&mut board, 0x2ff), Ok(0x5a), "scratch register of COM2");
        assert_eq!(
            inb(&mut board, 0x3ff),
            Ok(0),
            "COM1 scratch is a different register"
        );
        for base in [0x3e8u16, 0x2e8] {
            for offset in 0..8u16 {
                let port = base + offset;
                assert_eq!(inb(&mut board, port), Ok(0xff), "read {port:#x}");
                out_ok(&mut board, port, 0x5a);
                assert_eq!(
                    inb(&mut board, port),
                    Ok(0xff),
                    "read after write {port:#x}"
                );
            }
        }
        // Width policy of the UART model: byte accesses only.
        assert!(
            board
                .bus_mut()
                .read_port(io_port(0x2f9), AccessWidth::Word)
                .is_err()
        );
        for port in [0x2f7u16, 0x300, 0x3e7, 0x3f0, 0x2e7] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
        }
        assert_eq!(inb(&mut board, 0x3fd), Ok(com1_lsr), "COM1 unchanged");
    }

    /// S11-21: the channel is opt-in. By default COM2 is the absent UART under the Linux profile
    /// and unbound without it, and the board has no channel handle.
    #[test]
    fn the_agent_channel_is_off_by_default_and_com2_stays_absent_or_a_trap() {
        assert!(!FirmwareBoardConfig::default().agent_channel);
        let mut linux = linux_board();
        assert!(linux.agent_channel().is_none());
        assert_eq!(inb(&mut linux, 0x2fd), Ok(0xff));
        let mut plain = load_firmware_image(&minor2_image(&[0xf4]), &tables_config()).unwrap();
        assert!(plain.agent_channel().is_none());
        assert_eq!(
            inb(&mut plain, 0x2fd),
            Err(BusAccessError::UnmappedPort(io_port(0x2fd)))
        );
    }

    /// S11-21 (S7-31k with COM2): the channel does not need the Linux profile; without it COM3
    /// and COM4 stay traps, and COM2 exchanges bytes with the host through the board's bus.
    #[test]
    fn the_agent_channel_exchanges_bytes_through_the_board_bus_without_the_linux_profile() {
        let config = FirmwareBoardConfig {
            agent_channel: true,
            ..tables_config()
        };
        let mut board = load_firmware_image(&minor19_image(&[0xf4]), &config).unwrap();
        for port in [0x3e8u16, 0x2e8] {
            assert_eq!(
                inb(&mut board, port),
                Err(BusAccessError::UnmappedPort(io_port(port))),
                "read {port:#x}"
            );
        }
        let channel = board.agent_channel().expect("the channel handle");
        // Host to guest: the byte shows in LSR.DR and RBR of COM2, not of COM1.
        assert_eq!(channel.write_to_guest(b"Z"), 1);
        assert_eq!(inb(&mut board, 0x2fd), Ok(0x61));
        assert_eq!(inb(&mut board, 0x3fd).map(|lsr| lsr & 1), Ok(0));
        assert_eq!(inb(&mut board, 0x2f8), Ok(u32::from(b'Z')));
        // Guest to host: configure 8N1 with a divisor as a driver does, write THR, pump.
        for (port, value) in [(0x2fbu16, 0x83u8), (0x2f8, 1), (0x2f9, 0), (0x2fb, 3)] {
            out_ok(&mut board, port, value);
        }
        out_ok(&mut board, 0x2f8, b'Q');
        assert!(channel.holding_occupied());
        let mut buf = [0u8; 4];
        assert_eq!(channel.read_from_guest(&mut buf), 1);
        assert_eq!(buf[0], b'Q');
        // COM1's transcript saw nothing.
        assert!(board.uart().received_byte().is_none());
    }

    /// S11-23: the guest CPU sends HELLO and receives CAPABILITIES as v1 frames through COM2.
    #[test]
    fn guest_cpu_pio_exchanges_hello_and_capabilities_frames_through_com2() {
        const GUEST_DATA: u64 = 0x0080_0000;
        const CODE: &[u8] = include_bytes!(
            "../../../tests/fixtures/guest/stage11/agent_pio_probe/agent_pio_probe.bin"
        );
        const HELLO: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x17, 0x00,
            0x00, 0x00, 0x84, 0xa3, 0xa0, 0x7f, 0xe5, 0x63, 0xdd, 0xc3, 0x01, 0x00, 0x01, 0x00,
            0x0f, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x02, 0x00, 0x07, 0x00, 0x70, 0x72,
            0x6f, 0x62, 0x65, 0x2d, 0x31,
        ];
        const CAPABILITIES: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x00,
            0x00, 0x00, 0x39, 0xed, 0x3c, 0xd0, 0x70, 0x19, 0x1d, 0x68, 0x01, 0x00, 0x00, 0x00,
            0x0c, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x88, 0x77,
            0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
        ];
        const TIME_SYNC: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x10, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x00,
            0x00, 0x00, 0xc3, 0xde, 0xb7, 0xec, 0xbc, 0x71, 0x2f, 0xd7, 0x00, 0x00, 0x2a, 0x36,
            0xfe, 0x9c, 0x97, 0x17, 0x00, 0xca, 0x9a, 0x3b, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        const TIME_SYNC_ACK: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x11, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00,
            0x00, 0x00, 0x08, 0xf5, 0xca, 0x92, 0xf9, 0x10, 0xbd, 0x21, 0x02, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x80, 0x4d, 0x19, 0xf1, 0xff, 0xff, 0xff, 0xff,
        ];
        const SHUTDOWN_REQUEST: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x20, 0x00, 0x02, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00, 0x63, 0x21, 0x63, 0x54, 0x9e, 0xc0, 0xc1, 0xa4, 0x90, 0x5f, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        const SHUTDOWN_ACK: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x21, 0x00, 0x02, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00, 0x69, 0xdf, 0x22, 0x65, 0x28, 0xe1, 0x95, 0x51, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        const SHUTDOWN_DONE: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x22, 0x00, 0x02, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00, 0xf7, 0xdf, 0x88, 0xa9, 0x9c, 0x88, 0x51, 0xb6, 0x01, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];

        let config = FirmwareBoardConfig {
            agent_channel: true,
            ..tables_config()
        };
        let mut board = load_firmware_image(&minor19_image(CODE), &config).unwrap();
        let channel = board.agent_channel().expect("the opt-in COM2 channel");

        let mut retired = 0;
        let mut guest_hello = Vec::new();
        for _ in 0..128 {
            let report = board.run_boot(8).unwrap();
            assert!(report.com1.is_empty(), "probe must not write COM1");
            retired += report.retired;
            assert_eq!(report.exit, PagedProbeExit::BudgetExhausted);
            let mut bytes = [0; 64];
            let count = channel.read_from_guest(&mut bytes);
            guest_hello.extend_from_slice(&bytes[..count]);
            if guest_hello.len() >= HELLO.len() {
                break;
            }
        }
        assert_eq!(
            guest_hello, HELLO,
            "guest CPU must emit the exact HELLO frame"
        );
        assert!(retired > 0, "the CPU must retire guest instructions");

        // Fragment both host frames over the UART byte stream and instruction quanta.
        for frame in [CAPABILITIES, TIME_SYNC] {
            for chunk in frame.chunks(5) {
                assert_eq!(channel.write_to_guest(chunk), chunk.len());
                let report = board.run_boot(16).unwrap();
                assert!(report.com1.is_empty(), "probe must not write COM1");
                assert_eq!(report.exit, PagedProbeExit::BudgetExhausted);
                retired += report.retired;
            }
        }

        let mut guest_output = Vec::new();
        let mut shutdown_injected = false;
        for _ in 0..512 {
            let report = board.run_boot(64).unwrap();
            assert!(report.com1.is_empty(), "probe must not write COM1");
            retired += report.retired;
            assert_eq!(report.exit, PagedProbeExit::BudgetExhausted);
            let mut bytes = [0; 64];
            let count = channel.read_from_guest(&mut bytes);
            guest_output.extend_from_slice(&bytes[..count]);
            if guest_output.ends_with(TIME_SYNC_ACK) {
                assert_eq!(
                    guest_output, TIME_SYNC_ACK,
                    "no unexpected guest frame before shutdown"
                );
                assert_eq!(
                    channel.write_to_guest(SHUTDOWN_REQUEST),
                    SHUTDOWN_REQUEST.len()
                );
                shutdown_injected = true;
                break;
            }
        }
        assert!(
            shutdown_injected,
            "guest did not emit TIME_SYNC_ACK before host shutdown request"
        );

        let mut halted = false;
        for _ in 0..512 {
            let report = board.run_boot(64).unwrap();
            assert!(report.com1.is_empty(), "probe must not write COM1");
            retired += report.retired;
            if report.exit == PagedProbeExit::Halted {
                halted = true;
            } else {
                assert_eq!(report.exit, PagedProbeExit::BudgetExhausted);
            }
            let mut bytes = [0; 64];
            let count = channel.read_from_guest(&mut bytes);
            guest_output.extend_from_slice(&bytes[..count]);
            if halted {
                break;
            }
        }
        assert!(halted, "probe did not reach HLT within bounded quanta");
        assert!(retired > 0, "the CPU must retire guest instructions");
        let mut expected_output = TIME_SYNC_ACK.to_vec();
        expected_output.extend_from_slice(SHUTDOWN_ACK);
        expected_output.extend_from_slice(SHUTDOWN_DONE);
        assert_eq!(
            guest_output, expected_output,
            "guest must emit exact ACK then DONE frames"
        );

        let mut stored = [0; 0x68];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(GUEST_DATA + 0x80), &mut stored)
            .unwrap();
        assert_eq!(
            &stored[..4],
            &4u32.to_le_bytes(),
            "valid CAPS acceptance flag"
        );
        assert_eq!(&stored[0x10..0x28], &CAPABILITIES[24..48]);
        assert_eq!(&stored[0x30..0x48], &TIME_SYNC[24..48]);
        assert_eq!(&stored[0x50..0x60], &TIME_SYNC_ACK[24..40]);
        assert_eq!(
            &stored[0x60..0x68],
            &SHUTDOWN_REQUEST[24..32],
            "guest stores validated shutdown timeout and reserved fields"
        );

        assert_eq!(
            channel.stats().rx_bytes_delivered,
            (CAPABILITIES.len() + TIME_SYNC.len() + SHUTDOWN_REQUEST.len()) as u64
        );
        assert_eq!(
            channel.stats().tx_bytes_accepted,
            (HELLO.len() + TIME_SYNC_ACK.len() + SHUTDOWN_ACK.len() + SHUTDOWN_DONE.len()) as u64
        );
        assert!(board.uart().received_byte().is_none());

        let after_halt = board.run_boot(16).unwrap();
        assert_eq!(after_halt.exit, PagedProbeExit::Halted);
        assert!(after_halt.com1.is_empty());
        let mut stale = [0; 64];
        assert_eq!(channel.read_from_guest(&mut stale), 0);
        assert_eq!(
            channel.stats().tx_bytes_accepted,
            (HELLO.len() + TIME_SYNC_ACK.len() + SHUTDOWN_ACK.len() + SHUTDOWN_DONE.len()) as u64
        );
    }

    /// S11-21: the board's loop cycle (`pump_uart_transmit`) pumps the agent channel and samples
    /// the COM2 line into INTIN3, with COM1 untouched. A byte the host queues reaches the guest's
    /// COM2 registers and raises the line; the guest's THR write reaches the host queue.
    #[test]
    fn the_board_cycle_pumps_the_agent_channel_and_routes_its_irq3_to_the_ioapic() {
        let config = FirmwareBoardConfig {
            agent_channel: true,
            ..linux_config()
        };
        let mut board = load_firmware_image(&minor19_image(&[0xf4]), &config).unwrap();
        assert!(board.enable_pit_ioapic_irq());
        assert!(board.enable_uart_ioapic_irq4());
        let channel = board.agent_channel().expect("the channel handle");
        let source = board.uart_ioapic_source().expect("the UART source");
        let dword = |board: &mut LoadedFirmwareBoard, address: u64, value: u64| {
            board
                .bus_mut()
                .write_physical(
                    GuestPhysicalAddress::new(address),
                    AccessWidth::Dword,
                    value,
                    |_| {},
                )
                .unwrap();
        };
        // The guest enables its Local APIC and routes INTIN3 (IOREGSEL 0x16) to vector 0x63 as an
        // edge, then enables the receive interrupt of COM2 (IER bit 0, MCR OUT2).
        dword(&mut board, crate::LOCAL_APIC_MMIO_BASE + 0xf0, 0x1ff);
        dword(&mut board, crate::IO_APIC_MMIO_BASE, 0x16);
        dword(&mut board, crate::IO_APIC_MMIO_BASE + 0x10, 0x63);
        for (port, value) in [(0x2fbu16, 0x03u8), (0x2fc, 0x08), (0x2f9, 0x01)] {
            out_ok(&mut board, port, value);
        }
        assert_eq!(board.lapic.pending(), None);
        // Host to guest: the byte is in COM2's RBR; the loop cycle presents the line to INTIN3.
        assert_eq!(channel.write_to_guest(b"R"), 1);
        assert_eq!(board.lapic.pending(), None);
        board.pump_uart_transmit(0);
        assert_eq!(source.com2_edges(), 1);
        assert_eq!(source.uart_edges(), 0);
        assert_eq!(board.lapic.acknowledge(), Some(0x63));
        assert_eq!(inb(&mut board, 0x2f8), Ok(u32::from(b'R')));
        // Guest to host: a THR write is moved to the host queue by the same cycle, without any
        // host call that would pump by itself.
        for (port, value) in [(0x2fbu16, 0x83u8), (0x2f8, 1), (0x2f9, 0), (0x2fb, 3)] {
            out_ok(&mut board, port, value);
        }
        out_ok(&mut board, 0x2f8, b'T');
        assert!(channel.holding_occupied());
        assert_eq!(channel.stats().tx_bytes_accepted, 0);
        board.pump_uart_transmit(0);
        assert!(!channel.holding_occupied());
        assert_eq!(channel.stats().tx_bytes_accepted, 1);
        // COM1 saw nothing of this.
        assert!(board.com1_log.bytes.is_empty());
    }

    /// S11-21: the parallel loops do not pump the agent channel, so `thread_parts` refuses a board
    /// that has it instead of running with a dead COM2.
    #[test]
    fn thread_parts_refuses_a_board_with_the_agent_channel() {
        let mut board = load_firmware_image(
            &minor19_image(&[0xf4]),
            &FirmwareBoardConfig {
                agent_channel: true,
                ..linux_config()
            },
        )
        .unwrap();
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        assert_eq!(
            board.thread_parts().err(),
            Some(FirmwareBoardError::Config(
                "quantum parts: the agent channel (COM2) is not pumped by shared quanta"
            ))
        );
    }

    // ---- S4-37a3: PIT port tick on 0x42 and 0x61 in run_boot (ISSUE-067) ----

    /// `MOV DX,port; IN AL,DX x count` for each step, then `HLT`. The paged probe
    /// has no compare and no jump (FIRMWARE_BOOT.md 7), so a wait on the PIT is a
    /// straight run of byte reads; a counter wait loop cannot run on the board.
    fn pit_reads_image(steps: &[(u16, usize)]) -> Vec<u8> {
        let mut code = Vec::new();
        for &(port, count) in steps {
            let [lo, hi] = port.to_le_bytes();
            code.extend([0x66, 0xba, lo, hi]);
            code.extend(std::iter::repeat_n(0xec, count));
        }
        code.push(0xf4);
        minor2_image(&code)
    }

    /// Host programming of channel 2: gate high, MSB-only mode 0, reload `0x1000`.
    /// Host writes never tick.
    fn program_channel_2(board: &mut LoadedFirmwareBoard) {
        outb(board, 0x61, 0x01).unwrap();
        outb(board, 0x43, 0xA0).unwrap();
        outb(board, 0x42, 0x10).unwrap();
    }

    #[test]
    fn n_guest_reads_of_pit_counter_0x42_move_the_clock_by_n_microseconds() {
        let mut board =
            load_firmware_image(&pit_reads_image(&[(0x42, 3)]), &linux_config()).unwrap();
        program_channel_2(&mut board);
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 5, "MOV, 3 x IN, HLT");
        assert_eq!(board.pit.as_ref().unwrap().counter_port_reads(), 3);
        assert_eq!(board.pit.as_ref().unwrap().port_b_reads(), 0);
        assert_eq!(report.rdtsc_reads, Some(0));
        assert_eq!(report.pit_port_b_reads, Some(0));
        assert_eq!(report.pit_counter_port_reads, Some(3));
        assert_eq!(report.virtual_ns, 5 + 3 * 1_000);
        assert_eq!(board.clock().now_ns(), report.virtual_ns);
    }

    #[test]
    fn guest_reads_of_0x61_and_0x42_both_tick_the_clock_in_run_boot() {
        let mut board =
            load_firmware_image(&pit_reads_image(&[(0x61, 2), (0x42, 3)]), &linux_config())
                .unwrap();
        program_channel_2(&mut board);
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 8, "2 x MOV, 5 x IN, HLT");
        assert_eq!(board.pit.as_ref().unwrap().port_b_reads(), 2);
        assert_eq!(board.pit.as_ref().unwrap().counter_port_reads(), 3);
        assert_eq!(report.rdtsc_reads, Some(0));
        assert_eq!(report.pit_port_b_reads, Some(2));
        assert_eq!(report.pit_counter_port_reads, Some(3));
        assert_eq!(report.virtual_ns, 8 + 5 * 1_000);
    }

    #[test]
    fn a_guest_sees_the_pit_counter_move_because_each_0x42_read_ticks_the_clock() {
        // Reload 0x1000, MSB only. 300 reads: the last one is sampled at
        // 300 ns + 299 us = 299 300 ns = 357 PIT ticks, count 4096 - 357 = 0x0E9B.
        let image = pit_reads_image(&[(0x42, 300)]);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        program_channel_2(&mut board);
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.virtual_ns, report.retired + 300 * 1_000);
        assert_eq!(board.state().gpr[0] & 0xff, 0x0E, "AL: the counter moved");
    }

    #[test]
    fn without_the_0x42_tick_the_same_guest_sees_a_frozen_counter() {
        // Injection (test only): the tick on 0x42 is off, the one on 0x61 stays.
        let image = pit_reads_image(&[(0x42, 300)]);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        board.pit.as_ref().unwrap().set_counter_port_tick(false);
        program_channel_2(&mut board);
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(board.pit.as_ref().unwrap().counter_port_reads(), 0);
        assert_eq!(
            report.virtual_ns, report.retired,
            "only instructions moved time"
        );
        assert_eq!(
            board.state().gpr[0] & 0xff,
            0x10,
            "AL: the counter stood still"
        );
        // The tick on 0x61 is independent of the injection.
        let mut board =
            load_firmware_image(&pit_reads_image(&[(0x61, 4)]), &linux_config()).unwrap();
        board.pit.as_ref().unwrap().set_counter_port_tick(false);
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.virtual_ns, report.retired + 4 * 1_000);
    }

    #[test]
    fn host_pit_reads_through_bus_mut_do_not_move_the_clock_or_leak_into_a_run() {
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &linux_config()).unwrap();
        program_channel_2(&mut board);
        for _ in 0..2 {
            inb(&mut board, 0x42).unwrap();
            inb(&mut board, 0x61).unwrap();
        }
        assert_eq!(board.clock().now_ns(), 0, "host reads never move the clock");
        // The queued host ticks are dropped when the run starts: only the HLT counts.
        let report = board.run_boot(10).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.virtual_ns, 1);
        assert_eq!(board.clock().now_ns(), 1);
    }

    #[test]
    fn the_pit_ioapic_irq_source_exists_only_with_the_linux_profile_pit() {
        // S4-38L8c: no PIT, no source; the board's own source stays the empty one.
        assert!(load(&hlt_image()).pit_ioapic_irq_source().is_none());
        assert!(linux_board().pit_ioapic_irq_source().is_some());
    }

    #[test]
    fn pit_ports_stay_unmapped_without_the_profile_and_a_guest_0x42_read_is_a_bus_error() {
        let image = pit_reads_image(&[(0x42, 1)]);
        let mut board = load_firmware_image(&image, &tables_config()).unwrap();
        assert!(board.pit.is_none());
        let report = board.run_boot(100).unwrap();
        assert!(
            matches!(report.exit, PagedProbeExit::PortIo(_)),
            "{:?}",
            report.exit
        );
        assert_eq!(
            report.virtual_ns, report.retired,
            "no tick without the profile"
        );
    }

    // ---- S4-37a6b: RDTSC as a time port on the board (Linux profile) ----

    /// `n` bare `RDTSC` (`0F 31`), then `HLT`. The base probe has no compare and
    /// no jump, so a `udelay`-style wait is a straight run of reads.
    fn rdtsc_image(n: usize) -> Vec<u8> {
        let mut code: Vec<u8> = std::iter::repeat_n([0x0f, 0x31], n).flatten().collect();
        code.push(0xf4);
        minor2_image(&code)
    }

    fn edx_eax(board: &LoadedFirmwareBoard) -> u64 {
        let gpr = &board.state().gpr;
        ((gpr[Register::Rdx as usize] & 0xffff_ffff) << 32) | (gpr[0] & 0xffff_ffff)
    }

    #[test]
    fn rdtsc_returns_floor_now_times_tsc_hz_and_each_rdtsc_ticks_one_microsecond() {
        // IN AL,imm8 (E4) is not decoded: port 0x42 is read through DX.
        // RDTSC; MOV DX,0x42; IN AL,DX; RDTSC; HLT. The huge tsc_hz makes EDX
        // non-zero; 2003 * hz mod 1e9 = 900_001_981 (fraction 0.9), so floor and
        // round differ.
        let hz = 10_000_000_000_449_327u64;
        let config = FirmwareBoardConfig {
            tsc_hz: hz,
            ..linux_config()
        };
        let image = minor2_image(&[0x0f, 0x31, 0x66, 0xba, 0x42, 0x00, 0xec, 0x0f, 0x31, 0xf4]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        program_channel_2(&mut board);
        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 5, "RDTSC, MOV, IN, RDTSC, HLT");
        // Before the second RDTSC: 1 ns (RDTSC) + 1 us (its tick) + 2 ns (MOV, IN)
        // + 1 us (PIT tick on 0x42).
        let at_second_rdtsc = 1 + 1_000 + 2 + 1_000;
        assert_eq!(at_second_rdtsc, 2_003);
        // floor(2003 * 10_000_000_000_449_327 / 1e9) = 20_030_000_000 (round: ...001).
        let expected = 20_030_000_000u64;
        assert!(expected > u64::from(u32::MAX), "EDX is exercised");
        assert_eq!(edx_eax(&board), expected);
        // Then: the second RDTSC (1 ns + 1 us tick) and HLT (1 ns).
        assert_eq!(report.virtual_ns, at_second_rdtsc + 1 + 1_000 + 1);
        assert_eq!(report.virtual_ns, 5 + 2 * 1_000 + 1_000);
        assert_eq!(board.clock().now_ns(), report.virtual_ns);
    }

    #[test]
    fn a_hundred_rdtsc_take_about_a_hundred_microseconds_of_virtual_time() {
        let mut board = load_firmware_image(&rdtsc_image(100), &linux_config()).unwrap();
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 101);
        assert_eq!(report.rdtsc_reads, Some(100));
        assert_eq!(report.rdtsc_reads_by_cpl, Some([100, 0, 0, 0]));
        assert_eq!(report.pit_port_b_reads, Some(0));
        assert_eq!(report.pit_counter_port_reads, Some(0));
        assert_eq!(report.virtual_ns, 100 * 1_000 + 101);
        // The 100th RDTSC saw 99 earlier (1 ns + 1 us) steps; tsc_hz is 1 GHz.
        assert_eq!(edx_eax(&board), 99 * 1_001);
    }

    #[test]
    fn without_the_rdtsc_tick_the_same_guest_sees_time_only_from_instructions() {
        let mut board = load_firmware_image(&rdtsc_image(100), &linux_config()).unwrap();
        board.suppress_rdtsc_tick = true;
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.virtual_ns, 101, "100 us less than with the tick");
        assert_eq!(edx_eax(&board), 99);
    }

    #[test]
    fn rdtsc_without_the_linux_profile_counts_time_only_in_the_firmware_boot_run() {
        let mut board = load_firmware_image(&rdtsc_image(2), &tables_config()).unwrap();
        assert!(board.rdtsc_tick.is_none());
        assert!(!board.has_linux_profile());
        let raw = board.run(100, || false, |_| {});
        assert_eq!(raw.exit, PagedProbeExit::Unsupported { opcode: 0x31 });
        assert_eq!(raw.instructions_executed, 0);
        assert_eq!(board.clock().now_ns(), 0);

        let report = board.run_boot(100).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 3, "RDTSC, RDTSC, HLT");
        assert_eq!(report.virtual_ns, 3, "one ns per retired instruction");
        assert_eq!(edx_eax(&board), 1, "second RDTSC after one retirement");
        assert_eq!(report.rdtsc_reads, None);
        assert_eq!(report.rdtsc_reads_by_cpl, None);
        assert_eq!(report.pit_port_b_reads, None);
        assert_eq!(report.pit_counter_port_reads, None);
    }

    #[test]
    fn a_single_run_quantum_does_not_apply_the_rdtsc_tick() {
        let mut board = load_firmware_image(&rdtsc_image(2), &linux_config()).unwrap();
        let report = board.run(10, || false, |_| {});
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.instructions_executed, 3);
        assert_eq!(board.clock().now_ns(), 0, "only run_boot moves the clock");
        // Both RDTSC read the clock as of the quantum boundary.
        assert_eq!(edx_eax(&board), 0);
    }

    // ---- S4-37a4: LAPIC shared timer on the board clock (Linux profile) ----

    const TMICT: u64 = 0x380;
    const TMCCT: u64 = 0x390;
    const TM_LVT: u64 = 0x320;
    const TM_DIVIDE: u64 = 0x3e0;
    /// Count of the LAPIC timer in the tests: 1 000 000, divided by one.
    const TM_INITIAL: u64 = 1_000_000;

    fn apic_read(board: &mut LoadedFirmwareBoard, offset: u64) -> Result<u64, BusAccessError> {
        board.bus_mut().read_physical(
            GuestPhysicalAddress::new(LOCAL_APIC_MMIO_BASE + offset),
            AccessWidth::Dword,
        )
    }

    fn apic_write(
        board: &mut LoadedFirmwareBoard,
        offset: u64,
        value: u64,
    ) -> Result<(), BusAccessError> {
        board.bus_mut().write_physical(
            GuestPhysicalAddress::new(LOCAL_APIC_MMIO_BASE + offset),
            AccessWidth::Dword,
            value,
            |_| {},
        )
    }

    /// Divide by one, then arm the timer; the LVT stays masked (reset value).
    fn arm_apic_timer(board: &mut LoadedFirmwareBoard) {
        apic_write(board, TM_DIVIDE, 0xb).unwrap();
        apic_write(board, TMICT, TM_INITIAL).unwrap();
    }

    fn pm_tmr_host_read(board: &mut LoadedFirmwareBoard) -> u32 {
        board
            .bus_mut()
            .read_port(io_port(ACPI_PM_TMR_BLK), AccessWidth::Dword)
            .unwrap()
    }

    #[test]
    fn linux_profile_lapic_has_a_timer_that_counts_with_the_board_clock() {
        let mut board = linux_board();
        assert!(board.local_apic().has_timer());
        assert_eq!(apic_read(&mut board, TMCCT), Ok(0), "not armed yet");
        arm_apic_timer(&mut board);
        assert_eq!(apic_read(&mut board, TMICT), Ok(TM_INITIAL));
        assert_eq!(apic_read(&mut board, TMCCT), Ok(TM_INITIAL));
        // 100 MHz: 10 ns per count.
        board.advance_time_ns(100_000).unwrap();
        assert_eq!(apic_read(&mut board, TMCCT), Ok(TM_INITIAL - 10_000));
        board.advance_time_ns(900_000).unwrap();
        assert_eq!(apic_read(&mut board, TMCCT), Ok(TM_INITIAL - 100_000));
        // The device never moves the clock itself.
        assert_eq!(board.clock().now_ns(), 1_000_000);
        for _ in 0..3 {
            apic_read(&mut board, TMCCT).unwrap();
        }
        assert_eq!(board.clock().now_ns(), 1_000_000);
    }

    #[test]
    fn linux_profile_tmcct_pm_tmr_and_pit_move_by_the_same_board_clock() {
        let mut board = linux_board();
        arm_apic_timer(&mut board);
        let pit0 = pit_ch0_program_and_read(&mut board);
        let (tm0, pm0) = (
            apic_read(&mut board, TMCCT).unwrap(),
            pm_tmr_host_read(&mut board),
        );
        assert_eq!((tm0, pm0), (TM_INITIAL, 0));
        let mut previous = (pit0, tm0, pm0);
        // Three steps, the reads interleaved; each step is read in a different order.
        for (step, delta_ns) in [1_000_000u64, 2_000_000, 500_000].into_iter().enumerate() {
            board.advance_time_ns(delta_ns).unwrap();
            let (pit, tm, pm) = match step {
                0 => {
                    let tm = apic_read(&mut board, TMCCT).unwrap();
                    let pm = pm_tmr_host_read(&mut board);
                    (pit_ch0_read(&mut board), tm, pm)
                }
                1 => {
                    let pm = pm_tmr_host_read(&mut board);
                    let pit = pit_ch0_read(&mut board);
                    (pit, apic_read(&mut board, TMCCT).unwrap(), pm)
                }
                _ => {
                    let pit = pit_ch0_read(&mut board);
                    let tm = apic_read(&mut board, TMCCT).unwrap();
                    (pit, tm, pm_tmr_host_read(&mut board))
                }
            };
            let total = board.clock().now_ns();
            // Absolute values from the one clock: 100 MHz, 3.579545 MHz, 1.193182 MHz.
            assert_eq!(u64::from(tm0) - u64::from(tm), total / 10, "TMCCT {step}");
            assert_eq!(
                u64::from(pm),
                total * 3_579_545 / 1_000_000_000,
                "PM_TMR {step}"
            );
            assert_eq!(
                u64::from(pit0 - pit),
                total * 1_193_182 / 1_000_000_000,
                "PIT {step}"
            );
            // The Deltas of one step agree with the step length.
            assert_eq!(u64::from(previous.1 - tm), delta_ns / 10);
            assert!(u64::from(pm - previous.2).abs_diff(delta_ns * 3_579_545 / 1_000_000_000) <= 1);
            assert!(
                u64::from(previous.0 - pit).abs_diff(delta_ns * 1_193_182 / 1_000_000_000) <= 1
            );
            previous = (pit, tm, pm);
        }
    }

    #[test]
    fn linux_profile_tmcct_runs_with_a_masked_lvt_and_a_masked_expiry_raises_no_irq() {
        let mut board = linux_board();
        // The LVT Timer comes up masked (reset value) and stays so.
        assert_eq!(apic_read(&mut board, TM_LVT), Ok(0x1_0000));
        apic_write(&mut board, TM_LVT, 0x1_0040).unwrap();
        arm_apic_timer(&mut board);
        assert_eq!(
            board.local_apic().next_timer_deadline(),
            None,
            "a masked LVT has no interrupt deadline"
        );
        board.advance_time_ns(500_000).unwrap();
        assert_eq!(apic_read(&mut board, TMCCT), Ok(TM_INITIAL - 50_000));
        // Past the deadline (10 ms) the count is 0; nothing dispatched it yet.
        board.advance_time_ns(20_000_000).unwrap();
        assert_eq!(apic_read(&mut board, TMCCT), Ok(0));
        // A register write on a due timer dispatches the expiry first (ISSUE-840) instead of
        // rejecting the write. The masked LVT raises no interrupt.
        apic_write(&mut board, TM_LVT, 0x1_0040).unwrap();
        apic_write(&mut board, TMICT, 0xb).unwrap();
        apic_write(&mut board, TM_DIVIDE, 0xb).unwrap();
        for bank in 0..8 {
            assert_eq!(
                apic_read(&mut board, 0x200 + 0x10 * bank),
                Ok(0),
                "IRR {bank}"
            );
        }
        assert_eq!(board.local_apic().dispatch_timer(), Ok(false));
    }

    #[test]
    fn without_the_linux_profile_the_lapic_has_no_timer_as_before() {
        for config in [pm_config(), tables_config(), tables_config_with_ecam()] {
            let mut board = load_firmware_image(&minor2_image(&[0xf4]), &config).unwrap();
            assert!(!board.local_apic().has_timer());
            for offset in [TM_LVT, TMICT, TMCCT, TM_DIVIDE] {
                assert!(
                    matches!(
                        apic_read(&mut board, offset),
                        Err(BusAccessError::Device {
                            device_index: DEV_LAPIC,
                            source: DeviceError::UnknownOffset
                        })
                    ),
                    "read {offset:#x}"
                );
            }
            assert!(matches!(
                apic_write(&mut board, TMICT, 1),
                Err(BusAccessError::Device {
                    source: DeviceError::UnknownOffset,
                    ..
                })
            ));
            // The rest of the LAPIC answers as before.
            assert_eq!(apic_read(&mut board, 0x30), Ok(0x0004_0014));
            assert_eq!(apic_read(&mut board, 0xf0), Ok(0xff));
        }
    }

    #[test]
    fn linux_profile_lapic_timer_on_a_foreign_clock_stands_still() {
        // Injection (test only): the timer observes a clock the board never advances.
        let foreign = VirtualClockHandle::new(1_000_000_000).unwrap();
        let mut board = load_firmware_image_inner(
            &minor2_image(&[0xf4]),
            &linux_config(),
            PciEcam::new(),
            None,
            Some(foreign),
        )
        .unwrap();
        assert!(board.local_apic().has_timer());
        arm_apic_timer(&mut board);
        board.advance_time_ns(1_000_000).unwrap();
        assert_eq!(
            apic_read(&mut board, TMCCT),
            Ok(TM_INITIAL),
            "the counter must not move"
        );
        // The same sequence on the board clock does move (first test).
    }

    /// `MOV DX,0x608` + `IN AL,DX` x `pm`; `MOV DX,0x61` + `IN` x `b`; `MOV DX,0x42`
    /// + `IN` x `c`; `HLT`. The paged probe has no compare and no jump, and its
    /// only memory read is the qword `MOV RAX,[RBX]`, which the dword-only LAPIC
    /// registers reject; the guest therefore only ticks the clock and the host reads
    /// TMCCT around the run.
    fn tick_guest_image(pm: usize, b: usize, c: usize) -> Vec<u8> {
        let mut code = Vec::new();
        for (port, count) in [(ACPI_PM_TMR_BLK, pm), (0x61, b), (0x42, c)] {
            let [lo, hi] = port.to_le_bytes();
            code.extend([0x66, 0xba, lo, hi]);
            code.extend(std::iter::repeat_n(0xec, count));
        }
        code.push(0xf4);
        minor2_image(&code)
    }

    #[test]
    fn run_boot_port_ticks_of_pm_tmr_and_the_pit_reach_tmcct() {
        let mut board =
            load_firmware_image(&tick_guest_image(40, 20, 20), &linux_config()).unwrap();
        arm_apic_timer(&mut board);
        program_channel_2(&mut board);
        assert_eq!(apic_read(&mut board, TMCCT), Ok(TM_INITIAL));
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        // 3 x MOV DX, 80 x IN, HLT.
        assert_eq!(report.retired, 3 + 80 + 1);
        assert_eq!(report.virtual_ns, report.retired + 80 * 1_000);
        // 80 us of ticks plus the retired instructions, 100 MHz.
        assert_eq!(
            apic_read(&mut board, TMCCT),
            Ok(TM_INITIAL - report.virtual_ns / 10)
        );
        assert!(report.virtual_ns / 10 >= 8_000);
        // The timer did not move the clock itself.
        assert_eq!(board.clock().now_ns(), report.virtual_ns);
        // The same elapsed time shows on the PM timer.
        assert_eq!(
            u64::from(pm_tmr_host_read(&mut board)),
            report.virtual_ns * 3_579_545 / 1_000_000_000
        );
    }

    #[test]
    fn run_boot_leaves_tmcct_frozen_when_the_timer_is_on_a_foreign_clock() {
        let foreign = VirtualClockHandle::new(1_000_000_000).unwrap();
        let mut board = load_firmware_image_inner(
            &tick_guest_image(40, 20, 20),
            &linux_config(),
            PciEcam::new(),
            None,
            Some(foreign),
        )
        .unwrap();
        arm_apic_timer(&mut board);
        program_channel_2(&mut board);
        let report = board.run_boot(1_000).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert!(report.virtual_ns > 80_000, "the board clock moved");
        assert_eq!(apic_read(&mut board, TMCCT), Ok(TM_INITIAL));
    }

    #[test]
    fn opt_in_refuses_foreign_timer_clock() {
        // S4-23j: a PIT or LAPIC timer on a clock of its own would have deadlines in another time
        // domain than the owner's quantum cut; the owner is refused and the board stays as it was.
        for (pit_clock, apic_clock) in [
            (Some(VirtualClockHandle::new(1_000_000_000).unwrap()), None),
            (None, Some(VirtualClockHandle::new(1_000_000_000).unwrap())),
        ] {
            let mut board = load_firmware_image_inner(
                &minor2_image(&[0xf4]),
                &linux_config(),
                PciEcam::new(),
                pit_clock,
                apic_clock,
            )
            .unwrap();
            assert!(matches!(
                board.enable_clock_owner(),
                Err(FirmwareBoardError::Config(text)) if text.contains("other than the board clock")
            ));
            assert!(!board.clock_owner_enabled());
            // The clock was not claimed: the standalone advance still works.
            board.advance_time_ns(7).unwrap();
            assert_eq!(board.clock().now_ns(), 7);
        }
    }

    #[test]
    fn opt_in_takes_the_clock_once_and_refuses_when_somebody_owns_it() {
        let mut board = linux_board();
        board.enable_clock_owner().unwrap();
        assert!(board.clock_owner_enabled());
        // A second call keeps the owner; the clock is claimed and only the owner moves it.
        board.enable_clock_owner().unwrap();
        assert_eq!(
            board.advance_time_ns(1),
            Err(FirmwareBoardError::Clock(
                VirtualClockError::ClockAlreadyOwned
            ))
        );
        // A clock somebody else already claimed is refused, nothing changes.
        let mut other = linux_board();
        let _foreign_owner = other.clock.claim_advancer().unwrap();
        assert_eq!(
            other.enable_clock_owner(),
            Err(FirmwareBoardError::Clock(
                VirtualClockError::ClockAlreadyOwned
            ))
        );
        assert!(!other.clock_owner_enabled());
    }

    #[test]
    fn idle_to_shows_every_vcpu_with_its_own_activity() {
        // S6-15: it used to show every application processor as waiting for SIPI.
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..linux_config()
        };
        let mut board = load_firmware_image(&smp_image(minor2_image(&[0xf4])), &config).unwrap();
        board.enable_clock_owner().unwrap();
        // The boot CPU halted with IF = 1, the application processor waits for SIPI: the clock
        // skips to the wake time.
        board.vcpus[BOOT_VCPU_INDEX].state.activity = Some(CpuActivity::Halted);
        board.vcpus[BOOT_VCPU_INDEX].state.rflags |= 1 << 9;
        assert_eq!(board.idle_to(1000), Ok(1000));
        assert_eq!(board.clock().now_ns(), 1000);
        // An application processor that runs is not idle time: nothing may be skipped.
        board.vcpus[1].state.activity = Some(CpuActivity::Running);
        assert_eq!(
            board.idle_to(2000),
            Err(FirmwareBoardError::Config(
                "clock owner: the idle step did not reach the wake time"
            ))
        );
        assert_eq!(board.clock().now_ns(), 1000);
        // The same processor halted with IF = 0 and no timer does not hold the skip back.
        board.vcpus[1].state.activity = Some(CpuActivity::Halted);
        assert_eq!(board.idle_to(2000), Ok(1000));
        assert_eq!(board.clock().now_ns(), 2000);
    }

    #[test]
    fn a_guest_cannot_read_lapic_mmio_through_the_paged_probe_yet() {
        // Observation: the memory path of the paged probe is RAM only (and only
        // the qword MOV RAX,[RBX]); a guest read of TMCCT stops at the MMIO
        // region before any device is touched. Guest MMIO is S4-38 / a6 work.
        let image = minor2_image(&[0x48, 0x8b, 0x03, 0xf4]);
        let mut board = load_firmware_image(&image, &linux_config()).unwrap();
        arm_apic_timer(&mut board);
        board.state_mut().gpr[Register::Rbx as usize] = LOCAL_APIC_MMIO_BASE + TMCCT;
        let report = board.run_boot(10).unwrap();
        assert!(
            matches!(
                report.memory_error,
                Some(TrackedAccessError::OperandPhysical {
                    source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Mmio),
                    ..
                })
            ),
            "{:?}",
            report.memory_error
        );
        assert_eq!(
            apic_read(&mut board, TMCCT),
            Ok(TM_INITIAL - report.virtual_ns / 10)
        );
    }

    // ---- S4-37L4: board refactor golden (values taken before the refactor) ----

    /// Every optional device and the Linux profile at once, on 512 MiB.
    fn golden_full_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            ram_bytes: 512 << 20,
            second_screen: true,
            nvme: vec![NvmeConfig::default()],
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            linux_profile: true,
            ..reference_config()
        }
    }

    const GOLDEN_FULL_HANDOFF_HEX: &str = concat!(
        "4f4448414e444f4601000200a000000090040000ff227302000000000100000000ca9a3b000000000100000000000000",
        "a00000001200000020000000e00200000900000030000000101112131415161718191a1b1c1d1e1f0700000000000000",
        "4f442d303030310000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        "000000000000000000000000000000000100000000000000000000000000000000000e0000000000ffffffff00000000",
        "0b0000000000000000000e000000000000f0000000000000ffffffff000000000c0000000000000000f00e0000000000",
        "0010000000000000ffffffff00000000010000000000000000000f00000000000000010000000000ffffffff00000000",
        "070000000000000000001000000000000000010000000000ffffffff0000000008000000000000000000110000000000",
        "0000040000000000ffffffff000000000100000000000000000015000000000000000b0000000000ffffffff00000000",
        "090000000000000000002000000000000000400000000000ffffffff000000000a000000000000000000600000000000",
        "00d0120000000000ffffffff00000000010000000000000000d072000000000000308d1f00000000ffffffff00000000",
        "0600000001000000000000f400000000000040020000000003000000000000000600000000000000000000f800000000",
        "000040020000000003000000000000000300000000000000000000fc0000000000100000000000000300000000000000",
        "0300000000000000001000fc00000000002000000000000007000000000000000300000000000000000010fc00000000",
        "0000100000000000060000000000000003000000000000000000c0fe0000000000100000000000000200000000000000",
        "03000000000000000000e0fe000000000010000000000000010000000000000004000000000000000000c0ff00000000",
        "0000400000000000ffffffff000000000100000003000000f80300000000000008000000000000000400000000000000",
        "0100000000000000000000000000000002000000010000000000e0fe000000000010000000000000ffffffff00000000",
        "0000000000000000000000000000000003000000010000000000c0fe000000000010000000000000ffffffff00000000",
        "000000000000000000000000000000000400000001000000000000fc000000000010000000000000ffffffff00000000",
        "00000000000000000000000000000000050000000000000000000000000000000000000000000000ffffffff00000000",
        "00000000000000000000000000000000060000000000000000000000000000000000000000000000ffffffff00000000",
        "000000000000000000000000000000000700000001000000000010fc000000000000100000000000ffffffff00000000",
        "000000000000000000000000000000000800000001000000001000fc000000000020000000000000ffffffff00000000",
        "000000000000000000000000000000000900000003000000000600000000000010000000000000000900000003000000",
        "0006040608060c060605000000000000"
    );

    #[test]
    fn board_refactor_golden_handoff_manifest_hash_tables_and_entry_state() {
        let config = golden_full_config();
        let mut board = load_firmware_image(&minor2_image(&[0xf4]), &config).unwrap();
        assert_eq!(hex(board.handoff_block()), GOLDEN_FULL_HANDOFF_HEX);
        assert_eq!(
            hex(&config.acpi_manifest_hash().unwrap()),
            "e0a4281a967d6e6fe2ed939210ec74a66ee718baa63aa4d761e434d34945e9ee"
        );
        assert_eq!(
            hex(&tables_config_with_ecam().acpi_manifest_hash().unwrap()),
            "2bd690ae0817705b1b128675f9628dd7212fee74ab97c88da3599a1ae8e398f2"
        );
        assert_eq!(board.boot_page_table_bytes(), 0x12d000);
        assert_eq!(board.cr3(), 0x0060_0000);
        let mut tables = vec![0u8; board.boot_page_table_bytes() as usize];
        let cr3 = board.cr3();
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(cr3), &mut tables)
            .unwrap();
        assert_eq!(crc32_ieee(&[&tables]), 0x7d9e_71ea);
        let mut shadow = vec![0u8; FIRMWARE_IMAGE_BYTES];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(FIRMWARE_LINK_BASE), &mut shadow)
            .unwrap();
        assert_eq!(crc32_ieee(&[&shadow]), 0x161a_397f);
        let state = board.state();
        assert_eq!(state.rip, 0x0020_0040);
        assert_eq!(state.gpr[Register::Rsp as usize], 0x0015_0000);
        assert_eq!(state.gpr[Register::Rdi as usize], 0x0010_0000);
        assert_eq!(state.cr3, None);
        assert_eq!(state.cr0, Some(0x8001_0033));
        assert_eq!(state.cr4, Some(0x20));
    }

    // ---- S4-38L3: the set's final exit expressed as a probe exit ----

    #[test]
    fn cpuid_divergence_is_a_stop_of_the_board_told_apart_by_its_leaf() {
        assert_eq!(
            set_exit_to_probe_exit(PagedCpl0SetExit::CpuidDivergence { leaf: 1 }),
            Ok((
                PagedProbeExit::Stopped,
                "CpuidDivergence { leaf: 1 }".to_string()
            ))
        );
    }

    #[test]
    fn user_entry_is_a_stop_of_the_board_with_its_frame_in_the_detail_not_an_error() {
        let entry = IretqUserEntry {
            rip: 0x0000_7fff_0000_1000,
            cs: 0x33,
            rflags: 0x246,
            rsp: 0x0000_7fff_ffff_f000,
            ss: 0x2b,
        };
        let exit = PagedCpl0SetExit::UserEntry(entry);
        assert_eq!(
            set_exit_to_probe_exit(exit),
            Ok((PagedProbeExit::Stopped, format!("UserEntry({entry:?})")))
        );
        // The stop never resumes, whatever budget is left.
        assert!(!resumes_set_exit(
            &PagedCpl0SetExit::UserEntry(entry),
            false,
            5,
            1
        ));
    }

    #[test]
    fn firmware_nvme_doorbells_complete_admin_and_read_dma_before_the_next_load() {
        const ASQ: u64 = 0x0700_0000;
        const IDENTIFY: u64 = 0x0700_2000;
        const IO_SQ: u64 = 0x0700_3000;
        const IO_CQ: u64 = 0x0700_4000;
        const DATA: u64 = 0x0700_5000;
        let code = [
            0xb8, 0, 0x10, 0, 0xfc, // mov eax,0xfc001000 (NVMe MMIO)
            0xb9, 3, 0, 3, 0, // mov ecx,0x00030003
            0x89, 0x48, 0x24, // mov [rax+AQA],ecx
            0xb9, 0, 0, 0, 7, // mov ecx,ASQ
            0x89, 0x48, 0x28, // mov [rax+ASQ.low],ecx
            0xb9, 0, 0x10, 0, 7, // mov ecx,ACQ
            0x89, 0x48, 0x30, // mov [rax+ACQ.low],ecx
            0xb9, 1, 0, 0x46, 0, // mov ecx,0x00460001
            0x89, 0x48, 0x14, // mov [rax+CC],ecx
            0x8b, 0x50, 0x1c, // mov edx,[rax+CSTS]
            0xb9, 3, 0, 0, 0, // mov ecx,3
            0x89, 0x88, 0, 0x10, 0, 0, // mov [rax+admin SQ tail],ecx
            0xbe, 0, 0x10, 0, 7, // mov esi,ACQ
            0x8b, 0x7e, 0x2c, // mov edi,[rsi+2*16+12] (last admin CQE)
            0xb9, 1, 0, 0, 0, // mov ecx,1
            0x89, 0x88, 8, 0x10, 0, 0, // mov [rax+I/O SQ tail],ecx
            0xbe, 0, 0x40, 0, 7, // mov esi,IO_CQ
            0x8b, 0x4e, 0x0c, // mov ecx,[rsi+12] (first I/O CQE)
            0xf4,
        ];
        let config = FirmwareBoardConfig {
            nvme: vec![NvmeConfig::default()],
            ..FirmwareBoardConfig::default()
        };
        let image = test_image(&code, &[(0x2a, &1u16.to_le_bytes())]);
        let mut board = load_firmware_image(&image, &config).unwrap();
        let sector: Vec<u8> = (0..512).map(|index| (index % 251) as u8).collect();
        board
            .nvme()
            .unwrap()
            .attach_backend(Box::new(
                crate::nvme::InMemoryBackend::from_bytes(sector.clone()).unwrap(),
            ))
            .unwrap();
        for (at, opcode, cid, nsid, prp, cdw10, cdw11) in [
            (ASQ, 0x06, 0x10u16, 0u32, IDENTIFY, 1u32, 0u32),
            (ASQ + 64, 0x05, 0x20, 0, IO_CQ, 0x0003_0001, 1),
            (ASQ + 128, 0x01, 0x30, 0, IO_SQ, 0x0003_0001, 0x0001_0001),
            (IO_SQ, 0x02, 0x40, 1, DATA, 0, 0),
        ] {
            let mut command = [0; 64];
            command[0] = opcode;
            command[2..4].copy_from_slice(&cid.to_le_bytes());
            command[4..8].copy_from_slice(&nsid.to_le_bytes());
            command[24..32].copy_from_slice(&prp.to_le_bytes());
            command[40..44].copy_from_slice(&cdw10.to_le_bytes());
            command[44..48].copy_from_slice(&cdw11.to_le_bytes());
            board
                .bus_mut()
                .write_flat_bytes(GuestPhysicalAddress::new(at), &command, |_| {})
                .unwrap();
        }
        let report = board.run_boot(32).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 19);
        assert_eq!(report.quanta, 3, "both doorbells end the current quantum");
        let regs = &board.state().gpr;
        assert_eq!(regs[Register::Rdx as usize], 1);
        assert_eq!(regs[Register::Rdi as usize], 0x0001_0030);
        assert_eq!(regs[Register::Rcx as usize], 0x0001_0040);
        let mut identify = [0; 4096];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(IDENTIFY), &mut identify)
            .unwrap();
        assert_eq!(identify[77], 8, "Identify Controller MDTS");
        let mut data = [0; 512];
        board
            .bus_mut()
            .read_flat_bytes(GuestPhysicalAddress::new(DATA), &mut data)
            .unwrap();
        assert_eq!(data.as_slice(), sector);
    }

    #[test]
    fn firmware_display_mmio_commits_the_bound_device_and_publishes_a_frame() {
        let code = [
            0xb8, 0, 0, 0, 0xfc, // mov eax,0xfc000000
            0x8b, 0x10, // mov edx,[rax]
            0xb9, 0x80, 0x02, 0, 0, // mov ecx,640
            0x89, 0x48, 0x40, // mov [rax+0x40],ecx
            0xb9, 0xe0, 0x01, 0, 0, // mov ecx,480
            0x89, 0x48, 0x44, // mov [rax+0x44],ecx
            0xb9, 1, 0, 0, 0, // mov ecx,1
            0x89, 0x48, 0x48, // mov [rax+0x48],ecx
            0x89, 0x48, 0x4c, // mov [rax+0x4c],ecx
            0x89, 0x88, 0x80, 0, 0, 0,    // mov [rax+0x80],ecx
            0xf4, // hlt
        ];
        let mut board = load(&test_image(&code, &[]));
        let report = board.run_boot(32).unwrap();
        assert_eq!(report.exit, PagedProbeExit::Halted);
        assert_eq!(report.retired, 11);
        assert_eq!(board.state().gpr[Register::Rdx as usize], 0x4246_444f);
        let display = board.display();
        let mode = display.current_mode();
        assert_eq!((mode.width, mode.height, mode.stride), (640, 480, 2560));
        assert_eq!(display.frame_generation(), 1);
        assert!(display.has_current_frame());
    }

    #[test]
    fn firmware_display_mmio_rejects_a_wide_register_write_before_retirement() {
        let code = [
            0xb8, 0, 0, 0, 0xfc, // mov eax,0xfc000000
            0xb9, 1, 0, 0, 0, // mov ecx,1
            0x48, 0x89, 0x88, 0x80, 0, 0, 0,    // mov [rax+0x80],rcx
            0xf4, // hlt
        ];
        let mut board = load(&test_image(&code, &[]));
        let rip = board.state().rip;
        let report = board.run_boot(32).unwrap();
        assert!(
            matches!(report.exit, PagedProbeExit::Backend(_)),
            "unexpected report: {report:?}"
        );
        assert_eq!(report.retired, 2);
        assert_eq!(board.state().rip, rip + 10);
        assert_eq!(board.display().frame_generation(), 0);
        assert!(format!("{:?}", report.memory_error).contains("UnsupportedWidth"));
    }

    fn display_pci_test_profile_config() -> FirmwareBoardConfig {
        FirmwareBoardConfig {
            pci_ecam: true,
            display_enabled: true,
            ..FirmwareBoardConfig::default()
        }
    }

    fn display_pci_candidate_config(vcpu_count: usize) -> FirmwareBoardConfig {
        display_pci_candidate_config_with_nvme_count(vcpu_count, 2, true)
    }

    fn display_pci_candidate_config_with_nvme_count(
        vcpu_count: usize,
        nvme_count: usize,
        second_screen: bool,
    ) -> FirmwareBoardConfig {
        let mut nvme = Vec::new();
        for index in 0..nvme_count {
            let mut controller = NvmeConfig::default();
            if index != 0 {
                controller.serial[19] = b'0' + index as u8;
                controller.subsystem_uuid[15] ^= index as u8;
                controller.namespace_uuid[15] ^= index as u8;
            }
            nvme.push(controller);
        }
        FirmwareBoardConfig {
            nvme,
            nvme_pci: true,
            linux_profile: true,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            display_enabled: true,
            second_screen,
            vcpu_count,
            ..FirmwareBoardConfig::default()
        }
    }

    #[test]
    fn display_pci_candidate_accepts_single_screen_one_to_four_nvme_and_dual_lab_two() {
        for nvme_count in [1, 2, 3, 4] {
            for vcpu_count in [2, 4] {
                let config =
                    display_pci_candidate_config_with_nvme_count(vcpu_count, nvme_count, false);
                assert!(is_display_pci_candidate_config(&config));
                let image = test_image(&[0xF4], &[(0x2A, &HANDOFF_MINOR_MULTI_NVME.to_le_bytes())]);
                let mut board = load_firmware_image_inner_with_display_profile(
                    &image,
                    &config,
                    PciEcam::new(),
                    None,
                    None,
                    true,
                    true,
                )
                .unwrap();
                assert!(board.has_interleaved_display_pci_candidate());
                assert_eq!(board.nvme_extra.len(), nvme_count - 1);
                assert!(board.nvme.is_some(), "the system NVMe remains present");

                let pci_cfg = crate::pci_ecam::PCI_ECAM_BASE;
                let read_config = |board: &mut LoadedFirmwareBoard, slot: u64| {
                    board
                        .bus_mut()
                        .read_physical(
                            GuestPhysicalAddress::new(pci_cfg + (slot << 15)),
                            AccessWidth::Dword,
                        )
                        .unwrap()
                };
                assert_eq!(read_config(&mut board, 3), 0x0001_4F44, "display PCI ID");
                assert_eq!(
                    read_config(&mut board, u64::from(NVME_PCI_SLOT)),
                    0x0008_D1A6
                );
                for extra in 0..3 {
                    let expected = if extra + 1 < nvme_count {
                        0x0008_D1A6
                    } else {
                        0xFFFF_FFFF
                    };
                    assert_eq!(
                        read_config(&mut board, EXTRA_NVME_PCI_SLOTS[extra]),
                        expected
                    );
                }
                assert!(
                    board.display_pci.is_some(),
                    "primary GOP display is registered"
                );
                assert!(!board.can_use_turbo_quantum());
                board.enable_clock_owner().unwrap();
                board.set_execution_mode(crate::ExecutionMode::Interleaved);
                assert!(board.windows_interleaved_quantum_parts().is_ok());
                board.set_execution_mode(crate::ExecutionMode::Parallel);
                assert!(board.windows_thread_parts().is_ok());
                assert!(board.thread_parts().is_err());
            }
        }
        let single_screen = display_pci_candidate_config_with_nvme_count(2, 1, false);
        let old_image = test_image(&[0xF4], &[(0x2A, &HANDOFF_MINOR_COM2.to_le_bytes())]);
        assert!(
            load_firmware_image_inner_with_display_profile(
                &old_image,
                &single_screen,
                PciEcam::new(),
                None,
                None,
                true,
                true,
            )
            .is_err()
        );
        for nvme_count in [0, 5] {
            assert!(!is_display_pci_candidate_config(
                &display_pci_candidate_config_with_nvme_count(2, nvme_count, false)
            ));
        }
        for vcpu_count in [2, 4] {
            assert!(is_display_pci_candidate_config(
                &display_pci_candidate_config(vcpu_count)
            ));
        }
        for nvme_count in [1, 3, 4] {
            assert!(!is_display_pci_candidate_config(
                &display_pci_candidate_config_with_nvme_count(2, nvme_count, true)
            ));
        }
        for invalid in [1, 3, 5] {
            assert!(!is_display_pci_candidate_config(
                &display_pci_candidate_config(invalid)
            ));
        }
        let mut config = display_pci_candidate_config(2);
        config.pci_ecam = false;
        assert!(!is_display_pci_candidate_config(&config));
        let mut config = display_pci_candidate_config(2);
        config.second_screen = false;
        assert!(is_display_pci_candidate_config(&config));
        let mut config = display_pci_candidate_config(2);
        config.linux_profile = false;
        assert!(!is_display_pci_candidate_config(&config));
        let mut config = display_pci_candidate_config(2);
        config.display_enabled = false;
        assert!(!is_display_pci_candidate_config(&config));
        let mut config = display_pci_candidate_config(2);
        config.nvme_pci = false;
        assert!(!is_display_pci_candidate_config(&config));
    }

    fn guest_store_ecam_dword(code: &mut Vec<u8>, register: u32, value: u32) {
        code.push(0xB8); // mov eax, ECAM address
        code.extend_from_slice(
            &((crate::pci_ecam::PCI_ECAM_BASE as u32) + 0x0001_8000 + register).to_le_bytes(),
        );
        code.push(0xB9); // mov ecx, value
        code.extend_from_slice(&value.to_le_bytes());
        code.extend([0x89, 0x08]); // mov [rax], ecx
    }

    fn guest_store_cf8_dword(code: &mut Vec<u8>, register: u32, value: u32) {
        code.extend([0x66, 0xBA]); // mov dx, CF8
        code.extend_from_slice(&0x0CF8u16.to_le_bytes());
        code.push(0xB8); // mov eax, bus 0, device 3, function 0, register
        code.extend_from_slice(&(0x8000_1800u32 | (register & 0xFC)).to_le_bytes());
        code.push(0xEF); // out dx, eax
        code.extend([0x66, 0xBA]); // mov dx, CFC
        code.extend_from_slice(&0x0CFCu16.to_le_bytes());
        code.push(0xB8); // mov eax, value
        code.extend_from_slice(&value.to_le_bytes());
        code.push(0xEF); // out dx, eax
    }

    fn guest_config_write_and_commit(board: &mut LoadedFirmwareBoard, register: u64, value: u32) {
        let config_address = crate::pci_ecam::PCI_ECAM_BASE + 0x1_8000 + register;
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(config_address),
                AccessWidth::Dword,
                u64::from(value),
                |_| {},
            )
            .unwrap();
        board.apply_pending_display_pci_update().unwrap();
    }

    fn map_test_identity_page(board: &mut LoadedFirmwareBoard, address: u64) {
        fn entry(board: &mut LoadedFirmwareBoard, at: u64) -> u64 {
            let mut bytes = [0; 8];
            board
                .bus_mut()
                .read_flat_bytes(GuestPhysicalAddress::new(at), &mut bytes)
                .unwrap();
            u64::from_le_bytes(bytes)
        }
        fn set_entry(board: &mut LoadedFirmwareBoard, at: u64, value: u64) {
            board
                .bus_mut()
                .write_flat_bytes(GuestPhysicalAddress::new(at), &value.to_le_bytes(), |_| {})
                .unwrap();
        }

        let pml4_index = (address >> 39) & 0x1FF;
        let pdpt_index = (address >> 30) & 0x1FF;
        let pd_index = (address >> 21) & 0x1FF;
        let pt_index = (address >> 12) & 0x1FF;
        let pdpt = entry(board, board.page_table_root + pml4_index * 8) & 0x000F_FFFF_FFFF_F000;
        let pd = entry(board, pdpt + pdpt_index * 8) & 0x000F_FFFF_FFFF_F000;
        let pde_at = pd + pd_index * 8;
        assert_eq!(
            entry(board, pde_at),
            0,
            "test BAR destination should be unmapped"
        );
        let pt = board.page_table_root + board.page_table_bytes;
        board
            .bus_mut()
            .write_flat_bytes(GuestPhysicalAddress::new(pt), &[0; PAGE as usize], |_| {})
            .unwrap();
        set_entry(board, pt + pt_index * 8, address | 0x3);
        set_entry(board, pde_at, pt | 0x3);
    }

    #[test]
    fn single_screen_shared_display_pci_publishes_bar0_and_framebuffer_synchronously() {
        const BAR0: u32 = 0xFD00_0000;
        const REMAPPED_BAR0: u32 = 0xFE00_0000;
        const BAR1: u32 = 0xE000_0000;
        // The default RAM map begins at GPA 0 and includes this 64 MiB aligned BAR aperture.
        const RAM_CONFLICT: u32 = 0x0400_0000;
        let config = display_pci_candidate_config_with_nvme_count(2, 1, false);
        let image = test_image(&[0xF4], &[(0x2A, &HANDOFF_MINOR_MULTI_NVME.to_le_bytes())]);
        let mut board = load_firmware_image_inner_with_display_profile(
            &image,
            &config,
            PciEcam::new(),
            None,
            None,
            true,
            true,
        )
        .unwrap();
        assert!(
            board
                .display_pci
                .as_ref()
                .is_some_and(crate::pci_ecam::DisplayPciHandle::has_shared_decode)
        );

        let write_config = |bus: &MachineBus, register: u64, value: u32| {
            bus.write_mmio_shared(
                0,
                GuestPhysicalAddress::new(crate::pci_ecam::PCI_ECAM_BASE + 0x1_8000 + register),
                AccessWidth::Dword,
                u64::from(value),
            )
            .unwrap();
        };
        write_config(&board.bus, 0x10, BAR0);
        write_config(&board.bus, 0x14, BAR1);
        write_config(&board.bus, 0x04, 0x0000_0002);
        assert_eq!(
            board
                .bus
                .read_mmio_shared(
                    0,
                    GuestPhysicalAddress::new(u64::from(BAR0)),
                    AccessWidth::Dword,
                )
                .unwrap(),
            0x4246_444F,
            "MSE and BAR0 are live before the next bus access"
        );
        assert!(
            board
                .bus
                .physical_memory()
                .ram_page_host_ptr(GuestPhysicalAddress::new(u64::from(BAR1)))
                .is_none(),
            "a dynamic framebuffer page never exposes a Turbo operand pointer"
        );
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(u64::from(BAR1)),
                AccessWidth::Dword,
                0xFF30_2010,
                |_| {},
            )
            .unwrap();
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(BAR1)),
                    AccessWidth::Dword
                )
                .unwrap(),
            0xFF30_2010,
            "BAR1 maps the primary framebuffer backing"
        );
        assert!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(0xFC00_0000), AccessWidth::Dword)
                .is_err(),
            "the former BAR0 has no alias"
        );

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let bus = &board.bus;
        let peer_barrier = std::sync::Arc::clone(&barrier);
        let peer = std::thread::scope(|scope| {
            let peer = scope.spawn(move || {
                peer_barrier.wait();
                let moved = bus.read_mmio_shared(
                    1,
                    GuestPhysicalAddress::new(u64::from(REMAPPED_BAR0)),
                    AccessWidth::Dword,
                );
                let old = bus.read_mmio_shared(
                    1,
                    GuestPhysicalAddress::new(u64::from(BAR0)),
                    AccessWidth::Dword,
                );
                (moved, old)
            });
            write_config(bus, 0x10, REMAPPED_BAR0);
            barrier.wait();
            peer.join().unwrap()
        });
        assert_eq!(
            peer.0.unwrap(),
            0x4246_444F,
            "the other vCPU sees the new BAR immediately"
        );
        assert!(
            peer.1.is_err(),
            "the other vCPU cannot use the old BAR alias"
        );
        write_config(&board.bus, 0x10, BAR0);

        // A BAR aperture overlapping guest RAM disables all display decodes and leaves RAM alone.
        write_config(&board.bus, 0x14, RAM_CONFLICT);
        assert!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(BAR0)),
                    AccessWidth::Dword
                )
                .is_err()
        );
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(RAM_CONFLICT)),
                    AccessWidth::Dword,
                )
                .unwrap(),
            0,
            "the conflicting framebuffer BAR does not replace RAM"
        );
        write_config(&board.bus, 0x14, BAR1);
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(BAR0)),
                    AccessWidth::Dword
                )
                .unwrap(),
            0x4246_444F,
            "a valid BAR recovers after the conflict"
        );
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(BAR1)),
                    AccessWidth::Dword
                )
                .unwrap(),
            0xFF30_2010,
            "framebuffer contents survive a valid BAR move"
        );
        let padding_bar0 = BAR1 + 0x03F0_0000;
        write_config(&board.bus, 0x10, padding_bar0);
        assert!(
            board
                .bus
                .read_mmio_shared(
                    0,
                    GuestPhysicalAddress::new(u64::from(padding_bar0)),
                    AccessWidth::Dword,
                )
                .is_err(),
            "BAR0 inside BAR1's unbacked 36..64 MiB padding disables display decode"
        );
        assert!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(BAR1)),
                    AccessWidth::Dword
                )
                .is_err(),
            "the framebuffer window is disabled with the BAR conflict"
        );
        write_config(&board.bus, 0x10, BAR0);
        let disable_barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let bus = &board.bus;
        let peer_barrier = std::sync::Arc::clone(&disable_barrier);
        let disabled = std::thread::scope(|scope| {
            let peer = scope.spawn(move || {
                peer_barrier.wait();
                bus.read_mmio_shared(
                    1,
                    GuestPhysicalAddress::new(u64::from(BAR0)),
                    AccessWidth::Dword,
                )
            });
            write_config(bus, 0x04, 0);
            disable_barrier.wait();
            peer.join().unwrap()
        });
        assert!(
            disabled.is_err(),
            "the peer vCPU sees MSE=0 before its next read"
        );
        for address in [BAR0, BAR1] {
            assert!(
                board
                    .bus_mut()
                    .read_physical(
                        GuestPhysicalAddress::new(u64::from(address)),
                        AccessWidth::Dword
                    )
                    .is_err(),
                "MSE=0 removes display decode at {address:#x}"
            );
        }
    }

    #[test]
    fn display_pci_candidate_interleaved_guest_remaps_ecam_and_cf8_before_next_read() {
        const BAR0: u32 = 0xFD00_0000;
        const BAR1: u32 = 0xE000_0000;
        const BAR2: u32 = 0xD000_0000;
        for vcpu_count in [2, 4] {
            let mut code = Vec::new();
            guest_store_ecam_dword(&mut code, 0x10, BAR0);
            guest_store_cf8_dword(&mut code, 0x14, BAR1);
            guest_store_ecam_dword(&mut code, 0x18, BAR2);
            guest_store_ecam_dword(&mut code, 0x04, 0x0000_0002);
            code.push(0xBB); // mov ebx, BAR0 + S1_FB_BASE_LO
            code.extend_from_slice(&(BAR0 + 0x318).to_le_bytes());
            code.extend([0x8B, 0x13, 0xF4]); // mov edx,[rbx]; hlt

            let image = test_image(&code, &[(0x2A, &HANDOFF_MINOR_MULTI_NVME.to_le_bytes())]);
            let config = display_pci_candidate_config(vcpu_count);
            let mut board = load_firmware_image_inner_with_display_profile(
                &image,
                &config,
                PciEcam::new(),
                None,
                None,
                true,
                true,
            )
            .unwrap();
            map_test_identity_page(&mut board, u64::from(BAR0));
            board.set_execution_mode(crate::ExecutionMode::Interleaved);

            let run = crate::run_firmware_unified_guest(
                &mut board,
                4096,
                None,
                Vec::new(),
                None,
                false,
                crate::UnifiedGuest::Windows,
            )
            .unwrap();
            assert_eq!(run.run.exit, PagedProbeExit::Halted, "{run:?}");
            assert_eq!(run.run.retired, 18, "{run:?}");
            let counters = run.vcpus.as_ref().expect("Windows SMP counters");
            assert_eq!(counters.len(), vcpu_count);
            assert_eq!(counters[0].retired, 18, "{counters:?}");
            assert!(
                counters[1..].iter().all(|cpu| cpu.retired == 0),
                "{counters:?}"
            );
            assert_eq!(board.state().gpr[Register::Rdx as usize], u64::from(BAR2));
            assert_eq!(
                board
                    .bus_mut()
                    .read_physical(
                        GuestPhysicalAddress::new(u64::from(BAR0 + 0x318)),
                        AccessWidth::Dword,
                    )
                    .unwrap(),
                u64::from(BAR2),
                "the new BAR decode reflects the guest's BAR2 value"
            );
            for old_alias in [0xFC00_0000, 0xF800_0000, 0xF400_0000] {
                assert!(
                    board
                        .bus_mut()
                        .read_physical(GuestPhysicalAddress::new(old_alias), AccessWidth::Dword,)
                        .is_err(),
                    "old display alias {old_alias:#x} remains decoded"
                );
            }
        }
    }

    #[test]
    fn display_pci_config_commit_precedes_the_next_guest_read_and_removes_old_alias() {
        let config = display_pci_test_profile_config();
        let mut code = vec![0xBB]; // mov ebx, new BAR0; keep this ready before the config write
        code.extend_from_slice(&0xFD00_0000u32.to_le_bytes());
        guest_store_ecam_dword(&mut code, 0x10, 0xFD00_0000);
        guest_store_ecam_dword(&mut code, 0x14, 0xE000_0000);
        guest_store_ecam_dword(&mut code, 0x04, 0x0000_0002);
        code.extend([0x8B, 0x13]); // immediately after the final config write: mov edx, [rbx]
        code.push(0xBB); // probe the old BAR after the new read
        code.extend_from_slice(&0xFC00_0000u32.to_le_bytes());
        code.extend([0x8B, 0x13, 0xF4]); // this read must fault; HLT is unreachable

        let image = test_image(&code, &[]);
        let mut board = load_firmware_image_with_display_pci_test_profile(&image, &config).unwrap();
        map_test_identity_page(&mut board, 0xFD00_0000);
        let report = board.run_boot(64).unwrap();
        assert!(
            matches!(report.exit, PagedProbeExit::Backend(_)),
            "unexpected exit: {:?}; retired={}",
            report.exit,
            report.retired
        );
        assert_eq!(report.retired, 12, "the old BAR read is not retired");
        assert_eq!(
            board.state().gpr[Register::Rdx as usize],
            0x4246_444F,
            "the instruction immediately after Command.MSE reads BAR0's display ID"
        );
        assert!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(0xFC00_0000), AccessWidth::Dword,)
                .is_err(),
            "the previous BAR0 GPA has no stale display alias"
        );
        assert_eq!(
            board
                .bus_mut()
                .read_physical(GuestPhysicalAddress::new(0xFD00_0000), AccessWidth::Dword,)
                .unwrap(),
            0x4246_444F
        );
    }

    #[test]
    fn two_screen_pci_bars_permute_and_keep_distinct_backing_during_mse_disable() {
        const REGISTERS: u32 = 0xFD00_0000;
        const FRAME0: u32 = 0xE000_0000;
        const FRAME1: u32 = 0xD000_0000;
        let mut config = display_pci_test_profile_config();
        config.second_screen = true;
        let mut code = Vec::new();
        guest_store_ecam_dword(&mut code, 0x10, REGISTERS);
        guest_store_ecam_dword(&mut code, 0x14, FRAME0);
        guest_store_ecam_dword(&mut code, 0x18, FRAME1);
        guest_store_ecam_dword(&mut code, 0x04, 0x0000_0002);
        code.push(0xBB); // mov ebx, BAR0 + S1_FB_BASE_LO
        code.extend_from_slice(&(REGISTERS + 0x318).to_le_bytes());
        code.extend([0x8B, 0x13, 0xF4]); // mov edx, [rbx]; hlt
        let image = test_image(&code, &[]);
        let mut board = load_firmware_image_with_display_pci_test_profile(&image, &config).unwrap();
        map_test_identity_page(&mut board, u64::from(REGISTERS));
        let report = board.run_boot(64).unwrap();
        assert!(
            matches!(report.exit, PagedProbeExit::Halted),
            "unexpected exit: {:?}",
            report.exit
        );
        assert_eq!(board.state().gpr[Register::Rdx as usize], u64::from(FRAME1));

        for (offset, value) in [
            (0x40, 1),
            (0x44, 1),
            (0x48, 1),
            (0x4C, 1),
            (0x340, 1),
            (0x344, 1),
            (0x348, 1),
            (0x34C, 1),
        ] {
            board
                .bus_mut()
                .write_physical(
                    GuestPhysicalAddress::new(u64::from(REGISTERS) + offset),
                    AccessWidth::Dword,
                    value,
                    |_| {},
                )
                .unwrap();
        }
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(REGISTERS) + 0x318),
                    AccessWidth::Dword
                )
                .unwrap(),
            u64::from(FRAME1)
        );
        board
            .bus_mut()
            .write_flat_bytes(
                GuestPhysicalAddress::new(u64::from(FRAME0)),
                &[0x10, 0x20, 0x30, 0xFF],
                |_| {},
            )
            .unwrap();
        board
            .bus_mut()
            .write_flat_bytes(
                GuestPhysicalAddress::new(u64::from(FRAME1)),
                &[0xA0, 0xB0, 0xC0, 0xFF],
                |_| {},
            )
            .unwrap();
        for offset in [0x80, 0x380] {
            board
                .bus_mut()
                .write_physical(
                    GuestPhysicalAddress::new(u64::from(REGISTERS) + offset),
                    AccessWidth::Dword,
                    1,
                    |_| {},
                )
                .unwrap();
        }
        let mut frame0 = [0; 4];
        let mut frame1 = [0; 4];
        let display = board.display();
        display.read_frame_into(board.bus(), &mut frame0).unwrap();
        display
            .read_second_frame_into(board.bus(), &mut frame1)
            .unwrap();
        assert_eq!(frame0, [0x10, 0x20, 0x30, 0xFF]);
        assert_eq!(frame1, [0xA0, 0xB0, 0xC0, 0xFF]);
        assert_eq!(display.frame_generation(), 1);
        assert_eq!(display.second_screen_state().unwrap().generation, 1);

        // BAR1 and BAR2 may not decode the same full aperture. The conflict disables all
        // display decodes; stable backing slots still identify their own screens for host reads.
        guest_config_write_and_commit(&mut board, 0x14, FRAME1);
        for address in [REGISTERS, FRAME1, FRAME0] {
            assert!(
                board
                    .bus_mut()
                    .read_physical(
                        GuestPhysicalAddress::new(u64::from(address)),
                        AccessWidth::Dword
                    )
                    .is_err(),
                "BAR1/BAR2 conflict must disable all three display resources"
            );
        }
        display.read_frame_into(board.bus(), &mut frame0).unwrap();
        display
            .read_second_frame_into(board.bus(), &mut frame1)
            .unwrap();
        assert_eq!(frame0, [0x10, 0x20, 0x30, 0xFF]);
        assert_eq!(frame1, [0xA0, 0xB0, 0xC0, 0xFF]);

        // Swapping the framebuffer BARs moves decode only; it does not swap backing bytes.
        guest_config_write_and_commit(&mut board, 0x14, FRAME0);
        guest_config_write_and_commit(&mut board, 0x14, FRAME1);
        guest_config_write_and_commit(&mut board, 0x18, FRAME0);
        display.read_frame_into(board.bus(), &mut frame0).unwrap();
        display
            .read_second_frame_into(board.bus(), &mut frame1)
            .unwrap();
        assert_eq!(frame0, [0x10, 0x20, 0x30, 0xFF]);
        assert_eq!(frame1, [0xA0, 0xB0, 0xC0, 0xFF]);
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(FRAME1)),
                    AccessWidth::Dword
                )
                .unwrap(),
            0xFF30_2010,
            "guest read at the swapped BAR1 address sees screen 0 pixels"
        );
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(FRAME0)),
                    AccessWidth::Dword
                )
                .unwrap(),
            0xFFC0_B0A0,
            "guest read at the swapped BAR2 address sees screen 1 pixels"
        );
        assert_eq!(display.frame_generation(), 1);
        assert_eq!(display.second_screen_state().unwrap().generation, 1);

        // Reset leaves programmed BARs, screen bases and both generations intact.
        display.reset();
        assert_eq!(display.frame_generation(), 1);
        assert_eq!(display.second_screen_state().unwrap().generation, 1);
        assert_eq!(
            board
                .bus_mut()
                .read_physical(
                    GuestPhysicalAddress::new(u64::from(REGISTERS) + 0x318),
                    AccessWidth::Dword
                )
                .unwrap(),
            u64::from(FRAME0)
        );
        let pci_function = crate::pci_ecam::PCI_ECAM_BASE + 0x1_8000;
        for (offset, expected) in [(0x10, REGISTERS), (0x14, FRAME1), (0x18, FRAME0)] {
            assert_eq!(
                board
                    .bus_mut()
                    .read_physical(
                        GuestPhysicalAddress::new(pci_function + offset),
                        AccessWidth::Dword
                    )
                    .unwrap(),
                u64::from(expected)
            );
        }

        // BAR0 placed in BAR2's reserved 28 MiB padding conflicts with the complete aperture.
        const BAR0_IN_BAR2_PADDING: u32 = FRAME0 + 0x03F0_0000;
        guest_config_write_and_commit(&mut board, 0x10, BAR0_IN_BAR2_PADDING);
        for address in [BAR0_IN_BAR2_PADDING, FRAME1, FRAME0] {
            assert!(
                board
                    .bus_mut()
                    .read_physical(
                        GuestPhysicalAddress::new(u64::from(address)),
                        AccessWidth::Dword
                    )
                    .is_err(),
                "conflict must disable guest decode at {address:#x}"
            );
        }
    }

    #[test]
    fn display_pci_test_profile_disables_turbo_and_refuses_parallel_parts() {
        let image = test_image(&[0xF4], &[]);
        let mut config = display_pci_test_profile_config();
        config.second_screen = true;
        let mut board = load_firmware_image_with_display_pci_test_profile(&image, &config).unwrap();
        for address in [0xFC00_0000, 0xF800_0000, 0xF400_0000] {
            assert!(
                board
                    .bus_mut()
                    .read_physical(GuestPhysicalAddress::new(address), AccessWidth::Dword)
                    .is_err(),
                "Command.MSE=0 must disable BAR decode at {address:#x}"
            );
        }
        assert!(!board.can_use_turbo_quantum());
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        assert_eq!(
            board.thread_parts().err(),
            Some(FirmwareBoardError::Config(
                "thread_parts: dynamic PCI display requires exclusive instruction-boundary remapping"
            ))
        );
    }

    #[test]
    fn configured_rtc_answers_through_board_ports_and_follows_virtual_clock() {
        let config = FirmwareBoardConfig {
            rtc_base_unix_seconds: Some(1_704_067_200), // 2024-01-01 00:00:00 UTC
            ..reference_config()
        };
        let mut board = load_firmware_image(&minor4_image(&[0xf4]), &config).unwrap();
        let read_cmos = |index: u8, board: &mut LoadedFirmwareBoard| {
            board
                .bus_mut()
                .write_port(
                    PortAddress::new(CMOS_INDEX_PORT),
                    AccessWidth::Byte,
                    u32::from(index),
                )
                .unwrap();
            board
                .bus_mut()
                .read_port(PortAddress::new(CMOS_INDEX_PORT + 1), AccessWidth::Byte)
                .unwrap() as u8
        };
        assert_eq!(read_cmos(0x08, &mut board), 0x01);
        assert_eq!(read_cmos(0x09, &mut board), 0x24);
        board.clock.advance_standalone(61_000_000_000).unwrap();
        assert_eq!(read_cmos(0x02, &mut board), 0x01);
        assert_eq!(read_cmos(0x00, &mut board), 0x01);
    }

    #[test]
    fn rtc_reads_cross_uip_and_second_boundaries_in_one_firmware_quantum() {
        let config = FirmwareBoardConfig {
            rtc_base_unix_seconds: Some(1_704_067_200),
            ..reference_config()
        };
        let code = [
            0x66, 0xba, 0x71, 0,    // mov dx,0x71
            0xec, // in al,dx
            0x89, 0xc3, // mov ebx,eax
            0xec, // in al,dx
            0xf4, // hlt
        ];
        let image = minor4_image(&code);
        for (index, boundary, before, after) in
            [(0x0a, 999_756_000, 0x26, 0xa6), (0, 1_000_000_000, 0, 1)]
        {
            let start = boundary - 2;
            let load = || {
                let mut board = load_firmware_image(&image, &config).unwrap();
                board.advance_time_ns(start).unwrap();
                board
                    .bus_mut()
                    .write_port(PortAddress::new(CMOS_INDEX_PORT), AccessWidth::Byte, index)
                    .unwrap();
                board
            };
            let mut whole = load();
            let report = whole.run_boot(5).unwrap();
            assert_eq!(report.exit, PagedProbeExit::Halted);
            assert_eq!((report.retired, report.quanta), (5, 1));
            assert_eq!(whole.state().gpr[Register::Rbx as usize] as u8, before);
            assert_eq!(whole.state().gpr[Register::Rax as usize] as u8, after);
            assert_eq!(report.virtual_ns, start + report.retired);

            let mut split = load();
            let mut retired = 0;
            for _ in 0..5 {
                let quantum = split.run_boot(1).unwrap();
                retired += quantum.retired;
                assert_eq!(
                    quantum.exit,
                    if retired == 5 {
                        PagedProbeExit::Halted
                    } else {
                        PagedProbeExit::BudgetExhausted
                    },
                );
            }
            assert_eq!(retired, report.retired);
            assert_eq!(split.state(), whole.state());
            assert_eq!(split.clock(), whole.clock());
        }
    }

    #[test]
    fn rtc_timestamp_overflow_does_not_retire_the_port_access() {
        let config = FirmwareBoardConfig {
            rtc_base_unix_seconds: Some(1_704_067_200),
            ..reference_config()
        };
        for opcode in [0xec, 0xee] {
            let code = [0x66, 0xba, 0x71, 0, 0xb0, 0x82, opcode, 0xf4];
            let mut board = load_firmware_image(&minor4_image(&code), &config).unwrap();
            let entry = board.state().rip;
            board.advance_time_ns(u64::MAX).unwrap();
            board
                .bus_mut()
                .write_port(PortAddress::new(CMOS_INDEX_PORT), AccessWidth::Byte, 0x0b)
                .unwrap();
            let report = board.run_quantum(false, true, 8, || false, |_| {}, |_, _| {});
            assert!(matches!(
                report.exit,
                PagedProbeExit::PortIo(BusAccessError::Device {
                    source: crate::DeviceError::ClockOverflow,
                    ..
                })
            ));
            assert_eq!(report.instructions_executed, 2);
            assert_eq!(board.state().rip, entry + 6);
            assert_eq!(board.state().gpr[Register::Rax as usize] as u8, 0x82);
            assert_eq!(board.clock().now_ns(), u64::MAX);
            assert_eq!(
                board
                    .bus_mut()
                    .read_port(PortAddress::new(crate::CMOS_DATA_PORT), AccessWidth::Byte),
                Ok(2)
            );
        }
    }

    #[test]
    fn board_without_rtc_configuration_keeps_cmos_absent() {
        let mut board = linux_board();
        assert_eq!(
            board
                .bus_mut()
                .read_port(PortAddress::new(CMOS_INDEX_PORT), AccessWidth::Byte),
            Ok(u32::from(crate::ABSENT_PORT_READ_VALUE))
        );
        assert_eq!(
            board
                .bus_mut()
                .read_port(PortAddress::new(crate::CMOS_DATA_PORT), AccessWidth::Byte),
            Ok(u32::from(crate::ABSENT_PORT_READ_VALUE))
        );
    }

    #[test]
    fn irq_delivery_failure_is_an_error_of_the_run_and_a_deadline_cut_resumes() {
        use crate::paged_memory_adapter::IrqDeliveryFailure;
        use od_isa::Cpl0ExternalInterruptRefusal;
        let mapping_error = set_exit_to_probe_exit(PagedCpl0SetExit::IrqDeliveryFailed {
            vector: 0x30,
            failure: IrqDeliveryFailure::Refused(Cpl0ExternalInterruptRefusal::GateNotPresent),
        })
        .expect_err("a refused external IRQ remains a run error");
        assert_eq!(
            mapping_error,
            SetExitMappingError::ExternalInterrupt {
                vector: 0x30,
                failure: IrqDeliveryFailure::Refused(Cpl0ExternalInterruptRefusal::GateNotPresent,),
            }
        );
        let state = LongModeState {
            rip: 0xffff_ffff_8159_1b14,
            cs_selector: Some(0x33),
            ..LongModeState::default()
        };
        assert_eq!(
            mapping_error.into_board_error(&state),
            FirmwareBoardError::ExternalInterruptDelivery {
                vector: 0x30,
                failure: "Refused(GateNotPresent)".to_string(),
                rip: 0xffff_ffff_8159_1b14,
                cs_selector: Some(0x33),
            }
        );
        let budget = PagedCpl0SetExit::Run(RunExit::InstructionBudgetExhausted);
        assert!(resumes_budget_cut(&budget, true, false, 5, 3));
        assert!(!resumes_budget_cut(&budget, false, false, 5, 3), "no cut");
        assert!(!resumes_budget_cut(&budget, true, true, 5, 3), "guest stop");
        assert!(!resumes_budget_cut(&budget, true, false, 0, 3), "no budget");
        assert!(
            !resumes_budget_cut(&budget, true, false, 5, 0),
            "no progress"
        );
        let tick = PagedCpl0SetExit::Run(RunExit::StopRequested);
        assert!(!resumes_budget_cut(&tick, true, false, 5, 3));
    }

    #[test]
    fn set_exit_without_a_probe_counterpart_is_an_integration_error_of_the_board() {
        assert_eq!(
            set_exit_to_probe_exit(PagedCpl0SetExit::UnknownSetExit),
            Err(SetExitMappingError::Integration(
                "the CPL0 set returned an exit variant the board does not know",
            ))
        );
        // The loop passes no stop address.
        assert_eq!(
            set_exit_to_probe_exit(PagedCpl0SetExit::Run(RunExit::StopAddress)),
            Err(SetExitMappingError::Integration(
                "the CPL0 set returned an exit the board never asks for",
            ))
        );
    }

    #[test]
    fn partial_rep_exit_is_a_stop_of_the_board_not_an_integration_error() {
        assert_eq!(
            set_exit_to_probe_exit(PagedCpl0SetExit::Run(RunExit::RepIterationBudgetExhausted)),
            Ok((
                PagedProbeExit::Stopped,
                "Run(RepIterationBudgetExhausted)".to_string()
            ))
        );
    }

    #[test]
    fn resume_decision_for_the_partial_rep_and_the_tick_stop() {
        let partial = PagedCpl0SetExit::Run(RunExit::RepIterationBudgetExhausted);
        let tick = PagedCpl0SetExit::Run(RunExit::StopRequested);
        // A partial REP resumes with budget left, also when nothing retired in the quantum.
        assert!(resumes_set_exit(&partial, false, 5, 0));
        assert!(resumes_set_exit(&partial, false, 5, 3));
        // Not when the guest asked for the stop, and not when the budget is spent.
        assert!(!resumes_set_exit(&partial, true, 5, 3));
        assert!(!resumes_set_exit(&partial, false, 0, 3));
        // The tick stop keeps its rule: it needs a retired instruction.
        assert!(resumes_set_exit(&tick, false, 5, 1));
        assert!(!resumes_set_exit(&tick, false, 5, 0));
        assert!(!resumes_set_exit(&tick, true, 5, 1));
        // Other exits never resume.
        for exit in [
            PagedCpl0SetExit::Run(RunExit::Halted),
            PagedCpl0SetExit::Run(RunExit::InstructionBudgetExhausted),
            PagedCpl0SetExit::CpuidDivergence { leaf: 1 },
        ] {
            assert!(!resumes_set_exit(&exit, false, 5, 1));
        }
    }

    #[test]
    fn set_exit_integration_errors_keep_their_fields_and_the_debug_text() {
        let effect = TranslationContextChange::Cr3Write {
            old_cr3: 0x1000,
            new_cr3: 0x2000,
        };
        let exit = PagedCpl0SetExit::Cr3EffectMismatch {
            active_cr3: 0x1000,
            effect_old_cr3: 0x1000,
            cpu_cr3: Some(0x3000),
            effect_new_cr3: 0x2000,
        };
        assert_eq!(
            set_exit_to_probe_exit(exit),
            Ok((
                PagedProbeExit::IntegrationError(PagedProbeIntegrationError::Cr3EffectMismatch {
                    active_cr3: 0x1000,
                    effect_old_cr3: 0x1000,
                    cpu_cr3: Some(0x3000),
                    effect_new_cr3: 0x2000,
                }),
                "Cr3EffectMismatch { active_cr3: 4096, effect_old_cr3: 4096, cpu_cr3: Some(12288), \
                 effect_new_cr3: 8192 }"
                    .to_string()
            ))
        );
        let error = crate::ProbeConfigError::InvalidCr3 {
            value: 1 << 36,
            offending_bits: 1 << 36,
        };
        let (mapped, detail) = set_exit_to_probe_exit(PagedCpl0SetExit::Cr3SnapshotRejected {
            effect,
            error: error.clone(),
        })
        .expect("mapped");
        assert_eq!(
            mapped,
            PagedProbeExit::IntegrationError(PagedProbeIntegrationError::Cr3SnapshotRejected {
                effect,
                error
            })
        );
        assert_eq!(
            detail,
            "Cr3SnapshotRejected { effect: Cr3Write { old_cr3: 4096, new_cr3: 8192 }, error: \
             InvalidCr3 { value: 68719476736, offending_bits: 68719476736 } }"
        );
        let effect = TranslationContextChange::Cr0Write {
            old_cr0: 1,
            new_cr0: 2,
        };
        assert_eq!(
            set_exit_to_probe_exit(PagedCpl0SetExit::UnexpectedContextChange { effect }),
            Ok((
                PagedProbeExit::IntegrationError(
                    PagedProbeIntegrationError::UnexpectedContextChange { effect }
                ),
                "UnexpectedContextChange { effect: Cr0Write { old_cr0: 1, new_cr0: 2 } }"
                    .to_string()
            ))
        );
    }

    // ---- S6-16a: the set loop of a vCPU reaches its own Local APIC ----

    /// PERF-04: the stop predicate of the CPL0-set loop looks at the bus flags (UART THR, NVMe
    /// doorbell, PM stop and tick, PIT port tick) only at the first call of a quantum and after
    /// the guest reached a device.
    mod stop_gate {
        use super::*;
        use od_isa::execute::{ControlRegisterPolicy, MovCr3Long64V1};
        use od_isa::{CliProfile, HaltProfile};

        const CLD: u8 = 0xFC;
        /// `MOV EDX, imm32`.
        fn mov_edx(value: u32) -> Vec<u8> {
            let mut code = vec![0xBA];
            code.extend_from_slice(&value.to_le_bytes());
            code
        }

        /// A Linux-profile board that runs `code` at the entry of the CPL0 set loop.
        fn board_running(code: &[u8]) -> LoadedFirmwareBoard {
            let mut board = load_firmware_image(&minor2_image(code), &linux_config()).unwrap();
            let mut state = board.state().clone();
            state.cr3 = Some(board.cr3());
            state.cs_selector = Some(0x08);
            state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
                base: 0,
                limit: u32::MAX,
                access: 0x9B,
                flags: 2,
            });
            state.ss_selector = Some(0x10);
            state.ss_cache = Some(od_isa::StackSegmentDescriptorCache {
                base: 0,
                limit: u32::MAX,
                access: 0x93,
                flags: 0,
            });
            state.rflags = 2;
            state.activity = Some(CpuActivity::Running);
            *board.state_mut() = state;
            board
        }

        fn run(board: &mut LoadedFirmwareBoard, budget: u64) -> LinuxSetRunReport {
            let (cli, halt) = (CliProfile::NonPviLong64V1, HaltProfile::Long64V1);
            let set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
                .with_cli(&cli)
                .with_cpu_owned_cr3(MovCr3Long64V1)
                .with_pio_u8()
                .with_halt(&halt);
            board
                .run_linux_boot_cpl0_set(budget, &set, false, false, false)
                .unwrap()
        }

        #[test]
        fn a_guest_write_to_the_uart_thr_ends_the_quantum_at_the_same_boundary() {
            // MOV EDX,0x3F8; MOV AL,'A'; OUT DX,AL; MOV AL,'B'; OUT DX,AL; six CLD.
            let mut code = mov_edx(0x3F8);
            code.extend([0xB0, b'A', 0xEE, 0xB0, b'B', 0xEE]);
            code.extend([CLD; 6]);
            let mut board = board_running(&code);
            let report = run(&mut board, 11);
            assert_eq!(
                report.run.exit,
                PagedProbeExit::BudgetExhausted,
                "{report:?}"
            );
            assert_eq!(report.run.retired, 11);
            // Each OUT ends its quantum (3 and 2 instructions); the third quantum has the rest.
            assert_eq!(report.run.quanta, 3, "{report:?}");
            assert_eq!(report.run.com1, b"AB");
        }

        #[test]
        fn a_flag_raised_before_the_quantum_stops_it_at_the_first_boundary() {
            let mut board = board_running(&[CLD; 4]);
            board
                .bus_mut()
                .write_port(PortAddress::new(0x3F8), AccessWidth::Byte, u32::from(b'Z'))
                .unwrap();
            assert!(board.uart.holding_occupied());
            let report = run(&mut board, 4);
            // No device access happens in the run: only the first call of the first quantum can
            // see the flag. It stops the quantum before the first instruction.
            assert_eq!(report.run.exit, PagedProbeExit::Stopped, "{report:?}");
            assert_eq!(report.set_exit_detail, "Run(StopRequested)");
            assert_eq!(
                (report.run.retired, report.run.quanta),
                (0, 1),
                "{report:?}"
            );
            assert_eq!(report.run.com1, b"Z");
        }

        #[test]
        fn a_device_access_without_a_raised_flag_does_not_end_the_quantum() {
            // MOV EDX,0x3FD (the UART line status); three IN AL,DX; two CLD.
            let mut code = mov_edx(0x3FD);
            code.extend([0xEC; 3]);
            code.extend([CLD; 2]);
            let mut board = board_running(&code);
            let before = board.bus().device_access_counter().load(Ordering::Relaxed);
            let report = run(&mut board, 6);
            assert_eq!(
                report.run.exit,
                PagedProbeExit::BudgetExhausted,
                "{report:?}"
            );
            assert_eq!(report.run.retired, 6);
            assert_eq!(report.run.quanta, 1, "{report:?}");
            assert!(report.run.com1.is_empty());
            let after = board.bus().device_access_counter().load(Ordering::Relaxed);
            assert_eq!(after - before, 3, "each IN reaches the device once");
        }
    }

    mod vcpu_mmio {
        use super::*;
        use crate::lapic_irq_source::LapicIrqSource;
        use crate::paged_memory_adapter::{
            PagedCpl0SetReport, run_cpl0_set_paged_2m_ram_with_cache,
        };
        use od_isa::execute::{ControlRegisterPolicy, MovCr3Long64V1};
        use od_isa::{CliProfile, HaltProfile, StiProfile};

        const IDT_AT: u64 = 0x0030_1000;
        const GDT_AT: u64 = 0x0030_2000;
        const HANDLER_AT: u64 = 0x0030_0000;
        const VECTOR: u8 = 0x30;
        /// SDM, ICR: Self shorthand (bits 19:18 = 01), Level = assert (bit 14), edge trigger,
        /// Fixed delivery mode, vector 0x30.
        const SELF_IPI: u32 = 0x0004_4000 | VECTOR as u32;

        fn mov_ebx_lapic_base() -> Vec<u8> {
            let mut code = vec![0xBB];
            code.extend_from_slice(&(LOCAL_APIC_MMIO_BASE as u32).to_le_bytes());
            code
        }

        fn mov_eax(value: u32) -> Vec<u8> {
            let mut code = vec![0xB8];
            code.extend_from_slice(&value.to_le_bytes());
            code
        }

        /// `MOV [RBX+offset], EAX` (`89 83 disp32`).
        fn store_eax(offset: u32) -> Vec<u8> {
            let mut code = vec![0x89, 0x83];
            code.extend_from_slice(&offset.to_le_bytes());
            code
        }

        /// The guest of 6 instructions: `MOV EBX, LAPIC base; MOV ECX, [RBX+0x20]` (APIC ID);
        /// `MOV EAX, 0x1FF; MOV [RBX+0xF0], EAX` (SVR: software enable);
        /// `MOV EAX, SELF_IPI; MOV [RBX+0x300], EAX` (ICR_LOW).
        fn guest() -> Vec<u8> {
            let mut code = mov_ebx_lapic_base();
            code.extend([0x8B, 0x4B, 0x20]);
            code.extend(mov_eax(0x1FF));
            code.extend(store_eax(0xF0));
            code.extend(mov_eax(SELF_IPI));
            code.extend(store_eax(0x300));
            code
        }

        /// A two-vCPU Linux-profile board whose set loop serves the Local APIC window, running
        /// `code` at the entry, with the handler (`MOV EAX, 0; MOV [RBX+0xB0], EAX; IRETQ`) and the
        /// IDT gate of `VECTOR` in guest RAM. Returns the board and a state of IF = 1 that can run
        /// on any vCPU (a copy of the boot state).
        fn board_and_state(code: &[u8]) -> (LoadedFirmwareBoard, LongModeState) {
            let config = FirmwareBoardConfig {
                vcpu_count: 2,
                ..linux_config()
            };
            let mut board = load_firmware_image(&smp_image(minor2_image(code)), &config).unwrap();
            board.bus_mut().enable_apic_mmio_windows();
            let mut handler = mov_eax(0);
            handler.extend(store_eax(0xB0));
            handler.extend([0x48, 0xCF]); // IRETQ
            let mut gate = [0u8; 16];
            gate[0..2].copy_from_slice(&(HANDLER_AT as u16).to_le_bytes());
            gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
            gate[5] = 0x8E; // present, DPL 0, 64-bit interrupt gate
            gate[6..8].copy_from_slice(&((HANDLER_AT >> 16) as u16).to_le_bytes());
            let bus = board.bus_mut();
            bus.patch_physical_ram(GuestPhysicalAddress::new(HANDLER_AT), &handler)
                .unwrap();
            bus.patch_physical_ram(
                GuestPhysicalAddress::new(IDT_AT + u64::from(VECTOR) * 16),
                &gate,
            )
            .unwrap();
            // GDT: null, 64-bit ring-0 code (0x08), ring-0 data (0x10).
            let mut gdt = [0u8; 24];
            gdt[8..16].copy_from_slice(&0x00AF_9B00_0000_FFFFu64.to_le_bytes());
            gdt[16..24].copy_from_slice(&0x00CF_9300_0000_FFFFu64.to_le_bytes());
            board
                .bus_mut()
                .patch_physical_ram(GuestPhysicalAddress::new(GDT_AT), &gdt)
                .unwrap();
            let mut state = board.state().clone();
            state.cr3 = Some(board.cr3());
            state.cs_selector = Some(0x08);
            state.cs_cache = Some(od_isa::CodeSegmentDescriptorCache {
                base: 0,
                limit: u32::MAX,
                access: 0x9B,
                flags: 2,
            });
            state.ss_selector = Some(0x10);
            state.ss_cache = Some(od_isa::StackSegmentDescriptorCache {
                base: 0,
                limit: u32::MAX,
                access: 0x93,
                flags: 0,
            });
            state.gdtr = Some(od_isa::state::Gdtr {
                base: GDT_AT,
                limit: 0x17,
            });
            state.idtr = Some(od_isa::state::Idtr {
                base: IDT_AT,
                limit: 0xFFF,
            });
            state.rflags = 2 | (1 << 9);
            state.sti_shadow = Some(StiShadow::Clear);
            state.activity = Some(CpuActivity::Running);
            (board, state)
        }

        /// One call of the set loop of vCPU `vcpu`, with `source` as its interrupt source.
        fn run(
            board: &mut LoadedFirmwareBoard,
            vcpu: usize,
            state: &mut LongModeState,
            budget: u64,
            source: &mut dyn BoardIrqSource,
            counters: &mut IrqCounters,
        ) -> PagedCpl0SetReport {
            let (cli, sti, halt) = (
                CliProfile::NonPviLong64V1,
                StiProfile::NonPviLong64V1,
                HaltProfile::Long64V1,
            );
            let set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
                .with_cli(&cli)
                .with_cpu_owned_cr3(MovCr3Long64V1)
                .with_pio_u8()
                .with_halt(&halt)
                .with_sti(&sti);
            let cr3 = board.cr3();
            // PERF-05: the hook carries the device-access count of the bus, as the board loop's.
            let device_accesses = board.bus().device_access_counter();
            run_cpl0_set_paged_2m_ram_with_cache(
                state,
                board.bus_mut(),
                vcpu,
                cr3,
                FIRMWARE_EFER,
                AccessContext {
                    mode: InstructionMode::Long64,
                    privilege: PrivilegeLevel::Ring0,
                    origin: AccessOrigin::Explicit,
                },
                budget,
                INTEGER_FLAGS,
                &set,
                None,
                || false,
                |_| {},
                false,
                None,
                Some(IrqBoundaryHook {
                    source,
                    counters,
                    delivered_mirror: None,
                    boundary_flags: 0,
                    device_accesses: Some(&*device_accesses),
                    polled: None,
                    observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
                    cr8: None,
                }),
                None,
                None,
            )
        }

        fn irr_isr(board: &LoadedFirmwareBoard, vcpu: usize) -> (bool, bool) {
            board.local_apic_of(vcpu).unwrap().vector_state(VECTOR)
        }

        #[test]
        fn a_set_loop_of_vcpu_1_reads_its_own_apic_id_and_its_self_ipi_lands_in_its_own_irr() {
            let (mut board, mut state) = board_and_state(&guest());
            let (mut source, mut counters) = (NoIrqSource, IrqCounters::default());
            // 6 instructions retire; the pending vector (IRR of vCPU 1) is not offered to this
            // call's source, which is the empty one.
            let report = run(&mut board, 1, &mut state, 6, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 6, "{report:?}");
            assert_eq!(report.memory_error, None, "{report:?}");
            // The APIC ID register reads the index of the vCPU in bits 31:24 (SDM).
            assert_eq!(state.gpr[Register::Rcx as usize], 1 << 24);
            // The self-IPI is in the IRR of vCPU 1 and of no other LAPIC.
            assert_eq!(irr_isr(&board, 1), (true, false));
            assert_eq!(irr_isr(&board, 0), (false, false));
            // The SVR write enabled vCPU 1's LAPIC only.
            assert_eq!(
                board.local_apic_of(1).unwrap().spurious_vector(),
                Some(0xFF)
            );
            assert_eq!(
                board.local_apic_of(0).unwrap().eligible(),
                None,
                "vCPU 0's LAPIC is untouched"
            );
        }

        #[test]
        fn the_same_guest_on_vcpu_0_is_the_old_path() {
            let (mut board, mut state) = board_and_state(&guest());
            let (mut source, mut counters) = (NoIrqSource, IrqCounters::default());
            let report = run(&mut board, 0, &mut state, 6, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 6, "{report:?}");
            assert_eq!(state.gpr[Register::Rcx as usize], 0);
            assert_eq!(irr_isr(&board, 0), (true, false));
            assert_eq!(irr_isr(&board, 1), (false, false));
        }

        #[test]
        fn lapic_irq_source_of_vcpu_1_delivers_through_the_idt_and_the_eoi_clears_isr_of_vcpu_1() {
            let (mut board, mut state) = board_and_state(&guest());
            let lapic1 = board.local_apic_of(1).unwrap();
            let mut source = LapicIrqSource::new(lapic1);
            let mut counters = IrqCounters::default();
            let rsp = state.gpr[Register::Rsp as usize];
            // 6 guest instructions, the delivery at the boundary after the ICR write (retires
            // nothing), then the handler's first instruction.
            let report = run(&mut board, 1, &mut state, 7, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 7, "{report:?}");
            assert_eq!(counters.irqs_delivered, 1);
            assert_eq!(
                state.rip,
                HANDLER_AT + 5,
                "inside the handler of the IDT gate"
            );
            assert_eq!(state.rflags & (1 << 9), 0, "an interrupt gate clears IF");
            assert_eq!(state.gpr[Register::Rsp as usize], (rsp & !15) - 40);
            // Acknowledged in vCPU 1's LAPIC (IRR -> ISR) and in no other.
            assert_eq!(irr_isr(&board, 1), (false, true));
            assert_eq!(irr_isr(&board, 0), (false, false));
            // The handler's EOI (written as vCPU 1) clears the ISR of vCPU 1; the IRETQ returns.
            let report = run(&mut board, 1, &mut state, 2, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 2, "{report:?}");
            assert_eq!(counters.irqs_delivered, 1);
            assert_eq!(irr_isr(&board, 1), (false, false));
            assert_eq!(irr_isr(&board, 0), (false, false));
            assert_eq!(state.rflags & (1 << 9), 1 << 9, "IRETQ restores IF");
        }

        #[test]
        fn an_eoi_of_vcpu_1_does_not_touch_the_isr_of_vcpu_0() {
            // The same vector is in service on both processors; vCPU 1's handler writes EOI.
            let (mut board, mut state) = board_and_state(&guest());
            let lapic0 = board.local_apic_of(0).unwrap();
            let lapic1 = board.local_apic_of(1).unwrap();
            let (mut source0, mut source1) = (
                LapicIrqSource::new(lapic0.clone()),
                LapicIrqSource::new(lapic1),
            );
            let mut counters = IrqCounters::default();
            // vCPU 0 runs the guest to the delivery of its own self-IPI: ISR of vCPU 0 holds it.
            let mut state0 = state.clone();
            run(&mut board, 0, &mut state0, 7, &mut source0, &mut counters);
            assert_eq!(irr_isr(&board, 0), (false, true));
            // vCPU 1 does the same and then runs its handler to the EOI and the IRETQ.
            run(&mut board, 1, &mut state, 7, &mut source1, &mut counters);
            assert_eq!(irr_isr(&board, 1), (false, true));
            run(&mut board, 1, &mut state, 2, &mut source1, &mut counters);
            assert_eq!(irr_isr(&board, 1), (false, false));
            assert_eq!(
                irr_isr(&board, 0),
                (false, true),
                "vCPU 0 is still in service"
            );
        }

        /// PERF-05: a source that counts its questions; the vector it answers is fixed.
        struct CountingSource {
            polls: std::sync::Arc<std::sync::atomic::AtomicU64>,
            stable: bool,
            vector: Option<u8>,
        }

        impl CountingSource {
            fn new(
                stable: bool,
                vector: Option<u8>,
            ) -> (Self, std::sync::Arc<std::sync::atomic::AtomicU64>) {
                let polls = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                (
                    Self {
                        polls: polls.clone(),
                        stable,
                        vector,
                    },
                    polls,
                )
            }
        }

        impl BoardIrqSource for CountingSource {
            fn pending_vector(&self) -> Option<u8> {
                self.polls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.vector
            }

            fn acknowledge(&mut self, _vector: u8) {}

            fn next_deadline_ns(&self) -> Option<u64> {
                None
            }

            fn stable_between_device_accesses(&self) -> bool {
                self.stable
            }
        }

        /// PERF-05: a source that does not claim stability is asked at every boundary, also when
        /// no device is reached (the hook has the count of device accesses).
        #[test]
        fn a_source_that_is_not_stable_is_asked_at_every_boundary() {
            let (mut board, mut state) = board_and_state(&[0x90; 8]);
            let (mut source, polls) = CountingSource::new(false, None);
            let mut counters = IrqCounters::default();
            let report = run(&mut board, 0, &mut state, 8, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 8, "{report:?}");
            assert_eq!(polls.load(std::sync::atomic::Ordering::Relaxed), 8);
        }

        /// PERF-05: a stable source is asked at the first boundary of the call and again only after a
        /// guest access reached a device (here a port read: `in al, 0x21`, then 3 `nop`).
        #[test]
        fn a_stable_source_is_asked_again_only_after_a_device_access() {
            let (mut board, mut state) = board_and_state(&[0x90; 8]);
            let (mut source, polls) = CountingSource::new(true, None);
            let mut counters = IrqCounters::default();
            let report = run(&mut board, 0, &mut state, 8, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 8, "{report:?}");
            assert_eq!(
                polls.load(std::sync::atomic::Ordering::Relaxed),
                1,
                "no device access: one question for the 8 boundaries"
            );

            let (mut board, mut state) = board_and_state(&[0xE4, 0x21, 0x90, 0x90, 0x90]);
            let before = board
                .bus()
                .device_access_counter()
                .load(std::sync::atomic::Ordering::Relaxed);
            let (mut source, polls) = CountingSource::new(true, None);
            let report = run(&mut board, 0, &mut state, 4, &mut source, &mut counters);
            assert_eq!(report.instructions_executed, 4, "{report:?}");
            let after = board
                .bus()
                .device_access_counter()
                .load(std::sync::atomic::Ordering::Relaxed);
            assert!(after > before, "the port read reached a device");
            // Boundary 1 asks; the boundary after the port read asks again; the last two reuse.
            assert_eq!(polls.load(std::sync::atomic::Ordering::Relaxed), 2);
        }

        /// PERF-05: the refusal counters count at every boundary on the saved answer.
        #[test]
        fn the_refusal_counters_count_every_boundary_on_a_saved_answer() {
            for stable in [false, true] {
                let (mut board, mut state) = board_and_state(&[0x90; 8]);
                state.rflags = 2; // IF = 0
                let (mut source, polls) = CountingSource::new(stable, Some(VECTOR));
                let mut counters = IrqCounters::default();
                let report = run(&mut board, 0, &mut state, 5, &mut source, &mut counters);
                assert_eq!(report.instructions_executed, 5, "{report:?}");
                assert_eq!(counters.irq_refused_masked, 5, "stable = {stable}");
                assert_eq!(counters.irq_refused_shadow, 0);
                assert_eq!(counters.irqs_delivered, 0);
                assert_eq!(
                    polls.load(std::sync::atomic::Ordering::Relaxed),
                    if stable { 1 } else { 5 },
                    "stable = {stable}"
                );
            }
        }
    }
}

//! Read-only diagnostic translation probe for the admitted Long64 4 KiB profile.

use crate::{
    AccessWidth, GuestPhysicalAddress, GuestPhysicalRange, MemoryAccessError, MemoryRegionKind,
    PhysicalMemory,
};
use od_isa::memory::{
    AccessContext, AccessKind, PageFaultRecord, PrivilegeLevel, page_fault_error_code,
};
use std::fmt;

pub mod pae;
pub mod pg32;

const CR0_PE: u64 = 1 << 0;
const CR0_MP: u64 = 1 << 1;
const CR0_EM: u64 = 1 << 2;
const CR0_TS: u64 = 1 << 3;
const CR0_ET: u64 = 1 << 4;
const CR0_NE: u64 = 1 << 5;
const CR0_WP: u64 = 1 << 16;
const CR0_AM: u64 = 1 << 18;
const CR0_NW: u64 = 1 << 29;
const CR0_CD: u64 = 1 << 30;
const CR0_PG: u64 = 1 << 31;
// CR0.AM only gates the alignment check of CPL3 accesses (together with EFLAGS.AC), which the model
// does not perform, and the walker never reads it: a snapshot-only bit (S4-38L7f). CR0.CD and CR0.NW
// (S7-32 slice I) control caching; the model has no caches, so they do not change translation or
// any access, and the walker never reads them: snapshot-only bits. The CPU refuses NW without CD
// (#GP(0)); the walker does not repeat that check.
const CR0_ALLOWED: u64 = CR0_PE
    | CR0_MP
    | CR0_EM
    | CR0_TS
    | CR0_ET
    | CR0_NE
    | CR0_WP
    | CR0_AM
    | CR0_NW
    | CR0_CD
    | CR0_PG;
const CR4_DE: u64 = 1 << 3;
const CR4_PAE: u64 = 1 << 5;
const CR4_PSE: u64 = 1 << 4;
const CR4_MCE: u64 = 1 << 6;
const CR4_PGE: u64 = 1 << 7;
const CR4_OSFXSR: u64 = 1 << 9;
const CR4_OSXMMEXCPT: u64 = 1 << 10;
// CR4.PSE does not change IA-32e translation (the PS bit of a PDE is always honored), so it is
// admitted as a snapshot-only bit (S4-38L7c); the walker never reads it. CR4.PGE only enables
// global pages (the G bit of a PTE); the model has no TLB and the walker never reads the G bit
// (bit 8 of a leaf entry), so PGE is likewise a snapshot-only bit (S4-38L7d). CR4.DE (debug
// extensions: DR4/DR5 and I/O breakpoints) and CR4.MCE (the #MC exception) are CPU-side bits that do
// not take part in translation (S7-32 slice I): snapshot-only as well. Which of them a guest may set
// is the CPU's decision (the CPL0 set's policy and CPUID member), not the walker's; the walker is
// shared by every profile and only states that these bits do not change a walk.
const CR4_ALLOWED: u64 =
    CR4_DE | CR4_PAE | CR4_PSE | CR4_MCE | CR4_PGE | CR4_OSFXSR | CR4_OSXMMEXCPT | (1 << 18);
// The RDSSPQ RDX turbo template is a NOP only while CET is disabled.
const _: () = assert!(CR4_ALLOWED & (1 << 23) == 0);
const EFER_SCE: u64 = 1;
const EFER_LME: u64 = 1 << 8;
const EFER_LMA: u64 = 1 << 10;
const EFER_NXE: u64 = 1 << 11;
const EFER_ALLOWED: u64 = EFER_SCE | EFER_LME | EFER_LMA | EFER_NXE;
const CR3_HIGH_MASK: u64 = !((1u64 << 36) - 1);
const ENTRY_ADDRESS_RESERVED: u64 = ((1u64 << 16) - 1) << 36;
const ENTRY_NX: u64 = 1 << 63;
const ENTRY_PRESENT: u64 = 1;
const ENTRY_WRITABLE: u64 = 1 << 1;
const ENTRY_USER: u64 = 1 << 2;
const ENTRY_PS_OR_PAT: u64 = 1 << 7;
const ENTRY_NX_BIT: u64 = 1 << 63;
const ENTRY_ADDRESS_MASK: u64 = ((1u64 << 36) - 1) & !0xfff;
const ENTRY_2M_RESERVED: u64 = 0x1fe000;
/// S6-31: the bits of a paging entry the translation ignores (the profile has no protection
/// keys): 9..=11 and 52..=62. Bits 59..=62 are ignored only because CR4.PKE is not allowed
/// (`CR4_ALLOWED`); if PKE is ever allowed, revise this mask.
pub(crate) const ENTRY_IGNORED: u64 = (0b111 << 9) | (0x7ff << 52);
const _: () = assert!(
    CR4_ALLOWED & (1 << 22) == 0,
    "CR4.PKE allowed: revise ENTRY_IGNORED"
);

/// Guest linear address; distinct from a guest physical address and host pointer.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GuestLinearAddress(u64);

impl GuestLinearAddress {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Explicit snapshot admitted by the bounded four-level Long64 probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Long64ProbeConfig {
    cr0: u64,
    cr3: u64,
    cr4: u64,
    efer: u64,
}

impl Long64ProbeConfig {
    pub fn new(cr0: u64, cr3: u64, cr4: u64, efer: u64) -> Result<Self, ProbeConfigError> {
        validate_mask("CR0", cr0, CR0_ALLOWED)?;
        if cr0 & CR0_ET == 0 {
            return Err(ProbeConfigError::Cr0EtRequired { value: cr0 });
        }
        if cr0 & (CR0_PE | CR0_PG) != CR0_PE | CR0_PG {
            return Err(ProbeConfigError::RequiredBits {
                register: "CR0",
                bits: CR0_PE | CR0_PG,
            });
        }
        validate_mask("CR4", cr4, CR4_ALLOWED)?;
        if cr4 & CR4_PAE == 0 {
            return Err(ProbeConfigError::RequiredBits {
                register: "CR4",
                bits: CR4_PAE,
            });
        }
        validate_mask("EFER", efer, EFER_ALLOWED)?;
        // CR0.PG = 1, CR4.PAE = 1 and neither LME nor LMA: PAE paging of a protected-mode vCPU. Named
        // exactly, because it is a valid architectural state that the four-level path does not run, not
        // a missing bit (S2-25n).
        if efer & (EFER_LME | EFER_LMA) == 0 {
            return Err(ProbeConfigError::PaeProtectedMode { cr0, cr4, efer });
        }
        if efer & (EFER_LME | EFER_LMA) != EFER_LME | EFER_LMA {
            return Err(ProbeConfigError::RequiredBits {
                register: "EFER",
                bits: EFER_LME | EFER_LMA,
            });
        }
        if cr3 & CR3_HIGH_MASK != 0 {
            return Err(ProbeConfigError::InvalidCr3 {
                value: cr3,
                offending_bits: cr3 & CR3_HIGH_MASK,
            });
        }
        Ok(Self {
            cr0,
            cr3,
            cr4,
            efer,
        })
    }

    /// Builds an immutable diagnostic snapshot from CPU-owned control state.
    /// CR3 remains an explicit argument for callers without modeled CR3; when
    /// the CPU state carries CR3, it must match this snapshot value.
    pub fn from_cpu_state(
        state: &od_isa::state::LongModeState,
        cr3: u64,
        efer: u64,
    ) -> Result<Self, ProbeConfigError> {
        if let Some(cpu_cr3) = state.cr3
            && cpu_cr3 != cr3
        {
            return Err(ProbeConfigError::Cr3Mismatch {
                cpu_cr3,
                snapshot_cr3: cr3,
            });
        }
        let cr0 = state
            .cr0
            .ok_or(ProbeConfigError::MissingCpuRegister { register: "CR0" })?;
        let cr4 = state
            .cr4
            .ok_or(ProbeConfigError::MissingCpuRegister { register: "CR4" })?;
        Self::new(cr0, cr3, cr4, efer)
    }

    pub const fn cr0(self) -> u64 {
        self.cr0
    }
    pub const fn cr3(self) -> u64 {
        self.cr3
    }
    pub const fn cr4(self) -> u64 {
        self.cr4
    }
    pub const fn efer(self) -> u64 {
        self.efer
    }

    pub(crate) fn root(self) -> u64 {
        self.cr3 & ENTRY_ADDRESS_MASK
    }
    pub(crate) fn write_protect(self) -> bool {
        self.cr0 & CR0_WP != 0
    }
    pub(crate) fn nxe(self) -> bool {
        self.efer & EFER_NXE != 0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeConfigError {
    MissingCpuRegister {
        register: &'static str,
    },
    Cr3Mismatch {
        cpu_cr3: u64,
        snapshot_cr3: u64,
    },
    Cr0EtRequired {
        value: u64,
    },
    UnsupportedBits {
        register: &'static str,
        value: u64,
        offending_bits: u64,
    },
    RequiredBits {
        register: &'static str,
        bits: u64,
    },
    InvalidCr3 {
        value: u64,
        offending_bits: u64,
    },
    /// The state is PAE paging of a protected-mode vCPU (CR0.PG = 1, CR4.PAE = 1, EFER.LME = LMA = 0;
    /// S2-25n). A valid state, but not one of the four-level Long64 probe, the host loop or the JIT
    /// entries: they fetch, decode and execute 64-bit code over a four-level snapshot, and no
    /// 32-bit protected-mode executor runs on the board's PAE adapter yet
    /// ([`crate::PagedPaeMemoryAdapter`] serves the operands once one exists). Refused before any
    /// fetch, walk, accessed bit or retirement.
    PaeProtectedMode {
        cr0: u64,
        cr4: u64,
        efer: u64,
    },
    /// The CPL requested by the CS selector RPL of the CPU state disagrees
    /// with the CPL of the translation-context key (S4-16f).
    CplMismatch {
        cs_selector: u16,
        key_cpl: u8,
    },
}

impl fmt::Display for ProbeConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsupported Long64 probe configuration: {self:?}")
    }
}
impl std::error::Error for ProbeConfigError {}

fn validate_mask(register: &'static str, value: u64, allowed: u64) -> Result<(), ProbeConfigError> {
    let offending_bits = value & !allowed;
    if offending_bits != 0 {
        return Err(ProbeConfigError::UnsupportedBits {
            register,
            value,
            offending_bits,
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageTableLevel {
    Pml4,
    Pdpt,
    Pd,
    Pt,
}

impl PageTableLevel {
    const fn index_shift(self) -> u32 {
        match self {
            Self::Pml4 => 39,
            Self::Pdpt => 30,
            Self::Pd => 21,
            Self::Pt => 12,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WalkEntry {
    pub level: PageTableLevel,
    pub index: u16,
    pub entry_address: GuestPhysicalAddress,
    pub entry_value: u64,
}
// Keep these entry checks local to serialized observations. Sharing them with the live walk
// changed its generated hot path and slowed the 4 KiB first-Accessed case. Parity tests below
// exercise the validator against actual walks.
fn long64_observation_reserved_bits(
    level: PageTableLevel,
    value: u64,
    nxe: bool,
    large_leaf: bool,
) -> u64 {
    let mut reserved_bits = value & ENTRY_ADDRESS_RESERVED;
    if !nxe {
        reserved_bits |= value & ENTRY_NX;
    }
    if matches!(level, PageTableLevel::Pml4 | PageTableLevel::Pdpt) && value & ENTRY_PS_OR_PAT != 0
    {
        reserved_bits |= ENTRY_PS_OR_PAT;
    }
    if large_leaf {
        reserved_bits |= value & ENTRY_2M_RESERVED;
    }
    reserved_bits
}

/// Verifies a schema-20 MMU-gather observation of a CPL0 explicit write translation in the
/// four-level 4 KiB / 2 MiB profile. This validates the trace without accessing guest state.
pub fn validate_long64_read_only_walk_observation(
    linear: u64,
    cr3: u64,
    entries: &[WalkEntry],
    status: &str,
    terminal_level: Option<PageTableLevel>,
    leaf_size: Option<u64>,
    translated_physical: Option<u64>,
    write_protect: bool,
    nxe: bool,
) -> bool {
    if !canonical_linear_address(linear) || entries.len() > 4 || cr3 & CR3_HIGH_MASK != 0 {
        return false;
    }
    let levels = [
        PageTableLevel::Pml4,
        PageTableLevel::Pdpt,
        PageTableLevel::Pd,
        PageTableLevel::Pt,
    ];
    let mut table_base = cr3 & ENTRY_ADDRESS_MASK;
    let mut effective_writable = true;
    let mut leaf = None;
    for (position, entry) in entries.iter().enumerate() {
        let level = levels[position];
        let index = ((linear >> level.index_shift()) & 0x1ff) as u16;
        let entry_address = table_base + u64::from(index) * 8;
        if entry.level != level
            || entry.index != index
            || entry.entry_address.get() != entry_address
        {
            return false;
        }
        let value = entry.entry_value;
        if value & ENTRY_PRESENT == 0 {
            return position + 1 == entries.len()
                && status == "non_present"
                && terminal_level == Some(level)
                && leaf_size.is_none()
                && translated_physical.is_none();
        }
        let large_leaf = level == PageTableLevel::Pd && value & ENTRY_PS_OR_PAT != 0;
        if long64_observation_reserved_bits(level, value, nxe, large_leaf) != 0 {
            return position + 1 == entries.len()
                && status == "read_error"
                && terminal_level == Some(level)
                && leaf_size.is_none()
                && translated_physical.is_none();
        }
        effective_writable &= value & ENTRY_WRITABLE != 0;
        if large_leaf || level == PageTableLevel::Pt {
            leaf = Some((
                level,
                value,
                if large_leaf { 2 * 1024 * 1024 } else { 4096 },
            ));
            if position + 1 != entries.len() {
                return false;
            }
            break;
        }
        table_base = value & ENTRY_ADDRESS_MASK;
    }
    let Some((level, value, expected_leaf_size)) = leaf else {
        let expected_terminal = entries.last().map_or(Some(PageTableLevel::Pml4), |last| {
            levels.get(entries.len()).copied().or(Some(last.level))
        });
        return status == "read_error"
            && terminal_level == expected_terminal
            && leaf_size.is_none()
            && translated_physical.is_none();
    };
    if terminal_level != Some(level) || leaf_size != Some(expected_leaf_size) {
        return false;
    }
    let write_denied = !effective_writable && write_protect;
    if status == "protection" {
        return write_denied && translated_physical.is_none();
    }
    if status != "translated" || write_denied {
        return false;
    }
    let address_mask = if expected_leaf_size == 4096 {
        ENTRY_ADDRESS_MASK
    } else {
        ENTRY_ADDRESS_MASK & !((1 << 21) - 1)
    };
    let expected_physical = (value & address_mask) | (linear & (expected_leaf_size - 1));
    translated_physical == Some(expected_physical)
}

const fn canonical_linear_address(value: u64) -> bool {
    let upper = value >> 48;
    if value & (1 << 47) == 0 {
        upper == 0
    } else {
        upper == 0xffff
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WalkTrace {
    entries: [Option<WalkEntry>; 4],
    len: usize,
}

impl WalkTrace {
    const fn new() -> Self {
        Self {
            entries: [None; 4],
            len: 0,
        }
    }
    fn push(&mut self, entry: WalkEntry) {
        self.entries[self.len] = Some(entry);
        self.len += 1;
    }
    /// S6-25: the walk re-read the entry of the level it is on (a concurrent writer changed it
    /// under the accessed-bit replace), so the trace keeps the value of the last read.
    fn replace_last(&mut self, entry: WalkEntry) {
        self.entries[self.len - 1] = Some(entry);
    }
    pub fn entries(&self) -> &[Option<WalkEntry>; 4] {
        &self.entries
    }
    pub const fn len(&self) -> usize {
        self.len
    }
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectivePermissions {
    pub user: bool,
    pub writable: bool,
    pub execute_disabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Translation4K {
    pub linear: GuestLinearAddress,
    pub physical: GuestPhysicalAddress,
    pub page_base: GuestPhysicalAddress,
    pub offset: u16,
    pub permissions: EffectivePermissions,
    pub leaf_entry_address: GuestPhysicalAddress,
    pub leaf_entry_value: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageFaultReason {
    NotPresent {
        level: PageTableLevel,
    },
    ReservedBits {
        level: PageTableLevel,
        offending_bits: u64,
    },
    Protection {
        user_denied: bool,
        write_denied: bool,
        execute_denied: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageFaultProbe {
    pub linear: GuestLinearAddress,
    pub access: AccessKind,
    pub page_privilege: PrivilegeLevel,
    /// Literal x86 PFEC fields for this probe result; this value is diagnostic only.
    pub error_code: u32,
    pub reason: PageFaultReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NonCanonicalAddress {
    pub linear: GuestLinearAddress,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeAccessError {
    TableRead {
        level: PageTableLevel,
        entry_address: GuestPhysicalAddress,
        source: MemoryAccessError,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeError {
    NonCanonical(NonCanonicalAddress),
    UnsupportedPageSize {
        level: PageTableLevel,
        entry_address: GuestPhysicalAddress,
        entry_value: u64,
    },
    Access(ProbeAccessError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeOutcome {
    Translated(Translation4K),
    PageFault(PageFaultProbe),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeReport {
    pub outcome: Result<ProbeOutcome, ProbeError>,
    pub trace: WalkTrace,
}

/// Walk exactly four little-endian entries. This pure probe has no TLB, no A/D
/// writes, no final operand access, and does not deliver architectural faults.
pub fn probe_long64_4k(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    address: GuestLinearAddress,
    access: AccessKind,
    context: AccessContext,
) -> ProbeReport {
    let mut trace = WalkTrace::new();
    if !is_canonical_48(address.0) {
        return ProbeReport {
            outcome: Err(ProbeError::NonCanonical(NonCanonicalAddress {
                linear: address,
            })),
            trace,
        };
    }
    let privilege = context.page_privilege();
    let mut table_base = paging.root();
    let levels = [
        PageTableLevel::Pml4,
        PageTableLevel::Pdpt,
        PageTableLevel::Pd,
        PageTableLevel::Pt,
    ];
    let mut effective = EffectivePermissions {
        user: true,
        writable: true,
        execute_disabled: false,
    };
    let mut leaf = (GuestPhysicalAddress::new(0), 0);
    for level in levels {
        let index = ((address.0 >> level.index_shift()) & 0x1ff) as u16;
        let entry_address = GuestPhysicalAddress::new(table_base + u64::from(index) * 8);
        let entry_value = match read_table_entry(memory, entry_address) {
            Ok(value) => value,
            Err(source) => {
                return ProbeReport {
                    outcome: Err(ProbeError::Access(ProbeAccessError::TableRead {
                        level,
                        entry_address,
                        source,
                    })),
                    trace,
                };
            }
        };
        trace.push(WalkEntry {
            level,
            index,
            entry_address,
            entry_value,
        });
        if entry_value & ENTRY_PRESENT == 0 {
            let fault = page_fault(
                address,
                access,
                context,
                false,
                false,
                level,
                PageFaultReason::NotPresent { level },
                paging.nxe(),
            );
            return ProbeReport {
                outcome: Ok(ProbeOutcome::PageFault(fault)),
                trace,
            };
        }
        let mut offending = entry_value & ENTRY_ADDRESS_RESERVED;
        if !paging.nxe() {
            offending |= entry_value & ENTRY_NX;
        }
        // S4-10c: PS=1 in a PDPTE is reserved in the declared profile (no
        // 1 GiB pages), exactly like PML4E bit 7 from S4-10a.
        if matches!(level, PageTableLevel::Pml4 | PageTableLevel::Pdpt)
            && entry_value & ENTRY_PS_OR_PAT != 0
        {
            offending |= ENTRY_PS_OR_PAT;
        }
        if level == PageTableLevel::Pd && entry_value & ENTRY_PS_OR_PAT != 0 {
            return ProbeReport {
                outcome: Err(ProbeError::UnsupportedPageSize {
                    level,
                    entry_address,
                    entry_value,
                }),
                trace,
            };
        }
        if offending != 0 {
            let fault = page_fault(
                address,
                access,
                context,
                true,
                true,
                level,
                PageFaultReason::ReservedBits {
                    level,
                    offending_bits: offending,
                },
                paging.nxe(),
            );
            return ProbeReport {
                outcome: Ok(ProbeOutcome::PageFault(fault)),
                trace,
            };
        }
        effective.user &= entry_value & ENTRY_USER != 0;
        effective.writable &= entry_value & ENTRY_WRITABLE != 0;
        effective.execute_disabled |= entry_value & ENTRY_NX_BIT != 0;
        leaf = (entry_address, entry_value);
        if level != PageTableLevel::Pt {
            table_base = entry_value & ENTRY_ADDRESS_MASK;
        }
    }
    let is_user = privilege == PrivilegeLevel::Ring3;
    let user_denied = is_user && !effective.user;
    let write_denied =
        access == AccessKind::Write && !effective.writable && (is_user || paging.write_protect());
    let execute_denied = access == AccessKind::Fetch && paging.nxe() && effective.execute_disabled;
    if user_denied || write_denied || execute_denied {
        let fault = page_fault(
            address,
            access,
            context,
            true,
            false,
            PageTableLevel::Pt,
            PageFaultReason::Protection {
                user_denied,
                write_denied,
                execute_denied,
            },
            paging.nxe(),
        );
        return ProbeReport {
            outcome: Ok(ProbeOutcome::PageFault(fault)),
            trace,
        };
    }
    let offset = (address.0 & 0xfff) as u16;
    let page_base = GuestPhysicalAddress::new(leaf.1 & ENTRY_ADDRESS_MASK);
    let translation = Translation4K {
        linear: address,
        physical: GuestPhysicalAddress::new(page_base.get() | u64::from(offset)),
        page_base,
        offset,
        permissions: effective,
        leaf_entry_address: leaf.0,
        leaf_entry_value: leaf.1,
    };
    ProbeReport {
        outcome: Ok(ProbeOutcome::Translated(translation)),
        trace,
    }
}

fn page_fault(
    address: GuestLinearAddress,
    access: AccessKind,
    context: AccessContext,
    present: bool,
    reserved: bool,
    _level: PageTableLevel,
    reason: PageFaultReason,
    nxe: bool,
) -> PageFaultProbe {
    let error_code = page_fault_error_code(access, context, present, reserved, nxe);
    PageFaultProbe {
        linear: address,
        access,
        page_privilege: context.page_privilege(),
        error_code,
        reason,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstructionProbeOutcome {
    Translated(Translation4K),
    PageFault {
        record: PageFaultRecord,
        reason: PageFaultReason,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstructionProbeReport {
    pub outcome: Result<InstructionProbeOutcome, ProbeError>,
    pub trace: WalkTrace,
}

/// One RAM operation performed only after a complete four-level translation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RamAccessOperation {
    Fetch,
    Read {
        width: AccessWidth,
    },
    /// An unlocked RMW destination read, translated as a write without setting D.
    ReadForWrite {
        width: AccessWidth,
    },
    /// One bounded 10-byte LIDT/LGDT pseudo-descriptor read from RAM.
    ReadPseudoDescriptor,
    Write {
        width: AccessWidth,
        value: u64,
    },
    /// S6-31: the translation half of a locked read-modify-write (`LOCK` forms and `XCHG` with
    /// memory). It does what the serial read-then-write of S6-20 did to the page tables and
    /// nothing to the data: a read walk (accessed bits, the faults of a read), then a write walk
    /// (the faults of a write, accessed and dirty bits), then the physical region of the operand
    /// is checked; the outcome is [`TrackedAccessOutcome::Located`], the physical address, on
    /// which the caller runs the host atomic operation. No byte of the operand is read or
    /// written here, and an MMIO operand is refused before any device or dirty bit is touched.
    AtomicTarget {
        width: AccessWidth,
    },
    /// M1c-5: validate a locked 16-byte operand using a write-first page walk, including Ring 0.
    /// The whole operand's physical region is checked before committing the leaf dirty bit.
    AtomicTargetWriteFirst {
        width: u8,
    },
}

impl RamAccessOperation {
    const fn access_kind(self) -> AccessKind {
        match self {
            Self::Fetch => AccessKind::Fetch,
            Self::Read { .. } | Self::ReadPseudoDescriptor => AccessKind::Read,
            Self::Write { .. }
            | Self::ReadForWrite { .. }
            | Self::AtomicTarget { .. }
            | Self::AtomicTargetWriteFirst { .. } => AccessKind::Write,
        }
    }

    const fn width(self) -> u8 {
        match self {
            Self::Fetch => 1,
            Self::Read { width }
            | Self::ReadForWrite { width }
            | Self::Write { width, .. }
            | Self::AtomicTarget { width } => width.bytes(),
            Self::AtomicTargetWriteFirst { width } => width,
            Self::ReadPseudoDescriptor => 10,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackedAccessRequest {
    pub instruction_rip: u64,
    pub address: GuestLinearAddress,
    pub context: AccessContext,
    pub operation: RamAccessOperation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdBit {
    Accessed,
    Dirty,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdUpdate {
    pub level: PageTableLevel,
    pub address: GuestPhysicalAddress,
    pub before: u64,
    pub after: u64,
    pub bit: AdBit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackedAccessOutcome {
    Fetched(u8),
    Read(u64),
    ReadPseudoDescriptor([u8; 10]),
    Written,
    /// S6-31: the physical address of a locked operand after both walks
    /// ([`RamAccessOperation::AtomicTarget`]).
    Located(GuestPhysicalAddress),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TrackedAccessError {
    CrossesPage {
        address: GuestLinearAddress,
        width: u8,
    },
    NonCanonical(NonCanonicalAddress),
    UnsupportedPageSize {
        level: PageTableLevel,
        entry_address: GuestPhysicalAddress,
        entry_value: u64,
    },
    PageFault {
        record: PageFaultRecord,
        reason: PageFaultReason,
    },
    TableRead {
        level: PageTableLevel,
        entry_address: GuestPhysicalAddress,
        source: MemoryAccessError,
    },
    TableWrite {
        level: PageTableLevel,
        entry_address: GuestPhysicalAddress,
        bit: AdBit,
        source: MemoryAccessError,
    },
    OperandPhysical {
        address: GuestPhysicalAddress,
        source: MemoryAccessError,
    },
    /// S6-25: a table entry changed under the compare-and-replace of its accessed/dirty update in
    /// a way the update cannot absorb: more than [`TABLE_REPLACE_RETRY_LIMIT`] failed replaces in
    /// a row, or (dirty bit) a bit that takes part in the translation changed after the walk
    /// validated it. No operand effect has happened; this is a bounded-profile rejection like
    /// `LtrTransactionError::TranslationChanged`, not a guest fault.
    TableEntryChanged {
        level: PageTableLevel,
        entry_address: GuestPhysicalAddress,
        bit: AdBit,
        observed: u64,
    },
    /// The RAM-only tracked path does not dispatch physical MMIO accesses.
    DeviceUnavailable {
        address: GuestPhysicalAddress,
    },
    MmioBackend {
        address: GuestPhysicalAddress,
        message: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MmioDispatchError {
    Backend(String),
}

/// The physical range `(base, size)` an MMIO dispatch is allowed to serve.
pub(crate) type MmioWindow = (u64, u64);

type MmioDispatch<'a> =
    dyn FnMut(GuestPhysicalAddress, u8, RamAccessOperation) -> Result<u64, MmioDispatchError> + 'a;

/// The report retains the walk trace and committed A/D writes. Notifications
/// for all committed writes, including the final operand, go only to the caller
/// supplied callback and are not copied into this report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackedAccessReport {
    pub outcome: Result<TrackedAccessOutcome, TrackedAccessError>,
    pub trace: WalkTrace,
    pub ad_updates: [Option<AdUpdate>; 5],
    pub ad_update_count: usize,
}

#[derive(Clone, Copy)]
struct WalkTranslation {
    physical: GuestPhysicalAddress,
    leaf_address: GuestPhysicalAddress,
    leaf_value: u64,
    leaf_level: PageTableLevel,
    /// Physical bases of the tables visited (PML4 first); levels not visited
    /// (past a 2 MiB leaf) are `None`.
    table_pages: [Option<GuestPhysicalAddress>; 4],
}

struct WalkResult {
    translation: Result<WalkTranslation, TrackedAccessError>,
    trace: WalkTrace,
    ad_updates: [Option<AdUpdate>; 4],
    ad_update_count: usize,
}

/// Result of one compare-and-replace of a table entry (S6-25).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TableReplace {
    /// The entry held `expected` and now holds the replacement.
    Replaced,
    /// The entry no longer held `expected`; it holds this value and nothing was written.
    Changed(u64),
}

/// How many failed replaces in a row one accessed/dirty update tolerates before it gives up with
/// [`TrackedAccessError::TableEntryChanged`]. With the interleaving scheduler a replace never
/// fails (an instruction is indivisible); the bound only keeps a misbehaving backend from
/// looping forever.
pub(crate) const TABLE_REPLACE_RETRY_LIMIT: u32 = 16;

/// The table-entry writer seam: `(memory, entry address, expected old value, replacement,
/// committed-write callback)`. It is the compare-and-replace of S6-25.
type TrackedTableWriter<'a> = dyn FnMut(
        &PhysicalMemory,
        GuestPhysicalAddress,
        u64,
        u64,
        &mut dyn FnMut(GuestPhysicalRange),
    ) -> Result<TableReplace, MemoryAccessError>
    + 'a;

impl From<Result<(), u64>> for TableReplace {
    fn from(result: Result<(), u64>) -> Self {
        match result {
            Ok(()) => Self::Replaced,
            Err(observed) => Self::Changed(observed),
        }
    }
}

/// Default writer for tracked page-table updates. A crossing Turbo fetch
/// uses the same atomic operation with a narrower watch notification.
fn compare_replace_table_entry(
    memory: &PhysicalMemory,
    address: GuestPhysicalAddress,
    expected: u64,
    replacement: u64,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
) -> Result<TableReplace, MemoryAccessError> {
    memory
        .compare_replace_u64(address, expected, replacement, committed_write)
        .map(TableReplace::from)
}

/// The single place that commits the D (dirty) bit of a leaf entry (S4-09e). Both the tracked
/// access (`access_long64_4k_internal_windowed`) and the LTR descriptor transaction
/// (`commit_paged_ltr_descriptor_with_writer`) go through it, and the write itself goes through
/// the `table_writer` seam like every other table-entry write. Returns `Ok(None)` when D is already
/// set (nothing is written, no callback), `Ok(Some(update))` after the write was committed, and the
/// typed `TableWrite` error with `bit: Dirty` when the write fails (nothing is recorded as committed).
///
/// S6-25: the write is a compare-and-replace of the entry the walk read. When it fails because a
/// concurrent writer changed only the A/D bits (or set D itself), the update is recomputed from
/// the observed value, so the other writer's bits are kept and not lost; when a bit that takes
/// part in the translation changed, nothing is written and `TableEntryChanged` is returned.
fn commit_leaf_dirty(
    memory: &PhysicalMemory,
    table_writer: &mut TrackedTableWriter<'_>,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
    level: PageTableLevel,
    entry_address: GuestPhysicalAddress,
    entry_value: u64,
) -> Result<Option<AdUpdate>, TrackedAccessError> {
    const AD: u64 = (1 << 5) | (1 << 6);
    // S6-31: bits the translation ignores (the profile has no protection keys): 9..=11 and
    // 52..=62. A concurrent change of only these (the soft-dirty and similar bits of a kernel)
    // and of A/D does not change the translation the walk validated, so the update is recomputed
    // from the observed value (the replace is retried over it) instead of being refused.
    // Cross-reference: bits 59..=62 are ignored only because CR4.PKE is not allowed
    // (`CR4_ALLOWED`, line ~34); if PKE is ever allowed, revise `IGNORED`.
    const IGNORED: u64 = ENTRY_IGNORED;
    let mut expected = entry_value;
    let mut failed_replaces = 0;
    loop {
        if expected & AD == AD {
            return Ok(None);
        }
        let after = expected | AD;
        match table_writer(memory, entry_address, expected, after, committed_write) {
            Ok(TableReplace::Replaced) => {
                return Ok(Some(AdUpdate {
                    level,
                    address: entry_address,
                    before: expected,
                    after,
                    bit: AdBit::Dirty,
                }));
            }
            Ok(TableReplace::Changed(observed)) => {
                failed_replaces += 1;
                if observed & !(AD | IGNORED) != entry_value & !(AD | IGNORED)
                    || failed_replaces > TABLE_REPLACE_RETRY_LIMIT
                {
                    return Err(TrackedAccessError::TableEntryChanged {
                        level,
                        entry_address,
                        bit: AdBit::Dirty,
                        observed,
                    });
                }
                expected = observed;
            }
            Err(source) => {
                return Err(TrackedAccessError::TableWrite {
                    level,
                    entry_address,
                    bit: AdBit::Dirty,
                    source,
                });
            }
        }
    }
}

fn walk_long64_4k(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    access: AccessKind,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
) -> WalkResult {
    walk_long64_4k_with_writer(
        memory,
        paging,
        instruction_rip,
        address,
        context,
        access,
        committed_write,
        &mut compare_replace_table_entry,
        false,
    )
}

fn walk_long64_4k_with_writer(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    access: AccessKind,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
    table_writer: &mut TrackedTableWriter<'_>,
    allow_2m: bool,
) -> WalkResult {
    let mut trace = WalkTrace::new();
    let mut ad_updates = [None; 4];
    let mut ad_update_count = 0;
    let fail = |error, trace, ad_updates, ad_update_count| WalkResult {
        translation: Err(error),
        trace,
        ad_updates,
        ad_update_count,
    };
    if !is_canonical_48(address.0) {
        return fail(
            TrackedAccessError::NonCanonical(NonCanonicalAddress { linear: address }),
            trace,
            ad_updates,
            ad_update_count,
        );
    }

    let mut table_base = paging.root();
    let levels = [
        PageTableLevel::Pml4,
        PageTableLevel::Pdpt,
        PageTableLevel::Pd,
        PageTableLevel::Pt,
    ];
    let mut effective = EffectivePermissions {
        user: true,
        writable: true,
        execute_disabled: false,
    };
    let mut leaf = (GuestPhysicalAddress::new(0), 0u64);
    let mut large_leaf = false;
    let mut table_pages = [None; 4];
    for (table_index, level) in levels.into_iter().enumerate() {
        table_pages[table_index] = Some(GuestPhysicalAddress::new(table_base));
        let index = ((address.0 >> level.index_shift()) & 0x1ff) as u16;
        let entry_address = GuestPhysicalAddress::new(table_base + u64::from(index) * 8);
        // S6-25: the accessed bit is a compare-and-replace of the entry just read; when the
        // replace fails the entry changed under the walk, and the walk repeats from this level
        // (re-read, every check again) so a concurrent writer's bits are never overwritten.
        let mut failed_replaces = 0;
        let (entry_value, is_large_leaf) = loop {
            let entry_value = match read_table_entry(memory, entry_address) {
                Ok(value) => value,
                Err(source) => {
                    return fail(
                        TrackedAccessError::TableRead {
                            level,
                            entry_address,
                            source,
                        },
                        trace,
                        ad_updates,
                        ad_update_count,
                    );
                }
            };
            let walked = WalkEntry {
                level,
                index,
                entry_address,
                entry_value,
            };
            if failed_replaces == 0 {
                trace.push(walked);
            } else {
                trace.replace_last(walked);
            }
            if entry_value & ENTRY_PRESENT == 0 {
                let reason = PageFaultReason::NotPresent { level };
                let record = PageFaultRecord::new(
                    instruction_rip,
                    access,
                    context,
                    page_fault_error_code(access, context, false, false, paging.nxe()),
                    address.0,
                );
                return fail(
                    TrackedAccessError::PageFault { record, reason },
                    trace,
                    ad_updates,
                    ad_update_count,
                );
            }
            let mut offending = entry_value & ENTRY_ADDRESS_RESERVED;
            if !paging.nxe() {
                offending |= entry_value & ENTRY_NX;
            }
            // S4-10c: PS=1 in a PDPTE is reserved in the declared profile (no
            // 1 GiB pages), exactly like PML4E bit 7 from S4-10a.
            if matches!(level, PageTableLevel::Pml4 | PageTableLevel::Pdpt)
                && entry_value & ENTRY_PS_OR_PAT != 0
            {
                offending |= ENTRY_PS_OR_PAT;
            }
            let is_large_leaf =
                allow_2m && level == PageTableLevel::Pd && entry_value & ENTRY_PS_OR_PAT != 0;
            if is_large_leaf {
                // Bits 20:13 of a 2 MiB PDE are reserved (address bits below 2 MiB).
                offending |= entry_value & ENTRY_2M_RESERVED;
            }
            if level == PageTableLevel::Pd && entry_value & ENTRY_PS_OR_PAT != 0 && !is_large_leaf {
                return fail(
                    TrackedAccessError::UnsupportedPageSize {
                        level,
                        entry_address,
                        entry_value,
                    },
                    trace,
                    ad_updates,
                    ad_update_count,
                );
            }
            if offending != 0 {
                let reason = PageFaultReason::ReservedBits {
                    level,
                    offending_bits: offending,
                };
                let record = PageFaultRecord::new(
                    instruction_rip,
                    access,
                    context,
                    page_fault_error_code(access, context, true, true, paging.nxe()),
                    address.0,
                );
                return fail(
                    TrackedAccessError::PageFault { record, reason },
                    trace,
                    ad_updates,
                    ad_update_count,
                );
            }

            if entry_value & (1 << 5) == 0 {
                let after = entry_value | (1 << 5);
                match table_writer(
                    memory,
                    entry_address,
                    entry_value,
                    after,
                    &mut *committed_write,
                ) {
                    Ok(TableReplace::Replaced) => {
                        ad_updates[ad_update_count] = Some(AdUpdate {
                            level,
                            address: entry_address,
                            before: entry_value,
                            after,
                            bit: AdBit::Accessed,
                        });
                        ad_update_count += 1;
                    }
                    Ok(TableReplace::Changed(observed)) => {
                        failed_replaces += 1;
                        if failed_replaces > TABLE_REPLACE_RETRY_LIMIT {
                            return fail(
                                TrackedAccessError::TableEntryChanged {
                                    level,
                                    entry_address,
                                    bit: AdBit::Accessed,
                                    observed,
                                },
                                trace,
                                ad_updates,
                                ad_update_count,
                            );
                        }
                        continue;
                    }
                    Err(source) => {
                        return fail(
                            TrackedAccessError::TableWrite {
                                level,
                                entry_address,
                                bit: AdBit::Accessed,
                                source,
                            },
                            trace,
                            ad_updates,
                            ad_update_count,
                        );
                    }
                }
            }
            break (entry_value, is_large_leaf);
        };
        effective.user &= entry_value & ENTRY_USER != 0;
        effective.writable &= entry_value & ENTRY_WRITABLE != 0;
        effective.execute_disabled |= entry_value & ENTRY_NX_BIT != 0;
        leaf = (entry_address, entry_value | (1 << 5));
        if is_large_leaf {
            large_leaf = true;
            break;
        }
        if level != PageTableLevel::Pt {
            table_base = entry_value & ENTRY_ADDRESS_MASK;
        }
    }

    let user = context.page_privilege() == PrivilegeLevel::Ring3;
    let user_denied = user && !effective.user;
    let write_denied =
        access == AccessKind::Write && !effective.writable && (user || paging.write_protect());
    let execute_denied = access == AccessKind::Fetch && paging.nxe() && effective.execute_disabled;
    if user_denied || write_denied || execute_denied {
        let reason = PageFaultReason::Protection {
            user_denied,
            write_denied,
            execute_denied,
        };
        let record = PageFaultRecord::new(
            instruction_rip,
            access,
            context,
            page_fault_error_code(access, context, true, false, paging.nxe()),
            address.0,
        );
        return fail(
            TrackedAccessError::PageFault { record, reason },
            trace,
            ad_updates,
            ad_update_count,
        );
    }
    let physical = leaf_physical(leaf.1, large_leaf, address);
    WalkResult {
        translation: Ok(WalkTranslation {
            physical,
            leaf_address: leaf.0,
            leaf_value: leaf.1,
            leaf_level: if large_leaf {
                PageTableLevel::Pd
            } else {
                PageTableLevel::Pt
            },
            table_pages,
        }),
        trace,
        ad_updates,
        ad_update_count,
    }
}

/// The physical address `address` translates to through the leaf entry `leaf_value` (a 2 MiB PDE
/// with `large_leaf`, else a 4 KiB PTE). The one formula of the walker
/// (`walk_long64_4k_with_writer`) and of [`data_translation_of_walk_trace`].
#[inline(always)]
fn leaf_physical(
    leaf_value: u64,
    large_leaf: bool,
    address: GuestLinearAddress,
) -> GuestPhysicalAddress {
    let offset_mask = if large_leaf { 0x1f_ffff } else { 0xfff };
    GuestPhysicalAddress::new(
        (leaf_value & ENTRY_ADDRESS_MASK & !offset_mask) | (address.0 & offset_mask),
    )
}

/// What the TLB of the turbo engine keeps of a SUCCESSFUL walk of
/// `address` (the trace of a `TrackedAccessReport` whose outcome is `Ok`): the base of the 4 KiB
/// physical frame of `address` and the base of every table frame of the path (PML4 first; `None`
/// past a 2 MiB leaf). The trace of a successful walk ends at its leaf (a PDE ends a 2 MiB walk, a
/// PTE a 4 KiB one), so no second walk is needed. `None` for an empty trace or one that does not
/// end at a leaf level (never the case after a success).
pub(crate) fn data_translation_of_walk_trace(
    trace: &WalkTrace,
    address: GuestLinearAddress,
) -> Option<(GuestPhysicalAddress, [Option<GuestPhysicalAddress>; 4])> {
    let len = trace.len();
    let leaf = trace.entries().get(len.checked_sub(1)?)?.as_ref()?;
    let large_leaf = match (leaf.level, len) {
        (PageTableLevel::Pd, 3) => true,
        (PageTableLevel::Pt, 4) => false,
        _ => return None,
    };
    let physical = leaf_physical(leaf.entry_value, large_leaf, address);
    let tables = (*trace.entries()).map(|entry| {
        entry.map(|entry| GuestPhysicalAddress::new(entry.entry_address.get() & !0xfff))
    });
    Some((GuestPhysicalAddress::new(physical.get() & !0xfff), tables))
}

/// Performs one same-page fetch/read/write through RAM page tables and RAM only.
/// A request crossing a 4 KiB boundary is rejected before table or operand
/// access. Separate calls commit independently; this API does not split or
/// transact a multi-page operation.
/// A/D updates commit immediately, each as one compare-and-replace of the entry
/// (`PhysicalMemory::compare_replace_u64`, S6-25); those
/// effects remain committed if a later walk or operand access fails.
pub fn access_long64_4k_ram(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: impl FnMut(GuestPhysicalRange),
) -> TrackedAccessReport {
    access_long64_4k_internal(
        memory,
        paging,
        request,
        committed_write,
        false,
        None,
        false,
        None,
    )
}

/// Opt-in tracked access through 4 KiB or 2 MiB leaves, limited to RAM.
///
/// Behaves like [`access_long64_4k_ram`], except that a PDE with PS=1 is a
/// 2 MiB leaf instead of `UnsupportedPageSize`. The 4 KiB operand-crossing
/// rule is unchanged: a request crossing a 4 KiB boundary is still rejected.
pub fn access_long64_2m_ram(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: impl FnMut(GuestPhysicalRange),
) -> TrackedAccessReport {
    access_long64_4k_internal(
        memory,
        paging,
        request,
        committed_write,
        false,
        None,
        true,
        None,
    )
}

/// A crossing Turbo block treats its second leaf table as an upper table.
/// Logging our own Accessed update as a mapping change would flush all
/// translations. Keep the tracked walk (including CAS retries, generations
/// and fault ordering) and still publish the write to every code watcher.
pub(crate) fn fetch_crossing_long64_2m_ram(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
) -> TrackedAccessReport {
    let request = TrackedAccessRequest {
        instruction_rip,
        address,
        context,
        operation: RamAccessOperation::Fetch,
    };
    access_long64_4k_internal_with_writer(
        memory,
        paging,
        request,
        &mut |_| {},
        false,
        None,
        &mut |ram, address, expected, replacement, committed| {
            ram.compare_replace_fetch_entry(address, expected, replacement, committed)
                .map(TableReplace::from)
        },
        true,
    )
}

/// Translates `address` through the 4 KiB / 2 MiB tracked walk WITHOUT committing anything: the
/// table writer is a no-op, so no accessed/dirty bit changes in guest RAM. The checks are those of
/// [`access_long64_2m_ram`] (S4-38L1: the stop record reads the bytes at RIP with the walk the
/// guest itself fetched with, and must not alter the page tables it reports on).
pub(crate) fn translate_long64_2m_ram_read_only(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    access: AccessKind,
) -> Result<GuestPhysicalAddress, TrackedAccessError> {
    translate_long64_2m_ram_read_only_with_tables(
        memory,
        paging,
        instruction_rip,
        address,
        context,
        access,
    )
    .map(|(physical, _)| physical)
}

/// [`translate_long64_2m_ram_read_only`] that also returns the physical bases of the tables the
/// walk visited (PML4 first; `None` past a 2 MiB leaf). S4-13: the fetch translation cache
/// watches exactly those frames for guest writes.
pub(crate) fn translate_long64_2m_ram_read_only_with_tables(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    access: AccessKind,
) -> Result<(GuestPhysicalAddress, [Option<GuestPhysicalAddress>; 4]), TrackedAccessError> {
    translate_long64_2m_ram_read_only_with_trace(
        memory,
        paging,
        instruction_rip,
        address,
        context,
        access,
    )
    .0
}

/// Read-only 4 KiB / 2 MiB translation with the entries observed by the same walk, including
/// entries visited before a translation fault or other walk error. The writer is a no-op, so
/// this diagnostic does not commit accessed or dirty bits.
pub(crate) fn translate_long64_2m_ram_read_only_with_trace(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    access: AccessKind,
) -> (
    Result<(GuestPhysicalAddress, [Option<GuestPhysicalAddress>; 4]), TrackedAccessError>,
    WalkTrace,
) {
    let mut no_op_writer =
        |_: &PhysicalMemory,
         _: GuestPhysicalAddress,
         _: u64,
         _: u64,
         _: &mut dyn FnMut(GuestPhysicalRange)| Ok(TableReplace::Replaced);
    let walk = walk_long64_4k_with_writer(
        memory,
        paging,
        instruction_rip,
        address,
        context,
        access,
        &mut |_| {},
        &mut no_op_writer,
        true,
    );
    (
        walk.translation
            .map(|translation| (translation.physical, translation.table_pages)),
        walk.trace,
    )
}

/// S4-38L4h: the translation half of a data write through the 4 KiB / 2 MiB tracked walk, with no
/// operand access. The walk is the one a real write takes: the present, reserved-bit, user and
/// write-protection checks are those of [`access_long64_2m_ram`] for a write, and accessed bits
/// are set (and reported through `committed_write`) exactly as a walk does. The DIRTY bit is not
/// set and no operand byte is written: a split store calls this for both of its pages first and
/// writes only if both succeed, so a fault on the second page leaves the first untouched. The
/// target must be plain RAM (a write to MMIO or a read-only region is a typed error, never
/// started on the first page and abandoned on the second).
pub(crate) fn translate_long64_2m_ram_write_check(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    committed_write: impl FnMut(GuestPhysicalRange),
) -> Result<(), TrackedAccessError> {
    translate_long64_2m_ram_write_check_with_fault_trace(
        memory,
        paging,
        instruction_rip,
        address,
        context,
        committed_write,
        None,
    )
}

pub(crate) fn translate_long64_2m_ram_write_check_with_fault_trace(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    committed_write: impl FnMut(GuestPhysicalRange),
    fault_trace: Option<&mut Option<WalkTrace>>,
) -> Result<(), TrackedAccessError> {
    translate_long64_2m_ram_write_span_check_with_fault_trace(
        memory,
        paging,
        instruction_rip,
        address,
        1,
        context,
        committed_write,
        fault_trace,
    )
    .map(|_| ())
}

pub(crate) fn translate_long64_2m_ram_write_span_check_with_fault_trace(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    length: u64,
    context: AccessContext,
    mut committed_write: impl FnMut(GuestPhysicalRange),
    fault_trace: Option<&mut Option<WalkTrace>>,
) -> Result<GuestPhysicalAddress, TrackedAccessError> {
    let walk = walk_long64_4k_with_writer(
        memory,
        paging,
        instruction_rip,
        address,
        context,
        AccessKind::Write,
        &mut committed_write,
        &mut compare_replace_table_entry,
        true,
    );
    let translation = match walk.translation {
        Ok(translation) => translation,
        Err(error) => {
            retain_page_fault_trace(fault_trace, &error, walk.trace);
            return Err(error);
        }
    };
    let physical = translation.physical;
    match memory.locate_region_kind(physical, length) {
        Ok(MemoryRegionKind::Ram | MemoryRegionKind::Framebuffer) => Ok(physical),
        Ok(MemoryRegionKind::Mmio) => {
            Err(TrackedAccessError::DeviceUnavailable { address: physical })
        }
        Ok(kind) => Err(TrackedAccessError::OperandPhysical {
            address: physical,
            source: MemoryAccessError::ReadOnlyRegion(kind),
        }),
        Err(source) => Err(TrackedAccessError::OperandPhysical {
            address: physical,
            source,
        }),
    }
}

pub(crate) enum VectorRamAccess<'a> {
    Read(&'a mut [u8; 16]),
    Write(&'a [u8; 16]),
    Write256(&'a [u8; 32]),
}

/// A vector operand can touch two guest pages that need not be physically adjacent.
/// Retain both validated translations through the data transfer, including when the
/// operand aliases a page table. Commit dirty bits before the first operand byte.
pub(crate) fn access_long64_2m_ram_vector(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    context: AccessContext,
    access: VectorRamAccess<'_>,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
    mut note_walk: impl FnMut(AccessKind),
    fault_trace: &mut Option<WalkTrace>,
) -> Result<(), TrackedAccessError> {
    let kind = match access {
        VectorRamAccess::Read(_) => AccessKind::Read,
        VectorRamAccess::Write(_) => AccessKind::Write,
        VectorRamAccess::Write256(_) => AccessKind::Write,
    };
    let length = match &access {
        VectorRamAccess::Read(_) | VectorRamAccess::Write(_) => 16,
        VectorRamAccess::Write256(_) => {
            debug_assert_eq!(address.get() & 31, 0);
            debug_assert!((address.get() & 0xfff) + 32 <= 0x1000);
            32
        }
    };
    let first = (4096 - (address.get() as usize & 0xfff)).min(length);
    let mut spans = [None, None];
    for (slot, range) in spans.iter_mut().zip([0..first, first..length]) {
        if range.is_empty() {
            break;
        }
        note_walk(kind);
        let walk = walk_long64_4k_with_writer(
            memory,
            paging,
            instruction_rip,
            GuestLinearAddress::new(address.get().wrapping_add(range.start as u64)),
            context,
            kind,
            committed_write,
            &mut compare_replace_table_entry,
            true,
        );
        let translation = match walk.translation {
            Ok(translation) => translation,
            Err(error) => {
                retain_page_fault_trace(Some(fault_trace), &error, walk.trace);
                return Err(error);
            }
        };
        let physical = translation.physical;
        let region = memory
            .locate_region_kind(physical, range.len() as u64)
            .map_err(|source| TrackedAccessError::OperandPhysical {
                address: physical,
                source,
            })?;
        match region {
            MemoryRegionKind::Ram | MemoryRegionKind::Framebuffer => {}
            MemoryRegionKind::Mmio if kind == AccessKind::Write => {
                return Err(TrackedAccessError::DeviceUnavailable { address: physical });
            }
            region => {
                return Err(TrackedAccessError::OperandPhysical {
                    address: physical,
                    source: if kind == AccessKind::Write {
                        MemoryAccessError::ReadOnlyRegion(region)
                    } else {
                        MemoryAccessError::UnreadableRegion(region)
                    },
                });
            }
        }
        *slot = Some((translation, range, region));
    }

    match access {
        VectorRamAccess::Read(destination) => {
            let mut bytes = [0; 16];
            for (translation, range, _) in spans.into_iter().flatten() {
                let physical = translation.physical;
                memory
                    .load_bytes(physical, &mut bytes[range])
                    .map_err(|source| TrackedAccessError::OperandPhysical {
                        address: physical,
                        source,
                    })?;
            }
            *destination = bytes;
        }
        VectorRamAccess::Write(source) => {
            for (translation, _, _) in spans.iter().flatten() {
                commit_leaf_dirty(
                    memory,
                    &mut compare_replace_table_entry,
                    committed_write,
                    translation.leaf_level,
                    translation.leaf_address,
                    translation.leaf_value,
                )?;
            }
            for (translation, _, region) in spans.iter().flatten() {
                if *region != MemoryRegionKind::Ram {
                    continue;
                }
                let physical = translation.physical;
                let writes = spans
                    .iter()
                    .flatten()
                    .filter(|(target, _, _)| target.physical.get() >> 12 == physical.get() >> 12)
                    .count() as u64;
                let generation = memory.code_page_generation(physical).map_err(|source| {
                    TrackedAccessError::OperandPhysical {
                        address: physical,
                        source,
                    }
                })?;
                if generation.checked_add(writes).is_none() {
                    return Err(TrackedAccessError::OperandPhysical {
                        address: physical,
                        source: MemoryAccessError::CodeGenerationExhausted,
                    });
                }
            }
            for (translation, range, _) in spans.into_iter().flatten() {
                let physical = translation.physical;
                memory
                    .store_bytes(physical, &source[range], &mut *committed_write)
                    .map_err(|source| TrackedAccessError::OperandPhysical {
                        address: physical,
                        source,
                    })?;
            }
        }
        VectorRamAccess::Write256(source) => {
            for (translation, _, _) in spans.iter().flatten() {
                commit_leaf_dirty(
                    memory,
                    &mut compare_replace_table_entry,
                    committed_write,
                    translation.leaf_level,
                    translation.leaf_address,
                    translation.leaf_value,
                )?;
            }
            for (translation, _, region) in spans.iter().flatten() {
                if *region != MemoryRegionKind::Ram {
                    continue;
                }
                let physical = translation.physical;
                let generation = memory.code_page_generation(physical).map_err(|source| {
                    TrackedAccessError::OperandPhysical {
                        address: physical,
                        source,
                    }
                })?;
                if generation.checked_add(1).is_none() {
                    return Err(TrackedAccessError::OperandPhysical {
                        address: physical,
                        source: MemoryAccessError::CodeGenerationExhausted,
                    });
                }
            }
            debug_assert!(
                spans[1].is_none(),
                "aligned 32-byte store stays in one page"
            );
            let Some((translation, _, _)) = &spans[0] else {
                unreachable!("non-empty vector store has a validated page span")
            };
            let physical = translation.physical;
            memory
                .store_bytes(physical, source, &mut *committed_write)
                .map_err(|source| TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                })?;
        }
    }
    Ok(())
}

fn retain_page_fault_trace(
    fault_trace: Option<&mut Option<WalkTrace>>,
    error: &TrackedAccessError,
    trace: WalkTrace,
) {
    if matches!(error, TrackedAccessError::PageFault { .. })
        && let Some(fault_trace) = fault_trace
    {
        *fault_trace = Some(trace);
    }
}

pub(crate) fn access_long64_4k_with_mmio(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: impl FnMut(GuestPhysicalRange),
    windows: Option<&[MmioWindow]>,
    mut mmio: impl FnMut(GuestPhysicalAddress, u8, RamAccessOperation) -> Result<u64, MmioDispatchError>,
) -> TrackedAccessReport {
    access_long64_4k_internal(
        memory,
        paging,
        request,
        committed_write,
        true,
        Some(&mut mmio),
        false,
        windows,
    )
}

/// S4-38L9s: [`access_long64_2m_ram`] whose MMIO operands go to `mmio` instead of failing
/// (the set loop's data path). The walk, accessed/dirty bits and every check are those of the
/// 2 MiB RAM walk; only an operand landing in an MMIO region is dispatched, with the dirty bit set
/// first like [`access_long64_4k_with_mmio`].
pub(crate) fn access_long64_2m_with_mmio(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: impl FnMut(GuestPhysicalRange),
    windows: &[MmioWindow],
    mut mmio: impl FnMut(GuestPhysicalAddress, u8, RamAccessOperation) -> Result<u64, MmioDispatchError>,
) -> TrackedAccessReport {
    access_long64_4k_internal(
        memory,
        paging,
        request,
        committed_write,
        true,
        Some(&mut mmio),
        true,
        Some(windows),
    )
}

fn access_long64_4k_internal(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    mut committed_write: impl FnMut(GuestPhysicalRange),
    set_mmio_dirty_before_dispatch: bool,
    mmio: Option<&mut MmioDispatch<'_>>,
    allow_2m: bool,
    mmio_windows: Option<&[MmioWindow]>,
) -> TrackedAccessReport {
    access_long64_4k_internal_windowed(
        memory,
        paging,
        request,
        &mut committed_write,
        set_mmio_dirty_before_dispatch,
        mmio,
        &mut compare_replace_table_entry,
        allow_2m,
        mmio_windows,
    )
}

fn access_long64_4k_internal_with_writer(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
    set_mmio_dirty_before_dispatch: bool,
    mmio: Option<&mut MmioDispatch<'_>>,
    table_writer: &mut TrackedTableWriter<'_>,
    allow_2m: bool,
) -> TrackedAccessReport {
    access_long64_4k_internal_windowed(
        memory,
        paging,
        request,
        committed_write,
        set_mmio_dirty_before_dispatch,
        mmio,
        table_writer,
        allow_2m,
        None,
    )
}

/// S6-31: the translation half of a locked read-modify-write ([`RamAccessOperation::AtomicTarget`]).
/// Ring0 keeps the serial S6-20 page-table effects: a read walk first (accessed bits; a missing or
/// forbidden page is a read fault without W), then a write walk (write rights, accessed bits, and a
/// write fault). CPL3 RMWs use a single Write walk so protection faults report W=1; in this
/// supported profile it checks the same presence, user, and reserved-bit conditions as Read, plus
/// write permission. Both paths then check the physical region for a write and commit the leaf
/// dirty bit only after that check. Only the data access is left out: the caller performs the host
/// atomic operation on the returned physical address. MMIO is refused before the dirty bit and
/// before any device is reached (`DeviceUnavailable`); ROM and holes are the `ReadOnlyRegion` of a
/// write; a Framebuffer operand is plain memory.
fn locate_atomic_target(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    width: u8,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
    table_writer: &mut TrackedTableWriter<'_>,
    allow_2m: bool,
    write_first: bool,
) -> TrackedAccessReport {
    let mut ad_updates = [None; 5];
    let mut ad_update_count = 0;
    let mut trace = WalkTrace::new();
    let mut translation = None;
    // S6-22: a CPL3 atomic read-modify-write reports write-protection faults as writes. In the
    // supported paging profile, a Write walk subsumes the Read checks (P/U and reserved bits;
    // Write adds RW). Preserve the legacy serial Read-then-Write walk for Ring0 callers.
    let accesses: &[AccessKind] =
        if write_first || request.context.privilege == PrivilegeLevel::Ring3 {
            &[AccessKind::Write]
        } else {
            &[AccessKind::Read, AccessKind::Write]
        };
    for &access in accesses {
        let walk = walk_long64_4k_with_writer(
            memory,
            paging,
            request.instruction_rip,
            request.address,
            request.context,
            access,
            committed_write,
            table_writer,
            allow_2m,
        );
        trace = walk.trace;
        for update in walk.ad_updates[..walk.ad_update_count].iter().flatten() {
            // At most four accessed updates and one dirty update in a serial run. Under
            // concurrent clearing of accessed bits between the two walks the report could need
            // more; the writes themselves were committed, only the extra records are dropped.
            if ad_update_count < ad_updates.len() {
                ad_updates[ad_update_count] = Some(*update);
                ad_update_count += 1;
            }
        }
        match walk.translation {
            Ok(found) => translation = Some(found),
            Err(error) => {
                return TrackedAccessReport {
                    outcome: Err(error),
                    trace,
                    ad_updates,
                    ad_update_count,
                };
            }
        }
    }
    let translation = translation.expect("the write walk succeeded");
    let physical = translation.physical;
    let fail = |error, trace, ad_updates, ad_update_count| TrackedAccessReport {
        outcome: Err(error),
        trace,
        ad_updates,
        ad_update_count,
    };
    match memory.locate_region_kind(physical, u64::from(width)) {
        Ok(MemoryRegionKind::Ram | MemoryRegionKind::Framebuffer) => {}
        Ok(MemoryRegionKind::Mmio) => {
            return fail(
                TrackedAccessError::DeviceUnavailable { address: physical },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
        Ok(kind) => {
            return fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source: MemoryAccessError::ReadOnlyRegion(kind),
                },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
        Err(source) => {
            return fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
    }
    match commit_leaf_dirty(
        memory,
        table_writer,
        committed_write,
        translation.leaf_level,
        translation.leaf_address,
        translation.leaf_value,
    ) {
        Ok(Some(update)) => {
            if ad_update_count < ad_updates.len() {
                ad_updates[ad_update_count] = Some(update);
                ad_update_count += 1;
            }
        }
        Ok(None) => {}
        Err(error) => return fail(error, trace, ad_updates, ad_update_count),
    }
    TrackedAccessReport {
        outcome: Ok(TrackedAccessOutcome::Located(physical)),
        trace,
        ad_updates,
        ad_update_count,
    }
}

/// Whether the MMIO windows of a set-loop access serve an operand of `width` bytes at `physical`:
/// none given means every MMIO region is served; otherwise the operand must lie wholly inside one
/// window (it may end exactly at the window's end).
pub(crate) fn mmio_window_serves(
    mmio_windows: Option<&[MmioWindow]>,
    physical: GuestPhysicalAddress,
    width: u8,
) -> bool {
    mmio_windows.is_none_or(|windows| {
        windows.iter().any(|&(base, size)| {
            physical.get() >= base
                && u128::from(physical.get()) + u128::from(width)
                    <= u128::from(base) + u128::from(size)
        })
    })
}

/// The tracked access. `mmio_windows`, when set, limits the MMIO the dispatch serves to the
/// physical ranges `(base, size)` it lists: an operand in any other MMIO region takes the same typed
/// error as without a dispatch, before the dirty bit or the device is touched (S4-38L9s; several
/// windows since S4-38L8d).
fn access_long64_4k_internal_windowed(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: &mut dyn FnMut(GuestPhysicalRange),
    set_mmio_dirty_before_dispatch: bool,
    mut mmio: Option<&mut MmioDispatch<'_>>,
    table_writer: &mut TrackedTableWriter<'_>,
    allow_2m: bool,
    mmio_windows: Option<&[MmioWindow]>,
) -> TrackedAccessReport {
    let mut trace = WalkTrace::new();
    let mut ad_updates = [None; 5];
    let mut ad_update_count = 0;
    let width = request.operation.width();
    let address = request.address;
    let access = request.operation.access_kind();
    let fail = |outcome, trace, ad_updates, ad_update_count| TrackedAccessReport {
        outcome: Err(outcome),
        trace,
        ad_updates,
        ad_update_count,
    };

    if u16::from((address.0 & 0xfff) as u16) + u16::from(width) > 4096 {
        return fail(
            TrackedAccessError::CrossesPage { address, width },
            trace,
            ad_updates,
            ad_update_count,
        );
    }
    if let RamAccessOperation::AtomicTarget { width } = request.operation {
        return locate_atomic_target(
            memory,
            paging,
            request,
            width.bytes(),
            committed_write,
            table_writer,
            allow_2m,
            false,
        );
    }
    if let RamAccessOperation::AtomicTargetWriteFirst { width } = request.operation {
        return locate_atomic_target(
            memory,
            paging,
            request,
            width,
            committed_write,
            table_writer,
            allow_2m,
            true,
        );
    }
    let walk = walk_long64_4k_with_writer(
        memory,
        paging,
        request.instruction_rip,
        address,
        request.context,
        access,
        committed_write,
        table_writer,
        allow_2m,
    );
    trace = walk.trace;
    ad_update_count = walk.ad_update_count;
    ad_updates[..ad_update_count].copy_from_slice(&walk.ad_updates[..ad_update_count]);
    let translation = match walk.translation {
        Ok(translation) => translation,
        Err(error) => return fail(error, trace, ad_updates, ad_update_count),
    };
    let leaf = (translation.leaf_address, translation.leaf_value);
    let physical = translation.physical;
    let range = match GuestPhysicalRange::new(physical, u64::from(width)) {
        Ok(range) => range,
        Err(source) => {
            return fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
    };
    let is_mmio = match memory.locate_region_kind(physical, u64::from(width)) {
        Ok(MemoryRegionKind::Ram) => false,
        Ok(MemoryRegionKind::Mmio) => true,
        // Data accesses behave like RAM (the region itself suppresses the
        // committed-write callback); instruction fetch is a backend error.
        Ok(MemoryRegionKind::Framebuffer) if request.operation != RamAccessOperation::Fetch => {
            false
        }
        Ok(kind) => {
            return fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source: if access == AccessKind::Write {
                        MemoryAccessError::ReadOnlyRegion(kind)
                    } else {
                        MemoryAccessError::UnreadableRegion(kind)
                    },
                },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
        Err(source) => {
            return fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
    };
    let _ = range;

    let served = mmio_window_serves(mmio_windows, physical, width);
    if is_mmio
        && (mmio.is_none()
            || !served
            || matches!(request.operation, RamAccessOperation::ReadForWrite { .. }))
    {
        let error = if access == AccessKind::Write {
            TrackedAccessError::DeviceUnavailable { address: physical }
        } else {
            TrackedAccessError::OperandPhysical {
                address: physical,
                source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Mmio),
            }
        };
        return fail(error, trace, ad_updates, ad_update_count);
    }

    if let RamAccessOperation::Write { width, value } = request.operation {
        if !is_mmio || set_mmio_dirty_before_dispatch {
            match commit_leaf_dirty(
                memory,
                table_writer,
                committed_write,
                translation.leaf_level,
                leaf.0,
                leaf.1,
            ) {
                Ok(Some(update)) => {
                    ad_updates[ad_update_count] = Some(update);
                    ad_update_count += 1;
                }
                Ok(None) => {}
                Err(error) => return fail(error, trace, ad_updates, ad_update_count),
            }
        }
        if is_mmio {
            return match mmio.as_mut().expect("MMIO dispatch was validated")(
                physical,
                width.bytes(),
                request.operation,
            ) {
                Ok(_) => TrackedAccessReport {
                    outcome: Ok(TrackedAccessOutcome::Written),
                    trace,
                    ad_updates,
                    ad_update_count,
                },
                Err(MmioDispatchError::Backend(message)) => fail(
                    TrackedAccessError::MmioBackend {
                        address: physical,
                        message,
                    },
                    trace,
                    ad_updates,
                    ad_update_count,
                ),
            };
        }
        let bytes = value.to_le_bytes();
        if let Err(source) = memory.store_bytes(
            physical,
            &bytes[..usize::from(width.bytes())],
            &mut *committed_write,
        ) {
            return fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                },
                trace,
                ad_updates,
                ad_update_count,
            );
        }
        return TrackedAccessReport {
            outcome: Ok(TrackedAccessOutcome::Written),
            trace,
            ad_updates,
            ad_update_count,
        };
    }
    if is_mmio {
        return match mmio.as_mut().expect("MMIO dispatch was validated")(
            physical,
            width,
            request.operation,
        ) {
            Ok(value) => TrackedAccessReport {
                outcome: Ok(TrackedAccessOutcome::Read(value)),
                trace,
                ad_updates,
                ad_update_count,
            },
            Err(MmioDispatchError::Backend(message)) => fail(
                TrackedAccessError::MmioBackend {
                    address: physical,
                    message,
                },
                trace,
                ad_updates,
                ad_update_count,
            ),
        };
    }
    if request.operation == RamAccessOperation::Fetch {
        return match memory.load_u8(physical) {
            Ok(value) => TrackedAccessReport {
                outcome: Ok(TrackedAccessOutcome::Fetched(value)),
                trace,
                ad_updates,
                ad_update_count,
            },
            Err(source) => fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                },
                trace,
                ad_updates,
                ad_update_count,
            ),
        };
    }
    if request.operation == RamAccessOperation::ReadPseudoDescriptor {
        let mut bytes = [0u8; 10];
        return match memory.load_bytes(physical, &mut bytes) {
            Ok(()) => TrackedAccessReport {
                outcome: Ok(TrackedAccessOutcome::ReadPseudoDescriptor(bytes)),
                trace,
                ad_updates,
                ad_update_count,
            },
            Err(source) => fail(
                TrackedAccessError::OperandPhysical {
                    address: physical,
                    source,
                },
                trace,
                ad_updates,
                ad_update_count,
            ),
        };
    }
    let mut bytes = [0u8; 8];
    let len = usize::from(width);
    match memory.load_bytes(physical, &mut bytes[..len]) {
        Ok(()) => {
            let mut value_bytes = [0u8; 8];
            value_bytes[..len].copy_from_slice(&bytes[..len]);
            TrackedAccessReport {
                outcome: Ok(TrackedAccessOutcome::Read(u64::from_le_bytes(value_bytes))),
                trace,
                ad_updates,
                ad_update_count,
            }
        }
        Err(source) => fail(
            TrackedAccessError::OperandPhysical {
                address: physical,
                source,
            },
            trace,
            ad_updates,
            ad_update_count,
        ),
    }
}

/// Errors from the bounded paged LTR descriptor transaction. Architectural
/// descriptor faults and guest `#PF` are part of the guest exception model; the
/// remaining variants are bounded-profile rejections.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum LtrTransactionError {
    Access(TrackedAccessError),
    TableAlias,
    TranslationChanged,
    Descriptor(od_isa::memory::ArchitecturalFault),
}

fn descriptor_ram_error(
    memory: &PhysicalMemory,
    physical: GuestPhysicalAddress,
    write: bool,
) -> Result<(), TrackedAccessError> {
    let physical_error = |source| TrackedAccessError::OperandPhysical {
        address: physical,
        source,
    };
    match memory.locate_region_kind(physical, 16) {
        Ok(MemoryRegionKind::Ram) => Ok(()),
        Ok(MemoryRegionKind::Mmio) => {
            Err(TrackedAccessError::DeviceUnavailable { address: physical })
        }
        Ok(kind) => Err(physical_error(if write {
            MemoryAccessError::ReadOnlyRegion(kind)
        } else {
            MemoryAccessError::UnreadableRegion(kind)
        })),
        Err(source) => Err(physical_error(source)),
    }
}

/// Owner-exclusive read, validate and busy-bit commit of one 16-byte GDT TSS
/// descriptor: read walk, validation, write-permission walk, then the leaf D
/// update and the descriptor image write. Nothing is written before every
/// check passes; page-table A bits (and their callbacks) from the walks remain
/// committed when a later check fails. The caller must exclude DMA, other
/// vCPUs and host writers for the duration of the call.
pub(crate) fn commit_paged_ltr_descriptor(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    state: &od_isa::LongModeState,
    preparation: &od_isa::execute::PagedLtrPreparation,
    context: AccessContext,
    committed_write: impl FnMut(GuestPhysicalRange),
) -> Result<od_isa::execute::PreparedPagedLtrCommit, LtrTransactionError> {
    commit_paged_ltr_descriptor_with_writer(
        memory,
        paging,
        state,
        preparation,
        context,
        committed_write,
        &mut compare_replace_table_entry,
    )
}

/// The LTR transaction with the table-entry writer as an explicit seam (S4-09e): the accessed
/// bits of both walks and the leaf D bit are written through `table_writer`, like the tracked
/// access does; the descriptor image is a plain RAM write.
fn commit_paged_ltr_descriptor_with_writer(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    state: &od_isa::LongModeState,
    preparation: &od_isa::execute::PagedLtrPreparation,
    context: AccessContext,
    mut committed_write: impl FnMut(GuestPhysicalRange),
    table_writer: &mut TrackedTableWriter<'_>,
) -> Result<od_isa::execute::PreparedPagedLtrCommit, LtrTransactionError> {
    let od_isa::execute::PagedLtrPreparation::Ready {
        descriptor_address, ..
    } = preparation
    else {
        unreachable!("caller passes only ready preparations")
    };
    let address = GuestLinearAddress::new(*descriptor_address);
    let context = context.descriptor_table();
    if address.0 & 0xfff > 0xff0 {
        return Err(LtrTransactionError::Access(
            TrackedAccessError::CrossesPage { address, width: 16 },
        ));
    }
    let read = walk_long64_4k_with_writer(
        memory,
        paging,
        state.rip,
        address,
        context,
        AccessKind::Read,
        &mut committed_write,
        &mut *table_writer,
        false,
    )
    .translation
    .map_err(LtrTransactionError::Access)?;
    let page = read.physical.get() & !0xfff;
    if read.table_pages.iter().flatten().any(|p| p.get() == page) {
        return Err(LtrTransactionError::TableAlias);
    }
    descriptor_ram_error(memory, read.physical, false).map_err(LtrTransactionError::Access)?;
    let mut snapshot = [0u8; 16];
    memory
        .load_bytes(read.physical, &mut snapshot)
        .map_err(|source| {
            LtrTransactionError::Access(TrackedAccessError::OperandPhysical {
                address: read.physical,
                source,
            })
        })?;
    let prepared = od_isa::execute::prepare_paged_ltr_commit(
        preparation,
        context.privilege,
        state.gdtr.expect("ready preparation requires GDTR"),
        snapshot,
    )
    .map_err(LtrTransactionError::Descriptor)?
    .expect("ready preparation");

    // Write-permission walk: sets A bits but not D, and never writes the operand.
    let write = walk_long64_4k_with_writer(
        memory,
        paging,
        state.rip,
        address,
        context,
        AccessKind::Write,
        &mut committed_write,
        &mut *table_writer,
        false,
    )
    .translation
    .map_err(LtrTransactionError::Access)?;
    if read.physical != write.physical
        || read.leaf_address != write.leaf_address
        || read.table_pages != write.table_pages
    {
        return Err(LtrTransactionError::TranslationChanged);
    }
    let page = write.physical.get() & !0xfff;
    if write.table_pages.iter().flatten().any(|p| p.get() == page) {
        return Err(LtrTransactionError::TableAlias);
    }
    descriptor_ram_error(memory, write.physical, true).map_err(LtrTransactionError::Access)?;

    commit_leaf_dirty(
        memory,
        &mut *table_writer,
        &mut committed_write,
        write.leaf_level,
        write.leaf_address,
        write.leaf_value,
    )
    .map_err(LtrTransactionError::Access)?;
    memory
        .store_bytes(
            write.physical,
            prepared.busy_descriptor(),
            &mut committed_write,
        )
        .map_err(|source| {
            LtrTransactionError::Access(TrackedAccessError::OperandPhysical {
                address: write.physical,
                source,
            })
        })?;
    Ok(prepared)
}

pub(crate) fn read_long64_4k_bounded_ram_read(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: impl FnMut(GuestPhysicalRange),
) -> Result<u64, TrackedAccessError> {
    read_long64_4k_bounded_ram_read_inner(memory, paging, request, committed_write, None)
}

pub(crate) fn read_long64_4k_bounded_ram_read_with_fault_trace(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    committed_write: impl FnMut(GuestPhysicalRange),
    fault_trace: &mut Option<WalkTrace>,
) -> Result<u64, TrackedAccessError> {
    read_long64_4k_bounded_ram_read_inner(
        memory,
        paging,
        request,
        committed_write,
        Some(fault_trace),
    )
}

fn read_long64_4k_bounded_ram_read_inner(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    mut committed_write: impl FnMut(GuestPhysicalRange),
    mut fault_trace: Option<&mut Option<WalkTrace>>,
) -> Result<u64, TrackedAccessError> {
    if let Some(fault_trace) = fault_trace.as_deref_mut() {
        *fault_trace = None;
    }
    let (width, access) = match request.operation {
        RamAccessOperation::Read {
            width: width @ (AccessWidth::Word | AccessWidth::Dword | AccessWidth::Qword),
        } => (width.bytes(), AccessKind::Read),
        RamAccessOperation::Write { width, .. } => {
            return Err(TrackedAccessError::CrossesPage {
                address: request.address,
                width: width.bytes(),
            });
        }
        operation => {
            return Err(TrackedAccessError::CrossesPage {
                address: request.address,
                width: operation.width(),
            });
        }
    };
    let (first, second, first_len) = walk_bounded_ram_fragments(
        memory,
        paging,
        request,
        width,
        access,
        &mut committed_write,
        fault_trace,
    )?;
    let mut bytes = [0; 8];
    memory
        .load_bytes(first.physical, &mut bytes[..usize::from(first_len)])
        .map_err(|source| TrackedAccessError::OperandPhysical {
            address: first.physical,
            source,
        })?;
    if let Some(second) = second {
        memory
            .load_bytes(
                second.physical,
                &mut bytes[usize::from(first_len)..usize::from(width)],
            )
            .map_err(|source| TrackedAccessError::OperandPhysical {
                address: second.physical,
                source,
            })?;
    }
    Ok(u64::from_le_bytes(bytes))
}

/// A firmware store spanning two 4 KiB leaves. Validate both translations and
/// physical destinations before setting either Dirty bit or modifying data.
pub(crate) fn write_long64_4k_bounded_ram(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    mut committed_write: impl FnMut(GuestPhysicalRange),
) -> Result<(), TrackedAccessError> {
    let RamAccessOperation::Write { width, value } = request.operation else {
        return Err(TrackedAccessError::CrossesPage {
            address: request.address,
            width: request.operation.width(),
        });
    };
    let (first, second, first_len) = walk_bounded_ram_fragments(
        memory,
        paging,
        request,
        width.bytes(),
        AccessKind::Write,
        &mut committed_write,
        None,
    )?;

    for part in [Some(first), second].into_iter().flatten() {
        commit_leaf_dirty(
            memory,
            &mut compare_replace_table_entry,
            &mut committed_write,
            part.leaf_level,
            part.leaf_address,
            part.leaf_value,
        )?;
    }
    let bytes = value.to_le_bytes();
    let first_len = usize::from(first_len);
    let (first_bytes, second_bytes) = bytes[..usize::from(width.bytes())].split_at(first_len);
    for (part, bytes) in [(Some(first), first_bytes), (second, second_bytes)] {
        if let Some(part) = part {
            memory
                .store_bytes(part.physical, bytes, &mut committed_write)
                .map_err(|source| TrackedAccessError::OperandPhysical {
                    address: part.physical,
                    source,
                })?;
        }
    }
    Ok(())
}

fn walk_bounded_ram_fragments(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    request: TrackedAccessRequest,
    width: u8,
    access: AccessKind,
    mut committed_write: impl FnMut(GuestPhysicalRange),
    mut fault_trace: Option<&mut Option<WalkTrace>>,
) -> Result<(WalkTranslation, Option<WalkTranslation>, u8), TrackedAccessError> {
    let offset = request.address.0 & 0xfff;
    let first_len = (4096 - offset).min(u64::from(width)) as u8;
    let crosses_page = first_len < width;
    let first_walk = walk_long64_4k(
        memory,
        paging,
        request.instruction_rip,
        request.address,
        request.context,
        access,
        &mut committed_write,
    );
    let first = match first_walk.translation {
        Ok(translation) => translation,
        Err(error) => {
            retain_page_fault_trace(fault_trace.as_deref_mut(), &error, first_walk.trace);
            return Err(error);
        }
    };
    let second = if crosses_page {
        let second_linear = request.address.0.checked_add(u64::from(first_len)).ok_or(
            TrackedAccessError::CrossesPage {
                address: request.address,
                width,
            },
        )?;
        let second_walk = walk_long64_4k(
            memory,
            paging,
            request.instruction_rip,
            GuestLinearAddress::new(second_linear),
            request.context,
            access,
            &mut committed_write,
        );
        match second_walk.translation {
            Ok(translation) => Some(translation),
            Err(error) => {
                retain_page_fault_trace(fault_trace.as_deref_mut(), &error, second_walk.trace);
                return Err(error);
            }
        }
    } else {
        None
    };
    let second_len = width - first_len;
    let check_data_backed =
        |physical, len| match memory.locate_region_kind(physical, u64::from(len)) {
            Ok(MemoryRegionKind::Ram | MemoryRegionKind::Framebuffer) => Ok(()),
            Ok(MemoryRegionKind::Mmio) if access == AccessKind::Write => {
                Err(TrackedAccessError::DeviceUnavailable { address: physical })
            }
            Ok(kind) => Err(TrackedAccessError::OperandPhysical {
                address: physical,
                source: if access == AccessKind::Write {
                    MemoryAccessError::ReadOnlyRegion(kind)
                } else {
                    MemoryAccessError::UnreadableRegion(kind)
                },
            }),
            Err(source) => Err(TrackedAccessError::OperandPhysical {
                address: physical,
                source,
            }),
        };
    check_data_backed(first.physical, first_len)?;
    if let Some(second) = second {
        check_data_backed(second.physical, second_len)?;
    }

    Ok((first, second, first_len))
}

#[cfg(test)]
mod tracked_access_tests {
    use super::*;
    use crate::{MachineMemoryMap, MemoryRegionSpec, RamLimits};
    use od_isa::memory::{AccessOrigin, InstructionMode};

    const LINEAR: u64 = 0x0000_0080_8060_4abc;
    const RIP: u64 = 0x1234;

    const SCHEMA20_LEVELS: [PageTableLevel; 4] = [
        PageTableLevel::Pml4,
        PageTableLevel::Pdpt,
        PageTableLevel::Pd,
        PageTableLevel::Pt,
    ];
    const SCHEMA20_4K_ENTRIES: [u64; 4] = [0x2007, 0x3007, 0x4007, 0x9007];

    struct Schema20TestWalk {
        linear: u64,
        wp: bool,
        nxe: bool,
        entries: Vec<WalkEntry>,
        translation: Result<WalkTranslation, TrackedAccessError>,
    }

    impl Schema20TestWalk {
        fn validates(
            &self,
            status: &str,
            terminal: PageTableLevel,
            size: Option<u64>,
            physical: Option<u64>,
        ) -> bool {
            validate_long64_read_only_walk_observation(
                self.linear,
                0x1000,
                &self.entries,
                status,
                Some(terminal),
                size,
                physical,
                self.wp,
                self.nxe,
            )
        }
    }

    fn schema20_test_walk(
        raw_entries: &[u64],
        linear: u64,
        wp: bool,
        nxe: bool,
        allow_2m: bool,
    ) -> Schema20TestWalk {
        let size = (raw_entries.len() as u64 + 1) * 0x1000;
        let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), size).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(range, MemoryRegionKind::Ram)],
        )
        .unwrap();
        let mut memory = PhysicalMemory::new(&map, RamLimits::new(size)).unwrap();
        let addresses: Vec<_> = [39, 30, 21, 12]
            .into_iter()
            .enumerate()
            .take(raw_entries.len())
            .map(|(i, shift)| {
                GuestPhysicalAddress::new((i as u64 + 1) * 0x1000 + ((linear >> shift) & 0x1ff) * 8)
            })
            .collect();
        for (&address, &value) in addresses.iter().zip(raw_entries) {
            memory.store_u64(address, value, |_| {}).unwrap();
        }

        let paging = paging_config(wp, nxe);
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        let address = GuestLinearAddress::new(linear);
        let read_only = allow_2m.then(|| {
            translate_long64_2m_ram_read_only_with_trace(
                &mut memory,
                &paging,
                RIP,
                address,
                context,
                AccessKind::Write,
            )
        });
        for (&address, &value) in addresses.iter().zip(raw_entries) {
            assert_eq!(memory.load_u64(address).unwrap(), value);
        }
        let walk = walk_long64_4k_with_writer(
            &mut memory,
            &paging,
            RIP,
            address,
            context,
            AccessKind::Write,
            &mut |_| {},
            &mut compare_replace_table_entry,
            allow_2m,
        );
        if let Some((translation, trace)) = read_only {
            assert_eq!(trace, walk.trace);
            assert_eq!(
                translation.as_ref().map(|(physical, _)| *physical),
                walk.translation.as_ref().map(|value| value.physical),
            );
        }
        Schema20TestWalk {
            linear,
            wp,
            nxe,
            entries: walk.trace.entries().iter().flatten().copied().collect(),
            translation: walk.translation,
        }
    }

    #[test]
    fn schema20_validator_accepts_live_leaf_traces_at_multiple_offsets() {
        const IGNORED: u64 = (1 << 9) | (1 << 52);
        let mut small = SCHEMA20_4K_ENTRIES.map(|entry| entry | IGNORED);
        small[3] |= ENTRY_PS_OR_PAT; // 4 KiB leaf PAT
        let large = [0x2007, 0x3007, 0x40_1087].map(|entry| entry | IGNORED); // 2 MiB leaf PAT
        for (entries, terminal, size, base, offsets) in [
            (
                &small[..],
                PageTableLevel::Pt,
                0x1000,
                0x9000,
                [0, 0xabc, 0xfff],
            ),
            (
                &large[..],
                PageTableLevel::Pd,
                0x20_0000,
                0x40_0000,
                [0, 0x43_210, 0x1f_ffff],
            ),
        ] {
            for offset in offsets {
                let linear = (LINEAR & !(size - 1)) | offset;
                let walk = schema20_test_walk(entries, linear, true, true, true);
                let translated = walk.translation.as_ref().unwrap();
                assert_eq!(translated.physical.get(), base + offset);
                assert_eq!(translated.leaf_level, terminal);
                assert!(walk.validates("translated", terminal, Some(size), Some(base + offset)));
                assert!(!walk.validates(
                    "translated",
                    terminal,
                    Some(size),
                    Some(base + offset + 1)
                ));
                assert!(!walk.validates("read_error", terminal, Some(size), None));
                assert!(!walk.validates("read_error", terminal, None, None));
            }
        }
    }

    #[test]
    fn schema20_validator_observes_non_present_before_reserved_bits_at_each_level() {
        for (index, level) in SCHEMA20_LEVELS.into_iter().enumerate() {
            let mut entries = SCHEMA20_4K_ENTRIES;
            entries[index] =
                (entries[index] & !ENTRY_PRESENT) | ENTRY_PS_OR_PAT | ENTRY_NX | (1 << 36);
            let walk = schema20_test_walk(&entries, LINEAR, true, false, true);
            assert!(
                matches!(walk.translation, Err(TrackedAccessError::PageFault {
                reason: PageFaultReason::NotPresent { level: actual }, ..
            }) if actual == level)
            );
            assert_eq!(walk.entries.len(), index + 1);
            assert_eq!(walk.entries[index].entry_value, entries[index]);
            assert!(walk.validates("non_present", level, None, None));
            assert!(!walk.validates("read_error", level, None, None));
        }
    }

    #[test]
    fn schema20_validator_observes_live_reserved_address_nx_and_page_size_errors() {
        for (index, bits) in [
            (0, 1 << 36),
            (1, 1 << 51),
            (2, 1 << 36),
            (3, 1 << 51),
            (0, ENTRY_NX),
            (1, ENTRY_NX),
            (2, ENTRY_NX),
            (3, ENTRY_NX),
            (0, ENTRY_PS_OR_PAT),
            (1, ENTRY_PS_OR_PAT),
        ] {
            let level = SCHEMA20_LEVELS[index];
            let mut entries = SCHEMA20_4K_ENTRIES;
            entries[index] |= bits;
            let walk = schema20_test_walk(&entries, LINEAR, true, false, true);
            assert!(
                matches!(walk.translation, Err(TrackedAccessError::PageFault {
                reason: PageFaultReason::ReservedBits { level: actual, offending_bits }, ..
            }) if actual == level && offending_bits == bits)
            );
            assert_eq!(walk.entries.len(), index + 1);
            assert!(walk.validates("read_error", level, None, None));
            assert!(!walk.validates("non_present", level, None, None));
        }

        let mut entries = [0x2007, 0x3007, 0x40_0087];
        let unsupported = schema20_test_walk(&entries, LINEAR, true, false, false);
        assert!(matches!(
            unsupported.translation,
            Err(TrackedAccessError::UnsupportedPageSize {
                level: PageTableLevel::Pd,
                ..
            })
        ));
        // The 4 KiB-only mode is outside schema 20. The same present PD entry is valid here.
        assert!(!unsupported.validates("read_error", PageTableLevel::Pd, None, None));
        assert!(unsupported.validates(
            "translated",
            PageTableLevel::Pd,
            Some(0x20_0000),
            Some(0x40_4abc)
        ));

        let reserved = (1 << 13) | (1 << 20) | ENTRY_NX;
        entries[2] |= reserved;
        let unsupported = schema20_test_walk(&entries, LINEAR, true, false, false);
        assert!(matches!(
            unsupported.translation,
            Err(TrackedAccessError::UnsupportedPageSize {
                level: PageTableLevel::Pd,
                ..
            })
        ));
        let walk = schema20_test_walk(&entries, LINEAR, true, false, true);
        assert!(
            matches!(walk.translation, Err(TrackedAccessError::PageFault {
            reason: PageFaultReason::ReservedBits { level: PageTableLevel::Pd, offending_bits }, ..
        }) if offending_bits == reserved)
        );
        assert!(walk.validates("read_error", PageTableLevel::Pd, None, None));
    }

    #[test]
    fn schema20_validator_observes_cpl0_wp_and_ignores_nx_for_data_with_nxe() {
        for size in [0x1000, 0x20_0000] {
            let mut entries = SCHEMA20_4K_ENTRIES;
            let (terminal_index, physical) = if size == 0x1000 {
                (3, 0x9abc)
            } else {
                entries[2] = 0x40_0087;
                (2, 0x40_4abc)
            };
            let terminal = SCHEMA20_LEVELS[terminal_index];
            for index in 0..=terminal_index {
                let mut entries = entries;
                entries[index] = (entries[index] & !ENTRY_WRITABLE) | ENTRY_NX;
                let entries = &entries[..=terminal_index];
                let denied = schema20_test_walk(entries, LINEAR, true, true, true);
                assert!(matches!(
                    denied.translation,
                    Err(TrackedAccessError::PageFault {
                        reason: PageFaultReason::Protection {
                            user_denied: false,
                            write_denied: true,
                            execute_denied: false,
                        },
                        ..
                    })
                ));
                assert!(denied.validates("protection", terminal, Some(size), None));
                assert!(!denied.validates("translated", terminal, Some(size), Some(physical)));
                let allowed = schema20_test_walk(entries, LINEAR, false, true, true);
                assert_eq!(
                    allowed.translation.as_ref().unwrap().physical.get(),
                    physical
                );
                assert!(allowed.validates("translated", terminal, Some(size), Some(physical)));
                assert!(!allowed.validates("protection", terminal, Some(size), None));
            }
        }
    }

    #[test]
    fn schema20_validator_accepts_only_exact_prefix_and_level_for_live_table_read_failure() {
        for (index, level) in SCHEMA20_LEVELS.into_iter().enumerate() {
            let walk = schema20_test_walk(&SCHEMA20_4K_ENTRIES[..index], LINEAR, true, true, true);
            let missing_address = [0x1008, 0x2010, 0x3018, 0x4020][index];
            assert!(
                matches!(walk.translation, Err(TrackedAccessError::TableRead {
                level: actual, entry_address, ..
            }) if actual == level && entry_address.get() == missing_address)
            );
            assert_eq!(walk.entries.len(), index);
            for (seen, expected) in walk.entries.iter().zip(SCHEMA20_4K_ENTRIES) {
                assert_eq!(seen.entry_value, expected);
            }
            assert!(walk.validates("read_error", level, None, None));
            for wrong_level in SCHEMA20_LEVELS.into_iter().filter(|&wrong| wrong != level) {
                assert!(!walk.validates("read_error", wrong_level, None, None));
            }
            assert!(!walk.validates("non_present", level, None, None));
        }
    }

    fn setup(entry: u64, size: u64) -> (PhysicalMemory, Long64ProbeConfig) {
        setup_entries([0x2007, 0x3007, 0x4007, entry], size)
    }

    fn setup_entries(entries: [u64; 4], size: u64) -> (PhysicalMemory, Long64ProbeConfig) {
        let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), size).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(range, MemoryRegionKind::Ram)],
        )
        .unwrap();
        let memory = PhysicalMemory::new(&map, RamLimits::new(size)).unwrap();
        for (address, value) in [0x1008, 0x2010, 0x3018, 0x4020].into_iter().zip(entries) {
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let paging =
            Long64ProbeConfig::new(0x8000_0033, 0x1000, CR4_PAE, EFER_LME | EFER_LMA | EFER_NXE)
                .unwrap();
        (memory, paging)
    }

    fn request(operation: RamAccessOperation) -> TrackedAccessRequest {
        request_as(
            AccessContext {
                mode: InstructionMode::Long64,
                privilege: PrivilegeLevel::Ring0,
                origin: AccessOrigin::Explicit,
            },
            operation,
        )
    }

    fn request_as(context: AccessContext, operation: RamAccessOperation) -> TrackedAccessRequest {
        TrackedAccessRequest {
            instruction_rip: RIP,
            address: GuestLinearAddress::new(LINEAR),
            context,
            operation,
        }
    }

    fn operation(access: AccessKind) -> RamAccessOperation {
        match access {
            AccessKind::Read => RamAccessOperation::Read {
                width: AccessWidth::Byte,
            },
            AccessKind::Write => RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xa5,
            },
            AccessKind::Fetch => RamAccessOperation::Fetch,
        }
    }

    fn privilege(level: PrivilegeLevel) -> AccessContext {
        AccessContext {
            mode: InstructionMode::Long64,
            privilege: level,
            origin: AccessOrigin::Explicit,
        }
    }

    fn paging_config(wp: bool, nxe: bool) -> Long64ProbeConfig {
        Long64ProbeConfig::new(
            0x8000_0033 | if wp { CR0_WP } else { 0 },
            0x1000,
            CR4_PAE,
            EFER_LME | EFER_LMA | if nxe { EFER_NXE } else { 0 },
        )
        .unwrap()
    }

    fn entries(memory: &PhysicalMemory) -> [u64; 4] {
        [0x1008, 0x2010, 0x3018, 0x4020]
            .map(|address| memory.load_u64(GuestPhysicalAddress::new(address)).unwrap())
    }

    fn logged(log: &[GuestPhysicalRange]) -> Vec<(u64, u64)> {
        log.iter()
            .map(|range| (range.start().get(), range.len()))
            .collect()
    }

    /// S4-10c: literal supervisor PFEC of a reserved-bit fault (P|RSVD, plus W
    /// for writes and I/D for fetches only when NXE=1), per Intel SDM vol. 3
    /// "Page-Fault Error Code". Deliberately independent of the code under test.
    fn rsvd_pfec(access: AccessKind, nxe: bool) -> u32 {
        match (access, nxe) {
            (AccessKind::Read, _) | (AccessKind::Fetch, false) => 0x09,
            (AccessKind::Write, _) => 0x0b,
            (AccessKind::Fetch, true) => 0x19,
        }
    }

    /// Expected pure-probe outcome for a present PS=1 entry at `level`.
    /// PDPTE.PS=1 is a guest reserved-bit #PF (S4-10c: replaces the S4-10a
    /// host error); PDE.PS=1 stays `UnsupportedPageSize` in the 4 KiB profile.
    /// `extra_offending` is the other reserved bits set in the entry.
    fn ps_probe_expected(
        level: PageTableLevel,
        entry_address: u64,
        entry_value: u64,
        access: AccessKind,
        nxe: bool,
        extra_offending: u64,
    ) -> Result<ProbeOutcome, ProbeError> {
        if level == PageTableLevel::Pdpt {
            Ok(ProbeOutcome::PageFault(PageFaultProbe {
                linear: GuestLinearAddress::new(LINEAR),
                access,
                page_privilege: PrivilegeLevel::Ring0,
                error_code: rsvd_pfec(access, nxe),
                reason: PageFaultReason::ReservedBits {
                    level,
                    offending_bits: ENTRY_PS_OR_PAT | extra_offending,
                },
            }))
        } else {
            Err(ProbeError::UnsupportedPageSize {
                level,
                entry_address: GuestPhysicalAddress::new(entry_address),
                entry_value,
            })
        }
    }

    /// Tracked counterpart of [`ps_probe_expected`]; CR2 value is `LINEAR`.
    fn ps_tracked_expected(
        level: PageTableLevel,
        entry_address: u64,
        entry_value: u64,
        operation: RamAccessOperation,
        nxe: bool,
        extra_offending: u64,
    ) -> Result<TrackedAccessOutcome, TrackedAccessError> {
        if level == PageTableLevel::Pdpt {
            let access = operation.access_kind();
            Err(TrackedAccessError::PageFault {
                record: PageFaultRecord::new(
                    RIP,
                    access,
                    request(operation).context,
                    rsvd_pfec(access, nxe),
                    LINEAR,
                ),
                reason: PageFaultReason::ReservedBits {
                    level,
                    offending_bits: ENTRY_PS_OR_PAT | extra_offending,
                },
            })
        } else {
            Err(TrackedAccessError::UnsupportedPageSize {
                level,
                entry_address: GuestPhysicalAddress::new(entry_address),
                entry_value,
            })
        }
    }

    fn ram_snapshot(memory: &PhysicalMemory, start: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        memory
            .load_bytes(GuestPhysicalAddress::new(start), &mut bytes)
            .unwrap();
        bytes
    }

    fn expected_accessed_updates(count: usize) -> [Option<AdUpdate>; 5] {
        let expected = [
            (PageTableLevel::Pml4, 0x1008, 0x2007, 0x2027),
            (PageTableLevel::Pdpt, 0x2010, 0x3007, 0x3027),
            (PageTableLevel::Pd, 0x3018, 0x4007, 0x4027),
            (PageTableLevel::Pt, 0x4020, 0x4007, 0x4027),
        ];
        std::array::from_fn(|index| {
            if index >= count {
                return None;
            }
            let (level, address, before, after) = expected[index];
            Some(AdUpdate {
                level,
                address: GuestPhysicalAddress::new(address),
                before,
                after,
                bit: AdBit::Accessed,
            })
        })
    }

    fn expected_matrix_updates(entries: [u64; 4], count: usize) -> [Option<AdUpdate>; 5] {
        let levels = [
            PageTableLevel::Pml4,
            PageTableLevel::Pdpt,
            PageTableLevel::Pd,
            PageTableLevel::Pt,
        ];
        let addresses = [0x1008, 0x2010, 0x3018, 0x4020];
        std::array::from_fn(|index| {
            (index < count && index < 4).then(|| AdUpdate {
                level: levels[index],
                address: GuestPhysicalAddress::new(addresses[index]),
                before: entries[index],
                after: entries[index] | (1 << 5),
                bit: AdBit::Accessed,
            })
        })
    }

    fn matrix_entries_with_bit(index: usize, bit: u64, set: bool) -> [u64; 4] {
        let mut entries = [0x2007, 0x3007, 0x4007, 0x4007];
        if set {
            entries[index] |= bit;
        } else {
            entries[index] &= !bit;
        }
        entries
    }

    fn level(index: usize) -> PageTableLevel {
        [
            PageTableLevel::Pml4,
            PageTableLevel::Pdpt,
            PageTableLevel::Pd,
            PageTableLevel::Pt,
        ][index]
    }

    fn assert_matrix_fault(
        initial_entries: [u64; 4],
        paging: Long64ProbeConfig,
        context: AccessContext,
        operation: RamAccessOperation,
        fault_level: usize,
        error_code: u32,
        reason: PageFaultReason,
    ) {
        let trace_count = match &reason {
            PageFaultReason::NotPresent { .. } | PageFaultReason::ReservedBits { .. } => {
                fault_level + 1
            }
            PageFaultReason::Protection { .. } => 4,
        };
        let (mut memory, _) = setup_entries(initial_entries, 0x6000);
        memory
            .store_u8(GuestPhysicalAddress::new(0x4abc), 0x5a, |_| {})
            .unwrap();
        let operand_before = ram_snapshot(&memory, 0x4abc, 8);
        let mut callbacks = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request_as(context, operation),
            |range| callbacks.push(range),
        );
        let fault = PageFaultRecord::new(RIP, operation.access_kind(), context, error_code, LINEAR);
        assert_eq!(
            &report.outcome,
            &Err(TrackedAccessError::PageFault {
                record: fault,
                reason,
            })
        );
        assert_eq!(report.trace.len(), trace_count);
        assert_eq!(report.ad_update_count, fault_level);
        assert_eq!(
            report.ad_updates,
            expected_matrix_updates(initial_entries, fault_level)
        );
        let addresses = [0x1008, 0x2010, 0x3018, 0x4020];
        assert_eq!(
            logged(&callbacks),
            addresses[..fault_level]
                .iter()
                .map(|address| (*address, 8))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            entries(&memory),
            std::array::from_fn(|index| {
                initial_entries[index] | if index < fault_level { 1 << 5 } else { 0 }
            })
        );
        assert_eq!(ram_snapshot(&memory, 0x4abc, 8), operand_before);
        let record = match report.outcome.as_ref().unwrap_err() {
            TrackedAccessError::PageFault { record, .. } => record,
            other => panic!("expected page fault, got {other:?}"),
        };
        assert_eq!(record.fault().vector, 14);
        assert_eq!(record.fault().error_code, Some(error_code));
        assert_eq!(record.fault().linear_address, Some(LINEAR));
        assert_eq!(record.saved_rip(), RIP);
        assert_eq!(record.access(), operation.access_kind());
        assert_eq!(record.context(), context);
        assert_eq!(record.cr2_value(), LINEAR);
    }

    fn assert_matrix_success(
        initial_entries: [u64; 4],
        paging: Long64ProbeConfig,
        context: AccessContext,
        access: AccessKind,
    ) {
        let (mut memory, _) = setup_entries(initial_entries, 0x6000);
        memory
            .store_u8(GuestPhysicalAddress::new(0x4abc), 0x5a, |_| {})
            .unwrap();
        let mut callbacks = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request_as(context, operation(access)),
            |range| callbacks.push(range),
        );
        let addresses = [0x1008, 0x2010, 0x3018, 0x4020];
        let a_callbacks = addresses.map(|address| (address, 8));
        match access {
            AccessKind::Read => {
                assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Read(0x5a)));
                assert_eq!(report.ad_update_count, 4);
                assert_eq!(
                    report.ad_updates,
                    expected_matrix_updates(initial_entries, 4)
                );
                assert_eq!(logged(&callbacks), a_callbacks);
                assert_eq!(
                    entries(&memory),
                    initial_entries.map(|entry| entry | (1 << 5))
                );
            }
            AccessKind::Fetch => {
                assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Fetched(0x5a)));
                assert_eq!(report.ad_update_count, 4);
                assert_eq!(
                    report.ad_updates,
                    expected_matrix_updates(initial_entries, 4)
                );
                assert_eq!(logged(&callbacks), a_callbacks);
                assert_eq!(
                    entries(&memory),
                    initial_entries.map(|entry| entry | (1 << 5))
                );
            }
            AccessKind::Write => {
                assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
                assert_eq!(report.ad_update_count, 5);
                let mut expected = expected_matrix_updates(initial_entries, 4);
                expected[4] = Some(AdUpdate {
                    level: PageTableLevel::Pt,
                    address: GuestPhysicalAddress::new(0x4020),
                    before: initial_entries[3] | (1 << 5),
                    after: initial_entries[3] | (1 << 5) | (1 << 6),
                    bit: AdBit::Dirty,
                });
                assert_eq!(report.ad_updates, expected);
                assert_eq!(
                    logged(&callbacks),
                    [a_callbacks.as_slice(), &[(0x4020, 8), (0x4abc, 1)]].concat()
                );
                assert_eq!(
                    entries(&memory),
                    [
                        initial_entries[0] | (1 << 5),
                        initial_entries[1] | (1 << 5),
                        initial_entries[2] | (1 << 5),
                        initial_entries[3] | (1 << 5) | (1 << 6),
                    ]
                );
                assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0xa5));
            }
        }
    }

    /// S6-32 step 4: the walk reads each table entry as ONE 8-byte access (never byte by byte),
    /// in both execution modes, for a read, a write (A/D set by compare-and-replace) and a fetch.
    /// The host access log of the storage (`ram_storage::traced`) is the counter: every host
    /// access that lands inside a table entry is one access of width 8 at the entry's address.
    #[test]
    fn the_walk_reads_each_table_entry_with_one_eight_byte_access_in_both_modes() {
        use crate::ExecutionMode;
        use crate::ram_storage::traced;
        const ENTRIES: [usize; 4] = [0x1008, 0x2010, 0x3018, 0x4020];
        for mode in [ExecutionMode::Interleaved, ExecutionMode::Parallel] {
            for access in [AccessKind::Read, AccessKind::Write, AccessKind::Fetch] {
                let (mut memory, paging) = setup(0x4007, 0x6000);
                memory.set_execution_mode(mode);
                let (report, log) = traced(|| {
                    access_long64_4k_ram(&memory, &paging, request(operation(access)), |_| {})
                });
                assert!(
                    report.outcome.is_ok(),
                    "{mode:?} {access:?}: {:?}",
                    report.outcome
                );
                for entry in ENTRIES {
                    let inside: Vec<_> = log
                        .iter()
                        .filter(|(at, width)| *at < entry + 8 && at + width > entry)
                        .collect();
                    assert!(
                        !inside.is_empty(),
                        "{mode:?} {access:?}: entry {entry:#x} read"
                    );
                    assert!(
                        inside.iter().all(|&&(at, width)| at == entry && width == 8),
                        "{mode:?} {access:?}: entry {entry:#x} is only touched by 8-byte accesses \
                         at its address: {inside:?}"
                    );
                    // One load of the entry, plus at most one compare-and-replace per A and per D
                    // bit (the leaf of a write): never a byte access.
                    assert!(
                        inside.len() <= 3,
                        "{mode:?} {access:?}: {entry:#x}: {inside:?}"
                    );
                }
                // The operand itself is one byte, outside every entry.
                assert!(
                    log.iter().any(|&(at, width)| at == 0x4abc && width == 1),
                    "{mode:?} {access:?}: {log:?}"
                );
            }
        }
    }

    #[test]
    fn tracked_nonpresent_matrix_covers_every_level_access_and_cpl() {
        let privileges = [PrivilegeLevel::Ring0, PrivilegeLevel::Ring3];
        let accesses = [
            (AccessKind::Read, 0, 4),
            (AccessKind::Write, 2, 6),
            (AccessKind::Fetch, 0x10, 0x14),
        ];
        for index in 0..4 {
            for (access, supervisor_code, user_code) in accesses {
                for (cpl, error_code) in
                    [(privileges[0], supervisor_code), (privileges[1], user_code)]
                {
                    let mut entries = [0x2007, 0x3007, 0x4007, 0x4007];
                    entries[index] = 0;
                    assert_matrix_fault(
                        entries,
                        paging_config(false, true),
                        privilege(cpl),
                        operation(access),
                        index,
                        error_code,
                        PageFaultReason::NotPresent {
                            level: level(index),
                        },
                    );
                }
            }
        }
    }

    #[test]
    fn tracked_user_supervisor_matrix_accumulates_us_at_every_level() {
        for index in 0..4 {
            let entries = matrix_entries_with_bit(index, 1 << 2, false);
            for access in [AccessKind::Read, AccessKind::Write, AccessKind::Fetch] {
                for (privilege_level, error_code) in [
                    (
                        PrivilegeLevel::Ring3,
                        match access {
                            AccessKind::Read => 0x05,
                            AccessKind::Write => 0x07,
                            AccessKind::Fetch => 0x15,
                        },
                    ),
                    (PrivilegeLevel::Ring0, 0),
                ] {
                    if privilege_level == PrivilegeLevel::Ring3 {
                        assert_matrix_fault(
                            entries,
                            paging_config(false, true),
                            privilege(privilege_level),
                            operation(access),
                            4,
                            error_code,
                            PageFaultReason::Protection {
                                user_denied: true,
                                write_denied: false,
                                execute_denied: false,
                            },
                        );
                    } else {
                        assert_matrix_success(
                            entries,
                            paging_config(false, true),
                            privilege(privilege_level),
                            access,
                        );
                    }
                }
                for privilege_level in [PrivilegeLevel::Ring1, PrivilegeLevel::Ring2] {
                    assert_matrix_success(
                        entries,
                        paging_config(false, true),
                        privilege(privilege_level),
                        access,
                    );
                }
            }
        }
    }

    #[test]
    fn tracked_read_write_permissions_cover_every_level_and_wp_cpl_combination() {
        for index in 0..4 {
            let read_only = matrix_entries_with_bit(index, 1 << 1, false);
            for privilege_level in [PrivilegeLevel::Ring0, PrivilegeLevel::Ring3] {
                for access in [AccessKind::Read, AccessKind::Fetch] {
                    assert_matrix_success(
                        read_only,
                        paging_config(false, true),
                        privilege(privilege_level),
                        access,
                    );
                }
            }

            assert_matrix_success(
                read_only,
                paging_config(false, true),
                privilege(PrivilegeLevel::Ring0),
                AccessKind::Write,
            );
            assert_matrix_fault(
                read_only,
                paging_config(true, true),
                privilege(PrivilegeLevel::Ring0),
                operation(AccessKind::Write),
                4,
                0x03,
                PageFaultReason::Protection {
                    user_denied: false,
                    write_denied: true,
                    execute_denied: false,
                },
            );
            for wp in [false, true] {
                assert_matrix_fault(
                    read_only,
                    paging_config(wp, true),
                    privilege(PrivilegeLevel::Ring3),
                    operation(AccessKind::Write),
                    4,
                    0x07,
                    PageFaultReason::Protection {
                        user_denied: false,
                        write_denied: true,
                        execute_denied: false,
                    },
                );
            }
            for privilege_level in [PrivilegeLevel::Ring1, PrivilegeLevel::Ring2] {
                assert_matrix_success(
                    read_only,
                    paging_config(false, true),
                    privilege(privilege_level),
                    AccessKind::Write,
                );
                assert_matrix_fault(
                    read_only,
                    paging_config(true, true),
                    privilege(privilege_level),
                    operation(AccessKind::Write),
                    4,
                    0x03,
                    PageFaultReason::Protection {
                        user_denied: false,
                        write_denied: true,
                        execute_denied: false,
                    },
                );
            }
        }
    }

    #[test]
    fn write_intent_read_checks_write_permission_before_accessing_the_operand() {
        const PHYSICAL: u64 = 0x4abc;
        const ACCESSED: u64 = 1 << 5;
        const DIRTY: u64 = 1 << 6;
        let paging = paging_config(true, true);
        let width = AccessWidth::Qword;
        let operand = GuestPhysicalAddress::new(PHYSICAL);
        let read = request(RamAccessOperation::ReadForWrite { width });
        for (entry, error_code) in [(0x4006, Some(2)), (0x4005, Some(3)), (0x4007, None)] {
            let (memory, _) = setup(entry, 0x6000);
            memory.store_u64(operand, 41, |_| {}).unwrap();

            let mut callbacks = Vec::new();
            let report =
                access_long64_4k_ram(&memory, &paging, read, |range| callbacks.push(range));
            assert!(callbacks.iter().all(|range| range.start() != operand));
            assert_eq!(memory.load_u64(operand).unwrap(), 41);
            assert_eq!(entries(&memory)[3] & DIRTY, 0);
            if let Some(error_code) = error_code {
                let Err(TrackedAccessError::PageFault { record, .. }) = report.outcome else {
                    panic!("expected a write-intent page fault");
                };
                assert_eq!(
                    record,
                    PageFaultRecord::new(RIP, AccessKind::Write, read.context, error_code, LINEAR)
                );
            } else {
                assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Read(41)));
                assert_eq!(entries(&memory)[3] & ACCESSED, ACCESSED);
                let write = request(RamAccessOperation::Write { width, value: 42 });
                let report = access_long64_4k_ram(&memory, &paging, write, |_| {});
                assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
                assert_eq!(memory.load_u64(operand).unwrap(), 42);
                assert_eq!(entries(&memory)[3] & DIRTY, DIRTY);
            }
        }

        let (memory, _) = setup(0x4007, 0x6000);
        let before = entries(&memory);
        let address = GuestLinearAddress::new((LINEAR & !0xfff) + 0xffc);
        let cross_page = TrackedAccessRequest { address, ..read };
        let report = access_long64_4k_ram(&memory, &paging, cross_page, |_| {
            panic!("cross-page preflight must not commit A/D");
        });
        assert_eq!(
            report.outcome,
            Err(TrackedAccessError::CrossesPage { address, width: 8 })
        );
        assert_eq!(entries(&memory), before);
    }

    #[test]
    fn wp_read_then_write_reuses_same_memory_and_preserves_preset_accessed_state() {
        let initial_entries = [0x2005, 0x3005, 0x4005, 0x4005];
        let (mut memory, _) = setup_entries(initial_entries, 0x6000);
        let paging = paging_config(true, true);
        let context = privilege(PrivilegeLevel::Ring0);
        memory
            .store_u8(GuestPhysicalAddress::new(0x4abc), 0x5a, |_| {})
            .unwrap();

        let mut read_callbacks = Vec::new();
        let read = access_long64_4k_ram(
            &mut memory,
            &paging,
            request_as(
                context,
                RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                },
            ),
            |range| read_callbacks.push(range),
        );
        assert_eq!(read.outcome, Ok(TrackedAccessOutcome::Read(0x5a)));
        assert_eq!(read.ad_update_count, 4);
        assert_eq!(read.ad_updates, expected_matrix_updates(initial_entries, 4));
        assert_eq!(
            logged(&read_callbacks),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
        );
        let after_read = initial_entries.map(|entry| entry | (1 << 5));
        assert_eq!(entries(&memory), after_read);

        let operand_before = ram_snapshot(&memory, 0x4abc, 8);
        let mut write_callbacks = Vec::new();
        let write = access_long64_4k_ram(
            &mut memory,
            &paging,
            request_as(
                context,
                RamAccessOperation::Write {
                    width: AccessWidth::Byte,
                    value: 0xa5,
                },
            ),
            |range| write_callbacks.push(range),
        );
        let expected_fault = PageFaultRecord::new(RIP, AccessKind::Write, context, 0x03, LINEAR);
        assert_eq!(
            &write.outcome,
            &Err(TrackedAccessError::PageFault {
                record: expected_fault,
                reason: PageFaultReason::Protection {
                    user_denied: false,
                    write_denied: true,
                    execute_denied: false,
                },
            })
        );
        assert_eq!(write.trace.len(), 4);
        assert_eq!(write.ad_update_count, 0);
        assert_eq!(write.ad_updates, [None; 5]);
        assert!(write_callbacks.is_empty());
        assert_eq!(entries(&memory), after_read);
        assert_eq!(ram_snapshot(&memory, 0x4abc, 8), operand_before);
        let record = match write.outcome.as_ref().unwrap_err() {
            TrackedAccessError::PageFault { record, .. } => record,
            other => panic!("expected page fault, got {other:?}"),
        };
        assert_eq!(record.fault().vector, 14);
        assert_eq!(record.fault().error_code, Some(0x03));
        assert_eq!(record.fault().linear_address, Some(LINEAR));
        assert_eq!(record.saved_rip(), RIP);
        assert_eq!(record.access(), AccessKind::Write);
        assert_eq!(record.context(), context);
        assert_eq!(record.cr2_value(), LINEAR);
    }

    #[test]
    fn tracked_nx_matrix_checks_fetch_faults_reserved_bits_and_data_access() {
        for index in 0..4 {
            let nx_entries = matrix_entries_with_bit(index, ENTRY_NX_BIT, true);
            for (privilege_level, error_code) in
                [(PrivilegeLevel::Ring0, 0x11), (PrivilegeLevel::Ring3, 0x15)]
            {
                assert_matrix_fault(
                    nx_entries,
                    paging_config(false, true),
                    privilege(privilege_level),
                    operation(AccessKind::Fetch),
                    4,
                    error_code,
                    PageFaultReason::Protection {
                        user_denied: false,
                        write_denied: false,
                        execute_denied: true,
                    },
                );
                for access in [AccessKind::Read, AccessKind::Write] {
                    assert_matrix_success(
                        nx_entries,
                        paging_config(false, true),
                        privilege(privilege_level),
                        access,
                    );
                }
            }
            for privilege_level in [PrivilegeLevel::Ring1, PrivilegeLevel::Ring2] {
                assert_matrix_fault(
                    nx_entries,
                    paging_config(false, true),
                    privilege(privilege_level),
                    operation(AccessKind::Fetch),
                    4,
                    0x11,
                    PageFaultReason::Protection {
                        user_denied: false,
                        write_denied: false,
                        execute_denied: true,
                    },
                );
            }

            for (privilege_level, error_code) in
                [(PrivilegeLevel::Ring0, 0x09), (PrivilegeLevel::Ring3, 0x0d)]
            {
                assert_matrix_fault(
                    nx_entries,
                    paging_config(false, false),
                    privilege(privilege_level),
                    operation(AccessKind::Fetch),
                    index,
                    error_code,
                    PageFaultReason::ReservedBits {
                        level: level(index),
                        offending_bits: ENTRY_NX_BIT,
                    },
                );
            }
        }
    }

    #[test]
    fn pure_probe_permission_cases_never_commit_accessed_or_dirty_bits() {
        let initial_entries = [0x2007, 0x3007, 0x4007, 0x4007];
        let (memory, paging) = setup_entries(initial_entries, 0x6000);
        for privilege_level in [PrivilegeLevel::Ring0, PrivilegeLevel::Ring3] {
            for access in [AccessKind::Read, AccessKind::Write, AccessKind::Fetch] {
                assert!(matches!(
                    probe_long64_4k(
                        &memory,
                        &paging,
                        GuestLinearAddress::new(LINEAR),
                        access,
                        privilege(privilege_level),
                    )
                    .outcome,
                    Ok(ProbeOutcome::Translated(_))
                ));
                assert_eq!(entries(&memory), initial_entries);
            }
        }
    }

    #[test]
    fn preset_accessed_and_dirty_bits_do_not_emit_redundant_table_callbacks() {
        let entries_before = [0x2027, 0x3027, 0x4027, 0x4067];
        let (mut memory, paging) = setup_entries(entries_before, 0x6000);
        let mut callbacks = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xa5,
            }),
            |range| callbacks.push(range),
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(report.ad_update_count, 0);
        assert_eq!(report.ad_updates, [None; 5]);
        assert_eq!(entries(&memory), entries_before);
        assert_eq!(logged(&callbacks), [(0x4abc, 1)]);
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0xa5));
    }

    #[test]
    fn large_leaf_offsets_dirty_and_legacy_admission() {
        for offset in [0, 0x10000, 0x1fffff] {
            let (mut memory, paging) = setup(0, 0x400000);
            memory
                .store_u64(GuestPhysicalAddress::new(0x3018), 0x201087, |_| {})
                .unwrap();
            let physical = 0x200000 + offset;
            memory
                .store_u8(GuestPhysicalAddress::new(physical), 0x5a, |_| {})
                .unwrap();
            let mut req = request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            });
            req.address = GuestLinearAddress::new((LINEAR & !0x1fffff) | offset);
            let legacy = access_long64_4k_ram(&mut memory, &paging, req, |_| {});
            assert!(matches!(
                legacy.outcome,
                Err(TrackedAccessError::UnsupportedPageSize {
                    level: PageTableLevel::Pd,
                    ..
                })
            ));
            let report = access_long64_2m_ram(&mut memory, &paging, req, |_| {});
            assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Read(0x5a)));
            assert_eq!(report.trace.len(), 3);
            req.operation = RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xa5,
            };
            let mut log = Vec::new();
            let write = access_long64_2m_ram(&mut memory, &paging, req, |range| log.push(range));
            assert_eq!(write.outcome, Ok(TrackedAccessOutcome::Written));
            assert_eq!(write.ad_updates[0].unwrap().level, PageTableLevel::Pd);
            assert_eq!(write.ad_updates[0].unwrap().bit, AdBit::Dirty);
            assert_eq!(logged(&log), [(0x3018, 8), (physical, 1)]);
        }
    }

    #[test]
    fn large_leaf_reserved_bits_fault_keeps_ancestor_accessed_prefix() {
        let (mut memory, paging) = setup(0, 0x400000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x3018), 0x202087, |_| {})
            .unwrap();
        let mut log = Vec::new();
        let report = access_long64_2m_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |range| log.push(range),
        );
        let TrackedAccessError::PageFault { record, reason } = report.outcome.unwrap_err() else {
            panic!("expected fault")
        };
        assert_eq!(record.saved_rip(), RIP);
        assert_eq!(record.cr2_value(), LINEAR);
        assert_eq!(record.fault().error_code, Some(9));
        assert!(matches!(
            reason,
            PageFaultReason::ReservedBits {
                level: PageTableLevel::Pd,
                offending_bits: 0x2000
            }
        ));
        assert_eq!(logged(&log), [(0x1008, 8), (0x2010, 8)]);
    }

    #[test]
    fn large_leaf_permissions_and_table_write_failures() {
        for (pde, wp, kind, expected) in [
            (0x200085, true, AccessKind::Write, Some(3)),
            (0x200085, false, AccessKind::Write, None),
            (0x8000_0000_0020_0087, true, AccessKind::Fetch, Some(17)),
        ] {
            let (mut memory, _) = setup(0, 0x400000);
            memory
                .store_u64(GuestPhysicalAddress::new(0x3018), pde, |_| {})
                .unwrap();
            let paging = Long64ProbeConfig::new(
                0x8000_0033 | if wp { CR0_WP } else { 0 },
                0x1000,
                CR4_PAE,
                EFER_LME | EFER_LMA | EFER_NXE,
            )
            .unwrap();
            let operation = if kind == AccessKind::Fetch {
                RamAccessOperation::Fetch
            } else {
                RamAccessOperation::Write {
                    width: AccessWidth::Byte,
                    value: 42,
                }
            };
            let result = access_long64_2m_ram(&mut memory, &paging, request(operation), |_| {});
            match expected {
                Some(code) => match result.outcome {
                    Err(TrackedAccessError::PageFault { record, .. }) => {
                        assert_eq!(record.fault().error_code, Some(code))
                    }
                    other => panic!("unexpected {other:?}"),
                },
                None => assert_eq!(result.outcome, Ok(TrackedAccessOutcome::Written)),
            }
        }

        // A table-entry write failure at the PDE reports the PD level for both
        // the accessed bit (walk) and the dirty bit (leaf update).
        for (pde, bit, operation) in [
            (
                0x200087,
                AdBit::Accessed,
                RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                },
            ),
            (
                0x2000a7,
                AdBit::Dirty,
                RamAccessOperation::Write {
                    width: AccessWidth::Byte,
                    value: 1,
                },
            ),
        ] {
            let (mut memory, paging) = setup(0, 0x400000);
            let pde_address = GuestPhysicalAddress::new(0x3018);
            memory.store_u64(pde_address, pde, |_| {}).unwrap();
            let mut log = Vec::new();
            let mut callback = |range| log.push(range);
            let mut writer =
                |memory: &PhysicalMemory,
                 address: GuestPhysicalAddress,
                 expected: u64,
                 value: u64,
                 callback: &mut dyn FnMut(GuestPhysicalRange)| {
                    if address == pde_address {
                        Err(MemoryAccessError::Unmapped(address))
                    } else {
                        compare_replace_table_entry(memory, address, expected, value, callback)
                    }
                };
            let report = access_long64_4k_internal_with_writer(
                &mut memory,
                &paging,
                request(operation),
                &mut callback,
                false,
                None,
                &mut writer,
                true,
            );
            assert_eq!(
                report.outcome,
                Err(TrackedAccessError::TableWrite {
                    level: PageTableLevel::Pd,
                    entry_address: pde_address,
                    bit,
                    source: MemoryAccessError::Unmapped(pde_address),
                })
            );
            assert_eq!(logged(&log), [(0x1008, 8), (0x2010, 8)]);
        }
    }

    #[test]
    fn large_leaf_aggregates_user_write_and_nx_rights_from_ancestors() {
        let wp_paging = || {
            Long64ProbeConfig::new(
                0x8000_0033 | CR0_WP,
                0x1000,
                CR4_PAE,
                EFER_LME | EFER_LMA | EFER_NXE,
            )
            .unwrap()
        };
        let ring3 = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        };
        let read = RamAccessOperation::Read {
            width: AccessWidth::Byte,
        };
        let write = RamAccessOperation::Write {
            width: AccessWidth::Byte,
            value: 1,
        };
        // (entries, request, expected PFEC): the 2 MiB PDE alone would allow
        // each access; the denying bit comes from the PDE (U/S) or an ancestor.
        let cases = [
            // Ring3 read through a supervisor-only PDE: P|U.
            ([0x2007, 0x3007, 0x200083, 0], request_as(ring3, read), 5),
            // Supervisor write, WP=1, read-only PDPT entry above a writable PDE: P|W.
            ([0x2007, 0x3005, 0x200087, 0], request(write), 3),
            // NX on the PML4 entry, instruction fetch: P|I.
            (
                [0x8000_0000_0000_2007, 0x3007, 0x200087, 0],
                request(RamAccessOperation::Fetch),
                17,
            ),
        ];
        for (entries, req, expected) in cases {
            let (mut memory, _) = setup_entries(entries, 0x400000);
            let report = access_long64_2m_ram(&mut memory, &wp_paging(), req, |_| {});
            let Err(TrackedAccessError::PageFault { record, reason }) = report.outcome else {
                panic!("expected protection fault for {entries:x?}")
            };
            assert_eq!(record.fault().error_code, Some(expected), "{entries:x?}");
            assert!(matches!(reason, PageFaultReason::Protection { .. }));
            // A bits were committed on every level walked before the denial.
            assert_eq!(report.ad_update_count, 3);
        }
    }

    #[test]
    fn large_leaf_reserved_mask_covers_bit_20_and_write_pfec() {
        let (mut memory, paging) = setup(0, 0x400000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x3018), 0x300087, |_| {})
            .unwrap();
        let report = access_long64_2m_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 1,
            }),
            |_| {},
        );
        let Err(TrackedAccessError::PageFault { record, reason }) = report.outcome else {
            panic!("expected fault")
        };
        // RSVD|W|P for a write.
        assert_eq!(record.fault().error_code, Some(0xb));
        assert!(matches!(
            reason,
            PageFaultReason::ReservedBits {
                level: PageTableLevel::Pd,
                offending_bits: 0x100000
            }
        ));
    }

    #[test]
    fn first_write_through_fresh_large_leaf_sets_a_then_d_before_operand() {
        let (mut memory, paging) = setup(0, 0x400000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x3018), 0x200087, |_| {})
            .unwrap();
        let mut log = Vec::new();
        let report = access_long64_2m_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xa5,
            }),
            |range| log.push(range),
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(
            logged(&log),
            [
                (0x1008, 8),
                (0x2010, 8),
                (0x3018, 8),
                (0x3018, 8),
                (0x200000 + (LINEAR & 0x1fffff), 1)
            ]
        );
        let bits = report.ad_updates[..report.ad_update_count]
            .iter()
            .map(|update| {
                let update = update.unwrap();
                (update.level, update.bit)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            bits,
            [
                (PageTableLevel::Pml4, AdBit::Accessed),
                (PageTableLevel::Pdpt, AdBit::Accessed),
                (PageTableLevel::Pd, AdBit::Accessed),
                (PageTableLevel::Pd, AdBit::Dirty),
            ]
        );
        assert_eq!(entries(&memory)[2], 0x2000e7);
    }

    #[test]
    fn large_leaf_does_not_admit_pdpt_ps_and_rejects_mmio_operand() {
        // S4-10c: заменяет host-ошибку S4-10a. PS on a PDPT entry is not
        // admitted even in the 2 MiB profile: guest #PF P|RSVD (PFEC 0x09), A set
        // only on the PML4E, none on the PDPTE.
        let (mut memory, paging) = setup_entries([0x2007, 0x3087, 0x4007, 0], 0x400000);
        let report = access_long64_2m_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |_| {},
        );
        assert_eq!(
            report.outcome,
            ps_tracked_expected(
                PageTableLevel::Pdpt,
                0x2010,
                0x3087,
                RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                },
                true,
                0
            )
        );
        assert_eq!(report.trace.len(), 2);
        assert_eq!(report.ad_update_count, 1);
        assert_eq!(entries(&memory)[0], 0x2027);
        assert_eq!(entries(&memory)[1], 0x3087);

        // The profile is RAM-only: a 2 MiB leaf mapped beyond RAM is an
        // operand-physical error, never a device dispatch.
        let (mut memory, paging) = setup(0, 0x400000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x3018), 0x4000_0087, |_| {})
            .unwrap();
        let report = access_long64_2m_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |_| {},
        );
        assert!(matches!(
            report.outcome,
            Err(TrackedAccessError::OperandPhysical { .. })
        ));
    }

    #[test]
    fn firmware_split_store_checks_both_leaves_before_committing_data() {
        let (memory, _) = setup(0x9007, 0xc000);
        let paging = paging_config(true, true);
        let first_leaf = GuestPhysicalAddress::new(0x4020);
        let second_leaf = GuestPhysicalAddress::new(0x4028);
        let first_data = GuestPhysicalAddress::new(0x9ffe);
        let second_data = GuestPhysicalAddress::new(0xb000);
        let mut request = request(RamAccessOperation::Write {
            width: AccessWidth::Dword,
            value: 0x0403_0201,
        });
        request.address = GuestLinearAddress::new(0x0000_0080_8060_4ffe);
        memory.store_u64(second_leaf, 0xb005, |_| {}).unwrap(); // RO
        let mut commits = Vec::new();
        let result = write_long64_4k_bounded_ram(&memory, &paging, request, |r| commits.push(r));
        assert!(matches!(result, Err(TrackedAccessError::PageFault { .. })));
        assert_eq!(memory.load_u16(first_data).unwrap(), 0);
        assert_eq!(memory.load_u16(second_data).unwrap(), 0);
        assert_eq!(memory.load_u64(first_leaf).unwrap() & (1 << 6), 0);
        assert_eq!(memory.load_u64(second_leaf).unwrap() & (1 << 6), 0);
        assert!(!logged(&commits).iter().any(|(gpa, _)| *gpa >= 0x9000));

        memory.store_u64(second_leaf, 0xb007, |_| {}).unwrap();
        commits.clear();
        write_long64_4k_bounded_ram(&memory, &paging, request, |r| commits.push(r)).unwrap();
        assert_eq!(memory.load_u16(first_data).unwrap(), 0x0201);
        assert_eq!(memory.load_u16(second_data).unwrap(), 0x0403);
        assert_eq!(memory.load_u64(first_leaf).unwrap() & (1 << 6), 1 << 6);
        assert_eq!(memory.load_u64(second_leaf).unwrap() & (1 << 6), 1 << 6);
        assert!(logged(&commits).ends_with(&[(0x9ffe, 2), (0xb000, 2)]));
    }

    #[test]
    fn bounded_cross_page_read_accepts_framebuffer_data_and_table_in_framebuffer_is_refused() {
        let fb_start = 0x10_000u64;
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x6000).unwrap(),
                    MemoryRegionKind::Ram,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(fb_start), 0x4000).unwrap(),
                    MemoryRegionKind::Framebuffer,
                ),
            ],
        )
        .unwrap();
        let mut memory = PhysicalMemory::new(&map, RamLimits::new(0x6000)).unwrap();
        for (address, value) in [
            (0x1008, 0x2007),
            (0x2010, 0x3007),
            (0x3018, 0x4007),
            (0x4020, fb_start | 7),
            (0x4028, (fb_start + 0x1000) | 7),
        ] {
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        memory
            .store_bytes(
                GuestPhysicalAddress::new(fb_start + 0xffe),
                &[1, 2, 3, 4],
                |_| panic!("framebuffer writes never notify"),
            )
            .unwrap();
        let paging =
            Long64ProbeConfig::new(0x8000_0033, 0x1000, CR4_PAE, EFER_LME | EFER_LMA | EFER_NXE)
                .unwrap();
        let mut request = request(RamAccessOperation::Read {
            width: AccessWidth::Dword,
        });
        request.address = GuestLinearAddress::new(0x0000_0080_8060_4ffe);
        let value = read_long64_4k_bounded_ram_read(&mut memory, &paging, request, |_| {});
        assert_eq!(value, Ok(0x0403_0201));

        // The same walk with the root table inside the framebuffer region.
        let tables_in_fb = Long64ProbeConfig::new(
            0x8000_0033,
            fb_start,
            CR4_PAE,
            EFER_LME | EFER_LMA | EFER_NXE,
        )
        .unwrap();
        assert!(matches!(
            read_long64_4k_bounded_ram_read(&mut memory, &tables_in_fb, request, |_| {}),
            Err(TrackedAccessError::TableRead {
                source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Framebuffer),
                ..
            })
        ));
        let probe = probe_long64_4k(
            &memory,
            &tables_in_fb,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            request.context,
        );
        assert!(matches!(
            probe.outcome,
            Err(ProbeError::Access(ProbeAccessError::TableRead {
                source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Framebuffer),
                ..
            }))
        ));
    }

    #[test]
    fn crossing_fetch_matches_tracked_updates_and_keeps_prior_table_writes() {
        for mode in [
            crate::ExecutionMode::Interleaved,
            crate::ExecutionMode::Parallel,
        ] {
            for (pd, pt) in [
                (0x4007, 0x5007),             // 4 KiB
                (0x0087, 0),                  // 2 MiB, physical offset 0x4abc
                (0x4007, 0),                  // non-present leaf
                (0x4007, 0x5007 | (1 << 63)), // NX
            ] {
                let setup_walk = || {
                    let (mut memory, paging) = setup_entries([0x2007, 0x3007, pd, pt], 0x6000);
                    memory.set_execution_mode(mode);
                    (memory, paging)
                };
                let (reference, paging) = setup_walk();
                let (memory, _) = setup_walk();
                let tables = [0x1008, 0x2010, 0x3018, 0x4020].map(GuestPhysicalAddress::new);
                for table in tables {
                    memory.set_table_watch_for(0, table, true);
                    memory.set_code_watch_for(1, table, true);
                    memory.set_table_watch_for(1, table, true);
                }
                // An earlier ordinary write must remain pending across the fetch.
                let old = GuestPhysicalAddress::new(0x1050);
                for ram in [&reference, &memory] {
                    ram.store_u64(old, 7, |_| {}).unwrap();
                }
                let req = request(RamAccessOperation::Fetch);
                let mut writes = vec![(old.get(), 8)];
                let expected = access_long64_2m_ram(&reference, &paging, req, |range| {
                    writes.push((range.start().get(), range.len()));
                });
                let actual = fetch_crossing_long64_2m_ram(
                    &memory,
                    &paging,
                    req.instruction_rip,
                    req.address,
                    req.context,
                );
                assert_eq!(actual, expected);
                assert_eq!(entries(&memory), entries(&reference));
                for table in tables {
                    assert_eq!(
                        memory.code_page_generation(table),
                        reference.code_page_generation(table)
                    );
                }
                assert_eq!(
                    memory.take_code_watch_hits_for(0),
                    Some((vec![(old.get(), 8)], false))
                );
                assert_eq!(memory.take_code_watch_hits_for(1), Some((writes, false)));
            }
        }
    }

    #[test]
    fn successful_read_and_fetch_commit_only_accessed_bits() {
        for operation in [
            RamAccessOperation::Read {
                width: AccessWidth::Dword,
            },
            RamAccessOperation::Fetch,
        ] {
            let (mut memory, paging) = setup(0x4007, 0x6000);
            memory
                .store_u32(GuestPhysicalAddress::new(0x4abc), 0x7856_3412, |_| {})
                .unwrap();
            let mut log = Vec::new();
            let report = access_long64_4k_ram(&mut memory, &paging, request(operation), |range| {
                log.push(range)
            });
            assert!(matches!(
                report.outcome,
                Ok(TrackedAccessOutcome::Read(0x7856_3412))
                    | Ok(TrackedAccessOutcome::Fetched(0x12))
            ));
            assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4027]);
            assert_eq!(report.ad_update_count, 4);
            assert_eq!(
                logged(&log),
                [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
            );
        }
    }

    #[test]
    fn accessed_write_failures_preserve_committed_prefix_at_each_level() {
        let levels = [
            PageTableLevel::Pml4,
            PageTableLevel::Pdpt,
            PageTableLevel::Pd,
            PageTableLevel::Pt,
        ];
        let addresses = [0x1008, 0x2010, 0x3018, 0x4020];
        let original = [0x2007, 0x3007, 0x4007, 0x4007];

        for failed_index in 0..levels.len() {
            let (mut memory, paging) = setup(0x4007, 0x6000);
            let failed_address = GuestPhysicalAddress::new(addresses[failed_index]);
            let mut attempts = Vec::new();
            let mut callbacks = Vec::new();
            let mut writes =
                |memory: &PhysicalMemory,
                 address: GuestPhysicalAddress,
                 expected: u64,
                 value: u64,
                 callback: &mut dyn FnMut(GuestPhysicalRange)| {
                    attempts.push(address);
                    if address == failed_address {
                        Err(MemoryAccessError::Unmapped(address))
                    } else {
                        compare_replace_table_entry(memory, address, expected, value, callback)
                    }
                };
            let mut callback = |range| callbacks.push(range);
            let report = access_long64_4k_internal_with_writer(
                &mut memory,
                &paging,
                request(RamAccessOperation::Write {
                    width: AccessWidth::Byte,
                    value: 0xa5,
                }),
                &mut callback,
                false,
                None,
                &mut writes,
                false,
            );

            assert!(matches!(
                report.outcome,
                Err(TrackedAccessError::TableWrite {
                    level,
                    entry_address,
                    bit: AdBit::Accessed,
                    source: MemoryAccessError::Unmapped(source_address),
                }) if level == levels[failed_index]
                    && entry_address == failed_address
                    && source_address == failed_address
            ));
            assert_eq!(report.ad_update_count, failed_index);
            assert_eq!(report.ad_updates, expected_accessed_updates(failed_index));
            assert_eq!(
                attempts,
                addresses[..=failed_index]
                    .iter()
                    .copied()
                    .map(GuestPhysicalAddress::new)
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                logged(&callbacks),
                addresses[..failed_index]
                    .iter()
                    .map(|address| (*address, 8))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                entries(&memory),
                std::array::from_fn(|index| {
                    original[index] | if index < failed_index { 1 << 5 } else { 0 }
                })
            );
            assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0));
            assert_eq!(memory.load_u64(failed_address), Ok(original[failed_index]));
        }
    }

    #[test]
    fn fetch_accessed_write_failures_are_tracked_before_physical_fetch() {
        let levels = [
            PageTableLevel::Pml4,
            PageTableLevel::Pdpt,
            PageTableLevel::Pd,
            PageTableLevel::Pt,
        ];
        let addresses = [0x1008, 0x2010, 0x3018, 0x4020];
        let original = [0x2007, 0x3007, 0x4007, 0x4007];
        let fetch = request_as(privilege(PrivilegeLevel::Ring3), RamAccessOperation::Fetch);
        for failed_index in 0..levels.len() {
            let (mut memory, paging) = setup(0x4007, 0x6000);
            let failed_address = GuestPhysicalAddress::new(addresses[failed_index]);
            let mut callbacks = Vec::new();
            let mut attempts = Vec::new();
            let mut writer =
                |memory: &PhysicalMemory,
                 address: GuestPhysicalAddress,
                 expected: u64,
                 value: u64,
                 callback: &mut dyn FnMut(GuestPhysicalRange)| {
                    attempts.push(address);
                    if address == failed_address {
                        Err(MemoryAccessError::Unmapped(address))
                    } else {
                        compare_replace_table_entry(memory, address, expected, value, callback)
                    }
                };
            let mut callback = |range| callbacks.push(range);
            let report = access_long64_4k_internal_with_writer(
                &mut memory,
                &paging,
                fetch,
                &mut callback,
                false,
                None,
                &mut writer,
                false,
            );
            assert!(
                matches!(report.outcome, Err(TrackedAccessError::TableWrite { level, entry_address, bit: AdBit::Accessed, source: MemoryAccessError::Unmapped(source_address) }) if level == levels[failed_index] && entry_address == failed_address && source_address == failed_address)
            );
            assert_eq!(report.ad_update_count, failed_index);
            assert_eq!(report.ad_updates, expected_accessed_updates(failed_index));
            assert_eq!(
                attempts,
                addresses[..=failed_index]
                    .iter()
                    .copied()
                    .map(GuestPhysicalAddress::new)
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                logged(&callbacks),
                addresses[..failed_index]
                    .iter()
                    .map(|address| (*address, 8))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                entries(&memory),
                std::array::from_fn(
                    |index| original[index] | if index < failed_index { 1 << 5 } else { 0 }
                )
            );
            assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0));
        }
    }

    #[test]
    fn dirty_write_failure_preserves_accessed_prefix_without_operand_commit() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let dirty_address = GuestPhysicalAddress::new(0x4020);
        let mut attempts = Vec::new();
        let mut callbacks = Vec::new();
        let mut pt_writes = 0;
        let mut writes = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            attempts.push(address);
            if address == dirty_address {
                pt_writes += 1;
                if pt_writes == 2 {
                    return Err(MemoryAccessError::Unmapped(address));
                }
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callback = |range| callbacks.push(range);
        let report = access_long64_4k_internal_with_writer(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xa5,
            }),
            &mut callback,
            false,
            None,
            &mut writes,
            false,
        );

        assert_eq!(
            report.outcome,
            Err(TrackedAccessError::TableWrite {
                level: PageTableLevel::Pt,
                entry_address: dirty_address,
                bit: AdBit::Dirty,
                source: MemoryAccessError::Unmapped(dirty_address),
            })
        );
        assert_eq!(report.ad_update_count, 4);
        assert_eq!(report.ad_updates, expected_accessed_updates(4));
        assert_eq!(
            attempts,
            [0x1008, 0x2010, 0x3018, 0x4020, 0x4020].map(GuestPhysicalAddress::new)
        );
        assert_eq!(
            logged(&callbacks),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
        );
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4027]);
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0));
    }

    // ---- S6-25: accessed/dirty updates are compare-and-replace of the entry the walk read ----

    const LEAF: GuestPhysicalAddress = GuestPhysicalAddress::new(0x4020);

    /// Runs one tracked access with the given table-entry writer (the seam).
    fn run_with_writer(
        memory: &PhysicalMemory,
        paging: &Long64ProbeConfig,
        access: AccessKind,
        callbacks: &mut Vec<GuestPhysicalRange>,
        writer: &mut TrackedTableWriter<'_>,
    ) -> TrackedAccessReport {
        let mut callback = |range| callbacks.push(range);
        access_long64_4k_internal_with_writer(
            memory,
            paging,
            request(operation(access)),
            &mut callback,
            false,
            None,
            writer,
            false,
        )
    }

    /// The accessed-bit replace of the leaf fails because another vCPU set D in the entry between
    /// the walk's read and its replace: the walk repeats from that level, reads the new value and
    /// sets A on top of it; the other vCPU's D bit is not lost.
    #[test]
    fn accessed_replace_that_fails_repeats_the_level_and_keeps_the_other_bit() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut attempts = Vec::new();
        let mut injected = false;
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            attempts.push((address.get(), expected, value));
            if address == LEAF && !injected {
                injected = true;
                memory.store_u64(LEAF, 0x4047, |_| {}).unwrap();
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callbacks = Vec::new();
        let report = run_with_writer(
            &mut memory,
            &paging,
            AccessKind::Read,
            &mut callbacks,
            &mut writer,
        );
        assert_eq!(
            report.outcome,
            Ok(TrackedAccessOutcome::Read(0)),
            "the access completes after the repeat"
        );
        assert_eq!(
            attempts,
            [
                (0x1008, 0x2007, 0x2027),
                (0x2010, 0x3007, 0x3027),
                (0x3018, 0x4007, 0x4027),
                (0x4020, 0x4007, 0x4027),
                (0x4020, 0x4047, 0x4067),
            ]
        );
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4067]);
        assert_eq!(report.ad_update_count, 4);
        assert_eq!(
            report.ad_updates[3],
            Some(AdUpdate {
                level: PageTableLevel::Pt,
                address: LEAF,
                before: 0x4047,
                after: 0x4067,
                bit: AdBit::Accessed,
            })
        );
        assert_eq!(
            report.trace.entries()[3].map(|e| e.entry_value),
            Some(0x4047),
            "the trace holds the value of the last read of the level"
        );
        assert_eq!(
            logged(&callbacks),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)],
            "only the committed replaces notify"
        );
    }

    /// Dirty bit: another vCPU cleared A (aging) between the walk and the dirty replace. The
    /// update is recomputed from the observed entry and sets A and D together.
    #[test]
    fn dirty_replace_that_fails_is_recomputed_from_the_observed_entry() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut attempts = Vec::new();
        let mut leaf_replaces = 0;
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            if address == LEAF {
                leaf_replaces += 1;
                attempts.push((expected, value));
                if leaf_replaces == 2 {
                    memory.store_u64(LEAF, 0x4007, |_| {}).unwrap();
                }
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callbacks = Vec::new();
        let report = run_with_writer(
            &mut memory,
            &paging,
            AccessKind::Write,
            &mut callbacks,
            &mut writer,
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(
            attempts,
            [(0x4007, 0x4027), (0x4027, 0x4067), (0x4007, 0x4067)]
        );
        assert_eq!(entries(&memory)[3], 0x4067);
        assert_eq!(report.ad_update_count, 5);
        assert_eq!(
            report.ad_updates[4],
            Some(AdUpdate {
                level: PageTableLevel::Pt,
                address: LEAF,
                before: 0x4007,
                after: 0x4067,
                bit: AdBit::Dirty,
            })
        );
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0xa5));
    }

    /// S6-31: a concurrent change of only the bits the translation ignores (the software bits 9..=11
    /// and 52..=62: soft-dirty and the like) does not change what the walk validated; the dirty
    /// update is recomputed over the observed entry (the other writer's bits kept) and retried, not
    /// refused as in S6-25. A change of a translation bit is still refused (the test above).
    #[test]
    fn dirty_replace_absorbs_a_change_of_the_software_bits() {
        let software = (1u64 << 9) | (1 << 11) | (1 << 52) | (1 << 62);
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut attempts = Vec::new();
        let mut leaf_replaces = 0;
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            if address == LEAF {
                leaf_replaces += 1;
                attempts.push((expected, value));
                if leaf_replaces == 2 {
                    memory.store_u64(LEAF, 0x4027 | software, |_| {}).unwrap();
                }
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callbacks = Vec::new();
        let report = run_with_writer(
            &mut memory,
            &paging,
            AccessKind::Write,
            &mut callbacks,
            &mut writer,
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(
            attempts,
            [
                (0x4007, 0x4027),
                (0x4027, 0x4067),
                (0x4027 | software, 0x4067 | software)
            ]
        );
        assert_eq!(entries(&memory)[3], 0x4067 | software);
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0xa5));
    }

    /// Dirty bit: another vCPU already set A and D; there is nothing to replace.
    #[test]
    fn dirty_replace_that_fails_on_another_vcpus_dirty_bit_writes_nothing_more() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut leaf_replaces = 0;
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            if address == LEAF {
                leaf_replaces += 1;
                if leaf_replaces == 2 {
                    memory.store_u64(LEAF, 0x4067, |_| {}).unwrap();
                }
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callbacks = Vec::new();
        let report = run_with_writer(
            &mut memory,
            &paging,
            AccessKind::Write,
            &mut callbacks,
            &mut writer,
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(report.ad_update_count, 4, "no dirty update of ours");
        assert_eq!(entries(&memory)[3], 0x4067);
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0xa5));
    }

    /// Dirty bit: a bit that takes part in the translation changed after the walk validated it:
    /// nothing is written (the entry keeps the other writer's value) and the access is refused
    /// without an operand effect.
    #[test]
    fn dirty_replace_refuses_when_a_translation_bit_changed() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut leaf_replaces = 0;
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            if address == LEAF {
                leaf_replaces += 1;
                if leaf_replaces == 2 {
                    memory.store_u64(LEAF, 0x5027, |_| {}).unwrap();
                }
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callbacks = Vec::new();
        let report = run_with_writer(
            &mut memory,
            &paging,
            AccessKind::Write,
            &mut callbacks,
            &mut writer,
        );
        assert_eq!(
            report.outcome,
            Err(TrackedAccessError::TableEntryChanged {
                level: PageTableLevel::Pt,
                entry_address: LEAF,
                bit: AdBit::Dirty,
                observed: 0x5027,
            })
        );
        assert_eq!(report.ad_update_count, 4);
        assert_eq!(entries(&memory)[3], 0x5027);
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4abc)), Ok(0));
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x5abc)), Ok(0));
    }

    /// A backend whose replace keeps failing does not loop forever.
    #[test]
    fn accessed_replace_that_always_fails_stops_at_the_retry_limit() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut leaf_attempts = 0;
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            if address == LEAF {
                leaf_attempts += 1;
                return Ok(TableReplace::Changed(0x4007));
            }
            compare_replace_table_entry(memory, address, expected, value, callback)
        };
        let mut callbacks = Vec::new();
        let report = run_with_writer(
            &mut memory,
            &paging,
            AccessKind::Read,
            &mut callbacks,
            &mut writer,
        );
        assert_eq!(
            report.outcome,
            Err(TrackedAccessError::TableEntryChanged {
                level: PageTableLevel::Pt,
                entry_address: LEAF,
                bit: AdBit::Accessed,
                observed: 0x4007,
            })
        );
        assert_eq!(leaf_attempts, TABLE_REPLACE_RETRY_LIMIT + 1);
        assert_eq!(report.ad_update_count, 3);
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4007]);
    }

    /// Two vCPUs update A/D of the same table entries. vCPU Y runs a whole access at every point
    /// between the seam calls (read, replace) of vCPU X's walk, and after X. The final memory is
    /// the one of a serial execution (X then Y and Y then X agree: the bits only accumulate), so
    /// no update is lost, for every access kind of both vCPUs. The same enumeration over the old
    /// behaviour, a blind write of the stale value, does lose an update.
    #[test]
    fn two_vcpus_updating_the_same_entries_lose_no_accessed_or_dirty_bit() {
        fn image(memory: &PhysicalMemory) -> ([u64; 4], u8) {
            (
                entries(memory),
                memory.load_u8(GuestPhysicalAddress::new(0x4abc)).unwrap(),
            )
        }
        fn blind_write(
            memory: &PhysicalMemory,
            address: GuestPhysicalAddress,
            _expected: u64,
            value: u64,
            callback: &mut dyn FnMut(GuestPhysicalRange),
        ) -> Result<TableReplace, MemoryAccessError> {
            memory.store_u64(address, value, callback)?;
            Ok(TableReplace::Replaced)
        }
        let accesses = [AccessKind::Read, AccessKind::Write];
        let mut lost_by_blind_write = 0;
        let mut cases = 0;
        for x in accesses {
            for y in accesses {
                let serial = |first: AccessKind, second: AccessKind| {
                    let (mut memory, paging) = setup(0x4007, 0x6000);
                    for access in [first, second] {
                        let report = access_long64_4k_ram(
                            &mut memory,
                            &paging,
                            request(operation(access)),
                            |_| {},
                        );
                        assert!(report.outcome.is_ok());
                    }
                    image(&memory)
                };
                let expected = serial(x, y);
                assert_eq!(expected, serial(y, x), "serial orders agree: {x:?}/{y:?}");
                for blind in [false, true] {
                    // Seam-call indexes 0..8: X reading has 4 seam calls (distinct intrusions: 5,
                    // the four points plus "Y after X"), X writing has 5 (distinct: 6); indexes
                    // past the last call repeat "Y after X" and are counted as repeats.
                    for inject_at in 0..8usize {
                        let (mut memory, paging) = setup(0x4007, 0x6000);
                        let mut calls = 0usize;
                        let mut injected = false;
                        let mut writer = |memory: &PhysicalMemory,
                                          address: GuestPhysicalAddress,
                                          expected: u64,
                                          value: u64,
                                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
                            if calls == inject_at && !injected {
                                injected = true;
                                let other = access_long64_4k_ram(
                                    memory,
                                    &paging,
                                    request(operation(y)),
                                    |_| {},
                                );
                                assert!(other.outcome.is_ok());
                            }
                            calls += 1;
                            if blind {
                                blind_write(memory, address, expected, value, callback)
                            } else {
                                compare_replace_table_entry(
                                    memory, address, expected, value, callback,
                                )
                            }
                        };
                        let mut callbacks = Vec::new();
                        let report =
                            run_with_writer(&mut memory, &paging, x, &mut callbacks, &mut writer);
                        assert!(report.outcome.is_ok(), "{x:?}/{y:?} at {inject_at}");
                        if !injected {
                            // Y after X: the serial order X then Y.
                            let other = access_long64_4k_ram(
                                &mut memory,
                                &paging,
                                request(operation(y)),
                                |_| {},
                            );
                            assert!(other.outcome.is_ok());
                        }
                        cases += 1;
                        if blind {
                            lost_by_blind_write += usize::from(image(&memory) != expected);
                        } else {
                            assert_eq!(
                                image(&memory),
                                expected,
                                "{x:?} with {y:?} injected at seam call {inject_at}"
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 4 * 2 * 8);
        assert!(
            lost_by_blind_write > 0,
            "the enumeration must be able to see a lost update"
        );
    }

    const LTR_DESCRIPTOR: [u8; 16] = [
        0x67, 0x45, 0x78, 0x56, 0x34, 0x89, 0x91, 0x12, 0x00, 0x80, 0xff, 0xff, 0, 0, 0, 0,
    ];
    const LTR_PHYSICAL: u64 = 0x5abc;

    /// A ready `LTR AX` (selector 8) whose descriptor sits at `LINEAR` -> physical 0x5abc, in the
    /// frame 0x5000 that no table page shares; the leaf PTE (0x4020) is `leaf`.
    fn ltr_setup(
        leaf: u64,
    ) -> (
        PhysicalMemory,
        Long64ProbeConfig,
        od_isa::LongModeState,
        od_isa::execute::PagedLtrPreparation,
    ) {
        let (memory, paging) = setup(leaf, 0x6000);
        memory
            .store_bytes(
                GuestPhysicalAddress::new(LTR_PHYSICAL),
                &LTR_DESCRIPTOR,
                |_| {},
            )
            .unwrap();
        let state = od_isa::LongModeState {
            rip: RIP,
            gdtr: Some(od_isa::state::Gdtr {
                base: LINEAR - 8,
                limit: 0x1f,
            }),
            ..od_isa::LongModeState::default()
        };
        let preparation = od_isa::execute::PagedLtrPreparation::Ready {
            selector: 8,
            descriptor_address: LINEAR,
            next_rip: RIP + 3,
        };
        (memory, paging, state, preparation)
    }

    fn descriptor_bytes(memory: &PhysicalMemory) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        memory
            .load_bytes(GuestPhysicalAddress::new(LTR_PHYSICAL), &mut bytes)
            .unwrap();
        bytes
    }

    /// S4-09e: a failing D write in the LTR transaction goes through the same table-writer seam as
    /// the tracked access, returns the typed `TableWrite { bit: Dirty }` error, and leaves no
    /// partial effect: no D bit, no busy descriptor image, no callback for them; the accessed
    /// prefix of the read walk stays committed. A mutation that writes D around the seam (the
    /// pre-S4-09e direct `write_u64`) would not see the failing writer: the transaction would
    /// succeed and this test would fail on the error and on the busy image.
    #[test]
    fn ltr_dirty_write_failure_commits_no_d_and_no_descriptor_image() {
        let (mut memory, paging, state, preparation) = ltr_setup(0x5007);
        let leaf_address = GuestPhysicalAddress::new(0x4020);
        let mut attempts = Vec::new();
        let mut callbacks = Vec::new();
        let mut writer = |memory: &PhysicalMemory,
                          address: GuestPhysicalAddress,
                          expected: u64,
                          value: u64,
                          callback: &mut dyn FnMut(GuestPhysicalRange)| {
            attempts.push((address, value));
            if address == leaf_address && value & (1 << 6) != 0 {
                Err(MemoryAccessError::Unmapped(address))
            } else {
                compare_replace_table_entry(memory, address, expected, value, callback)
            }
        };
        let result = commit_paged_ltr_descriptor_with_writer(
            &mut memory,
            &paging,
            &state,
            &preparation,
            privilege(PrivilegeLevel::Ring0),
            |range| callbacks.push(range),
            &mut writer,
        );
        assert!(
            matches!(
                result,
                Err(LtrTransactionError::Access(TrackedAccessError::TableWrite {
                    level: PageTableLevel::Pt,
                    entry_address,
                    bit: AdBit::Dirty,
                    source: MemoryAccessError::Unmapped(source_address),
                })) if entry_address == leaf_address && source_address == leaf_address
            ),
            "{result:?}"
        );
        assert_eq!(
            attempts,
            [
                (0x1008, 0x2027),
                (0x2010, 0x3027),
                (0x3018, 0x4027),
                (0x4020, 0x5027),
                (0x4020, 0x5067),
            ]
            .map(|(address, value)| (GuestPhysicalAddress::new(address), value))
        );
        assert_eq!(
            logged(&callbacks),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
        );
        // A stays committed on all four levels; D is not set on the leaf.
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x5027]);
        assert_eq!(descriptor_bytes(&memory), LTR_DESCRIPTOR);
    }

    /// S4-09e: on the LTR path every table-entry write (the accessed bits of the walks and the
    /// leaf D) reaches the table writer, in order, followed only by the descriptor image; an
    /// already-dirty leaf is not written again.
    #[test]
    fn ltr_table_entry_writes_go_through_the_writer_seam() {
        for (leaf, expect_dirty_write) in [(0x5007, true), (0x5047, false)] {
            let (mut memory, paging, state, preparation) = ltr_setup(leaf);
            let mut attempts = Vec::new();
            let mut callbacks = Vec::new();
            let mut writer =
                |memory: &PhysicalMemory,
                 address: GuestPhysicalAddress,
                 expected: u64,
                 value: u64,
                 callback: &mut dyn FnMut(GuestPhysicalRange)| {
                    attempts.push((address.get(), value));
                    compare_replace_table_entry(memory, address, expected, value, callback)
                };
            let prepared = commit_paged_ltr_descriptor_with_writer(
                &mut memory,
                &paging,
                &state,
                &preparation,
                privilege(PrivilegeLevel::Ring0),
                |range| callbacks.push(range),
                &mut writer,
            )
            .unwrap();
            let mut expected_attempts = vec![
                (0x1008, 0x2027),
                (0x2010, 0x3027),
                (0x3018, 0x4027),
                (0x4020, leaf | 0x20),
            ];
            let mut expected_log = vec![(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)];
            if expect_dirty_write {
                expected_attempts.push((0x4020, leaf | 0x60));
                expected_log.push((0x4020, 8));
            }
            expected_log.push((LTR_PHYSICAL, 16));
            assert_eq!(attempts, expected_attempts, "leaf {leaf:#x}");
            assert_eq!(logged(&callbacks), expected_log, "leaf {leaf:#x}");
            assert_eq!(entries(&memory)[3], leaf | 0x60);
            let mut busy = LTR_DESCRIPTOR;
            busy[5] |= 2;
            assert_eq!(descriptor_bytes(&memory), busy);
            assert_eq!(prepared.busy_descriptor(), &busy);
        }
    }

    /// S4-09e: the production part of this file commits D in exactly one place. Outside
    /// `commit_leaf_dirty` there is no D-bit mask and no `AdBit::Dirty`, and there is no direct
    /// table-entry `store_u64`: both notification policies use compare-and-replace (S6-25).
    #[test]
    fn leaf_dirty_is_committed_only_by_the_helper() {
        let source = include_str!("page_walk.rs");
        let production = &source[..source
            .find("#[cfg(test)]\nmod tracked_access_tests")
            .expect("tracked_access_tests marker")];
        let helper_start = production
            .find("fn commit_leaf_dirty(")
            .expect("helper present");
        let helper_end = production
            .find("fn walk_long64_4k(")
            .expect("walk follows helper");
        let outside = format!(
            "{}{}",
            &production[..helper_start],
            &production[helper_end..]
        );
        assert!(!outside.contains("AdBit::Dirty"));
        assert!(!outside.contains("| (1 << 6)"));
        // S6-25: no ordinary table-entry write is left; the only memory operation on an entry
        // is a compare-and-replace, with a code-only notification for a crossing fetch.
        assert_eq!(outside.matches(".store_u64(").count(), 0);
        assert_eq!(production.matches(".compare_replace_u64(").count(), 1);
        assert_eq!(
            production.matches(".compare_replace_fetch_entry(").count(),
            1
        );
        assert!(production[helper_start..helper_end].contains("table_writer("));
    }

    #[test]
    fn write_commits_accessed_dirty_then_operand_in_order() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut log = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Word,
                value: 0xbeef,
            }),
            |range| log.push(range),
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4067]);
        assert_eq!(
            memory.load_u16(GuestPhysicalAddress::new(0x4abc)).unwrap(),
            0xbeef
        );
        assert_eq!(report.ad_update_count, 5);
        assert_eq!(
            report.ad_updates,
            [
                Some(AdUpdate {
                    level: PageTableLevel::Pml4,
                    address: GuestPhysicalAddress::new(0x1008),
                    before: 0x2007,
                    after: 0x2027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pdpt,
                    address: GuestPhysicalAddress::new(0x2010),
                    before: 0x3007,
                    after: 0x3027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pd,
                    address: GuestPhysicalAddress::new(0x3018),
                    before: 0x4007,
                    after: 0x4027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pt,
                    address: GuestPhysicalAddress::new(0x4020),
                    before: 0x4007,
                    after: 0x4027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pt,
                    address: GuestPhysicalAddress::new(0x4020),
                    before: 0x4027,
                    after: 0x4067,
                    bit: AdBit::Dirty,
                }),
            ]
        );
        assert_eq!(
            logged(&log),
            [
                (0x1008, 8),
                (0x2010, 8),
                (0x3018, 8),
                (0x4020, 8),
                (0x4020, 8),
                (0x4abc, 2)
            ]
        );
    }

    #[test]
    fn pre_set_accessed_and_dirty_bits_do_not_create_extra_commits() {
        let (mut memory, paging) = setup(0x4067, 0x6000);
        for (address, value) in [(0x1008, 0x2027), (0x2010, 0x3027), (0x3018, 0x4027)] {
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let mut log = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xaa,
            }),
            |range| log.push(range),
        );
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(report.ad_update_count, 0);
        assert_eq!(logged(&log), [(0x4abc, 1)]);
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4067]);
    }

    #[test]
    fn nonpresent_reserved_and_protection_faults_keep_prior_accessed_prefix() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x3018), 0, |_| {})
            .unwrap();
        let mut log = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |range| log.push(range),
        );
        let TrackedAccessError::PageFault { record, reason } = report.outcome.unwrap_err() else {
            panic!("expected #PF record")
        };
        assert_eq!(record.fault().vector, 14);
        assert_eq!(record.fault().error_code, Some(0));
        assert_eq!(record.saved_rip(), RIP);
        assert_eq!(record.cr2_value(), LINEAR);
        assert_eq!(
            reason,
            PageFaultReason::NotPresent {
                level: PageTableLevel::Pd
            }
        );
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0, 0x4007]);
        assert_eq!(logged(&log), [(0x1008, 8), (0x2010, 8)]);

        let (mut memory, paging) = setup(0x4007 | (1 << 36), 0x6000);
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |_| {},
        );
        assert!(matches!(
            report.outcome,
            Err(TrackedAccessError::PageFault {
                reason: PageFaultReason::ReservedBits {
                    level: PageTableLevel::Pt,
                    ..
                },
                ..
            })
        ));
        assert_eq!(
            entries(&memory),
            [0x2027, 0x3027, 0x4027, 0x4007 | (1 << 36)]
        );

        let (mut memory, _) = setup(0x4005, 0x6000);
        let paging = Long64ProbeConfig::new(
            0x8000_0033 | CR0_WP,
            0x1000,
            CR4_PAE,
            EFER_LME | EFER_LMA | EFER_NXE,
        )
        .unwrap();
        let mut write_request = request(RamAccessOperation::Write {
            width: AccessWidth::Byte,
            value: 1,
        });
        write_request.context.privilege = PrivilegeLevel::Ring3;
        let report = access_long64_4k_ram(&mut memory, &paging, write_request, |_| {});
        assert!(matches!(
            report.outcome,
            Err(TrackedAccessError::PageFault {
                reason: PageFaultReason::Protection {
                    write_denied: true,
                    ..
                },
                ..
            })
        ));
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4025]);
    }

    #[test]
    fn table_read_and_operand_failures_are_physical_errors_with_committed_prefix() {
        let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x3000).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(range, MemoryRegionKind::Ram)],
        )
        .unwrap();
        let mut short = PhysicalMemory::new(&map, RamLimits::new(0x3000)).unwrap();
        short
            .store_u64(GuestPhysicalAddress::new(0x1008), 0x2007, |_| {})
            .unwrap();
        short
            .store_u64(GuestPhysicalAddress::new(0x2010), 0x3007, |_| {})
            .unwrap();
        let paging =
            Long64ProbeConfig::new(0x8000_0033, 0x1000, CR4_PAE, EFER_LME | EFER_LMA | EFER_NXE)
                .unwrap();
        let mut log = Vec::new();
        let report = access_long64_4k_ram(
            &mut short,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |range| log.push(range),
        );
        assert!(
            matches!(report.outcome, Err(TrackedAccessError::TableRead { level: PageTableLevel::Pd, entry_address, .. }) if entry_address.get() == 0x3018)
        );
        assert_eq!(logged(&log), [(0x1008, 8), (0x2010, 8)]);

        let (mut memory, paging) = setup(0x9007, 0x6000);
        let mut log = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0x55,
            }),
            |range| log.push(range),
        );
        assert!(
            matches!(report.outcome, Err(TrackedAccessError::OperandPhysical { address, .. }) if address.get() == 0x9abc)
        );
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x9027]);
        assert_eq!(
            logged(&log),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
        );
    }

    #[test]
    fn writes_to_rom_and_reserved_are_write_errors_after_a_without_dirty_or_operand_commit() {
        for kind in [MemoryRegionKind::Rom, MemoryRegionKind::Reserved] {
            let ram = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x6000).unwrap();
            let target =
                GuestPhysicalRange::new(GuestPhysicalAddress::new(0x9000), 0x1000).unwrap();
            let map = MachineMemoryMap::new(
                36,
                vec![
                    MemoryRegionSpec::new(ram, MemoryRegionKind::Ram),
                    MemoryRegionSpec::new(target, kind),
                ],
            )
            .unwrap();
            let mut memory = PhysicalMemory::new(&map, RamLimits::new(0x6000)).unwrap();
            for (address, value) in [
                (0x1008, 0x2007),
                (0x2010, 0x3007),
                (0x3018, 0x4007),
                (0x4020, 0x9007),
            ] {
                memory
                    .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                    .unwrap();
            }
            let paging = Long64ProbeConfig::new(
                0x8000_0033,
                0x1000,
                CR4_PAE,
                EFER_LME | EFER_LMA | EFER_NXE,
            )
            .unwrap();
            let mut callback_ranges = Vec::new();
            let report = access_long64_4k_ram(
                &mut memory,
                &paging,
                request(RamAccessOperation::Write {
                    width: AccessWidth::Dword,
                    value: 0xfeed_face,
                }),
                |range| callback_ranges.push(range),
            );
            assert!(matches!(
                report.outcome,
                Err(TrackedAccessError::OperandPhysical {
                    address,
                    source: MemoryAccessError::ReadOnlyRegion(region_kind),
                }) if address.get() == 0x9abc && region_kind == kind
            ));
            assert_eq!(report.ad_update_count, 4);
            assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x9027]);
            assert_eq!(
                logged(&callback_ranges),
                [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
            );
            assert!(
                !callback_ranges
                    .iter()
                    .any(|range| range.start().get() == 0x9abc)
            );

            let read = access_long64_4k_ram(
                &mut memory,
                &paging,
                request(RamAccessOperation::Read {
                    width: AccessWidth::Dword,
                }),
                |_| {},
            );
            assert!(matches!(
                read.outcome,
                Err(TrackedAccessError::OperandPhysical {
                    source: MemoryAccessError::UnreadableRegion(region_kind),
                    ..
                }) if region_kind == kind
            ));
        }
    }

    #[test]
    fn mmio_write_is_device_unavailable_without_dispatch_or_operand_notification() {
        let ram = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x6000).unwrap();
        let mmio = GuestPhysicalRange::new(GuestPhysicalAddress::new(0x9000), 0x1000).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(ram, MemoryRegionKind::Ram),
                MemoryRegionSpec::new(mmio, MemoryRegionKind::Mmio),
            ],
        )
        .unwrap();
        let mut memory = PhysicalMemory::new(&map, RamLimits::new(0x6000)).unwrap();
        for (address, value) in [
            (0x1008, 0x2007),
            (0x2010, 0x3007),
            (0x3018, 0x4007),
            (0x4020, 0x9007),
        ] {
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let paging =
            Long64ProbeConfig::new(0x8000_0033, 0x1000, CR4_PAE, EFER_LME | EFER_LMA | EFER_NXE)
                .unwrap();
        let mut callback_ranges = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0xff,
            }),
            |range| callback_ranges.push(range),
        );
        assert_eq!(
            report.outcome,
            Err(TrackedAccessError::DeviceUnavailable {
                address: GuestPhysicalAddress::new(0x9abc),
            })
        );
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x9027]);
        assert_eq!(
            logged(&callback_ranges),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
        );
    }

    #[test]
    fn cross_page_rejects_before_any_walk_or_commit_and_probe_stays_pure() {
        let (mut memory, paging) = setup(0x4007 | (1 << 5) | (1 << 6), 0x6000);
        let before = entries(&memory);
        let mut cross = request(RamAccessOperation::Write {
            width: AccessWidth::Dword,
            value: 1,
        });
        cross.address = GuestLinearAddress::new(0x0000_0080_8060_5ffe);
        let mut log = Vec::new();
        let report = access_long64_4k_ram(&mut memory, &paging, cross, |range| log.push(range));
        assert!(matches!(
            report.outcome,
            Err(TrackedAccessError::CrossesPage { .. })
        ));
        assert!(report.trace.is_empty());
        assert!(log.is_empty());
        assert_eq!(entries(&memory), before);

        let pure = probe_long64_4k(
            &memory,
            &paging,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Write,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            })
            .context,
        );
        assert!(matches!(pure.outcome, Ok(ProbeOutcome::Translated(_))));
        assert_eq!(entries(&memory), before);
    }

    #[test]
    fn same_page_read_write_widths_cover_last_fitting_offset_and_final_byte() {
        for (width, bytes, expected_read) in [
            (AccessWidth::Byte, 1u8, 0x10),
            (AccessWidth::Word, 2, 0x2110),
            (AccessWidth::Dword, 4, 0x4332_2110),
            (AccessWidth::Qword, 8, 0x8776_6554_4332_2110),
        ] {
            let (mut memory, paging) = setup(0x4007, 0x6000);
            let base = LINEAR & !0xfff;
            let offset = 0x1000 - u64::from(bytes);
            let address = GuestLinearAddress::new(base | offset);
            let physical = GuestPhysicalAddress::new(0x4000 + offset);
            let source = [0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87];
            let written = [0xa0, 0xb1, 0xc2, 0xd3, 0xe4, 0xf5, 0x16, 0x27];
            memory
                .store_u8(GuestPhysicalAddress::new(physical.get() - 1), 0x5a, |_| {})
                .unwrap();
            memory.store_bytes(physical, &source, |_| {}).unwrap();
            memory
                .store_u8(GuestPhysicalAddress::new(physical.get() + 8), 0xa5, |_| {})
                .unwrap();
            let mut read_request = request(RamAccessOperation::Read { width });
            read_request.address = address;
            let read = access_long64_4k_ram(&mut memory, &paging, read_request, |_| {});
            assert_eq!(read.outcome, Ok(TrackedAccessOutcome::Read(expected_read)));

            let mut write_request = request(RamAccessOperation::Write {
                width,
                value: u64::from_le_bytes(written),
            });
            write_request.address = address;
            let write = access_long64_4k_ram(&mut memory, &paging, write_request, |_| {});
            assert_eq!(write.outcome, Ok(TrackedAccessOutcome::Written));
            assert_eq!(write.ad_update_count, 1);
            assert_eq!(write.trace.len(), 4);
            let mut after = [0; 8];
            memory.load_bytes(physical, &mut after).unwrap();
            assert_eq!(&after[..usize::from(bytes)], &written[..usize::from(bytes)]);
            assert_eq!(&after[usize::from(bytes)..], &source[usize::from(bytes)..]);
            assert_eq!(
                memory.load_u8(GuestPhysicalAddress::new(physical.get() - 1)),
                Ok(0x5a)
            );
            assert_eq!(
                memory.load_u8(GuestPhysicalAddress::new(physical.get() + 8)),
                Ok(0xa5)
            );
        }

        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut request = request(RamAccessOperation::Write {
            width: AccessWidth::Byte,
            value: 0xa5,
        });
        request.address = GuestLinearAddress::new((LINEAR & !0xfff) | 0xfff);
        let report = access_long64_4k_ram(&mut memory, &paging, request, |_| {});
        assert_eq!(report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x4fff)), Ok(0xa5));
    }

    #[test]
    fn crossing_read_write_width_matrix_is_an_exact_no_effect_rejection() {
        for (width, bytes) in [
            (AccessWidth::Word, 2u8),
            (AccessWidth::Dword, 4),
            (AccessWidth::Qword, 8),
        ] {
            for offset in (0x1000 - u64::from(bytes) + 1)..0x1000 {
                for operation in [
                    RamAccessOperation::Read { width },
                    RamAccessOperation::Write {
                        width,
                        value: 0x8877_6655_4433_2211,
                    },
                ] {
                    let (mut memory, paging) = setup(0x4007 | (1 << 5) | (1 << 6), 0x6000);
                    let before = ram_snapshot(&memory, 0, 0x6000);
                    let mut access = request(operation);
                    access.address = GuestLinearAddress::new((LINEAR & !0xfff) | offset);
                    let mut callbacks = Vec::new();
                    let report = access_long64_4k_ram(&mut memory, &paging, access, |range| {
                        callbacks.push(range)
                    });

                    assert_eq!(
                        report.outcome,
                        Err(TrackedAccessError::CrossesPage {
                            address: access.address,
                            width: bytes,
                        })
                    );
                    assert!(report.trace.is_empty());
                    assert_eq!(report.ad_update_count, 0);
                    assert_eq!(report.ad_updates, [None; 5]);
                    assert!(callbacks.is_empty());
                    assert_eq!(ram_snapshot(&memory, 0, 0x6000), before);
                }
            }
        }
    }

    #[test]
    fn crossing_precedes_noncanonical_unmapped_tables_and_address_overflow_candidates() {
        let (mut memory, _) = setup(0x4007, 0x6000);
        let inaccessible =
            Long64ProbeConfig::new(0x8000_0033, 0x7000, CR4_PAE, EFER_LME | EFER_LMA | EFER_NXE)
                .unwrap();
        for (address, paging) in [
            (0x0000_8000_0000_0fffu64, None), // noncanonical, crosses
            (0xffff_ffff_ffff_ffffu64, None), // u64 endpoint overflow candidate
            (0x0000_0080_8060_4fffu64, Some(&inaccessible)), // unmapped root
        ] {
            let active_paging;
            let paging = match paging {
                Some(paging) => paging,
                None => {
                    active_paging = Long64ProbeConfig::new(
                        0x8000_0033,
                        0x1000,
                        CR4_PAE,
                        EFER_LME | EFER_LMA | EFER_NXE,
                    )
                    .unwrap();
                    &active_paging
                }
            };
            let mut access = request(RamAccessOperation::Write {
                width: AccessWidth::Qword,
                value: 0xfeed,
            });
            access.address = GuestLinearAddress::new(address);
            let before = ram_snapshot(&memory, 0, 0x6000);
            let mut callbacks = Vec::new();
            let report =
                access_long64_4k_ram(&mut memory, paging, access, |range| callbacks.push(range));
            assert_eq!(
                report.outcome,
                Err(TrackedAccessError::CrossesPage {
                    address: access.address,
                    width: 8,
                })
            );
            assert!(report.trace.is_empty());
            assert_eq!(report.ad_updates, [None; 5]);
            assert_eq!(report.ad_update_count, 0);
            assert!(callbacks.is_empty());
            assert_eq!(ram_snapshot(&memory, 0, 0x6000), before);
        }
    }

    #[test]
    fn crossing_refusal_is_independent_of_prospective_ram_hole_or_mmio() {
        for destination in [
            Some(MemoryRegionKind::Ram),
            None,
            Some(MemoryRegionKind::Mmio),
        ] {
            let mut regions = vec![MemoryRegionSpec::new(
                GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x6000).unwrap(),
                MemoryRegionKind::Ram,
            )];
            if let Some(kind) = destination {
                regions.push(MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(0x9000), 0x1000).unwrap(),
                    kind,
                ));
            }
            let map = MachineMemoryMap::new(36, regions).unwrap();
            let mut memory = PhysicalMemory::new(&map, RamLimits::new(0x7000)).unwrap();
            for (address, value) in [
                (0x1008, 0x2007),
                (0x2010, 0x3007),
                (0x3018, 0x4007),
                (0x4020, 0x5007),
                (0x4028, 0x9007),
            ] {
                memory
                    .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                    .unwrap();
            }
            memory
                .store_u8(GuestPhysicalAddress::new(0x5fff), 0x6d, |_| {})
                .unwrap();
            if destination == Some(MemoryRegionKind::Ram) {
                memory
                    .store_bytes(GuestPhysicalAddress::new(0x9000), &[0xc7; 0x1000], |_| {})
                    .unwrap();
            }
            // The tracked RAM-only API has no BusDevice input; the MMIO case
            // can only remain untouched while the crossing request is refused.
            let paging = Long64ProbeConfig::new(
                0x8000_0033,
                0x1000,
                CR4_PAE,
                EFER_LME | EFER_LMA | EFER_NXE,
            )
            .unwrap();
            let before = ram_snapshot(&memory, 0, 0x6000);
            let extra_ram_before = (destination == Some(MemoryRegionKind::Ram))
                .then(|| ram_snapshot(&memory, 0x9000, 0x1000));
            let inaccessible_second_page = match destination {
                Some(MemoryRegionKind::Mmio) => Some(
                    memory
                        .load_u8(GuestPhysicalAddress::new(0x9000))
                        .unwrap_err(),
                ),
                None => Some(
                    memory
                        .load_u8(GuestPhysicalAddress::new(0x9000))
                        .unwrap_err(),
                ),
                _ => None,
            };
            let mut access = request(RamAccessOperation::Write {
                width: AccessWidth::Word,
                value: 0xbabe,
            });
            access.address = GuestLinearAddress::new((LINEAR & !0xfff) | 0xfff);
            let mut callbacks = Vec::new();
            let report =
                access_long64_4k_ram(&mut memory, &paging, access, |range| callbacks.push(range));
            assert_eq!(
                report.outcome,
                Err(TrackedAccessError::CrossesPage {
                    address: access.address,
                    width: 2,
                })
            );
            assert!(report.trace.is_empty());
            assert_eq!(report.ad_updates, [None; 5]);
            assert_eq!(report.ad_update_count, 0);
            assert!(callbacks.is_empty());
            assert_eq!(ram_snapshot(&memory, 0, 0x6000), before);
            assert_eq!(memory.load_u8(GuestPhysicalAddress::new(0x5fff)), Ok(0x6d));
            if let Some(expected) = extra_ram_before {
                assert_eq!(ram_snapshot(&memory, 0x9000, 0x1000), expected);
            }
            if let Some(expected_error) = inaccessible_second_page {
                assert_eq!(
                    memory.load_u8(GuestPhysicalAddress::new(0x9000)),
                    Err(expected_error)
                );
            }
        }
    }

    #[test]
    fn earlier_same_page_write_and_ad_effects_survive_later_crossing_call() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let mut callbacks = Vec::new();
        let mut first = request(RamAccessOperation::Write {
            width: AccessWidth::Word,
            value: 0x1234,
        });
        first.address = GuestLinearAddress::new((LINEAR & !0xfff) | 0xffd);
        let first_report =
            access_long64_4k_ram(&mut memory, &paging, first, |range| callbacks.push(range));
        assert_eq!(first_report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(first_report.ad_update_count, 5);
        assert_eq!(
            memory.load_u16(GuestPhysicalAddress::new(0x4ffd)),
            Ok(0x1234)
        );
        let after_first = ram_snapshot(&memory, 0, 0x6000);
        let committed_after_first = logged(&callbacks);

        let mut second = request(RamAccessOperation::Write {
            width: AccessWidth::Word,
            value: 0xabcd,
        });
        second.address = GuestLinearAddress::new((LINEAR & !0xfff) | 0xfff);
        let second_report =
            access_long64_4k_ram(&mut memory, &paging, second, |range| callbacks.push(range));
        assert_eq!(
            second_report.outcome,
            Err(TrackedAccessError::CrossesPage {
                address: second.address,
                width: 2,
            })
        );
        assert!(second_report.trace.is_empty());
        assert_eq!(second_report.ad_update_count, 0);
        assert_eq!(second_report.ad_updates, [None; 5]);
        assert_eq!(logged(&callbacks), committed_after_first);
        assert_eq!(ram_snapshot(&memory, 0, 0x6000), after_first);
    }

    #[test]
    fn adjacent_fetch_calls_keep_rip_and_report_second_page_fault_address() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let page_base = LINEAR & !0xfff;
        let mut callbacks = Vec::new();
        let mut first = request(RamAccessOperation::Fetch);
        first.address = GuestLinearAddress::new(page_base | 0xfff);
        let first_report =
            access_long64_4k_ram(&mut memory, &paging, first, |range| callbacks.push(range));
        assert_eq!(first_report.outcome, Ok(TrackedAccessOutcome::Fetched(0)));
        assert_eq!(first_report.ad_update_count, 4);
        assert_eq!(first_report.trace.len(), 4);
        assert_eq!(
            first_report.trace.entries(),
            &[
                Some(WalkEntry {
                    level: PageTableLevel::Pml4,
                    index: 1,
                    entry_address: GuestPhysicalAddress::new(0x1008),
                    entry_value: 0x2007,
                }),
                Some(WalkEntry {
                    level: PageTableLevel::Pdpt,
                    index: 2,
                    entry_address: GuestPhysicalAddress::new(0x2010),
                    entry_value: 0x3007,
                }),
                Some(WalkEntry {
                    level: PageTableLevel::Pd,
                    index: 3,
                    entry_address: GuestPhysicalAddress::new(0x3018),
                    entry_value: 0x4007,
                }),
                Some(WalkEntry {
                    level: PageTableLevel::Pt,
                    index: 4,
                    entry_address: GuestPhysicalAddress::new(0x4020),
                    entry_value: 0x4007,
                }),
            ]
        );
        assert_eq!(
            first_report.ad_updates,
            [
                Some(AdUpdate {
                    level: PageTableLevel::Pml4,
                    address: GuestPhysicalAddress::new(0x1008),
                    before: 0x2007,
                    after: 0x2027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pdpt,
                    address: GuestPhysicalAddress::new(0x2010),
                    before: 0x3007,
                    after: 0x3027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pd,
                    address: GuestPhysicalAddress::new(0x3018),
                    before: 0x4007,
                    after: 0x4027,
                    bit: AdBit::Accessed,
                }),
                Some(AdUpdate {
                    level: PageTableLevel::Pt,
                    address: GuestPhysicalAddress::new(0x4020),
                    before: 0x4007,
                    after: 0x4027,
                    bit: AdBit::Accessed,
                }),
                None,
            ]
        );
        assert_eq!(
            logged(&callbacks),
            [(0x1008, 8), (0x2010, 8), (0x3018, 8), (0x4020, 8)]
        );
        let callbacks_after_first = logged(&callbacks);

        let mut second = request(RamAccessOperation::Fetch);
        second.address = GuestLinearAddress::new(page_base + 0x1000);
        let second_report =
            access_long64_4k_ram(&mut memory, &paging, second, |range| callbacks.push(range));
        let TrackedAccessError::PageFault { record, reason } = second_report
            .outcome
            .expect_err("missing next-page PTE must fault")
        else {
            panic!("expected tracked fetch page fault");
        };
        assert_eq!(
            reason,
            PageFaultReason::NotPresent {
                level: PageTableLevel::Pt
            }
        );
        assert_eq!(record.saved_rip(), RIP);
        assert_eq!(record.access(), AccessKind::Fetch);
        assert_eq!(record.cr2_value(), second.address.get());
        assert_eq!(record.fault().vector, 14);
        assert_eq!(record.fault().error_code, Some(1 << 4));
        assert_eq!(second_report.trace.len(), 4);
        assert_eq!(
            second_report.trace.entries(),
            &[
                Some(WalkEntry {
                    level: PageTableLevel::Pml4,
                    index: 1,
                    entry_address: GuestPhysicalAddress::new(0x1008),
                    entry_value: 0x2027,
                }),
                Some(WalkEntry {
                    level: PageTableLevel::Pdpt,
                    index: 2,
                    entry_address: GuestPhysicalAddress::new(0x2010),
                    entry_value: 0x3027,
                }),
                Some(WalkEntry {
                    level: PageTableLevel::Pd,
                    index: 3,
                    entry_address: GuestPhysicalAddress::new(0x3018),
                    entry_value: 0x4027,
                }),
                Some(WalkEntry {
                    level: PageTableLevel::Pt,
                    index: 5,
                    entry_address: GuestPhysicalAddress::new(0x4028),
                    entry_value: 0,
                }),
            ]
        );
        assert_eq!(second_report.ad_update_count, 0);
        assert_eq!(second_report.ad_updates, [None; 5]);
        assert_eq!(logged(&callbacks), callbacks_after_first);
        assert_eq!(entries(&memory), [0x2027, 0x3027, 0x4027, 0x4027]);
    }

    #[test]
    fn present_ps_at_pdpt_and_pd_is_rejected_without_descending_or_touching_operand() {
        for (level, address, value, expected_trace, expected_a_writes) in [
            (
                PageTableLevel::Pdpt,
                0x2010,
                0x4007 | ENTRY_PS_OR_PAT,
                vec![
                    (PageTableLevel::Pml4, 0x1008, 0x2007),
                    (PageTableLevel::Pdpt, 0x2010, 0x4007 | ENTRY_PS_OR_PAT),
                ],
                vec![(0x1008, 8)],
            ),
            (
                PageTableLevel::Pd,
                0x3018,
                0x4007 | ENTRY_PS_OR_PAT,
                vec![
                    (PageTableLevel::Pml4, 0x1008, 0x2007),
                    (PageTableLevel::Pdpt, 0x2010, 0x3007),
                    (PageTableLevel::Pd, 0x3018, 0x4007 | ENTRY_PS_OR_PAT),
                ],
                vec![(0x1008, 8), (0x2010, 8)],
            ),
        ] {
            let (mut memory, paging) = setup(0x4007, 0x6000);
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
            let before = entries(&memory);
            let expected_trace_len = expected_trace.len();

            let pure = probe_long64_4k(
                &memory,
                &paging,
                GuestLinearAddress::new(LINEAR),
                AccessKind::Read,
                request(RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                })
                .context,
            );
            // S4-10c: заменяет host-ошибку S4-10a для PDPTE.PS (теперь гостевой
            // #PF P|RSVD); PDE.PS остаётся UnsupportedPageSize.
            assert_eq!(
                pure.outcome,
                ps_probe_expected(level, address, value, AccessKind::Read, true, 0)
            );
            assert_eq!(pure.trace.len(), expected_trace.len());
            for (actual, (expected_level, expected_address, expected_value)) in pure
                .trace
                .entries()
                .iter()
                .take(expected_trace_len)
                .zip(expected_trace.iter().copied())
            {
                assert_eq!(
                    *actual,
                    Some(WalkEntry {
                        level: expected_level,
                        index: match expected_level {
                            PageTableLevel::Pml4 => 1,
                            PageTableLevel::Pdpt => 2,
                            PageTableLevel::Pd => 3,
                            PageTableLevel::Pt => unreachable!(),
                        },
                        entry_address: GuestPhysicalAddress::new(expected_address),
                        entry_value: expected_value,
                    })
                );
            }
            assert_eq!(
                entries(&memory),
                before,
                "pure probe mutated RAM at {level:?}"
            );

            let mut callbacks = Vec::new();
            let tracked = access_long64_4k_ram(
                &mut memory,
                &paging,
                request(RamAccessOperation::Write {
                    width: AccessWidth::Byte,
                    value: 0xaa,
                }),
                |range| callbacks.push(range),
            );
            assert_eq!(
                tracked.outcome,
                ps_tracked_expected(
                    level,
                    address,
                    value,
                    RamAccessOperation::Write {
                        width: AccessWidth::Byte,
                        value: 0xaa,
                    },
                    true,
                    0
                )
            );
            assert_eq!(tracked.trace.len(), expected_trace_len);
            for (actual, (expected_level, expected_address, expected_value)) in tracked
                .trace
                .entries()
                .iter()
                .take(expected_trace_len)
                .zip(expected_trace.iter().copied())
            {
                assert_eq!(
                    *actual,
                    Some(WalkEntry {
                        level: expected_level,
                        index: match expected_level {
                            PageTableLevel::Pml4 => 1,
                            PageTableLevel::Pdpt => 2,
                            PageTableLevel::Pd => 3,
                            PageTableLevel::Pt => unreachable!(),
                        },
                        entry_address: GuestPhysicalAddress::new(expected_address),
                        entry_value: expected_value,
                    })
                );
            }
            assert_eq!(tracked.ad_update_count, expected_a_writes.len());
            assert_eq!(
                logged(&callbacks),
                expected_a_writes
                    .iter()
                    .map(|(address, len)| (*address, *len))
                    .collect::<Vec<_>>()
            );
            let after = entries(&memory);
            assert_eq!(after[0], before[0] | (1 << 5));
            assert_eq!(
                after[1],
                if level == PageTableLevel::Pdpt {
                    value
                } else {
                    before[1] | (1 << 5)
                }
            );
            assert_eq!(
                after[2],
                if level == PageTableLevel::Pd {
                    value
                } else {
                    before[2]
                }
            );
            assert_eq!(
                after[3], before[3],
                "walk descended to the PT or touched operand"
            );
            assert_eq!(
                memory.load_u8(GuestPhysicalAddress::new(0x4abc)).unwrap(),
                0
            );
        }
    }

    #[test]
    fn present_ps_rejection_is_identical_for_read_write_and_fetch() {
        for (level, address, value, trace) in [
            (
                PageTableLevel::Pdpt,
                0x2010,
                0x4007 | ENTRY_PS_OR_PAT,
                vec![
                    (PageTableLevel::Pml4, 0x1008, 0x2007),
                    (PageTableLevel::Pdpt, 0x2010, 0x4007 | ENTRY_PS_OR_PAT),
                ],
            ),
            (
                PageTableLevel::Pd,
                0x3018,
                0x4007 | ENTRY_PS_OR_PAT,
                vec![
                    (PageTableLevel::Pml4, 0x1008, 0x2007),
                    (PageTableLevel::Pdpt, 0x2010, 0x3007),
                    (PageTableLevel::Pd, 0x3018, 0x4007 | ENTRY_PS_OR_PAT),
                ],
            ),
        ] {
            for (operation, access) in [
                (
                    RamAccessOperation::Read {
                        width: AccessWidth::Byte,
                    },
                    AccessKind::Read,
                ),
                (
                    RamAccessOperation::Write {
                        width: AccessWidth::Byte,
                        value: 0x5a,
                    },
                    AccessKind::Write,
                ),
                (RamAccessOperation::Fetch, AccessKind::Fetch),
            ] {
                let (mut memory, paging) = setup(0x4007, 0x6000);
                memory
                    .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                    .unwrap();
                let before = entries(&memory);
                let pure = probe_long64_4k(
                    &memory,
                    &paging,
                    GuestLinearAddress::new(LINEAR),
                    access,
                    request(operation).context,
                );
                // S4-10c: заменяет host-ошибку S4-10a для PDPTE.PS.
                assert_eq!(
                    pure.outcome,
                    ps_probe_expected(level, address, value, access, true, 0)
                );
                assert_eq!(pure.trace.len(), trace.len());
                for (actual, (expected_level, expected_address, expected_value)) in pure
                    .trace
                    .entries()
                    .iter()
                    .take(trace.len())
                    .zip(trace.iter().copied())
                {
                    assert_eq!(
                        actual.map(|entry| (
                            entry.level,
                            entry.entry_address.get(),
                            entry.entry_value
                        )),
                        Some((expected_level, expected_address, expected_value))
                    );
                }
                assert_eq!(entries(&memory), before);

                let mut callbacks = Vec::new();
                let tracked =
                    access_long64_4k_ram(&mut memory, &paging, request(operation), |range| {
                        callbacks.push(range)
                    });
                assert_eq!(
                    tracked.outcome,
                    ps_tracked_expected(level, address, value, operation, true, 0)
                );
                assert_eq!(tracked.trace.len(), trace.len());
                for (actual, (expected_level, expected_address, expected_value)) in tracked
                    .trace
                    .entries()
                    .iter()
                    .take(trace.len())
                    .zip(trace.iter().copied())
                {
                    assert_eq!(
                        actual.map(|entry| (
                            entry.level,
                            entry.entry_address.get(),
                            entry.entry_value
                        )),
                        Some((expected_level, expected_address, expected_value))
                    );
                }
                assert_eq!(
                    entries(&memory),
                    [
                        before[0] | 0x20,
                        before[1] | if level == PageTableLevel::Pd { 0x20 } else { 0 },
                        before[2],
                        before[3]
                    ]
                );
                assert_eq!(
                    logged(&callbacks),
                    if level == PageTableLevel::Pdpt {
                        vec![(0x1008, 8)]
                    } else {
                        vec![(0x1008, 8), (0x2010, 8)]
                    }
                );
                assert_eq!(tracked.ad_update_count, callbacks.len());
                assert_eq!(
                    tracked.ad_updates,
                    if level == PageTableLevel::Pdpt {
                        [
                            Some(AdUpdate {
                                level: PageTableLevel::Pml4,
                                address: GuestPhysicalAddress::new(0x1008),
                                before: 0x2007,
                                after: 0x2027,
                                bit: AdBit::Accessed,
                            }),
                            None,
                            None,
                            None,
                            None,
                        ]
                    } else {
                        [
                            Some(AdUpdate {
                                level: PageTableLevel::Pml4,
                                address: GuestPhysicalAddress::new(0x1008),
                                before: 0x2007,
                                after: 0x2027,
                                bit: AdBit::Accessed,
                            }),
                            Some(AdUpdate {
                                level: PageTableLevel::Pdpt,
                                address: GuestPhysicalAddress::new(0x2010),
                                before: 0x3007,
                                after: 0x3027,
                                bit: AdBit::Accessed,
                            }),
                            None,
                            None,
                            None,
                        ]
                    }
                );
                assert_eq!(
                    memory.load_u8(GuestPhysicalAddress::new(0x4abc)).unwrap(),
                    0
                );
            }
        }
    }

    #[test]
    fn present_ps_after_preset_ancestor_accessed_bit_has_no_duplicate_callback() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x1008), 0x2027, |_| {})
            .unwrap();
        memory
            .store_u64(
                GuestPhysicalAddress::new(0x2010),
                0x4007 | ENTRY_PS_OR_PAT,
                |_| {},
            )
            .unwrap();
        let rejected_before = memory.load_u64(GuestPhysicalAddress::new(0x2010)).unwrap();
        let mut callbacks = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |range| callbacks.push(range),
        );
        // S4-10c: заменяет host-ошибку S4-10a: PDPTE.PS=1 -> гостевой #PF P|RSVD.
        assert_eq!(
            report.outcome,
            ps_tracked_expected(
                PageTableLevel::Pdpt,
                0x2010,
                rejected_before,
                RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                },
                true,
                0
            )
        );
        assert_eq!(report.trace.len(), 2);
        assert_eq!(report.ad_update_count, 0);
        assert!(callbacks.is_empty());
        assert_eq!(
            memory.load_u64(GuestPhysicalAddress::new(0x2010)).unwrap(),
            rejected_before
        );
        assert_eq!(
            memory.load_u8(GuestPhysicalAddress::new(0x4abc)).unwrap(),
            0
        );
    }

    #[test]
    fn present_ps_wins_over_reserved_address_bits_and_nx_when_nxe_is_disabled() {
        let paging =
            Long64ProbeConfig::new(0x8000_0033, 0x1000, CR4_PAE, EFER_LME | EFER_LMA).unwrap();
        for (level, address) in [(PageTableLevel::Pdpt, 0x2010), (PageTableLevel::Pd, 0x3018)] {
            for extra in [1u64 << 36, ENTRY_NX] {
                let value = 0x4007 | ENTRY_PS_OR_PAT | extra;
                let (mut memory, _) = setup(0x4007, 0x6000);
                memory
                    .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                    .unwrap();
                let pure = probe_long64_4k(
                    &memory,
                    &paging,
                    GuestLinearAddress::new(LINEAR),
                    AccessKind::Write,
                    request(RamAccessOperation::Read {
                        width: AccessWidth::Byte,
                    })
                    .context,
                );
                // S4-10c: заменяет host-ошибку S4-10a для PDPTE.PS. Теперь PDPTE.PS
                // не «побеждает» reserved-биты, а входит в offending_bits вместе с
                // ними; PDE.PS по-прежнему UnsupportedPageSize.
                assert_eq!(
                    pure.outcome,
                    ps_probe_expected(level, address, value, AccessKind::Write, false, extra)
                );
                assert_eq!(
                    pure.trace
                        .entries()
                        .get(pure.trace.len() - 1)
                        .and_then(|entry| *entry),
                    Some(WalkEntry {
                        level,
                        index: if level == PageTableLevel::Pdpt { 2 } else { 3 },
                        entry_address: GuestPhysicalAddress::new(address),
                        entry_value: value,
                    })
                );

                let mut callbacks = Vec::new();
                let tracked = access_long64_4k_ram(
                    &mut memory,
                    &paging,
                    request(RamAccessOperation::Write {
                        width: AccessWidth::Byte,
                        value: 0x77,
                    }),
                    |range| callbacks.push(range),
                );
                assert_eq!(
                    tracked.outcome,
                    ps_tracked_expected(
                        level,
                        address,
                        value,
                        RamAccessOperation::Write {
                            width: AccessWidth::Byte,
                            value: 0x77,
                        },
                        false,
                        extra
                    )
                );
                assert_eq!(
                    memory.load_u64(GuestPhysicalAddress::new(address)).unwrap(),
                    value
                );
                assert_eq!(
                    logged(&callbacks),
                    if level == PageTableLevel::Pdpt {
                        vec![(0x1008, 8)]
                    } else {
                        vec![(0x1008, 8), (0x2010, 8)]
                    }
                );
            }
        }
    }

    #[test]
    fn unsupported_ps_does_not_read_an_unmapped_descendant_or_operand() {
        for (level, ram_end, address, prefix) in [
            (PageTableLevel::Pdpt, 0x3000, 0x2010, vec![(0x1008, 0x2007)]),
            (
                PageTableLevel::Pd,
                0x4000,
                0x3018,
                vec![(0x1008, 0x2007), (0x2010, 0x3007)],
            ),
        ] {
            let ram = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), ram_end).unwrap();
            let map =
                MachineMemoryMap::new(36, vec![MemoryRegionSpec::new(ram, MemoryRegionKind::Ram)])
                    .unwrap();
            let mut memory = PhysicalMemory::new(&map, RamLimits::new(ram_end)).unwrap();
            for (table_address, entry) in prefix {
                memory
                    .store_u64(GuestPhysicalAddress::new(table_address), entry, |_| {})
                    .unwrap();
            }
            let value = 0x4007 | ENTRY_PS_OR_PAT;
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
            let paging = Long64ProbeConfig::new(
                0x8000_0033,
                0x1000,
                CR4_PAE,
                EFER_LME | EFER_LMA | EFER_NXE,
            )
            .unwrap();
            assert_eq!(
                memory.load_u64(GuestPhysicalAddress::new(0x4000)),
                Err(MemoryAccessError::Unmapped(GuestPhysicalAddress::new(
                    0x4000
                )))
            );
            assert_eq!(
                memory.load_u8(GuestPhysicalAddress::new(0x4abc)),
                Err(MemoryAccessError::Unmapped(GuestPhysicalAddress::new(
                    0x4abc
                )))
            );

            let pure = probe_long64_4k(
                &memory,
                &paging,
                GuestLinearAddress::new(LINEAR),
                AccessKind::Read,
                request(RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                })
                .context,
            );
            // S4-10c: заменяет host-ошибку S4-10a для PDPTE.PS.
            assert_eq!(
                pure.outcome,
                ps_probe_expected(level, address, value, AccessKind::Read, true, 0)
            );

            let mut callbacks = Vec::new();
            let tracked = access_long64_4k_ram(
                &mut memory,
                &paging,
                request(RamAccessOperation::Read {
                    width: AccessWidth::Byte,
                }),
                |range| callbacks.push(range),
            );
            assert_eq!(
                tracked.outcome,
                ps_tracked_expected(
                    level,
                    address,
                    value,
                    RamAccessOperation::Read {
                        width: AccessWidth::Byte,
                    },
                    true,
                    0
                )
            );
            assert_eq!(
                tracked.trace.len(),
                if level == PageTableLevel::Pdpt { 2 } else { 3 }
            );
            assert_eq!(
                logged(&callbacks),
                if level == PageTableLevel::Pdpt {
                    vec![(0x1008, 8)]
                } else {
                    vec![(0x1008, 8), (0x2010, 8)]
                }
            );
        }
    }

    #[test]
    fn rejected_write_preserves_preset_accessed_and_dirty_bits() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        let rejected_value = 0x4007 | ENTRY_PS_OR_PAT | (1 << 5) | (1 << 6);
        memory
            .store_u64(GuestPhysicalAddress::new(0x1008), 0x2027, |_| {})
            .unwrap();
        memory
            .store_u64(GuestPhysicalAddress::new(0x2010), rejected_value, |_| {})
            .unwrap();
        let mut callbacks = Vec::new();
        let report = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Write {
                width: AccessWidth::Byte,
                value: 0x11,
            }),
            |range| callbacks.push(range),
        );
        // S4-10c: заменяет host-ошибку S4-10a: гостевой #PF P|RSVD|W (0x0b).
        assert_eq!(
            report.outcome,
            ps_tracked_expected(
                PageTableLevel::Pdpt,
                0x2010,
                rejected_value,
                RamAccessOperation::Write {
                    width: AccessWidth::Byte,
                    value: 0x11,
                },
                true,
                0
            )
        );
        assert_eq!(report.ad_update_count, 0);
        assert_eq!(report.ad_updates, [None; 5]);
        assert!(callbacks.is_empty());
        assert_eq!(
            memory.load_u64(GuestPhysicalAddress::new(0x1008)).unwrap(),
            0x2027
        );
        assert_eq!(
            memory.load_u64(GuestPhysicalAddress::new(0x2010)).unwrap(),
            rejected_value
        );
        assert_eq!(
            memory.load_u8(GuestPhysicalAddress::new(0x4abc)).unwrap(),
            0
        );
    }

    #[test]
    fn nonpresent_ps_is_a_page_fault_and_pml4_pt_bit_seven_keep_their_roles() {
        let (mut memory, paging) = setup(0x4007, 0x6000);
        memory
            .store_u64(GuestPhysicalAddress::new(0x2010), ENTRY_PS_OR_PAT, |_| {})
            .unwrap();
        let pure = probe_long64_4k(
            &memory,
            &paging,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            })
            .context,
        );
        assert!(matches!(
            pure.outcome,
            Ok(ProbeOutcome::PageFault(PageFaultProbe {
                error_code: 0,
                reason: PageFaultReason::NotPresent {
                    level: PageTableLevel::Pdpt
                },
                ..
            }))
        ));
        assert_eq!(pure.trace.len(), 2);
        let mut callbacks = Vec::new();
        let tracked = access_long64_4k_ram(
            &mut memory,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |range| callbacks.push(range),
        );
        assert!(matches!(
            tracked.outcome,
            Err(TrackedAccessError::PageFault {
                reason: PageFaultReason::NotPresent {
                    level: PageTableLevel::Pdpt
                },
                ..
            })
        ));
        assert_eq!(tracked.trace.len(), 2);
        assert_eq!(tracked.ad_update_count, 1);
        assert_eq!(
            tracked.ad_updates,
            [
                Some(AdUpdate {
                    level: PageTableLevel::Pml4,
                    address: GuestPhysicalAddress::new(0x1008),
                    before: 0x2007,
                    after: 0x2027,
                    bit: AdBit::Accessed,
                }),
                None,
                None,
                None,
                None,
            ]
        );
        assert_eq!(logged(&callbacks), [(0x1008, 8)]);
        assert_eq!(
            memory.load_u64(GuestPhysicalAddress::new(0x1008)).unwrap(),
            0x2027
        );
        assert_eq!(
            memory.load_u64(GuestPhysicalAddress::new(0x2010)).unwrap(),
            ENTRY_PS_OR_PAT
        );

        let pml4_ps = setup(0x4007, 0x6000).0;
        pml4_ps
            .store_u64(
                GuestPhysicalAddress::new(0x1008),
                0x2007 | ENTRY_PS_OR_PAT,
                |_| {},
            )
            .unwrap();
        let pml4 = probe_long64_4k(
            &pml4_ps,
            &paging,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            })
            .context,
        );
        assert!(matches!(
            pml4.outcome,
            Ok(ProbeOutcome::PageFault(PageFaultProbe {
                reason: PageFaultReason::ReservedBits {
                    level: PageTableLevel::Pml4,
                    offending_bits: ENTRY_PS_OR_PAT
                },
                ..
            }))
        ));
        assert_eq!(pml4.trace.len(), 1);
        let mut pml4_tracked = pml4_ps;
        let pml4_access = access_long64_4k_ram(
            &mut pml4_tracked,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |_| {},
        );
        assert!(matches!(
            pml4_access.outcome,
            Err(TrackedAccessError::PageFault {
                reason: PageFaultReason::ReservedBits {
                    level: PageTableLevel::Pml4,
                    offending_bits: ENTRY_PS_OR_PAT
                },
                ..
            })
        ));
        assert_eq!(pml4_access.trace.len(), 1);
        assert_eq!(pml4_access.ad_update_count, 0);

        let (mut pt_pat, paging) = setup(0x4007 | ENTRY_PS_OR_PAT, 0x6000);
        pt_pat
            .store_u8(GuestPhysicalAddress::new(0x4abc), 0x5a, |_| {})
            .unwrap();
        let pt = probe_long64_4k(
            &pt_pat,
            &paging,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            })
            .context,
        );
        assert!(matches!(
            pt.outcome,
            Ok(ProbeOutcome::Translated(translation)) if translation.physical.get() == 0x4abc
        ));
        assert_eq!(pt.trace.len(), 4);
        let pt_access = access_long64_4k_ram(
            &mut pt_pat,
            &paging,
            request(RamAccessOperation::Read {
                width: AccessWidth::Byte,
            }),
            |_| {},
        );
        assert_eq!(pt_access.outcome, Ok(TrackedAccessOutcome::Read(0x5a)));
        assert_eq!(pt_access.trace.len(), 4);
        assert_eq!(pt_access.ad_update_count, 4);
    }

    #[test]
    fn s4_10c_pdpte_ps_is_guest_rsvd_fault_with_a_only_on_pml4e() {
        // Literal PFEC values (Intel SDM vol. 3, "Page-Fault Error Code"):
        // P=bit0, W/R=bit1, U/S=bit2, RSVD=bit3, I/D=bit4 (only with NXE=1).
        let cases = [
            (PrivilegeLevel::Ring0, AccessKind::Read, true, 0x09u32),
            (PrivilegeLevel::Ring0, AccessKind::Write, true, 0x0b),
            (PrivilegeLevel::Ring0, AccessKind::Fetch, true, 0x19),
            (PrivilegeLevel::Ring0, AccessKind::Fetch, false, 0x09),
            (PrivilegeLevel::Ring3, AccessKind::Read, true, 0x0d),
            (PrivilegeLevel::Ring3, AccessKind::Write, true, 0x0f),
            (PrivilegeLevel::Ring3, AccessKind::Fetch, true, 0x1d),
            (PrivilegeLevel::Ring3, AccessKind::Fetch, false, 0x0d),
        ];
        for allow_2m in [false, true] {
            for (privilege_level, access, nxe, expected_pfec) in cases {
                let (mut memory, _) =
                    setup_entries([0x2007, 0x3007 | ENTRY_PS_OR_PAT, 0x4007, 0x5007], 0x6000);
                let paging = paging_config(false, nxe);
                let context = privilege(privilege_level);
                let before = entries(&memory);
                let mut callbacks = Vec::new();
                let report = if allow_2m {
                    access_long64_2m_ram(
                        &mut memory,
                        &paging,
                        request_as(context, operation(access)),
                        |range| callbacks.push(range),
                    )
                } else {
                    access_long64_4k_ram(
                        &mut memory,
                        &paging,
                        request_as(context, operation(access)),
                        |range| callbacks.push(range),
                    )
                };
                let label = format!("2m={allow_2m} {privilege_level:?} {access:?} nxe={nxe}");
                // S4-10c: replaces the S4-10a host error; this must never come back.
                assert!(
                    !matches!(
                        report.outcome,
                        Err(TrackedAccessError::UnsupportedPageSize { .. })
                    ),
                    "{label}: PDPTE.PS returned the host error"
                );
                match &report.outcome {
                    Err(TrackedAccessError::PageFault { record, reason }) => {
                        assert_eq!(record.fault().vector, 14, "{label}");
                        assert_eq!(record.fault().error_code, Some(expected_pfec), "{label}");
                        assert_eq!(record.cr2_value(), LINEAR, "{label}");
                        assert_eq!(record.saved_rip(), RIP, "{label}");
                        assert_eq!(
                            *reason,
                            PageFaultReason::ReservedBits {
                                level: PageTableLevel::Pdpt,
                                offending_bits: ENTRY_PS_OR_PAT,
                            },
                            "{label}"
                        );
                    }
                    other => panic!("{label}: expected guest #PF, got {other:?}"),
                }
                // Walk stops at the PDPTE; A only on the successful PML4E ancestor.
                assert_eq!(report.trace.len(), 2, "{label}");
                assert_eq!(report.ad_update_count, 1, "{label}");
                assert_eq!(
                    report.ad_updates[0],
                    Some(AdUpdate {
                        level: PageTableLevel::Pml4,
                        address: GuestPhysicalAddress::new(0x1008),
                        before: 0x2007,
                        after: 0x2027,
                        bit: AdBit::Accessed,
                    }),
                    "{label}"
                );
                assert_eq!(&report.ad_updates[1..], &[None; 4], "{label}");
                assert_eq!(logged(&callbacks), [(0x1008, 8)], "{label}");
                let after = entries(&memory);
                assert_eq!(after[0], before[0] | 0x20, "{label}");
                assert_eq!(after[1], before[1], "PDPTE got A/D: {label}");
                assert_eq!(after[2..], before[2..], "{label}");
                // No operand effect: the would-be target page stays zero.
                assert_eq!(ram_snapshot(&memory, 0x5000, 0x1000), vec![0; 0x1000]);
            }
        }
    }
}

/// Adds instruction restart metadata to a pure page-walk result. This does not
/// deliver the exception, update CR2, or mutate CPU or guest memory state.
pub fn probe_instruction_access(
    memory: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    instruction_rip: u64,
    address: GuestLinearAddress,
    access: AccessKind,
    context: AccessContext,
) -> InstructionProbeReport {
    let report = probe_long64_4k(memory, paging, address, access, context);
    let outcome = report.outcome.map(|outcome| match outcome {
        ProbeOutcome::Translated(translation) => InstructionProbeOutcome::Translated(translation),
        ProbeOutcome::PageFault(probe) => InstructionProbeOutcome::PageFault {
            record: PageFaultRecord::new(
                instruction_rip,
                probe.access,
                context,
                probe.error_code,
                probe.linear.get(),
            ),
            reason: probe.reason,
        },
    });
    InstructionProbeReport {
        outcome,
        trace: report.trace,
    }
}

/// Page-table structures may live only in RAM. A `Framebuffer` region has
/// readable backing but is rejected here, so the walkers neither read an entry
/// from it nor write A/D bits into it.
fn read_table_entry(
    memory: &PhysicalMemory,
    entry_address: GuestPhysicalAddress,
) -> Result<u64, MemoryAccessError> {
    if memory.locate_region_kind(entry_address, 8)? == MemoryRegionKind::Framebuffer {
        return Err(MemoryAccessError::UnreadableRegion(
            MemoryRegionKind::Framebuffer,
        ));
    }
    memory.load_u64(entry_address)
}

fn is_canonical_48(address: u64) -> bool {
    let sign = (address >> 47) & 1;
    let upper = address >> 48;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xffff
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        GuestPhysicalRange, MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec, RamLimits,
    };

    const ROOT: u64 = 0x1000;
    const LINEAR: u64 = 0x0000_0080_8060_4abc;

    fn config(cr0: u64, cr3: u64, cr4: u64, efer: u64) -> Long64ProbeConfig {
        Long64ProbeConfig::new(cr0, cr3, cr4, efer).unwrap()
    }
    fn memory(size: u64) -> PhysicalMemory {
        let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), size).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(range, MemoryRegionKind::Ram)],
        )
        .unwrap();
        PhysicalMemory::new(&map, RamLimits::new(size)).unwrap()
    }
    fn tables(mem: PhysicalMemory, entry: u64) -> PhysicalMemory {
        // Literal table addresses and indices are intentionally independent of production index helpers.
        for (addr, value) in [
            (0x1008, 0x2007),
            (0x2010, 0x3007),
            (0x3018, 0x4007),
            (0x4020, entry),
        ] {
            mem.store_u64(GuestPhysicalAddress::new(addr), value, |_| {})
                .unwrap();
        }
        mem
    }
    fn context(privilege: PrivilegeLevel) -> AccessContext {
        AccessContext {
            mode: od_isa::memory::InstructionMode::Long64,
            privilege,
            origin: od_isa::memory::AccessOrigin::Explicit,
        }
    }
    fn result(report: ProbeReport) -> ProbeOutcome {
        report.outcome.unwrap()
    }
    fn pf(report: ProbeReport) -> PageFaultProbe {
        match result(report) {
            ProbeOutcome::PageFault(pf) => pf,
            other => panic!("expected probe page fault, got {other:?}"),
        }
    }
    fn cfg(wp: bool, nxe: bool) -> Long64ProbeConfig {
        config(
            0x8000_0033 | if wp { CR0_WP } else { 0 },
            ROOT,
            CR4_PAE,
            EFER_LME | EFER_LMA | if nxe { EFER_NXE } else { 0 },
        )
    }

    #[test]
    fn cpu_state_snapshot_requires_cr0_then_cr4_and_preserves_raw_values() {
        let mut state = od_isa::state::LongModeState::default();
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::MissingCpuRegister { register: "CR0" })
        );

        state.cr0 = Some(0x8001_0033);
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::MissingCpuRegister { register: "CR4" })
        );

        state.cr4 = Some(0x620);
        state.cr3 = Some(ROOT | 0x18 | 0x7e0);
        let snapshot = Long64ProbeConfig::from_cpu_state(
            &state,
            ROOT | 0x18 | 0x7e0,
            EFER_LME | EFER_LMA | EFER_NXE,
        )
        .unwrap();
        assert_eq!(snapshot.cr0(), 0x8001_0033);
        assert_eq!(snapshot.cr3(), ROOT | 0x18 | 0x7e0);
        assert_eq!(snapshot.cr4(), 0x620);
        assert_eq!(snapshot.efer(), 0xd00);
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::Cr3Mismatch {
                cpu_cr3: ROOT | 0x18 | 0x7e0,
                snapshot_cr3: ROOT,
            })
        );
    }

    #[test]
    fn cpu_state_snapshot_admits_cr4_pse_as_a_snapshot_only_bit() {
        // S4-38L7c: PSE (bit 4) is admitted with PAE; it does not change IA-32e translation.
        let mut state = od_isa::state::LongModeState::default();
        state.cr0 = Some(0x8001_0033);
        state.cr4 = Some(CR4_PAE | (1 << 4));
        let snapshot =
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA).unwrap();
        assert_eq!(snapshot.cr4(), 0x30);
        // PSE without PAE is still rejected.
        state.cr4 = Some(1 << 4);
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::RequiredBits {
                register: "CR4",
                bits: CR4_PAE,
            })
        );
    }

    #[test]
    fn cpu_state_snapshot_admits_cr4_pge_as_a_snapshot_only_bit() {
        // S4-38L7d: PGE (bit 7) is admitted with PAE; the model has no TLB and the walker
        // never reads CR4 or the G bit of an entry.
        let mut state = od_isa::state::LongModeState::default();
        state.cr0 = Some(0x8001_0033);
        state.cr4 = Some(CR4_PAE | CR4_PSE | CR4_PGE);
        let snapshot =
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA).unwrap();
        assert_eq!(snapshot.cr4(), 0xb0);
        state.cr4 = Some(CR4_PAE | CR4_PGE);
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA)
                .unwrap()
                .cr4(),
            0xa0
        );
        // PGE without PAE is still rejected.
        state.cr4 = Some(CR4_PGE);
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::RequiredBits {
                register: "CR4",
                bits: CR4_PAE,
            })
        );
    }

    #[test]
    fn cpu_state_snapshot_delegates_invalid_raw_inputs_to_existing_validation() {
        let mut state = od_isa::state::LongModeState::default();
        state.cr0 = Some(0x8000_0023);
        state.cr4 = Some(0);
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT | (1 << 36), EFER_LME),
            Err(ProbeConfigError::Cr0EtRequired { value: 0x8000_0023 })
        );

        state.cr0 = Some(0x8000_0033);
        state.cr4 = Some(CR4_PAE | (1 << 12));
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::UnsupportedBits {
                register: "CR4",
                value: 0x1020,
                offending_bits: 0x1000,
            })
        );

        state.cr4 = Some(CR4_PAE);
        // PAE paging of a protected-mode vCPU (neither LME nor LMA) has its own exact reason (S2-25n).
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, 0),
            Err(ProbeConfigError::PaeProtectedMode {
                cr0: state.cr0.unwrap(),
                cr4: CR4_PAE,
                efer: 0,
            })
        );
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT, EFER_LME),
            Err(ProbeConfigError::RequiredBits {
                register: "EFER",
                bits: EFER_LME | EFER_LMA,
            })
        );
        assert_eq!(
            Long64ProbeConfig::from_cpu_state(&state, ROOT | (1 << 36), EFER_LME | EFER_LMA,),
            Err(ProbeConfigError::InvalidCr3 {
                value: ROOT | (1 << 36),
                offending_bits: 1 << 36,
            })
        );
    }

    #[test]
    fn cpu_state_snapshots_are_immutable_and_roots_select_distinct_translations() {
        let mut state = od_isa::state::LongModeState::default();
        state.gpr[3] = 0xfeed_face_cafe_beef;
        state.rip = 0x1234_5678;
        state.rflags = 0x246;
        state.fs_base = 0x0000_7fff_1234_0000;
        state.cr0 = Some(0x8000_0033);
        state.cr4 = Some(CR4_PAE);
        let original_state = state.clone();

        let first = Long64ProbeConfig::from_cpu_state(&state, 0x1000, EFER_LME | EFER_LMA).unwrap();
        assert_eq!(state, original_state);
        state.cr0 = Some(0x8001_0033);
        state.cr4 = Some(CR4_PAE | CR4_OSFXSR);
        let second =
            Long64ProbeConfig::from_cpu_state(&state, 0x5000, EFER_LME | EFER_LMA).unwrap();
        assert_eq!(first.cr0(), 0x8000_0033);
        assert_eq!(first.cr4(), CR4_PAE);
        assert_eq!(first.cr3(), 0x1000);
        assert_eq!(second.cr0(), 0x8001_0033);
        assert_eq!(second.cr4(), CR4_PAE | CR4_OSFXSR);
        assert_eq!(second.cr3(), 0x5000);

        let mem = tables(memory(0xa000), 0x5007);
        for (address, value) in [
            (0x5008, 0x6007),
            (0x6010, 0x7007),
            (0x7018, 0x8007),
            (0x8020, 0x9007),
        ] {
            mem.store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let first_translation = result(probe_long64_4k(
            &mem,
            &first,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        let second_translation = result(probe_long64_4k(
            &mem,
            &second,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        assert!(matches!(first_translation, ProbeOutcome::Translated(t)
            if t.physical.get() == 0x5abc && t.leaf_entry_address.get() == 0x4020));
        assert!(matches!(second_translation, ProbeOutcome::Translated(t)
            if t.physical.get() == 0x9abc && t.leaf_entry_address.get() == 0x8020));

        assert_eq!(original_state.gpr[3], 0xfeed_face_cafe_beef);
        assert_eq!(original_state.rip, 0x1234_5678);
        assert_eq!(original_state.rflags, 0x246);
        assert_eq!(original_state.fs_base, 0x0000_7fff_1234_0000);
        assert_eq!(original_state.cr0, Some(0x8000_0033));
        assert_eq!(original_state.cr4, Some(CR4_PAE));
    }

    #[test]
    fn independent_literal_table_geometry_and_high_canonical_half() {
        let mem = tables(memory(0x5000), 0x0000_000a_bcde_f007);
        let translated = match result(probe_long64_4k(
            &mem,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        )) {
            ProbeOutcome::Translated(t) => t,
            other => panic!("{other:?}"),
        };
        assert_eq!(translated.physical.get(), 0x0000_000a_bcde_fabc);
        assert_eq!(translated.page_base.get(), 0x0000_000a_bcde_f000);
        assert_eq!(translated.offset, 0xabc);
        assert_eq!(
            translated.permissions,
            EffectivePermissions {
                user: true,
                writable: true,
                execute_disabled: false
            }
        );
        assert_eq!(translated.leaf_entry_address.get(), 0x4020);
        assert_eq!(translated.leaf_entry_value, 0x0000_000a_bcde_f007);
        assert_eq!(
            translated.physical.get() & ((1 << 36) - 1),
            translated.physical.get()
        );
        // Canonical high-half linear address, with all four levels independently indexed at zero.
        let high_mem = memory(0x5000);
        for (addr, value) in [
            (0x1800, 0x2007),
            (0x2000, 0x3007),
            (0x3000, 0x4007),
            (0x4000, 0x8007),
        ] {
            high_mem
                .store_u64(GuestPhysicalAddress::new(addr), value, |_| {})
                .unwrap();
        }
        let high = result(probe_long64_4k(
            &high_mem,
            &cfg(false, false),
            GuestLinearAddress::new(0xffff_8000_0000_0000),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        assert!(matches!(high, ProbeOutcome::Translated(t) if t.physical.get() == 0x8000));
    }

    #[test]
    fn noncanonical_addresses_do_not_read_page_tables() {
        let mem = memory(0x5000);
        for address in [0x0000_8000_0000_0000, 0xffff_7fff_ffff_ffff] {
            let report = probe_long64_4k(
                &mem,
                &cfg(false, false),
                GuestLinearAddress::new(address),
                AccessKind::Read,
                context(PrivilegeLevel::Ring0),
            );
            assert!(matches!(report.outcome, Err(ProbeError::NonCanonical(_))));
            assert!(report.trace.is_empty());
        }
    }

    #[test]
    fn nonpresent_entries_at_each_level_report_literal_error_code() {
        for (address, level) in [
            (0x1008, PageTableLevel::Pml4),
            (0x2010, PageTableLevel::Pdpt),
            (0x3018, PageTableLevel::Pd),
            (0x4020, PageTableLevel::Pt),
        ] {
            let mem = tables(memory(0x5000), 0x4007);
            mem.store_u64(GuestPhysicalAddress::new(address), 0, |_| {})
                .unwrap();
            let report = probe_long64_4k(
                &mem,
                &cfg(false, false),
                GuestLinearAddress::new(LINEAR),
                AccessKind::Write,
                context(PrivilegeLevel::Ring3),
            );
            let fault = pf(report);
            assert_eq!(fault.reason, PageFaultReason::NotPresent { level });
            assert_eq!(fault.error_code, 0x06);
        }
    }

    #[test]
    fn reserved_nx_and_large_page_entries_have_distinct_results() {
        let mem = tables(memory(0x5000), 0x4007 | (1 << 36));
        let fault = pf(probe_long64_4k(
            &mem,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        assert_eq!(fault.error_code, 0x09);
        assert!(
            matches!(fault.reason, PageFaultReason::ReservedBits { level: PageTableLevel::Pt, offending_bits, .. } if offending_bits == 1 << 36)
        );
        let mem = tables(memory(0x5000), 0x4007 | ENTRY_NX);
        let fault = pf(probe_long64_4k(
            &mem,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        assert_eq!(fault.error_code, 0x09);
        let mem = tables(memory(0x5000), 0x4007);
        mem.store_u64(GuestPhysicalAddress::new(0x4020), 0, |_| {})
            .unwrap();
        let fault = pf(probe_long64_4k(
            &mem,
            &cfg(false, true),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Fetch,
            context(PrivilegeLevel::Ring3),
        ));
        assert_eq!(fault.error_code, 0x14);
        let mem = tables(memory(0x5000), 0x4007);
        mem.store_u64(
            GuestPhysicalAddress::new(0x3018),
            0x4007 | ENTRY_PS_OR_PAT,
            |_| {},
        )
        .unwrap();
        let report = probe_long64_4k(
            &mem,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        );
        assert!(matches!(
            report.outcome,
            Err(ProbeError::UnsupportedPageSize {
                level: PageTableLevel::Pd,
                ..
            })
        ));
    }

    #[test]
    fn permission_faults_cover_user_supervisor_write_fetch_and_wp() {
        let user_tables = tables(memory(0x5000), 0x4007);
        let user = context(PrivilegeLevel::Ring3);
        assert!(matches!(
            result(probe_long64_4k(
                &user_tables,
                &cfg(false, false),
                GuestLinearAddress::new(LINEAR),
                AccessKind::Read,
                user
            )),
            ProbeOutcome::Translated(_)
        ));
        for access in [AccessKind::Write, AccessKind::Fetch] {
            assert!(matches!(
                result(probe_long64_4k(
                    &user_tables,
                    &cfg(false, false),
                    GuestLinearAddress::new(LINEAR),
                    access,
                    user
                )),
                ProbeOutcome::Translated(_)
            ));
        }
        let supervisor_tables = tables(memory(0x5000), 0x4003);
        let fault = pf(probe_long64_4k(
            &supervisor_tables,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            user,
        ));
        assert_eq!(fault.error_code, 0x05);
        let fault = pf(probe_long64_4k(
            &supervisor_tables,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Write,
            user,
        ));
        assert_eq!(fault.error_code, 0x07);
        let supervisor = context(PrivilegeLevel::Ring0);
        let read_only = tables(memory(0x5000), 0x4005);
        assert!(matches!(
            result(probe_long64_4k(
                &read_only,
                &cfg(false, false),
                GuestLinearAddress::new(LINEAR),
                AccessKind::Write,
                supervisor
            )),
            ProbeOutcome::Translated(_)
        ));
        let fault = pf(probe_long64_4k(
            &read_only,
            &cfg(true, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Write,
            supervisor,
        ));
        assert_eq!(fault.error_code, 0x03);
        let nx = tables(memory(0x5000), 0x4007 | ENTRY_NX_BIT);
        let fault = pf(probe_long64_4k(
            &nx,
            &cfg(false, true),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Fetch,
            supervisor,
        ));
        assert_eq!(fault.error_code, 0x11);

        let upper_user_denied = tables(memory(0x5000), 0x4007);
        upper_user_denied
            .store_u64(GuestPhysicalAddress::new(0x1008), 0x2003, |_| {})
            .unwrap();
        let fault = pf(probe_long64_4k(
            &upper_user_denied,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            user,
        ));
        assert_eq!(fault.error_code, 0x05);
        let upper_write_denied = tables(memory(0x5000), 0x4007);
        upper_write_denied
            .store_u64(GuestPhysicalAddress::new(0x1008), 0x2005, |_| {})
            .unwrap();
        let fault = pf(probe_long64_4k(
            &upper_write_denied,
            &cfg(true, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Write,
            supervisor,
        ));
        assert_eq!(fault.error_code, 0x03);
    }

    #[test]
    fn cr3_validation_physical_width_and_table_read_failures_are_explicit() {
        assert!(matches!(
            Long64ProbeConfig::new(0x8000_0023, ROOT, CR4_PAE, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::Cr0EtRequired { value: 0x8000_0023 })
        ));
        assert!(
            Long64ProbeConfig::new(0x8000_0033, ROOT | (1 << 36), CR4_PAE, EFER_LME | EFER_LMA)
                .is_err()
        );
        assert!(Long64ProbeConfig::new(0x8000_0033, ROOT, 0, EFER_LME | EFER_LMA).is_err());
        assert!(Long64ProbeConfig::new(0x8000_0033, ROOT, CR4_PAE, EFER_LME).is_err());
        let ignored_cr3_bits = config(
            0x8000_0033,
            ROOT | 0x18 | 0x7e0,
            CR4_PAE,
            EFER_LME | EFER_LMA,
        );
        let valid = tables(memory(0x5000), 0x4007);
        assert!(matches!(
            result(probe_long64_4k(
                &valid,
                &ignored_cr3_bits,
                GuestLinearAddress::new(LINEAR),
                AccessKind::Read,
                context(PrivilegeLevel::Ring0)
            )),
            ProbeOutcome::Translated(_)
        ));
        let config = cfg(false, false);
        let mem = memory(0x2000);
        mem.store_u64(GuestPhysicalAddress::new(0x1008), 0x2007, |_| {})
            .unwrap();
        let report = probe_long64_4k(
            &mem,
            &config,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        );
        assert!(
            matches!(report.outcome, Err(ProbeError::Access(ProbeAccessError::TableRead { level: PageTableLevel::Pdpt, entry_address, .. })) if entry_address.get() == 0x2010)
        );
        assert_eq!(report.trace.len(), 1);
    }

    #[test]
    fn page_table_mutation_is_seen_next_call_and_a_d_bits_are_unchanged() {
        let mem = tables(memory(0x5000), 0x4007 | (1 << 5) | (1 << 6));
        let before = [
            mem.load_u64(GuestPhysicalAddress::new(0x1008)).unwrap(),
            mem.load_u64(GuestPhysicalAddress::new(0x2010)).unwrap(),
            mem.load_u64(GuestPhysicalAddress::new(0x3018)).unwrap(),
            mem.load_u64(GuestPhysicalAddress::new(0x4020)).unwrap(),
        ];
        assert!(matches!(
            result(probe_long64_4k(
                &mem,
                &cfg(false, false),
                GuestLinearAddress::new(LINEAR),
                AccessKind::Write,
                context(PrivilegeLevel::Ring0)
            )),
            ProbeOutcome::Translated(_)
        ));
        assert_eq!(before[3], 0x4007 | (1 << 5) | (1 << 6));
        let after = [
            mem.load_u64(GuestPhysicalAddress::new(0x1008)).unwrap(),
            mem.load_u64(GuestPhysicalAddress::new(0x2010)).unwrap(),
            mem.load_u64(GuestPhysicalAddress::new(0x3018)).unwrap(),
            mem.load_u64(GuestPhysicalAddress::new(0x4020)).unwrap(),
        ];
        assert_eq!(after, before);
        let changed = tables(memory(0x5000), 0x5007);
        let first = result(probe_long64_4k(
            &changed,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        assert!(matches!(first, ProbeOutcome::Translated(t) if t.page_base.get() == 0x5000));
        changed
            .store_u64(GuestPhysicalAddress::new(0x4020), 0x6007, |_| {})
            .unwrap();
        let second = result(probe_long64_4k(
            &changed,
            &cfg(false, false),
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        ));
        assert!(matches!(second, ProbeOutcome::Translated(t) if t.page_base.get() == 0x6000));
    }

    #[test]
    fn instruction_probe_constructs_only_page_fault_records_and_preserves_context() {
        use od_isa::memory::{AccessOrigin, InstructionMode};

        let paging = cfg(false, true);
        let rip = 0x1234;
        let fault_linear = GuestLinearAddress::new(LINEAR);
        let descriptor_context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::DescriptorTable,
        };
        let mem = tables(memory(0x5000), 0x4003 | (1 << 5) | (1 << 6) | ENTRY_NX_BIT);
        let before = [0x1008, 0x2010, 0x3018, 0x4020]
            .map(|address| mem.load_u64(GuestPhysicalAddress::new(address)).unwrap());
        let report = probe_instruction_access(
            &mem,
            &paging,
            rip,
            fault_linear,
            AccessKind::Fetch,
            descriptor_context,
        );
        match report.outcome.unwrap() {
            InstructionProbeOutcome::PageFault { record, reason } => {
                assert_eq!(record.fault().vector, 14);
                assert_eq!(record.fault().error_code, Some(0x11));
                assert_eq!(record.saved_rip(), rip);
                assert_ne!(record.saved_rip(), record.cr2_value());
                assert_eq!(record.cr2_value(), LINEAR);
                assert_eq!(record.access(), AccessKind::Fetch);
                assert_eq!(record.context(), descriptor_context);
                assert_eq!(record.context().page_privilege(), PrivilegeLevel::Ring0);
                assert_eq!(
                    reason,
                    PageFaultReason::Protection {
                        user_denied: false,
                        write_denied: false,
                        execute_denied: true,
                    }
                );
            }
            other => panic!("expected page-fault record, got {other:?}"),
        }
        let after = [0x1008, 0x2010, 0x3018, 0x4020]
            .map(|address| mem.load_u64(GuestPhysicalAddress::new(address)).unwrap());
        assert_eq!(after, before);

        let translated = probe_instruction_access(
            &mem,
            &paging,
            rip,
            fault_linear,
            AccessKind::Read,
            context(PrivilegeLevel::Ring0),
        );
        assert!(matches!(
            translated.outcome,
            Ok(InstructionProbeOutcome::Translated(_))
        ));
    }

    #[test]
    fn instruction_probe_keeps_non_page_fault_results_distinct() {
        let paging = cfg(false, false);
        let context = context(PrivilegeLevel::Ring0);
        let mem = memory(0x5000);
        let noncanonical = probe_instruction_access(
            &mem,
            &paging,
            0x1000,
            GuestLinearAddress::new(0x0000_8000_0000_0000),
            AccessKind::Read,
            context,
        );
        assert!(matches!(
            noncanonical.outcome,
            Err(ProbeError::NonCanonical(_))
        ));

        let large_page = tables(memory(0x5000), 0x4007);
        large_page
            .store_u64(
                GuestPhysicalAddress::new(0x3018),
                0x4007 | ENTRY_PS_OR_PAT,
                |_| {},
            )
            .unwrap();
        let unsupported = probe_instruction_access(
            &large_page,
            &paging,
            0x1000,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context,
        );
        assert!(matches!(
            unsupported.outcome,
            Err(ProbeError::UnsupportedPageSize { .. })
        ));

        let short_memory = memory(0x2000);
        short_memory
            .store_u64(GuestPhysicalAddress::new(0x1008), 0x2007, |_| {})
            .unwrap();
        let table_read = probe_instruction_access(
            &short_memory,
            &paging,
            0x1000,
            GuestLinearAddress::new(LINEAR),
            AccessKind::Read,
            context,
        );
        assert!(matches!(
            table_read.outcome,
            Err(ProbeError::Access(ProbeAccessError::TableRead { .. }))
        ));
    }

    /// S7-32 slice I: CR4.DE, CR4.MCE, CR0.CD and CR0.NW take no part in translation; the Long64,
    /// PAE and 32-bit walkers admit them as snapshot bits and keep them. CR4.VME, PVI and TSD stay
    /// refused (bits 0, 1 and 2; SDM Vol. 3A "Control Registers").
    #[test]
    fn s7_32_slice_i_de_mce_cd_nw_are_snapshot_bits_of_every_walker() {
        const CR0: u64 = 0x8001_0033;
        for cr0 in [CR0 | CR0_CD, CR0 | CR0_CD | CR0_NW, CR0] {
            for cr4 in [
                CR4_DE,
                CR4_MCE,
                CR4_DE | CR4_MCE,
                CR4_DE | CR4_MCE | CR4_PGE,
            ] {
                let long = Long64ProbeConfig::new(cr0, ROOT, CR4_PAE | cr4, EFER_LME | EFER_LMA)
                    .unwrap_or_else(|error| panic!("{cr0:#x} {cr4:#x}: {error:?}"));
                assert_eq!((long.cr0(), long.cr4()), (cr0, CR4_PAE | cr4));
                let pae = pae::PaeProbeConfig::new(cr0, ROOT, CR4_PAE | cr4, 0, [0; 4])
                    .unwrap_or_else(|error| panic!("{cr0:#x} {cr4:#x}: {error:?}"));
                assert_eq!((pae.cr0(), pae.cr4()), (cr0, CR4_PAE | cr4));
                let pg32 = pg32::Pg32ProbeConfig::new(cr0, ROOT, cr4, 0, false)
                    .unwrap_or_else(|error| panic!("{cr0:#x} {cr4:#x}: {error:?}"));
                assert_eq!((pg32.cr0(), pg32.cr4()), (cr0, cr4));
            }
        }
        for bit in [1u64 << 0, 1 << 1, 1 << 2] {
            let refused = |value: u64| ProbeConfigError::UnsupportedBits {
                register: "CR4",
                value,
                offending_bits: bit,
            };
            assert_eq!(
                Long64ProbeConfig::new(CR0, ROOT, CR4_PAE | CR4_MCE | bit, EFER_LME | EFER_LMA),
                Err(refused(CR4_PAE | CR4_MCE | bit))
            );
            assert_eq!(
                pae::PaeProbeConfig::new(CR0, ROOT, CR4_PAE | CR4_DE | bit, 0, [0; 4]),
                Err(pae::PaeConfigError::Config(refused(CR4_PAE | CR4_DE | bit)))
            );
            assert_eq!(
                pg32::Pg32ProbeConfig::new(CR0, ROOT, CR4_MCE | bit, 0, false),
                Err(refused(CR4_MCE | bit))
            );
        }
    }

    /// S7-32 slice I: AM (S4-38L7f) and CD together, the CR0 of a kernel in no-fill cache mode.
    #[test]
    fn s7_32_slice_i_cr0_am_with_cd_is_admitted() {
        let cr0 = 0x8001_0033 | CR0_AM | CR0_CD;
        assert_eq!(cr0, 0xC005_0033);
        let long = Long64ProbeConfig::new(cr0, ROOT, CR4_PAE, EFER_LME | EFER_LMA).unwrap();
        assert_eq!(long.cr0(), cr0);
        // A bit next to them (bit 17, reserved) is still refused.
        assert_eq!(
            Long64ProbeConfig::new(cr0 | (1 << 17), ROOT, CR4_PAE, EFER_LME | EFER_LMA),
            Err(ProbeConfigError::UnsupportedBits {
                register: "CR0",
                value: cr0 | (1 << 17),
                offending_bits: 1 << 17,
            })
        );
    }
}

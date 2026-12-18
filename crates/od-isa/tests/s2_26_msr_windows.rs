//! S2-26h: the Windows-boot MSR file of the CPL0 profile set (`Cpl0ProfileSet::with_msr_windows`).
//!
//! Every expectation is a model of the SDM (Vol. 2B RDMSR, Vol. 2D WRMSR, Vol. 3A 14.12.4 for
//! IA32_PAT, Vol. 3A Figure 6-14 for IA32_STAR/IA32_FMASK, Vol. 4 Table 2-2 for IA32_SYSENTER_CS and
//! IA32_MISC_ENABLE); RDMSR/WRMSR cannot run in user space (only the CPL3 `#GP(0)` of a bare RDMSR
//! is observable there, and no oracle count was taken for it), so there is no hardware oracle count
//! for this slice (all rows are modelled).

use od_isa::cpuid::CpuidProfile;
use od_isa::execute::{
    ControlRegisterPolicy, Cpl0ProfileSet, Cpl0ProfileSetExit, Cpl0ProfileSetInputError,
    Cpl0ProfileSetResult, RunConfig, RunExit, run_with_cpl0_profile_set, run_with_cpl3_profile_set,
};
use od_isa::msr::{
    IA32_MISC_ENABLE_RESET, IA32_PAT_RESET, MsrProfile, WINDOWS_MSR_ABSENT_BY_CPUID,
    WINDOWS_MSR_ABSENT_UNDEFINED, WindowsMsrWrite, windows_msr_absent,
    windows_msr_cell_value_valid, windows_msr_is_known, windows_msr_read_only_value,
    windows_msr_stored_value, windows_msr_write_decision,
};
use od_isa::{
    AccessContext, AccessKind, AccessOrigin, ArchitecturalFault, CodeSegmentDescriptorCache,
    CpuActivity, DataSegmentDescriptorCache, GuestMemory, InstructionMode, LongModeState,
    MemoryError, OperandSize, PrivilegeLevel, Register, StiShadow,
};
use std::cell::Cell;

const RIP: u64 = 0x1000;
const CR0_BASE: u64 = 0x8001_0033;
const CR4_BASE: u64 = 0x20;
const RDMSR: [u8; 2] = [0x0f, 0x32];
const WRMSR: [u8; 2] = [0x0f, 0x30];

const IA32_APIC_BASE: u32 = 0x1b;
const IA32_SYSENTER_CS: u32 = 0x174;
const IA32_SYSENTER_ESP: u32 = 0x175;
const IA32_SYSENTER_EIP: u32 = 0x176;
const IA32_MISC_ENABLE: u32 = 0x1a0;
const IA32_PAT: u32 = 0x277;
const IA32_EFER: u32 = 0xc000_0080;
const IA32_STAR: u32 = 0xc000_0081;
const IA32_LSTAR: u32 = 0xc000_0082;
const IA32_CSTAR: u32 = 0xc000_0083;
const IA32_FMASK: u32 = 0xc000_0084;
const IA32_FS_BASE: u32 = 0xc000_0100;
const IA32_GS_BASE: u32 = 0xc000_0101;
const IA32_KERNEL_GS_BASE: u32 = 0xc000_0102;

/// The ten MSRs whose value lives in a cell.
const CELL_OWNED: [u32; 10] = [
    IA32_SYSENTER_CS,
    IA32_SYSENTER_ESP,
    IA32_SYSENTER_EIP,
    IA32_MISC_ENABLE,
    IA32_PAT,
    IA32_STAR,
    IA32_LSTAR,
    IA32_CSTAR,
    IA32_FMASK,
    IA32_KERNEL_GS_BASE,
];

#[derive(Clone)]
struct Memory {
    bytes: Vec<u8>,
    fetches: usize,
}

impl Memory {
    fn code(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
            fetches: 0,
        }
    }
}

impl GuestMemory for Memory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        self.fetches += 1;
        let offset = address.checked_sub(RIP).unwrap_or(u64::MAX) as usize;
        self.bytes
            .get(offset)
            .copied()
            .ok_or(MemoryError::Unmapped {
                address,
                access: AccessKind::Fetch,
            })
    }
    fn read(&mut self, address: u64, _: AccessContext, _: &mut [u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend(format!(
            "unexpected read {address:#x}"
        )))
    }
    fn write(&mut self, address: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend(format!(
            "unexpected write {address:#x}"
        )))
    }
    fn atomic_exchange_integer(
        &mut self,
        _: u64,
        _: AccessContext,
        _: OperandSize,
        _: u64,
    ) -> Result<u64, MemoryError> {
        unreachable!()
    }
    fn atomic_fetch_add_integer(
        &mut self,
        _: u64,
        _: AccessContext,
        _: OperandSize,
        _: u64,
    ) -> Result<u64, MemoryError> {
        unreachable!()
    }
    fn atomic_compare_exchange_integer(
        &mut self,
        _: u64,
        _: AccessContext,
        _: OperandSize,
        _: u64,
        _: u64,
    ) -> Result<u64, MemoryError> {
        unreachable!()
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        unreachable!()
    }
}

fn config(privilege: PrivilegeLevel, budget: u64) -> RunConfig {
    RunConfig {
        instruction_budget: budget,
        stop_rip: None,
        context: AccessContext {
            mode: InstructionMode::Long64,
            privilege,
            origin: AccessOrigin::Explicit,
        },
    }
}

fn board_state() -> LongModeState {
    LongModeState {
        rip: RIP,
        rflags: 2 | (1 << 9),
        cr0: Some(CR0_BASE),
        xcr0: None,
        cr4: Some(CR4_BASE),
        activity: Some(CpuActivity::Running),
        sti_shadow: Some(StiShadow::Clear),
        ds_selector: 0x18,
        es_selector: 0x18,
        ..LongModeState::default()
    }
}

fn user_state() -> LongModeState {
    LongModeState {
        cs_selector: Some(0x33),
        cs_cache: Some(CodeSegmentDescriptorCache {
            base: 0,
            limit: 0xffff_ffff,
            access: 0xfb,
            flags: 0x2,
        }),
        ss_selector: Some(0x2b),
        ss_cache: Some(DataSegmentDescriptorCache {
            base: 0,
            limit: 0xffff_ffff,
            access: 0xf3,
            flags: 0xc,
        }),
        ..board_state()
    }
}

fn exit(result: &Cpl0ProfileSetResult) -> &RunExit {
    match &result.exit {
        Cpl0ProfileSetExit::Run(exit) => exit,
        other => panic!("expected a Run exit, got {other:?}"),
    }
}

fn gp0() -> RunExit {
    RunExit::Fault(ArchitecturalFault {
        vector: 13,
        error_code: Some(0),
        linear_address: None,
    })
}

static EFER_PROFILE: MsrProfile = MsrProfile::EferReadOnlyV1(0xd00);

/// The caller-owned MSR cells of one Windows set, at their power-up values.
struct Cells {
    efer: Cell<u64>,
    star: Cell<u64>,
    lstar: Cell<u64>,
    cstar: Cell<u64>,
    mask: Cell<u64>,
    sysenter_cs: Cell<u64>,
    sysenter_esp: Cell<u64>,
    sysenter_eip: Cell<u64>,
    kernel_gs_base: Cell<u64>,
    pat: Cell<u64>,
    misc_enable: Cell<u64>,
}

impl Cells {
    fn new() -> Self {
        Self {
            efer: Cell::new(0xd00),
            star: Cell::new(0),
            lstar: Cell::new(0),
            cstar: Cell::new(0),
            mask: Cell::new(0),
            sysenter_cs: Cell::new(0),
            sysenter_esp: Cell::new(0),
            sysenter_eip: Cell::new(0),
            kernel_gs_base: Cell::new(0),
            pat: Cell::new(IA32_PAT_RESET),
            misc_enable: Cell::new(IA32_MISC_ENABLE_RESET),
        }
    }

    /// The cell of a cell-owned index.
    fn cell(&self, index: u32) -> &Cell<u64> {
        match index {
            IA32_SYSENTER_CS => &self.sysenter_cs,
            IA32_SYSENTER_ESP => &self.sysenter_esp,
            IA32_SYSENTER_EIP => &self.sysenter_eip,
            IA32_MISC_ENABLE => &self.misc_enable,
            IA32_PAT => &self.pat,
            IA32_STAR => &self.star,
            IA32_LSTAR => &self.lstar,
            IA32_CSTAR => &self.cstar,
            IA32_FMASK => &self.mask,
            IA32_KERNEL_GS_BASE => &self.kernel_gs_base,
            _ => panic!("{index:#x} is not cell owned"),
        }
    }

    /// The members the Windows member builds on, without the Windows member itself.
    fn members(&self) -> Cpl0ProfileSet<'_> {
        Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
            .with_msr(&EFER_PROFILE)
            .with_msr_efer_write(&self.efer)
            .with_msr_fs_gs_base()
            .with_msr_apic_base()
            .with_msr_star_write(&self.star)
            .with_msr_lstar_write(&self.lstar)
            .with_msr_cstar_write(&self.cstar)
            .with_msr_syscall_mask_write(&self.mask)
            .with_msr_sysenter_cs_write(&self.sysenter_cs)
            .with_msr_sysenter_stack_write(&self.sysenter_esp, &self.sysenter_eip)
            .with_msr_kernel_gs_base_write(&self.kernel_gs_base)
    }

    fn windows(&self) -> Cpl0ProfileSet<'_> {
        self.members()
            .with_msr_windows(&self.pat, &self.misc_enable)
    }
}

fn run(
    state: &mut LongModeState,
    code: &[u8],
    set: &Cpl0ProfileSet<'_>,
    budget: u64,
) -> Result<Cpl0ProfileSetResult, Cpl0ProfileSetInputError> {
    let mut memory = Memory::code(code);
    run_with_cpl0_profile_set(
        state,
        &mut memory,
        config(PrivilegeLevel::Ring0, budget),
        od_isa::INTEGER_FLAGS,
        set,
        None,
        || false,
    )
}

/// One bare `RDMSR`/`WRMSR` of `index` with EDX:EAX = `value` and distinct high register halves.
fn access(
    set: &Cpl0ProfileSet<'_>,
    code: [u8; 2],
    index: u32,
    value: u64,
) -> (Cpl0ProfileSetResult, LongModeState, LongModeState) {
    let mut state = board_state();
    state.gpr[Register::Rcx as usize] = 0xdead_beef_0000_0000 | u64::from(index);
    state.gpr[Register::Rax as usize] = 0x1111_1111_0000_0000 | (value & 0xffff_ffff);
    state.gpr[Register::Rdx as usize] = 0x2222_2222_0000_0000 | (value >> 32);
    state.gpr[Register::Rbx as usize] = 0x5555;
    let before = state.clone();
    let result = run(&mut state, &code, set, 1).unwrap();
    (result, before, state)
}

fn assert_gp0_unchanged(
    result: &Cpl0ProfileSetResult,
    before: &LongModeState,
    after: &LongModeState,
    label: &str,
) {
    assert_eq!(exit(result), &gp0(), "{label}");
    assert_eq!(result.instructions_executed, 0, "{label}");
    assert_eq!(after, before, "{label}");
}

#[test]
fn rdmsr_returns_every_cell_owned_msr_in_edx_eax() {
    let values: [(u32, u64); 10] = [
        (IA32_SYSENTER_CS, 0x0000_0000_0000_0010),
        (IA32_SYSENTER_ESP, 0xffff_8000_dead_b000),
        (IA32_SYSENTER_EIP, 0xffff_f800_1234_5678),
        (IA32_MISC_ENABLE, 0x1801),
        (IA32_PAT, 0x0007_0406_0007_0406),
        (IA32_STAR, 0x0023_0010_0000_0000),
        (IA32_LSTAR, 0xffff_f800_0000_1000),
        (IA32_CSTAR, 0xffff_f800_0000_2000),
        (IA32_FMASK, 0x0000_0000_0004_4700),
        (IA32_KERNEL_GS_BASE, 0xffff_9000_0000_0040),
    ];
    for (index, value) in values {
        let cells = Cells::new();
        cells.cell(index).set(value);
        let set = cells.windows();
        let (result, before, after) = access(&set, RDMSR, index, 0);
        let label = format!("rdmsr {index:#x}");
        assert_eq!(
            exit(&result),
            &RunExit::InstructionBudgetExhausted,
            "{label}"
        );
        assert_eq!(result.instructions_executed, 1, "{label}");
        // EAX and EDX are zero-extended, RCX high half ignored, nothing else touched.
        let mut expected = before.clone();
        expected.gpr[Register::Rax as usize] = value & 0xffff_ffff;
        expected.gpr[Register::Rdx as usize] = value >> 32;
        expected.rip = RIP + 2;
        assert_eq!(after, expected, "{label}");
        assert_eq!(cells.cell(index).get(), value, "{label}");
    }
}

#[test]
fn power_up_values_are_the_documented_ones() {
    let cells = Cells::new();
    let set = cells.windows();
    let (_, _, state) = access(&set, RDMSR, IA32_PAT, 0);
    // PA0 WB, PA1 WT, PA2 UC-, PA3 UC, repeated (SDM Vol. 3A 14.12.4).
    assert_eq!(state.gpr[Register::Rax as usize], 0x0007_0406);
    assert_eq!(state.gpr[Register::Rdx as usize], 0x0007_0406);
    let (_, _, state) = access(&set, RDMSR, IA32_MISC_ENABLE, 0);
    // Bit 0 fast strings, bit 11 BTS unavailable, bit 12 PEBS unavailable (SDM Vol. 4 Table 2-2).
    assert_eq!(IA32_MISC_ENABLE_RESET, 0x1801);
    assert_eq!(state.gpr[Register::Rax as usize], 0x1801);
    assert_eq!(state.gpr[Register::Rdx as usize], 0);
}

#[test]
fn wrmsr_stores_valid_values_and_changes_nothing_else() {
    let valid: [(u32, u64); 13] = [
        (IA32_SYSENTER_CS, 0x10),
        (IA32_SYSENTER_CS, 0xffff_ffff),
        // Bits 63:32 are ignored on write and read as zero (SDM Vol. 4 Table 2-2, 174H).
        (IA32_SYSENTER_CS, 0x1_0000_0010),
        (IA32_SYSENTER_CS, u64::MAX),
        (IA32_SYSENTER_ESP, 0xffff_8000_dead_b000),
        (IA32_SYSENTER_EIP, 0x0000_7fff_ffff_ffff),
        (IA32_PAT, 0x0007_0106_0405_0006),
        (IA32_STAR, 0xffff_ffff_0000_0000),
        (IA32_LSTAR, 0xffff_f800_0000_1000),
        (IA32_CSTAR, 0x8000_0000_0000_0000),
        (IA32_FMASK, 0x0000_0000_0004_4700),
        (IA32_KERNEL_GS_BASE, 0xffff_8000_0000_0000),
        // Only bit 0 changes; the read-only bits 11 and 12 stay 1.
        (IA32_MISC_ENABLE, 0x1800),
    ];
    for (index, value) in valid {
        let cells = Cells::new();
        let set = cells.windows();
        let (result, before, after) = access(&set, WRMSR, index, value);
        let label = format!("wrmsr {index:#x} {value:#x}");
        assert_eq!(
            exit(&result),
            &RunExit::InstructionBudgetExhausted,
            "{label}"
        );
        assert_eq!(result.instructions_executed, 1, "{label}");
        let mut expected = before.clone();
        expected.rip = RIP + 2;
        assert_eq!(after, expected, "{label}");
        let stored = windows_msr_stored_value(index, value);
        assert_eq!(cells.cell(index).get(), stored, "{label}");
        // The stored value reads back through the same set.
        let (_, _, read) = access(&set, RDMSR, index, 0);
        assert_eq!(
            read.gpr[Register::Rax as usize],
            stored & 0xffff_ffff,
            "{label}"
        );
        assert_eq!(read.gpr[Register::Rdx as usize], stored >> 32, "{label}");
        // Every other cell is untouched.
        for other in CELL_OWNED {
            if other != index {
                let fresh = Cells::new();
                assert_eq!(
                    cells.cell(other).get(),
                    fresh.cell(other).get(),
                    "{label} {other:#x}"
                );
            }
        }
    }
}

#[test]
fn wrmsr_reserved_bits_and_non_canonical_addresses_are_gp0_without_change() {
    const NON_CANONICAL: [u64; 3] = [
        0x0000_8000_0000_0000,
        0xffff_7fff_ffff_ffff,
        0x1234_5678_9abc_def0,
    ];
    let mut bad: Vec<(u32, u64)> = Vec::new();
    // FMASK: bits 63:32 reserved (SYSENTER_CS is not here: its upper half is ignored, not reserved).
    for value in [1u64 << 32, 1 << 63, 0x1_0000_0010] {
        bad.push((IA32_FMASK, value));
    }
    // STAR: bits 31:0 reserved (SDM Vol. 3A Figure 6-14).
    for value in [1u64, 1 << 31, 0x0023_0010_0000_0001, 0xffff_ffff_ffff_ffff] {
        bad.push((IA32_STAR, value));
    }
    // Canonical-address MSRs of the WRMSR page: ESP, EIP, LSTAR, KERNEL_GS_BASE.
    for index in [
        IA32_SYSENTER_ESP,
        IA32_SYSENTER_EIP,
        IA32_LSTAR,
        IA32_KERNEL_GS_BASE,
    ] {
        for value in NON_CANONICAL {
            bad.push((index, value));
        }
    }
    // PAT: reserved memory types (2, 3, 8..=0xff) in any of the eight entries.
    for entry in 0..8 {
        for byte in [2u64, 3, 8, 0x10, 0x80, 0xff] {
            bad.push((IA32_PAT, byte << (entry * 8)));
        }
    }
    for (index, value) in bad {
        let cells = Cells::new();
        let set = cells.windows();
        let before_cell = cells.cell(index).get();
        let (result, before, after) = access(&set, WRMSR, index, value);
        let label = format!("wrmsr {index:#x} {value:#x}");
        assert_gp0_unchanged(&result, &before, &after, &label);
        assert_eq!(cells.cell(index).get(), before_cell, "{label}");
    }
}

#[test]
fn star_takes_any_high_half_and_cstar_any_value() {
    // STAR[63:32] are the SYSCALL/SYSRET selectors and take any value; STAR[31:0] are reserved
    // (Figure 6-14, see the #GP(0) test). CSTAR is not in the WRMSR canonical list.
    for (index, value) in [
        (IA32_STAR, 0u64),
        (IA32_STAR, 0x0023_0010_0000_0000),
        (IA32_STAR, 0xdead_beef_0000_0000),
        (IA32_CSTAR, 0),
        (IA32_CSTAR, 0x0000_8000_0000_0000),
        (IA32_CSTAR, 0xdead_beef_dead_beef),
    ] {
        let cells = Cells::new();
        let set = cells.windows();
        let (result, _, _) = access(&set, WRMSR, index, value);
        assert_eq!(result.instructions_executed, 1, "{index:#x} {value:#x}");
        assert_eq!(cells.cell(index).get(), value, "{index:#x} {value:#x}");
    }
}

#[test]
fn sysenter_cs_upper_half_is_ignored_on_write_and_reads_zero() {
    // SDM Vol. 4 Table 2-2, 174H: bits 63:32 "not used, writes ignored, reads return zero"; bits 31:16
    // can be read and written.
    for (value, stored) in [
        (0x1_0000_0010u64, 0x10u64),
        (0xffff_ffff_ffff_ffff, 0xffff_ffff),
        (0x8000_0000_dead_0008, 0xdead_0008),
    ] {
        let cells = Cells::new();
        let set = cells.windows();
        let (result, _, _) = access(&set, WRMSR, IA32_SYSENTER_CS, value);
        assert_eq!(result.instructions_executed, 1, "{value:#x}");
        assert_eq!(cells.sysenter_cs.get(), stored, "{value:#x}");
        let (_, _, read) = access(&set, RDMSR, IA32_SYSENTER_CS, 0);
        assert_eq!(read.gpr[Register::Rax as usize], stored, "{value:#x}");
        assert_eq!(read.gpr[Register::Rdx as usize], 0, "{value:#x}");
    }
}

#[test]
fn misc_enable_models_only_the_fast_string_bit() {
    let cells = Cells::new();
    let set = cells.windows();
    // Bit 0 toggles; the read-only bits 11 (BTS unavailable) and 12 (PEBS unavailable) stay 1.
    let (result, _, _) = access(&set, WRMSR, IA32_MISC_ENABLE, 0x1800);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(cells.misc_enable.get(), 0x1800);
    let (result, _, _) = access(&set, WRMSR, IA32_MISC_ENABLE, 0x1801);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(cells.misc_enable.get(), 0x1801);
    // Any other change (here: monitor FSM 18, limit CPUID maxval 22, XD disable 34, reserved bit 1,
    // bit 63, and clearing the read-only bit 11 or 12 or both) is a bit the model lacks: a deliberate
    // fail-closed decision, no state change, not an architectural #GP.
    for value in [
        0x1801u64 | 1 << 18,
        0x1801 | 1 << 22,
        0x1801 | 1 << 34,
        0x1801 | 2,
        0x1801 | 1 << 63,
        0x1001,
        0x0801,
        0x0001,
        1,
        0,
    ] {
        let (result, before, after) = access(&set, WRMSR, IA32_MISC_ENABLE, value);
        assert_eq!(
            exit(&result),
            &RunExit::Unsupported { opcode: 0x30 },
            "{value:#x}"
        );
        assert_eq!(result.instructions_executed, 0, "{value:#x}");
        assert_eq!(after, before, "{value:#x}");
        assert_eq!(cells.misc_enable.get(), 0x1801, "{value:#x}");
    }
}

#[test]
fn unknown_indexes_are_gp0_for_rdmsr_and_wrmsr() {
    // IA32_TSC (0x10), IA32_PLATFORM_ID (0x17) and IA32_BIOS_SIGN_ID (0x8B) left this list in S7-32
    // slice F (`tsc_reads_the_rdtsc_source_...`, `platform_id_...`, `bios_sign_id_...`); IA32_MTRRCAP
    // (0xFE), IA32_MCG_CAP (0x179), the MTRR pairs (0x200, 0x201) and IA32_MTRR_DEF_TYPE (0x2FF) in
    // slice I (`mtrr_...`, `mca_...`). The MSRs that the declared MTRR/MCA capabilities say do not
    // exist stay unknown: IA32_MCG_CTL (0x17B, MCG_CTL_P = 0), the ninth variable pair (0x210,
    // VCNT = 8), IA32_MC0_CTL2 (0x280, MCG_CMCI_P = 0), the fifth bank (0x410, Count = 4) and the
    // index between the fixed-range MTRRs (0x251). IA32_FEATURE_CONTROL (0x3A) moved to the
    // read-only values on 2026-12-17 (ADR-0013 addendum; `winload.efi` reads it unconditionally).
    let unknown: [u32; 20] = [
        0x0,
        0x1c,
        0x87,
        0x173,
        0x177,
        0x17b,
        0x19a,
        0x1a1,
        0x1b0,
        0x210,
        0x251,
        0x276,
        0x278,
        0x280,
        0x410,
        0x6e0,
        0x802,
        0xc000_0085,
        0xc000_0103,
        0xdead_beef,
    ];
    for index in unknown {
        let cells = Cells::new();
        let set = cells.windows();
        for (code, name) in [(RDMSR, "rdmsr"), (WRMSR, "wrmsr")] {
            let (result, before, after) = access(&set, code, index, 0);
            assert_gp0_unchanged(&result, &before, &after, &format!("{name} {index:#x}"));
            assert!(!windows_msr_is_known(index));
        }
    }
    // The upper half of RCX is ignored: 0x1_0000_0277 is IA32_PAT, not an unknown index.
    let cells = Cells::new();
    let set = cells.windows();
    let mut state = board_state();
    state.gpr[Register::Rcx as usize] = 0x1_0000_0000 | u64::from(IA32_PAT);
    let result = run(&mut state, &RDMSR, &set, 1).unwrap();
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(state.gpr[Register::Rax as usize], 0x0007_0406);
}

/// S7-32 slice F: IA32_TIME_STAMP_COUNTER (SDM Vol. 4 Table 2-2, 10H) reads what `RDTSC` reads:
/// the set's RDTSC source, EDX:EAX = high:low, upper halves of RAX/RDX cleared, RCX and the rest
/// unchanged. Without a source the read is a stop; `WRMSR 0x10` is always a stop (no TSC offset in
/// the model); neither changes state.
#[test]
fn tsc_reads_the_rdtsc_source_and_a_write_is_a_stop() {
    let cells = Cells::new();
    let set = cells.windows().with_rdtsc();
    let mut state = board_state();
    state.gpr[Register::Rcx as usize] = 0xdead_beef_0000_0010;
    state.gpr[Register::Rax as usize] = 0x1111_1111_2222_2222;
    state.gpr[Register::Rdx as usize] = 0x3333_3333_4444_4444;
    let before = state.clone();
    let mut memory = Memory::code(&RDMSR);
    let mut calls = 0;
    let mut source = || {
        calls += 1;
        0x1234_5678_9abc_def0u64
    };
    let result = run_with_cpl0_profile_set(
        &mut state,
        &mut memory,
        config(PrivilegeLevel::Ring0, 1),
        od_isa::INTEGER_FLAGS,
        &set,
        Some(&mut source),
        || false,
    )
    .unwrap();
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(calls, 1, "one read of the source");
    assert_eq!(state.gpr[Register::Rax as usize], 0x9abc_def0);
    assert_eq!(state.gpr[Register::Rdx as usize], 0x1234_5678);
    assert_eq!(state.gpr[Register::Rcx as usize], 0xdead_beef_0000_0010);
    assert_eq!(state.rip, before.rip + 2);
    assert!(windows_msr_is_known(0x10));
    // Without a source, and for WRMSR, a stop without a state change.
    for code in [RDMSR, WRMSR] {
        let mut state = before.clone();
        let result = run(&mut state, &code, &set, 1).unwrap();
        assert!(
            matches!(exit(&result), RunExit::Unsupported { .. }),
            "{code:02x?}: {:?}",
            result.exit
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state, before);
    }
    // Like RDTSC, the read needs the RDTSC member: with a source but without the member, a stop and
    // the source is not called; WRMSR with a source present: a stop, the source is not called.
    for (set, code, label) in [
        (cells.windows(), RDMSR, "rdmsr without the rdtsc member"),
        (cells.windows().with_rdtsc(), WRMSR, "wrmsr with a source"),
    ] {
        let mut state = before.clone();
        let mut memory = Memory::code(&code);
        let mut calls = 0;
        let mut source = || {
            calls += 1;
            7u64
        };
        let result = run_with_cpl0_profile_set(
            &mut state,
            &mut memory,
            config(PrivilegeLevel::Ring0, 1),
            od_isa::INTEGER_FLAGS,
            &set,
            Some(&mut source),
            || false,
        )
        .unwrap();
        assert!(
            matches!(exit(&result), RunExit::Unsupported { .. }),
            "{label}"
        );
        assert_eq!(result.instructions_executed, 0, "{label}");
        assert_eq!(state, before, "{label}");
        assert_eq!(calls, 0, "{label}");
    }
    // At CPL3 with a source: #GP(0) without a state change, the source is not called.
    let set = cells.windows().with_rdtsc();
    let mut state = user_state();
    state.gpr[Register::Rcx as usize] = 0x10;
    let user_before = state.clone();
    let mut memory = Memory::code(&RDMSR);
    let mut calls = 0;
    let mut source = || {
        calls += 1;
        7u64
    };
    let result = run_with_cpl3_profile_set(
        &mut state,
        &mut memory,
        config(PrivilegeLevel::Ring3, 1),
        od_isa::INTEGER_FLAGS,
        &set,
        Some(&mut source),
        || false,
    )
    .unwrap();
    assert_gp0_unchanged(&result, &user_before, &state, "rdmsr 0x10 at cpl3");
    assert_eq!(calls, 0);
}

#[test]
fn windows_tsc_write_is_pending_and_retires_after_its_prefix() {
    let cells = Cells::new();
    for requested in [0, 0x1234_5678_9abc_def0] {
        let pending = Cell::new(None);
        let set = cells
            .windows()
            .with_rdtsc()
            .with_msr_windows_tsc_write(&pending);
        let mut state = board_state();
        state.gpr[Register::Rcx as usize] = 0xfeed_face_0000_0010;
        state.gpr[Register::Rax as usize] = 0xaaaa_bbbb_0000_0000 | (requested as u32 as u64);
        state.gpr[Register::Rdx as usize] = 0xcccc_dddd_0000_0000 | (requested >> 32);
        let before = state.clone();
        let mut memory = Memory::code(&[0x90, 0x0f, 0x30, 0x90]);
        let mut source_calls = 0;
        let mut source = || {
            source_calls += 1;
            7u64
        };
        let result = run_with_cpl0_profile_set(
            &mut state,
            &mut memory,
            config(PrivilegeLevel::Ring0, 8),
            od_isa::INTEGER_FLAGS,
            &set,
            Some(&mut source),
            || pending.get().is_some(),
        )
        .unwrap();
        assert_eq!(result.instructions_executed, 2, "prefix then WRMSR");
        assert_eq!(pending.get(), Some(requested));
        assert_eq!(state.rip, before.rip + 3);
        assert_eq!(
            state.gpr[Register::Rcx as usize],
            before.gpr[Register::Rcx as usize]
        );
        assert_eq!(
            state.gpr[Register::Rax as usize],
            before.gpr[Register::Rax as usize]
        );
        assert_eq!(
            state.gpr[Register::Rdx as usize],
            before.gpr[Register::Rdx as usize]
        );
        assert_eq!(state.rflags, before.rflags);
        assert_eq!(source_calls, 0, "WRMSR does not sample/tick the TSC source");
        assert_eq!(
            memory.fetches, 3,
            "the following instruction is not fetched"
        );
    }

    let pending = Cell::new(None);
    let set = cells
        .windows()
        .with_rdtsc()
        .with_msr_windows_tsc_write(&pending);
    let mut user = user_state();
    user.gpr[Register::Rcx as usize] = 0x10;
    let before = user.clone();
    let mut memory = Memory::code(&WRMSR);
    let result = run_with_cpl3_profile_set(
        &mut user,
        &mut memory,
        config(PrivilegeLevel::Ring3, 1),
        od_isa::INTEGER_FLAGS,
        &set,
        None,
        || false,
    )
    .unwrap();
    assert_gp0_unchanged(&result, &before, &user, "wrmsr IA32_TSC at cpl3");
    assert_eq!(pending.get(), None, "CPL3 cannot queue a TSC write");
}

/// S7-32 slice F: IA32_PLATFORM_ID (SDM Vol. 4 Table 2-2, 17H) is read-only: `RDMSR` gives 0
/// (platform ID 0), `WRMSR` is #GP(0) without a state change.
#[test]
fn platform_id_reads_zero_and_a_write_is_gp0() {
    let cells = Cells::new();
    let set = cells.windows();
    let (result, before, after) = access(&set, RDMSR, 0x17, 0);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(after.gpr[Register::Rax as usize], 0);
    assert_eq!(after.gpr[Register::Rdx as usize], 0);
    assert_eq!(
        after.gpr[Register::Rcx as usize],
        before.gpr[Register::Rcx as usize]
    );
    let (result, before, after) = access(&set, WRMSR, 0x17, 0);
    assert_gp0_unchanged(&result, &before, &after, "wrmsr 0x17");
}

/// S7-32 slice F: IA32_BIOS_SIGN_ID (SDM Vol. 4 Table 2-2, 8BH): with the cell, `WRMSR` stores
/// EDX (bits 63:32; bits 31:0 are reserved and read as 0) and `RDMSR` returns it (the microcode
/// signature in EDX); without the cell both are a stop without a state change.
#[test]
fn bios_sign_id_reads_and_writes_its_cell_and_without_it_is_a_stop() {
    let cells = Cells::new();
    let sign = Cell::new(0x0000_0024_0000_0000u64);
    let set = cells.windows().with_msr_bios_sign_id(&sign);
    let (result, _, after) = access(&set, RDMSR, 0x8b, 0);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(after.gpr[Register::Rdx as usize], 0x24);
    assert_eq!(after.gpr[Register::Rax as usize], 0);
    let (result, _, _) = access(&set, WRMSR, 0x8b, 0);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(sign.get(), 0, "WRMSR 0 (before CPUID(1)) is stored");
    // EDX:EAX = 0x0000_0077:0x1234_5678: only EDX is kept.
    let (result, _, _) = access(&set, WRMSR, 0x8b, 0x0000_0077_1234_5678);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(sign.get(), 0x0000_0077_0000_0000);
    let plain = cells.windows();
    for code in [RDMSR, WRMSR] {
        let (result, before, after) = access(&plain, code, 0x8b, 0);
        assert!(
            matches!(exit(&result), RunExit::Unsupported { .. }),
            "{code:02x?}"
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(after, before);
    }
}

/// S7-32 slice F (decision M1): with `with_msr_windows_unknown_as_stop`, an index outside the list
/// is an explicit stop without a state change (instead of #GP(0)); a listed index still runs.
#[test]
fn unknown_indexes_stop_with_the_stop_option() {
    let cells = Cells::new();
    let set = cells.windows().with_msr_windows_unknown_as_stop();
    for index in [0x0u32, 0x79, 0xce, 0x1d9, 0xdead_beef] {
        for code in [RDMSR, WRMSR] {
            let (result, before, after) = access(&set, code, index, 0);
            assert!(
                matches!(exit(&result), RunExit::Unsupported { .. }),
                "{code:02x?} {index:#x}: {:?}",
                result.exit
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(after, before);
        }
    }
    let (result, _, after) = access(&set, RDMSR, IA32_PAT, 0);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(after.gpr[Register::Rax as usize], 0x0007_0406);
}

#[test]
fn the_other_members_keep_their_own_msrs_in_the_windows_set() {
    let cells = Cells::new();
    let set = cells.windows();
    // APIC_BASE: fixed 0xFEE00900.
    let (result, _, state) = access(&set, RDMSR, IA32_APIC_BASE, 0);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(state.gpr[Register::Rax as usize], 0xfee0_0900);
    assert_eq!(state.gpr[Register::Rdx as usize], 0);
    let (result, _, _) = access(&set, WRMSR, IA32_APIC_BASE, 0xfee0_0900);
    assert_eq!(result.instructions_executed, 1);
    let (result, before, after) = access(&set, WRMSR, IA32_APIC_BASE, 0xfee0_0800);
    assert_eq!(exit(&result), &RunExit::Unsupported { opcode: 0x30 });
    assert_eq!(after, before);
    // EFER: read from the cell, SCE may change.
    let (_, _, state) = access(&set, RDMSR, IA32_EFER, 0);
    assert_eq!(state.gpr[Register::Rax as usize], 0xd00);
    let (result, _, _) = access(&set, WRMSR, IA32_EFER, 0xd01);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(cells.efer.get(), 0xd01);
    // FS_BASE / GS_BASE: read and canonical write through the state.
    for (index, base) in [(IA32_FS_BASE, 0), (IA32_GS_BASE, 1)] {
        let (result, _, after) = access(&set, WRMSR, index, 0xffff_8800_0000_1000);
        assert_eq!(result.instructions_executed, 1);
        let stored = if base == 0 {
            after.fs_base
        } else {
            after.gs_base
        };
        assert_eq!(stored, 0xffff_8800_0000_1000);
        let (result, before, after) = access(&set, WRMSR, index, 0x0000_8000_0000_0000);
        assert_gp0_unchanged(&result, &before, &after, &format!("{index:#x}"));
    }
    let mut state = board_state();
    state.fs_base = 0xffff_8000_aaaa_0000;
    state.gpr[Register::Rcx as usize] = u64::from(IA32_FS_BASE);
    run(&mut state, &RDMSR, &set, 1).unwrap();
    assert_eq!(state.gpr[Register::Rax as usize], 0xaaaa_0000);
    assert_eq!(state.gpr[Register::Rdx as usize], 0xffff_8000);
}

#[test]
fn the_tdx_read_member_keeps_its_index_and_a_set_without_it_faults() {
    let cells = Cells::new();
    let with = cells.windows().with_msr_tdx_keyid_partitioning_read();
    let (result, _, state) = access(&with, RDMSR, 0x87, 0);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(state.gpr[Register::Rax as usize], 0);
    assert_eq!(state.gpr[Register::Rdx as usize], 0);
    // WRMSR of it stays #GP(0): the Windows list has no writable 0x87.
    let (result, before, after) = access(&with, WRMSR, 0x87, 0);
    assert_gp0_unchanged(&result, &before, &after, "wrmsr 0x87");
    let without = cells.windows();
    let (result, before, after) = access(&without, RDMSR, 0x87, 0);
    assert_gp0_unchanged(&result, &before, &after, "rdmsr 0x87 without the member");
}

#[test]
fn prefixed_and_other_forms_keep_their_refusal() {
    let cells = Cells::new();
    let set = cells.windows();
    for bytes in [
        &[0x66, 0x0f, 0x32][..],
        &[0x66, 0x0f, 0x30][..],
        &[0x48, 0x0f, 0x32][..],
        &[0xf3, 0x0f, 0x30][..],
    ] {
        for index in [IA32_PAT, 0x10] {
            let mut state = board_state();
            state.gpr[Register::Rcx as usize] = u64::from(index);
            let before = state.clone();
            let result = run(&mut state, bytes, &set, 1).unwrap();
            assert!(
                matches!(exit(&result), RunExit::Unsupported { .. }),
                "{bytes:02x?} {index:#x}: {:?}",
                result.exit
            );
            assert_eq!(result.instructions_executed, 0, "{bytes:02x?}");
            assert_eq!(state, before, "{bytes:02x?}");
        }
    }
}

/// CPL3 comes first: every class of index — cell-owned, the read-only MSRs of rule R3 (S7-32 slice
/// T), the absent ones of R1/R2 and the undecided stops of M1 — is #GP(0) at CPL3, with and without
/// the stop option.
#[test]
fn every_access_at_cpl3_is_gp0_without_change() {
    let cells = Cells::new();
    for (set, index) in [
        cells.windows(),
        cells.windows().with_msr_windows_unknown_as_stop(),
    ]
    .iter()
    .flat_map(|set| {
        [
            IA32_PAT,
            IA32_LSTAR,
            IA32_EFER,
            IA32_APIC_BASE,
            0x10,
            0x60d,
            0x606,
            0x3fa,
            0x800,
            0x4000_0000,
            0x1,
            0xdead_0000,
        ]
        .map(|index| (set, index))
    }) {
        for code in [RDMSR, WRMSR] {
            let mut state = user_state();
            state.gpr[Register::Rcx as usize] = u64::from(index);
            let before = state.clone();
            let mut memory = Memory::code(&code);
            let result = run_with_cpl3_profile_set(
                &mut state,
                &mut memory,
                config(PrivilegeLevel::Ring3, 1),
                od_isa::INTEGER_FLAGS,
                &set,
                None,
                || false,
            )
            .unwrap();
            assert_gp0_unchanged(&result, &before, &state, &format!("{code:02x?} {index:#x}"));
        }
    }
    assert_eq!(cells.pat.get(), IA32_PAT_RESET);
}

#[test]
fn admission_needs_every_member_and_valid_cells_before_any_fetch() {
    let cells = Cells::new();
    let base = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1);
    let full = |skip: usize| {
        let mut set = base.with_msr_windows(&cells.pat, &cells.misc_enable);
        if skip != 0 {
            set = set.with_msr(&EFER_PROFILE);
        }
        if skip != 1 {
            set = set.with_msr_efer_write(&cells.efer);
        }
        if skip != 2 {
            set = set.with_msr_fs_gs_base();
        }
        if skip != 3 {
            set = set.with_msr_apic_base();
        }
        if skip != 4 {
            set = set.with_msr_star_write(&cells.star);
        }
        if skip != 5 {
            set = set.with_msr_lstar_write(&cells.lstar);
        }
        if skip != 6 {
            set = set.with_msr_cstar_write(&cells.cstar);
        }
        if skip != 7 {
            set = set.with_msr_syscall_mask_write(&cells.mask);
        }
        if skip != 8 {
            set = set.with_msr_sysenter_cs_write(&cells.sysenter_cs);
        }
        if skip != 9 {
            set = set.with_msr_sysenter_stack_write(&cells.sysenter_esp, &cells.sysenter_eip);
        }
        if skip != 10 {
            set = set.with_msr_kernel_gs_base_write(&cells.kernel_gs_base);
        }
        set
    };
    for skip in 0..=10 {
        let mut state = board_state();
        let before = state.clone();
        let mut memory = Memory::code(&RDMSR);
        let error = run_with_cpl0_profile_set(
            &mut state,
            &mut memory,
            config(PrivilegeLevel::Ring0, 1),
            od_isa::INTEGER_FLAGS,
            &full(skip),
            None,
            || false,
        )
        .unwrap_err();
        assert_eq!(
            error,
            Cpl0ProfileSetInputError::WindowsMsrMembersMissing,
            "skip {skip}"
        );
        assert_eq!((memory.fetches, &state), (0, &before), "skip {skip}");
    }
    // A set with the whole list is admitted (the skip index 11 drops nothing).
    let mut state = board_state();
    state.gpr[Register::Rcx as usize] = u64::from(IA32_PAT);
    assert!(run(&mut state, &RDMSR, &full(11), 1).is_ok());

    // A cell that its MSR could not hold is refused at entry, one cell at a time.
    for (index, value) in [
        (IA32_SYSENTER_CS, 1u64 << 32),
        (IA32_SYSENTER_ESP, 0x0000_8000_0000_0000),
        (IA32_SYSENTER_EIP, 0x0000_8000_0000_0000),
        (IA32_LSTAR, 0x0000_8000_0000_0000),
        (IA32_KERNEL_GS_BASE, 0x0000_8000_0000_0000),
        (IA32_FMASK, 1 << 32),
        (IA32_STAR, 1),
        (IA32_PAT, 0x02),
        (IA32_MISC_ENABLE, 1 << 34),
        (IA32_MISC_ENABLE, 0x1801 | 1 << 34),
        // The read-only bits 11 and 12 always read 1.
        (IA32_MISC_ENABLE, 1),
        (IA32_MISC_ENABLE, 0x1000),
    ] {
        let cells = Cells::new();
        cells.cell(index).set(value);
        let mut state = board_state();
        let before = state.clone();
        let mut memory = Memory::code(&RDMSR);
        let error = run_with_cpl0_profile_set(
            &mut state,
            &mut memory,
            config(PrivilegeLevel::Ring0, 1),
            od_isa::INTEGER_FLAGS,
            &cells.windows(),
            None,
            || false,
        )
        .unwrap_err();
        assert_eq!(
            error,
            Cpl0ProfileSetInputError::WindowsMsrCellInvalid,
            "{index:#x}"
        );
        assert_eq!((memory.fetches, &state), (0, &before), "{index:#x}");
    }
}

#[test]
fn without_the_windows_member_the_existing_answers_are_unchanged() {
    let cells = Cells::new();
    let set = cells.members();
    // RDMSR of a write-only cell index stays Unsupported (the previous slices' refusal).
    for index in [IA32_STAR, IA32_LSTAR, IA32_SYSENTER_CS, IA32_KERNEL_GS_BASE] {
        let (result, before, after) = access(&set, RDMSR, index, 0);
        assert_eq!(
            exit(&result),
            &RunExit::Unsupported { opcode: 0x32 },
            "{index:#x}"
        );
        assert_eq!(after, before);
    }
    // PAT and MISC_ENABLE are unmodelled indexes: RDMSR is #GP(0) (S4-38L9v), WRMSR Unsupported.
    for index in [IA32_PAT, IA32_MISC_ENABLE] {
        let (result, before, after) = access(&set, RDMSR, index, 0);
        assert_gp0_unchanged(&result, &before, &after, &format!("{index:#x}"));
        let (result, before, after) = access(&set, WRMSR, index, 0);
        assert_eq!(
            exit(&result),
            &RunExit::Unsupported { opcode: 0x30 },
            "{index:#x}"
        );
        assert_eq!(after, before);
    }
    // The legacy write cell accepts a value the Windows rules would refuse.
    let (result, _, _) = access(&set, WRMSR, IA32_LSTAR, 0x0000_8000_0000_0000);
    assert_eq!(result.instructions_executed, 1);
    assert_eq!(cells.lstar.get(), 0x0000_8000_0000_0000);
}

#[test]
fn a_replaced_efer_profile_is_refused_at_entry() {
    // SysenterProbeV1 handles 0x174..=0x176; replacing the EFER profile with it drops what the
    // Windows member builds on, so the set is refused before any fetch.
    let cells = Cells::new();
    let probe = MsrProfile::SysenterProbeV1;
    let mut state = board_state();
    let mut memory = Memory::code(&RDMSR);
    let error = run_with_cpl0_profile_set(
        &mut state,
        &mut memory,
        config(PrivilegeLevel::Ring0, 1),
        od_isa::INTEGER_FLAGS,
        &cells.windows().with_msr(&probe),
        None,
        || false,
    )
    .unwrap_err();
    assert_eq!(error, Cpl0ProfileSetInputError::WindowsMsrMembersMissing);
}

#[test]
fn the_decision_table_matches_the_documented_rules() {
    use WindowsMsrWrite::{Accept, GeneralProtection, Unsupported};
    assert_eq!(
        windows_msr_write_decision(IA32_SYSENTER_CS, 0, 0xffff_ffff),
        Accept
    );
    // The upper half is ignored on write (Vol. 4 Table 2-2), not reserved; the cell keeps bits 31:0.
    assert_eq!(
        windows_msr_write_decision(IA32_SYSENTER_CS, 0, 1 << 32),
        Accept
    );
    assert_eq!(
        windows_msr_stored_value(IA32_SYSENTER_CS, u64::MAX),
        0xffff_ffff
    );
    assert_eq!(windows_msr_stored_value(IA32_LSTAR, u64::MAX), u64::MAX);
    assert!(windows_msr_cell_value_valid(IA32_SYSENTER_CS, 0xffff_ffff));
    assert!(!windows_msr_cell_value_valid(IA32_SYSENTER_CS, 1 << 32));
    assert_eq!(
        windows_msr_write_decision(IA32_STAR, 0, 0x0023_0010_0000_0000),
        Accept
    );
    assert_eq!(
        windows_msr_write_decision(IA32_STAR, 0, 1),
        GeneralProtection
    );
    assert_eq!(
        windows_msr_write_decision(IA32_LSTAR, 0, 0xffff_8000_0000_0000),
        Accept
    );
    assert_eq!(
        windows_msr_write_decision(IA32_LSTAR, 0, 0x0001_0000_0000_0000),
        GeneralProtection
    );
    assert_eq!(
        windows_msr_write_decision(IA32_PAT, 0, 0x0707_0707_0707_0707),
        Accept
    );
    assert_eq!(
        windows_msr_write_decision(IA32_PAT, 0, 0x0302),
        GeneralProtection
    );
    assert_eq!(
        windows_msr_write_decision(IA32_MISC_ENABLE, 0x1801, 0x1800),
        Accept
    );
    assert_eq!(
        windows_msr_write_decision(IA32_MISC_ENABLE, 0x1801, 0x1803),
        Unsupported
    );
    assert_eq!(
        windows_msr_write_decision(IA32_MISC_ENABLE, 0x1801, 0x0801),
        Unsupported
    );
    // Indexes outside the cell-owned list have no decision here.
    assert_eq!(windows_msr_write_decision(IA32_EFER, 0, 0), Unsupported);
}

// ---- S7-32 slice I: the MTRR and MCA files of the Windows member. Expected values by hand from
// the Intel SDM (Vol. 4 Table 2-2: IA32_MTRRCAP FEH, IA32_MTRR_PHYSBASEn/PHYSMASKn 200H.., the
// fixed-range MTRRs 250H/258H/259H/268H..26FH, IA32_MTRR_DEF_TYPE 2FFH, IA32_MCG_CAP 179H,
// IA32_MCG_STATUS 17AH, IA32_MCi_CTL/STATUS/ADDR/MISC 400H + 4i; Vol. 3A "Memory Type Range
// Registers (MTRRs)": field layout, valid memory types 0, 1, 4, 5, 6, MTRRs disabled after reset;
// Vol. 3B "Machine-Check MSRs": STATUS/ADDR/MISC are cleared by writing 0s, writing 1s is #GP). ----

use od_isa::msr::{McaState, MtrrState};

const IA32_MTRRCAP: u32 = 0xfe;
const IA32_MTRR_DEF_TYPE: u32 = 0x2ff;
const IA32_MCG_CAP: u32 = 0x179;
const IA32_MCG_STATUS: u32 = 0x17a;

/// One access in a Windows set with the MTRR and MCA files.
fn file_access(
    mtrr: &Cell<MtrrState>,
    mca: &Cell<McaState>,
    code: [u8; 2],
    index: u32,
    value: u64,
) -> (Cpl0ProfileSetResult, LongModeState, LongModeState) {
    let cells = Cells::new();
    let set = cells.windows().with_msr_mtrr(mtrr).with_msr_mca(mca);
    access(&set, code, index, value)
}

/// A retired `RDMSR` returns `value` in EDX:EAX (upper halves of RAX/RDX cleared) and changes
/// nothing but RAX, RDX and RIP.
fn assert_read(
    result: &Cpl0ProfileSetResult,
    before: &LongModeState,
    after: &LongModeState,
    value: u64,
    label: &str,
) {
    assert_eq!(
        result.instructions_executed, 1,
        "{label}: {:?}",
        result.exit
    );
    let mut expected = before.clone();
    expected.gpr[Register::Rax as usize] = value & 0xffff_ffff;
    expected.gpr[Register::Rdx as usize] = value >> 32;
    expected.rip += 2;
    assert_eq!(after, &expected, "{label}");
}

#[test]
fn mtrr_file_reports_its_capabilities_and_is_disabled_at_power_up() {
    let (mtrr, mca) = (
        Cell::new(MtrrState::default()),
        Cell::new(McaState::default()),
    );
    // VCNT = 8, FIX (bit 8), WC (bit 10); no SMRR.
    let (result, before, after) = file_access(&mtrr, &mca, RDMSR, IA32_MTRRCAP, 0);
    assert_read(&result, &before, &after, 0x508, "IA32_MTRRCAP");
    // E = 0 (and the rest 0) in DEF_TYPE, V = 0 in every PHYSMASK; the fixed ranges read 0.
    for index in [
        IA32_MTRR_DEF_TYPE,
        0x200,
        0x201,
        0x20e,
        0x20f,
        0x250,
        0x258,
        0x259,
        0x268,
        0x26f,
    ] {
        let (result, before, after) = file_access(&mtrr, &mca, RDMSR, index, 0);
        assert_read(&result, &before, &after, 0, &format!("{index:#x}"));
    }
}

#[test]
fn mtrr_file_takes_valid_values_and_reads_them_back() {
    let (mtrr, mca) = (
        Cell::new(MtrrState::default()),
        Cell::new(McaState::default()),
    );
    // The firmware's layout: WB by default with E = 1, the 128 MiB below 4 GiB UC; one fixed range
    // of each width with every valid type (UC 0, WC 1, WT 4, WP 5, WB 6).
    let writes: [(u32, u64); 9] = [
        (0x200, 0x0000_0000_f800_0000),
        (0x201, 0x0000_000f_f800_0800),
        (0x20e, 0x0000_000f_ffff_f006),
        (0x20f, 0x0000_000f_ffff_f800),
        (0x250, 0x0606_0606_0606_0606),
        (0x258, 0x0001_0405_0600_0104),
        (0x26f, 0x0505_0505_0404_0101),
        (IA32_MTRR_DEF_TYPE, 0xc06),
        (IA32_MTRR_DEF_TYPE, 0x806),
    ];
    for (index, value) in writes {
        let (result, before, after) = file_access(&mtrr, &mca, WRMSR, index, value);
        assert_eq!(
            result.instructions_executed, 1,
            "{index:#x}: {:?}",
            result.exit
        );
        let mut expected = before.clone();
        expected.rip += 2;
        assert_eq!(after, expected, "WRMSR {index:#x} changes only RIP");
        let (result, before, after) = file_access(&mtrr, &mca, RDMSR, index, 0);
        assert_read(&result, &before, &after, value, &format!("{index:#x}"));
    }
    assert_eq!(mtrr.get().def_type(), 0x806);
    assert_eq!(mtrr.get().variable_pair(0), (0xf800_0000, 0xf_f800_0800));
    assert_eq!(mtrr.get().variable_pair(7), (0xf_ffff_f006, 0xf_ffff_f800));
    // The other pairs keep their power-up value.
    assert_eq!(mtrr.get().variable_pair(1), (0, 0));
}

#[test]
fn mtrr_reserved_bits_reserved_types_and_the_capability_register_are_gp0_without_change() {
    let mut programmed = MtrrState::default();
    assert!(programmed.write(IA32_MTRR_DEF_TYPE, 0x806).is_some());
    assert!(programmed.write(0x201, 0xf_f800_0800).is_some());
    let cases: &[(u32, u64, &str)] = &[
        (IA32_MTRRCAP, 0x508, "read-only IA32_MTRRCAP"),
        (IA32_MTRRCAP, 0, "read-only IA32_MTRRCAP"),
        (IA32_MTRR_DEF_TYPE, 0x906, "DEF_TYPE bit 8"),
        (IA32_MTRR_DEF_TYPE, 0x1806, "DEF_TYPE bit 12"),
        (IA32_MTRR_DEF_TYPE, 1 << 63 | 0x806, "DEF_TYPE bit 63"),
        (IA32_MTRR_DEF_TYPE, 0x802, "DEF_TYPE type 2"),
        (IA32_MTRR_DEF_TYPE, 0x803, "DEF_TYPE type 3"),
        (IA32_MTRR_DEF_TYPE, 0x807, "DEF_TYPE type 7"),
        (IA32_MTRR_DEF_TYPE, 0x8ff, "DEF_TYPE type 0xFF"),
        (0x200, 0xf800_0100, "PHYSBASE bit 8"),
        (0x200, 0xf800_0800, "PHYSBASE bit 11"),
        (0x200, 1 << 36, "PHYSBASE above MAXPHYADDR 36"),
        (0x200, 0xf800_0002, "PHYSBASE type 2"),
        (0x200, 0xf800_0010, "PHYSBASE type 0x10"),
        (0x201, 0xf_f800_0801, "PHYSMASK bit 0"),
        (0x201, 0xf_f800_0c00, "PHYSMASK bit 10"),
        (0x201, 0x1f_f800_0800, "PHYSMASK above MAXPHYADDR 36"),
        (0x250, 0x0206_0606_0606_0606, "FIX64K byte 7 type 2"),
        (0x26b, 0x0000_0000_0000_0007, "FIX4K byte 0 type 7"),
    ];
    for &(index, value, label) in cases {
        let (mtrr, mca) = (Cell::new(programmed), Cell::new(McaState::default()));
        let (result, before, after) = file_access(&mtrr, &mca, WRMSR, index, value);
        assert_gp0_unchanged(&result, &before, &after, label);
        assert_eq!(mtrr.get(), programmed, "{label}");
    }
}

#[test]
fn mca_file_reports_four_banks_and_keeps_only_the_enables_and_mcg_status() {
    let (mtrr, mca) = (
        Cell::new(MtrrState::default()),
        Cell::new(McaState::default()),
    );
    // Count = 4; MCG_CTL_P, MCG_EXT_P, MCG_CMCI_P, MCG_TES_P, MCG_SER_P, MCG_LMCE_P are 0.
    let (result, before, after) = file_access(&mtrr, &mca, RDMSR, IA32_MCG_CAP, 0);
    assert_read(&result, &before, &after, 4, "IA32_MCG_CAP");
    for index in [IA32_MCG_STATUS, 0x400, 0x401, 0x402, 0x403, 0x40c, 0x40f] {
        let (result, before, after) = file_access(&mtrr, &mca, RDMSR, index, 0);
        assert_read(&result, &before, &after, 0, &format!("power-up {index:#x}"));
    }
    // What an OS writes when it enables MCA: every bank's CTL to all 1s, every STATUS to 0, and
    // MCG_STATUS back to 0 after an #MC (here: the three defined bits, then 0).
    let writes: [(u32, u64, u64); 9] = [
        (0x400, u64::MAX, u64::MAX),
        (0x404, 0x1234_5678_9abc_def0, 0x1234_5678_9abc_def0),
        (0x40c, u64::MAX, u64::MAX),
        (0x401, 0, 0),
        (0x40d, 0, 0),
        (0x402, 0, 0),
        (0x40f, 0, 0),
        (IA32_MCG_STATUS, 0b111, 0b111),
        (IA32_MCG_STATUS, 0, 0),
    ];
    for (index, value, read_back) in writes {
        let (result, before, after) = file_access(&mtrr, &mca, WRMSR, index, value);
        assert_eq!(
            result.instructions_executed, 1,
            "{index:#x}: {:?}",
            result.exit
        );
        assert_eq!(after.rip, before.rip + 2);
        let (result, before, after) = file_access(&mtrr, &mca, RDMSR, index, 0);
        assert_read(&result, &before, &after, read_back, &format!("{index:#x}"));
    }
    assert_eq!(mca.get().bank_ctl(0), u64::MAX);
    assert_eq!(mca.get().bank_ctl(1), 0x1234_5678_9abc_def0);
    assert_eq!(mca.get().bank_ctl(2), 0);
    assert_eq!(mca.get().bank_ctl(3), u64::MAX);
}

#[test]
fn mca_writes_the_sdm_does_not_define_for_this_cpu_are_gp0_without_change() {
    let mut programmed = McaState::default();
    assert!(programmed.write(0x400, u64::MAX).is_some());
    assert!(programmed.write(IA32_MCG_STATUS, 0b100).is_some());
    let cases: &[(u32, u64, &str)] = &[
        (IA32_MCG_CAP, 4, "read-only IA32_MCG_CAP"),
        (IA32_MCG_CAP, 0, "read-only IA32_MCG_CAP"),
        (
            IA32_MCG_STATUS,
            0b1000,
            "MCG_STATUS LMCE_S without MCG_LMCE_P",
        ),
        (IA32_MCG_STATUS, 1 << 63, "MCG_STATUS reserved bit 63"),
        (0x401, 1, "MC0_STATUS non-zero"),
        (0x401, 1 << 63, "MC0_STATUS VAL"),
        (0x40e, 0x1000, "MC3_ADDR non-zero"),
        (0x403, u64::MAX, "MC0_MISC non-zero"),
    ];
    for &(index, value, label) in cases {
        let (mtrr, mca) = (Cell::new(MtrrState::default()), Cell::new(programmed));
        let (result, before, after) = file_access(&mtrr, &mca, WRMSR, index, value);
        assert_gp0_unchanged(&result, &before, &after, label);
        assert_eq!(mca.get(), programmed, "{label}");
    }
}

/// Without their cells the indexes of the two files are explicit stops (like IA32_BIOS_SIGN_ID),
/// at CPL3 they are #GP(0) like every MSR, and the Windows list knows them.
#[test]
fn mtrr_and_mca_indexes_without_their_cells_stop_and_are_gp0_at_cpl3() {
    let indexes = [
        IA32_MTRRCAP,
        IA32_MTRR_DEF_TYPE,
        0x200,
        0x26f,
        IA32_MCG_CAP,
        IA32_MCG_STATUS,
        0x400,
        0x40f,
    ];
    let cells = Cells::new();
    let set = cells.windows();
    for index in indexes {
        assert!(windows_msr_is_known(index), "{index:#x}");
        for code in [RDMSR, WRMSR] {
            let (result, before, after) = access(&set, code, index, 0);
            assert!(
                matches!(exit(&result), RunExit::Unsupported { .. }),
                "{code:02x?} {index:#x}: {:?}",
                result.exit
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(after, before);
        }
    }
    let (mtrr, mca) = (
        Cell::new(MtrrState::default()),
        Cell::new(McaState::default()),
    );
    let set = cells.windows().with_msr_mtrr(&mtrr).with_msr_mca(&mca);
    for index in indexes {
        for code in [RDMSR, WRMSR] {
            let mut state = user_state();
            state.gpr[Register::Rcx as usize] = u64::from(index);
            let before = state.clone();
            let mut memory = Memory::code(&code);
            let result = run_with_cpl3_profile_set(
                &mut state,
                &mut memory,
                config(PrivilegeLevel::Ring3, 1),
                od_isa::INTEGER_FLAGS,
                &set,
                None,
                || false,
            )
            .unwrap();
            assert_gp0_unchanged(
                &result,
                &before,
                &state,
                &format!("CPL3 {code:02x?} {index:#x}"),
            );
        }
    }
    assert_eq!(
        (mtrr.get(), mca.get()),
        (MtrrState::default(), McaState::default())
    );
}

/// The index list of rules R1 and R2 (S7-32 slice T), every row and the edges of the two ranges.
fn slice_t_absent_indexes() -> Vec<u32> {
    let mut indexes: Vec<u32> = WINDOWS_MSR_ABSENT_BY_CPUID
        .iter()
        .map(|(index, _)| *index)
        .chain(WINDOWS_MSR_ABSENT_UNDEFINED.iter().copied())
        .collect();
    indexes.extend([
        0x800,
        0x80b,
        0x830,
        0x844,
        0x8ff,
        0x4000_0000,
        0x4000_0020,
        0x4000_ffff,
    ]);
    indexes
}

/// S7-32 slice T, rules R1/R2 (ADR-0013 addendum «срез T»): an MSR the virtual CPU does not have is
/// #GP(0) for RDMSR and WRMSR without a state change, also with the stop option of decision M1.
#[test]
fn slice_t_absent_msrs_are_gp0_also_with_the_stop_option() {
    let cells = Cells::new();
    for set in [
        cells.windows(),
        cells.windows().with_msr_windows_unknown_as_stop(),
    ] {
        for index in slice_t_absent_indexes() {
            assert!(windows_msr_absent(index), "{index:#x}");
            for (code, name) in [(RDMSR, "rdmsr"), (WRMSR, "wrmsr")] {
                let (result, before, after) = access(&set, code, index, 0x1234_5678);
                assert_gp0_unchanged(&result, &before, &after, &format!("{name} {index:#x}"));
            }
        }
    }
}

/// The edges of the ranges and the neighbours of listed indexes stay undecided: a stop with the
/// option (M1), as before the slice. The AMD MSRs are a list, not a range.
#[test]
fn slice_t_undecided_neighbours_stay_a_stop() {
    let cells = Cells::new();
    let set = cells.windows().with_msr_windows_unknown_as_stop();
    for index in [
        0x7ffu32,
        0x900,
        0x3fff_ffff,
        0x4001_0000,
        0xc001_0000,
        0xc001_0016,
        0x3fb,
        0x62f,
        0x633,
        0x1,
        0x79,
        0x199,
        0x1d9,
    ] {
        assert!(!windows_msr_absent(index), "{index:#x}");
        for code in [RDMSR, WRMSR] {
            let (result, before, after) = access(&set, code, index, 0);
            assert!(
                matches!(exit(&result), RunExit::Unsupported { .. }),
                "{code:02x?} {index:#x}: {:?}",
                result.exit
            );
            assert_eq!(after, before);
        }
    }
}

/// S7-32 slice T, rule R3: the read-only MSRs of the Tremont set (SDM Vol. 4 Table 2-12) read their
/// value into EDX:EAX (upper halves cleared, RCX and the rest unchanged); a WRMSR is #GP(0) (R/O).
/// IA32_FEATURE_CONTROL (`0x3A`, SDM Vol. 4 Table 2-2) was added on 2026-12-17 (ADR-0013 addendum)
/// with value `1` (locked, VMX/SMX disabled) and the same read/write contract.
#[test]
fn slice_t_read_only_msrs_read_their_value_and_a_write_is_gp0() {
    let expected: [(u32, u64); 10] = [
        (0x3a, 1),
        (0x60d, 0),
        (0x3f8, 0),
        (0x3f9, 0),
        (0x632, 0),
        (0x611, 0),
        (0x619, 0),
        (0x639, 0),
        (0x641, 0),
        (0x606, 0x000a_0e08),
    ];
    let cells = Cells::new();
    for set in [
        cells.windows(),
        cells.windows().with_msr_windows_unknown_as_stop(),
    ] {
        for (index, value) in expected {
            assert_eq!(
                windows_msr_read_only_value(index),
                Some(value),
                "{index:#x}"
            );
            assert!(windows_msr_is_known(index));
            let (result, before, after) = access(&set, RDMSR, index, 0);
            assert_eq!(result.instructions_executed, 1, "{index:#x}");
            assert_eq!(after.gpr[Register::Rax as usize], value & 0xffff_ffff);
            assert_eq!(after.gpr[Register::Rdx as usize], value >> 32);
            let mut rest = after.clone();
            rest.gpr[Register::Rax as usize] = before.gpr[Register::Rax as usize];
            rest.gpr[Register::Rdx as usize] = before.gpr[Register::Rdx as usize];
            rest.rip = before.rip;
            assert_eq!(rest, before, "{index:#x}");
            // A write of any value — 0, the value read, all ones — is #GP(0) without a change.
            for written in [0, value, u64::MAX] {
                let (result, before, after) = access(&set, WRMSR, index, written);
                assert_gp0_unchanged(
                    &result,
                    &before,
                    &after,
                    &format!("wrmsr {index:#x} {written:#x}"),
                );
            }
        }
    }
}

/// S7-32 slice T, rule R1 against the profile itself: for every row every alternative of the CPUID
/// condition (SDM Table 2-2, any of) is false on `OdX8664V2Windows`. A leaf above the maximum basic
/// or extended leaf is asserted to read four zeros through the profile itself (not skipped); then
/// the masked register is 0. The x2APIC range rests on CPUID.01H:ECX[21].
#[test]
fn slice_t_every_r1_condition_is_undeclared_by_the_windows_cpuid() {
    let profile = CpuidProfile::OdX8664V2Windows;
    let max_basic = profile.query(0, 0).eax;
    let max_extended = profile.query(0x8000_0000, 0).eax;
    assert_eq!(max_basic, 0xd); // TURBO_AVX A5: leaf 0Dh (XSAVE) is the maximum basic leaf
    let mut alternatives = 0;
    for (index, condition) in WINDOWS_MSR_ABSENT_BY_CPUID {
        assert!(!condition.is_empty(), "{index:#x}: an empty condition");
        for alternative in condition.iter() {
            let result = profile.query(alternative.leaf, alternative.subleaf);
            let above_maximum = if alternative.leaf >= 0x8000_0000 {
                alternative.leaf > max_extended
            } else {
                alternative.leaf > max_basic
            };
            if above_maximum {
                assert_eq!(
                    [result.eax, result.ebx, result.ecx, result.edx],
                    [0; 4],
                    "{index:#x}: leaf {:#x} above the maximum must read zeros",
                    alternative.leaf
                );
            }
            let register =
                [result.eax, result.ebx, result.ecx, result.edx][alternative.register as usize];
            assert_eq!(
                register & alternative.mask,
                0,
                "{index:#x}: {alternative:?} is declared"
            );
            alternatives += 1;
        }
    }
    assert!(
        alternatives > WINDOWS_MSR_ABSENT_BY_CPUID.len(),
        "the «or» rows"
    );
    assert_eq!(profile.query(1, 0).ecx >> 21 & 1, 0, "x2APIC");
}

/// The two decisions never meet: no index is both absent (#GP) and modelled.
#[test]
fn slice_t_absent_and_known_are_disjoint() {
    let ranges = [
        0..0x2000u32,
        0x4000_0000..0x4001_0000,
        0xc000_0000..0xc000_2000,
        0xc001_0000..0xc001_2000,
    ];
    for range in ranges {
        for index in range {
            assert!(
                !(windows_msr_absent(index) && windows_msr_is_known(index)),
                "{index:#x}"
            );
        }
    }
}

#[test]
fn fallible_tsc_rdmsr_and_cpl3_rdtsc_are_atomic_and_honor_tsd() {
    use od_isa::execute::{
        run_with_cpl0_profile_set_and_pio_fallible_tsc, run_with_cpl3_profile_set_fallible_tsc,
    };
    struct NoPort;
    impl od_isa::PortIo for NoPort {
        type Error = ();
        fn read_u8(&mut self, _: u16) -> Result<u8, ()> {
            unreachable!()
        }
        fn write_u8(&mut self, _: u16, _: u8) -> Result<(), ()> {
            unreachable!()
        }
    }
    let cells = Cells::new();
    let set = cells.windows().with_rdtsc();
    let mut state = board_state();
    state.gpr[Register::Rcx as usize] = 0x10;
    state.gpr[Register::Rax as usize] = 123;
    state.gpr[Register::Rdx as usize] = 456;
    let before = state.clone();
    let mut calls = 0;
    let result = run_with_cpl0_profile_set_and_pio_fallible_tsc(
        &mut state,
        &mut Memory::code(&RDMSR),
        config(PrivilegeLevel::Ring0, 1),
        od_isa::INTEGER_FLAGS,
        &set,
        &mut || {
            calls += 1;
            Err(())
        },
        &mut NoPort,
        || false,
    )
    .unwrap();
    assert_eq!(result.exit, Cpl0ProfileSetExit::Run(RunExit::StopRequested));
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(state, before);
    assert_eq!(calls, 1);

    for tsd in [false, true] {
        let mut state = user_state();
        state.cr4 = Some(CR4_BASE | if tsd { 4 } else { 0 });
        let before = state.clone();
        let mut calls = 0;
        let result = run_with_cpl3_profile_set_fallible_tsc(
            &mut state,
            &mut Memory::code(&[0x0f, 0x31]),
            config(PrivilegeLevel::Ring3, 1),
            od_isa::INTEGER_FLAGS,
            &set,
            &mut || {
                calls += 1;
                Err(())
            },
            || false,
        )
        .unwrap();
        assert_eq!(
            result.exit,
            Cpl0ProfileSetExit::Run(if tsd {
                RunExit::Unsupported { opcode: 0x0f }
            } else {
                RunExit::StopRequested
            })
        );
        assert_eq!(result.instructions_executed, 0);
        assert_eq!(state, before);
        assert_eq!(calls, usize::from(!tsd));
    }
}

#[test]
fn successful_fallible_tsc_preserves_boundary_stop_polls() {
    use od_isa::execute::{
        run_with_cpl0_profile_set_and_pio_fallible_tsc, run_with_cpl3_profile_set_fallible_tsc,
    };
    struct NoPort;
    impl od_isa::PortIo for NoPort {
        type Error = std::convert::Infallible;
        fn read_u8(&mut self, _: u16) -> Result<u8, Self::Error> {
            unreachable!()
        }
        fn write_u8(&mut self, _: u16, _: u8) -> Result<(), Self::Error> {
            unreachable!()
        }
    }
    let cells = Cells::new();
    let set = cells.windows().with_rdtsc();
    for privilege in [PrivilegeLevel::Ring0, PrivilegeLevel::Ring3] {
        let mut state = if privilege == PrivilegeLevel::Ring0 {
            board_state()
        } else {
            user_state()
        };
        let mut memory = Memory::code(&[0x0f, 0x31, 0x90]);
        let mut polls = 0;
        let mut reads = 0;
        let mut source = || {
            reads += 1;
            Ok(0x1234_5678_9abc_def0)
        };
        let mut stop = || {
            polls += 1;
            false
        };
        let result = if privilege == PrivilegeLevel::Ring0 {
            run_with_cpl0_profile_set_and_pio_fallible_tsc(
                &mut state,
                &mut memory,
                config(privilege, 2),
                od_isa::INTEGER_FLAGS,
                &set,
                &mut source,
                &mut NoPort,
                &mut stop,
            )
            .unwrap()
        } else {
            run_with_cpl3_profile_set_fallible_tsc(
                &mut state,
                &mut memory,
                config(privilege, 2),
                od_isa::INTEGER_FLAGS,
                &set,
                &mut source,
                &mut stop,
            )
            .unwrap()
        };
        assert_eq!(
            result.exit,
            Cpl0ProfileSetExit::Run(RunExit::InstructionBudgetExhausted)
        );
        assert_eq!(result.instructions_executed, 2);
        assert_eq!(state.rip, RIP + 3);
        assert_eq!(state.gpr[Register::Rax as usize], 0x9abc_def0);
        assert_eq!(state.gpr[Register::Rdx as usize], 0x1234_5678);
        assert_eq!(reads, 1);
        assert_eq!(
            polls,
            if privilege == PrivilegeLevel::Ring0 {
                3
            } else {
                4
            }
        );
    }
}

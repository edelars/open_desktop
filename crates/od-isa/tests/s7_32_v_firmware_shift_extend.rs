//! S7-32 slice V: the firmware profile (`step_paged_firmware_probe`) runs shifts by CL and byte
//! extensions of registers as families, any register, as the CPL0 profile set does.
//!
//! The rules are written from the Intel SDM, Vol. 2B (SAL/SAR/SHL/SHR) and Vol. 2B (MOVSX/MOVZX):
//!
//! - `D3 /4` SHL, `/5` SHR, `/7` SAR of r32 or r64 by CL: the count is masked to 5 bits (r32) or
//!   6 bits (r64). A masked count of 0 changes no flag. Otherwise CF is the last bit shifted out,
//!   SF, ZF and PF follow the result (PF from its low byte), OF is defined only for a masked count
//!   of 1 (SHL: MSB of the result XOR CF; SHR: MSB of the operand; SAR: 0) and AF is undefined.
//! - `0F BE` MOVSX and `0F B6` MOVZX r32/r64, r8 (mod = 11): the byte source is sign- or
//!   zero-extended; no flag changes. Without REX the byte codes 4-7 are AH, CH, DH, BH; with any
//!   REX they are SPL, BPL, SIL, DIL. A dword destination is zero-extended to 64 bits.
//!
//! Each case is checked against these expectations and against the CPL0 profile set (the whole
//! state and the defined-flags mask).

use od_isa::execute::{
    self, ControlRegisterPolicy, Cpl0ProfileSet, Cpl0ProfileSetExit, PagedCpl0FirmwareBootV1,
    PagedProbeExit, RunConfig, RunExit, run_with_cpl0_profile_set,
};
use od_isa::{
    AccessContext, AccessKind, AccessOrigin, CpuActivity, GuestMemory, InstructionMode,
    LongModeState, MemoryError, OperandSize, PortIo, PrivilegeLevel, StiShadow,
};

const CODE: u64 = 0x1000;
const CR0_BASE: u64 = 0x8001_0033;
const CR4_BASE: u64 = 0x20;
const CF: u64 = 1;
const PF: u64 = 1 << 2;
const AF: u64 = 1 << 4;
const ZF: u64 = 1 << 6;
const SF: u64 = 1 << 7;
const OF: u64 = 1 << 11;
const ARITHMETIC: u64 = CF | PF | AF | ZF | SF | OF;
const RCX: usize = 1;

/// Code at `CODE`; every data access is a test failure (these forms have none).
struct Memory {
    code: Vec<u8>,
}

impl GuestMemory for Memory {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        let offset = address.wrapping_sub(CODE) as usize;
        self.code.get(offset).copied().ok_or(MemoryError::Unmapped {
            address,
            access: AccessKind::Fetch,
        })
    }

    fn read(&mut self, address: u64, _: AccessContext, _: &mut [u8]) -> Result<(), MemoryError> {
        panic!("unexpected data read at {address:#x}")
    }

    fn write(&mut self, address: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        panic!("unexpected data write at {address:#x}")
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

struct NoPorts;

impl PortIo for NoPorts {
    type Error = &'static str;

    fn read_u8(&mut self, _: u16) -> Result<u8, Self::Error> {
        panic!("unexpected port read")
    }

    fn write_u8(&mut self, _: u16, _: u8) -> Result<(), Self::Error> {
        panic!("unexpected port write")
    }
}

fn context() -> AccessContext {
    AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::Explicit,
    }
}

/// Register values: `pattern` with the register number in bits 47:40 and in bytes 0 and 1 (so
/// every low byte and every AH-BH byte differs; the sign bits 63 and 31 keep the pattern's
/// value) and CL = `count`.
fn state(pattern: u64, count: u8, rflags: u64) -> LongModeState {
    let mut state = LongModeState {
        rip: CODE,
        rflags,
        cr0: Some(CR0_BASE),
        xcr0: None,
        cr4: Some(CR4_BASE),
        activity: Some(CpuActivity::Running),
        sti_shadow: Some(StiShadow::Clear),
        ..LongModeState::default()
    };
    for (index, value) in state.gpr.iter_mut().enumerate() {
        *value = pattern ^ ((index as u64) << 40) ^ ((index as u64) * 0x0101);
    }
    state.gpr[RCX] = (state.gpr[RCX] & !0xff) | u64::from(count);
    state
}

/// One instruction through the firmware profile: the exit, retirements and defined flags.
fn firmware(state: &mut LongModeState, code: &[u8]) -> (PagedProbeExit<&'static str>, u64, u64) {
    let mut memory = Memory {
        code: code.to_vec(),
    };
    let result = execute::step_paged_firmware_probe(
        PagedCpl0FirmwareBootV1,
        state,
        &mut memory,
        &mut NoPorts,
        context(),
        od_isa::INTEGER_FLAGS,
    );
    (
        result.exit,
        result.instructions_executed,
        result.rflags_defined,
    )
}

/// One instruction through the CPL0 profile set: the exit and the defined flags.
fn cpl0_set(state: &mut LongModeState, code: &[u8]) -> (RunExit, u64) {
    let mut memory = Memory {
        code: code.to_vec(),
    };
    let set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1);
    let result = run_with_cpl0_profile_set(
        state,
        &mut memory,
        RunConfig {
            instruction_budget: 1,
            stop_rip: None,
            context: context(),
        },
        od_isa::INTEGER_FLAGS,
        &set,
        None,
        || false,
    )
    .expect("the state is inside the set");
    assert_eq!(result.instructions_executed, 1, "{code:02x?}");
    let Cpl0ProfileSetExit::Run(exit) = result.exit else {
        panic!("expected a Run exit for {code:02x?}");
    };
    (exit, result.rflags_defined)
}

fn parity_even(byte: u64) -> bool {
    (byte & 0xff).count_ones() % 2 == 0
}

#[derive(Clone, Copy, Debug)]
enum Shift {
    Shl,
    Shr,
    Sar,
}

impl Shift {
    fn extension(self) -> u8 {
        match self {
            Self::Shl => 4,
            Self::Shr => 5,
            Self::Sar => 7,
        }
    }

    /// The result, CF and OF (for a masked count of 1) by the SDM; `count` is masked, not 0.
    fn expect(self, width: u32, value: u64, count: u32) -> (u64, u64, u64) {
        let mask = if width == 64 {
            u64::MAX
        } else {
            (1 << width) - 1
        };
        let value = value & mask;
        let msb = |x: u64| (x >> (width - 1)) & 1;
        match self {
            Self::Shl => {
                let result = (value << count) & mask;
                let carry = (value >> (width - count)) & 1;
                (result, carry, msb(result) ^ carry)
            }
            Self::Shr => (value >> count, (value >> (count - 1)) & 1, msb(value)),
            Self::Sar => {
                let signed = ((value << (64 - width)) as i64) >> (64 - width);
                let result = (signed >> count) as u64 & mask;
                (result, ((signed >> (count - 1)) & 1) as u64, 0)
            }
        }
    }
}

/// `[REX] D3 /ext` with destination `register` of `width` bits; `extra_rex` adds a redundant
/// empty REX to a dword form of a low register.
fn shift_code(kind: Shift, width: u32, register: usize, extra_rex: bool) -> Vec<u8> {
    let mut rex = 0x40 | ((register as u8 >> 3) & 1);
    if width == 64 {
        rex |= 8;
    }
    let mut code = Vec::new();
    if rex != 0x40 || extra_rex {
        code.push(rex);
    }
    code.extend([0xd3, 0xc0 | (kind.extension() << 3) | (register as u8 & 7)]);
    code
}

#[test]
fn s7_32_v_firmware_shifts_by_cl_follow_the_sdm_and_the_cpl0_set_on_every_register() {
    let mut cases = 0;
    for kind in [Shift::Shl, Shift::Shr, Shift::Sar] {
        for width in [32u32, 64] {
            for raw in [
                0u8,
                1,
                (width - 1) as u8,
                width as u8,
                width as u8 + 1,
                0xff,
            ] {
                for register in 0..16 {
                    for extra_rex in [false, true] {
                        if extra_rex && (width == 64 || register >= 8) {
                            continue;
                        }
                        for pattern in [0xf0e1_d2c3_b4a5_9687u64, 0x0f1e_2d3c_4b5a_6978] {
                            for rflags in [0x2, 0x2 | ARITHMETIC] {
                                check_shift(kind, width, raw, register, extra_rex, pattern, rflags);
                                cases += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cases, 3 * 6 * (16 + 8 + 16) * 2 * 2);
}

fn check_shift(
    kind: Shift,
    width: u32,
    raw: u8,
    register: usize,
    extra_rex: bool,
    pattern: u64,
    rflags: u64,
) {
    let code = shift_code(kind, width, register, extra_rex);
    let label = format!("{code:02x?} cl={raw:#x} pattern={pattern:#x} rflags={rflags:#x}");
    let before = state(pattern, raw, rflags);
    let mut cpu = before.clone();
    let (exit, retired, defined) = firmware(&mut cpu, &code);
    assert_eq!(exit, PagedProbeExit::Retired, "{label}");
    assert_eq!(retired, 1, "{label}");
    assert_eq!(cpu.rip, CODE + code.len() as u64, "{label}");

    // The CPL0 profile set gives the same state and defined flags.
    let mut reference = before.clone();
    let (reference_exit, reference_defined) = cpl0_set(&mut reference, &code);
    assert_eq!(
        reference_exit,
        RunExit::InstructionBudgetExhausted,
        "{label}"
    );
    assert_eq!(cpu, reference, "{label}");
    assert_eq!(defined, reference_defined, "{label}");

    // Independent expectations.
    for other in (0..16).filter(|&index| index != register) {
        assert_eq!(cpu.gpr[other], before.gpr[other], "{label} r{other}");
    }
    let mask = if width == 64 {
        u64::MAX
    } else {
        u64::from(u32::MAX)
    };
    let count = u32::from(raw) & (width - 1);
    if width == 32 {
        // A dword result is zero-extended (SDM Vol. 1 §3.4.1.1); the destination is written
        // also at count 0, as in the CPL0 set.
        assert_eq!(
            cpu.gpr[register] >> 32,
            0,
            "{label}: a dword result is zero-extended"
        );
    }
    if count == 0 {
        assert_eq!(
            cpu.gpr[register] & mask,
            before.gpr[register] & mask,
            "{label}"
        );
        assert_eq!(
            cpu.rflags, before.rflags,
            "{label}: count 0 changes no flag"
        );
        assert_eq!(defined, od_isa::INTEGER_FLAGS, "{label}");
        return;
    }
    let (result, carry, overflow) = kind.expect(width, before.gpr[register], count);
    assert_eq!(cpu.gpr[register] & mask, result, "{label}");
    let mut expected = 0;
    if carry != 0 {
        expected |= CF;
    }
    if result == 0 {
        expected |= ZF;
    }
    if (result >> (width - 1)) & 1 != 0 {
        expected |= SF;
    }
    if parity_even(result) {
        expected |= PF;
    }
    if count == 1 && overflow != 0 {
        expected |= OF;
    }
    let checked = CF | ZF | SF | PF | if count == 1 { OF } else { 0 };
    assert_eq!(cpu.rflags & checked, expected, "{label}");
    assert_eq!(
        cpu.rflags & !ARITHMETIC,
        before.rflags & !ARITHMETIC,
        "{label}"
    );
    let undefined = AF | if count == 1 { 0 } else { OF };
    assert_eq!(defined, od_isa::INTEGER_FLAGS & !undefined, "{label}");
}

/// `[REX] 0F BE|B6 /r` (mod = 11): a REX byte is emitted when `rex` asks for one or W, R or B
/// is needed.
fn extend_code(signed: bool, qword: bool, dst: usize, src: usize, rex: bool) -> Vec<u8> {
    let mut code = Vec::new();
    let bits = (u8::from(qword) << 3) | ((dst as u8 >> 3) << 2) | (src as u8 >> 3);
    if rex || bits != 0 {
        code.push(0x40 | bits);
    }
    code.extend([
        0x0f,
        if signed { 0xbe } else { 0xb6 },
        0xc0 | ((dst as u8 & 7) << 3) | (src as u8 & 7),
    ]);
    code
}

#[test]
fn s7_32_v_firmware_byte_extensions_read_every_byte_register() {
    let mut cases = 0;
    for signed in [false, true] {
        for qword in [false, true] {
            for dst in 0..16usize {
                for src in 0..16usize {
                    for rex in [false, true] {
                        // Without REX only the legacy registers can be named, and a qword form
                        // needs REX.W.
                        if !rex && (qword || dst >= 8 || src >= 8) {
                            continue;
                        }
                        for pattern in [0x0123_4567_89ab_cdefu64, 0xfedc_ba98_7654_3210] {
                            check_extend(signed, qword, dst, src, rex, pattern);
                            cases += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cases, 2 * (64 + 256 + 256) * 2);
}

fn check_extend(signed: bool, qword: bool, dst: usize, src: usize, rex: bool, pattern: u64) {
    let code = extend_code(signed, qword, dst, src, rex);
    let label = format!("{code:02x?} pattern={pattern:#x}");
    let rflags = 0x2 | CF | ZF | OF;
    let before = state(pattern, 0x5a, rflags);
    let mut cpu = before.clone();
    let (exit, retired, defined) = firmware(&mut cpu, &code);
    assert_eq!(exit, PagedProbeExit::Retired, "{label}");
    assert_eq!(retired, 1, "{label}");

    let mut reference = before.clone();
    let (reference_exit, reference_defined) = cpl0_set(&mut reference, &code);
    assert_eq!(
        reference_exit,
        RunExit::InstructionBudgetExhausted,
        "{label}"
    );
    assert_eq!(cpu, reference, "{label}");
    assert_eq!(defined, reference_defined, "{label}");

    let has_rex = code[0] & 0xf0 == 0x40;
    let byte = if !has_rex && (4..8).contains(&src) {
        // AH, CH, DH, BH: bits 15:8 of RAX, RCX, RDX, RBX.
        (before.gpr[src - 4] >> 8) & 0xff
    } else {
        before.gpr[src] & 0xff
    };
    let extended = if signed {
        byte as u8 as i8 as i64 as u64
    } else {
        byte
    };
    let expected = if qword {
        extended
    } else {
        extended & u64::from(u32::MAX)
    };
    let mut after = before.clone();
    after.gpr[dst] = expected;
    after.rip = CODE + code.len() as u64;
    assert_eq!(cpu, after, "{label}");
    assert_eq!(defined, od_isa::INTEGER_FLAGS, "{label}: no flag changes");
}

#[test]
fn s7_32_v_neighbours_of_the_new_families_stay_unsupported_in_the_firmware_profile() {
    let cases: &[(&[u8], u8)] = &[
        // `/6` is refused only for D3; the C1/D1, C0 and D2 branches keep their behaviour.
        (&[0xd3, 0xf0], 0xd3),             // /6 SAL alias, not raw /4
        (&[0x48, 0xd3, 0xf0], 0xd3),       // /6 SAL alias, qword
        (&[0x41, 0xd3, 0xc5], 0xd3),       // ROL r13d, CL
        (&[0x48, 0xd3, 0xc8], 0xd3),       // ROR rax, CL
        (&[0xd3, 0xd0], 0xd3),             // RCL eax, CL
        (&[0xd3, 0xd8], 0xd3),             // RCR eax, CL
        (&[0x66, 0xd3, 0xe8], 0xd3),       // word SHR ax, CL
        (&[0xd3, 0x28], 0xd3),             // SHR dword [rax], CL
        (&[0x48, 0xd3, 0x20], 0xd3),       // SHL qword [rax], CL
        (&[0xf3, 0xd3, 0xe8], 0xd3),       // REP prefix
        (&[0xf2, 0xd3, 0xe8], 0xd3),       // REPNE prefix
        (&[0x67, 0xd3, 0xe8], 0xd3),       // address-size prefix
        (&[0x2e, 0xd3, 0xe8], 0xd3),       // segment prefix
        (&[0xf0, 0xd3, 0xe8], 0xd3),       // LOCK prefix
        (&[0xd2, 0xe9], 0xd2),             // byte SHR cl, CL
        (&[0x66, 0x0f, 0xbe, 0xc1], 0xbe), // MOVSX ax, cl
        (&[0xf3, 0x0f, 0xbe, 0xc1], 0xbe), // REP prefix
        (&[0xf2, 0x0f, 0xbe, 0xc1], 0xbe), // REPNE prefix
        (&[0x67, 0x0f, 0xbe, 0xc1], 0xbe), // address-size prefix
        (&[0x2e, 0x0f, 0xbe, 0xc1], 0xbe), // segment prefix
        (&[0xf0, 0x0f, 0xbe, 0xc1], 0xbe), // LOCK prefix
        (&[0x0f, 0xbf, 0xc1], 0xbf),       // MOVSX eax, cx
        (&[0x48, 0x0f, 0xbf, 0xc1], 0xbf), // MOVSX rax, cx
        (&[0x48, 0x0f, 0xb7, 0xc1], 0xb7), // MOVZX rax, cx
        (&[0x48, 0x0f, 0xb6, 0x00], 0xb6), // MOVZX rax, byte [rax]
        (&[0x66, 0x0f, 0xb6, 0xc1], 0xb6), // MOVZX ax, cl
    ];
    for (code, opcode) in cases {
        let before = state(0x0123_4567_89ab_cdef, 3, 0x2);
        let mut cpu = before.clone();
        let (exit, retired, defined) = firmware(&mut cpu, code);
        assert_eq!(
            exit,
            PagedProbeExit::Unsupported { opcode: *opcode },
            "{code:02x?}"
        );
        assert_eq!(retired, 0, "{code:02x?}");
        assert_eq!(defined, od_isa::INTEGER_FLAGS, "{code:02x?}");
        assert_eq!(cpu, before, "{code:02x?}");
    }
}

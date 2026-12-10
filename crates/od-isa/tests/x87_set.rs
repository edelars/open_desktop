//! Phase 2b: the x87 instructions in the FP member of the CPL0/CPL3 profile set (Long64 at CPL3 and CPL0,
//! Compat32 at CPL3), through the general decoder and `x87_exec::step` (Intel SDM Vol. 1 chapter 8, Vol. 2
//! per instruction).
//!
//! * real compiler encodings (MSVC and GCC 32-bit code: `[ebp-8]`, `[esp+8]`, `[disp32]`, FS operands),
//! * the faults and refusals, each of which leaves the state alone,
//! * the pointers FIP/FCS/FDP/FDS seen through FNSTENV,
//! * the environment and state images (28 and 108 bytes),
//! * a differential run: every D8..DF encoding of a form family on random FPU states, the decoder and the set
//!   against the pure function `x87_exec::step`.

mod cpl3_sweep;

use cpl3_sweep::{
    Cells, DATA, FS_BASE, GS_BASE, STACK_PAGE, SweepMemory, machine_cached, page_fault,
};
use od_isa::execute::{GuestFpState, RunConfig, RunExit, run_with_cpl3_profile_set};
use od_isa::state::{X87State, X87Tag};
use od_isa::x87_core::{Ext80, Tag};
use od_isa::x87_exec;
use od_isa::{
    AccessContext, AccessOrigin, ArchitecturalFault, CodeSegmentDescriptorCache,
    Cpl0ProfileSetExit, InstructionMode, LongModeState, PrivilegeLevel, Register,
};

const RIP: u64 = cpl3_sweep::RIP;
const ESP: u64 = STACK_PAGE + 0x800;
const EBP: u64 = STACK_PAGE + 0x810;
const ABSENT: u64 = 0x80_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Env {
    Compat32,
    Long64User,
    Long64Kernel,
}

const ENVS: [Env; 3] = [Env::Compat32, Env::Long64User, Env::Long64Kernel];

impl Env {
    fn mode(self) -> InstructionMode {
        match self {
            Env::Compat32 => InstructionMode::Compatibility32,
            _ => InstructionMode::Long64,
        }
    }
    fn cs(self) -> u16 {
        match self {
            Env::Compat32 => 0x23,
            Env::Long64User => 0x33,
            Env::Long64Kernel => 0x08,
        }
    }
    fn ss(self) -> u16 {
        match self {
            Env::Long64Kernel => 0x10,
            _ => 0x2b,
        }
    }
    fn user(self) -> bool {
        self != Env::Long64Kernel
    }
}

struct Fixture {
    env: Env,
    state: LongModeState,
    memory: SweepMemory,
    cells: Cells,
}

/// The FP cell after `FNINIT` with FCW 0x027F (the Windows and Linux 32-bit default: 53-bit precision, all
/// exceptions masked), the selectors known.
fn fresh_fp() -> GuestFpState {
    let mut fp = GuestFpState::initial();
    fp.x87.control_word = 0x027f;
    fp
}

fn fixture(env: Env) -> Fixture {
    let (mut state, mut memory) =
        machine_cached(if env.user() { 3 } else { 0 }, 0, cpl3_sweep::CR4);
    // The machine's adapter takes 1, 2, 4, 8 and 16-byte accesses only (review A1).
    memory.strict_access_widths = true;
    if env == Env::Compat32 {
        state.cs_selector = Some(0x23);
        state.cs_cache = Some(CodeSegmentDescriptorCache {
            base: 0,
            limit: u32::MAX,
            access: 0xfb,
            flags: 0xc,
        });
    }
    state.gpr[Register::Rsp as usize] = ESP;
    state.gpr[Register::Rbp as usize] = EBP;
    let cells = Cells::new();
    *cells.fp.borrow_mut() = fresh_fp();
    Fixture {
        env,
        state,
        memory,
        cells,
    }
}

impl Fixture {
    fn fp(&mut self) -> std::cell::RefMut<'_, GuestFpState> {
        self.cells.fp.borrow_mut()
    }
}

struct Out {
    state: LongModeState,
    memory: SweepMemory,
    cells: Cells,
    exit: RunExit,
    retired: u64,
}

impl Out {
    fn x87(&self) -> X87State {
        self.cells.fp.borrow().x87.clone()
    }
    fn bytes(&self, address: u64, len: usize) -> Vec<u8> {
        self.memory.peek(address, len).expect("mapped")
    }
    fn dword(&self, address: u64) -> u32 {
        u32::from_le_bytes(self.bytes(address, 4).try_into().unwrap())
    }
    fn word(&self, address: u64) -> u16 {
        u16::from_le_bytes(self.bytes(address, 2).try_into().unwrap())
    }
    fn st(&self, index: u8) -> [u8; 10] {
        let x87 = self.x87();
        x87.registers[usize::from((x87.top() + index) & 7)]
    }
    fn eax(&self) -> u32 {
        self.state.gpr[Register::Rax as usize] as u32
    }
}

/// Runs `budget` instructions of `code` at RIP in the environment of the fixture.
fn run(fx: Fixture, code: &[u8], budget: u64) -> Out {
    let Fixture {
        env,
        mut state,
        mut memory,
        cells,
    } = fx;
    memory.put(state.rip, code);
    let (exit, retired) = if env == Env::Long64Kernel {
        let run = cpl3_sweep::run_on_with(state, memory, cells, &[], budget, cpl3_sweep::set);
        let result = run.result.expect("admitted");
        let Cpl0ProfileSetExit::Run(exit) = result.exit else {
            panic!("the CPL0 entry ended with {:?}", result.exit);
        };
        return Out {
            state: run.state,
            memory: run.memory,
            cells: run.cells,
            exit,
            retired: result.instructions_executed,
        };
    } else {
        let set = cpl3_sweep::set(&cells);
        let context = AccessContext {
            mode: env.mode(),
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        };
        let result = run_with_cpl3_profile_set(
            &mut state,
            &mut memory,
            RunConfig {
                instruction_budget: budget,
                stop_rip: None,
                context,
            },
            od_isa::INTEGER_FLAGS,
            &set,
            None,
            || false,
        )
        .expect("admitted");
        let Cpl0ProfileSetExit::Run(exit) = result.exit else {
            panic!("the CPL3 entry returned {:?}", result.exit);
        };
        (exit, result.instructions_executed)
    };
    Out {
        state,
        memory,
        cells,
        exit,
        retired,
    }
}

fn gp0() -> RunExit {
    RunExit::Fault(ArchitecturalFault {
        vector: 13,
        error_code: Some(0),
        linear_address: None,
    })
}

fn fault(vector: u8) -> RunExit {
    RunExit::Fault(ArchitecturalFault {
        vector,
        error_code: None,
        linear_address: None,
    })
}

const BUDGET: RunExit = RunExit::InstructionBudgetExhausted;

// -------------------------------------------------------------------------------------- the values

fn ext_f64(x: f64) -> [u8; 10] {
    if x == 0.0 {
        return Ext80::zero(x.is_sign_negative()).to_bytes();
    }
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32;
    assert!(e != 0 && e != 0x7ff, "{x}");
    let frac = bits & ((1 << 52) - 1);
    Ext80::new(
        bits >> 63 != 0,
        (e - 1023 + 16383) as u16,
        (1 << 63) | (frac << 11),
    )
    .to_bytes()
}

fn put_f64(memory: &mut SweepMemory, address: u64, x: f64) {
    memory.put(address, &x.to_le_bytes());
}

fn put_i32(memory: &mut SweepMemory, address: u64, x: i32) {
    memory.put(address, &x.to_le_bytes());
}

fn tag_for(value: [u8; 10]) -> X87Tag {
    match Ext80::from_bytes(value).tag() {
        Tag::Valid => X87Tag::Valid,
        Tag::Zero => X87Tag::Zero,
        Tag::Special => X87Tag::Special,
    }
}

const ZF: u64 = 1 << 6;
const PF: u64 = 1 << 2;
const CF: u64 = 1;
const STATUS: u64 = 0x8d5;

// ----------------------------------------------------------------------------- compiler sequences

#[test]
fn the_windows_float_to_dword_sequence_with_fldz_and_fld1() {
    // `fldz; push esi; fstp dword [ebp-4]; mov eax, [ebp-4]` (D9 EE 56 D9 5D FC 8B 45 FC) and the same with FLD1.
    for env in ENVS {
        for (first, expected) in [(0xeeu8, 0u32), (0xe8, 0x3f80_0000)] {
            let mut fx = fixture(env);
            fx.memory.put(EBP - 4, &[0xaa; 4]);
            let before = fx.state.gpr[Register::Rsp as usize];
            let out = run(
                fx,
                &[0xd9, first, 0x56, 0xd9, 0x5d, 0xfc, 0x8b, 0x45, 0xfc],
                4,
            );
            assert_eq!((out.exit.clone(), out.retired), (BUDGET, 4), "{env:?}");
            assert_eq!(out.dword(EBP - 4), expected, "{env:?}");
            assert_eq!(out.eax(), expected, "{env:?}");
            let x87 = out.x87();
            assert_eq!(x87.tag_word, 0xffff, "{env:?}: the stack is empty again");
            assert_eq!(x87.status_word & 0x387f, 0, "{env:?}: TOP 0, no exception");
            assert_eq!(x87.control_word, 0x027f);
            let push = if env == Env::Compat32 { 4 } else { 8 };
            assert_eq!(out.state.gpr[Register::Rsp as usize], before - push);
            assert_eq!(out.state.rip, RIP + 9);
        }
    }
}

#[test]
fn a_double_is_computed_and_returned_in_st0_or_stored() {
    // fld qword [esp+8]; fmul qword [esp+16]; fstp qword [ebp-8]  (DD 44 24 08, DC 4C 24 10, DD 5D F8)
    for env in ENVS {
        let build = || {
            let mut fx = fixture(env);
            put_f64(&mut fx.memory, ESP + 8, 1.5);
            put_f64(&mut fx.memory, ESP + 16, 2.0);
            fx
        };
        let out = run(
            build(),
            &[
                0xdd, 0x44, 0x24, 0x08, 0xdc, 0x4c, 0x24, 0x10, 0xdd, 0x5d, 0xf8,
            ],
            3,
        );
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 3), "{env:?}");
        assert_eq!(out.bytes(EBP - 8, 8), 3.0f64.to_le_bytes(), "{env:?}");
        assert_eq!(out.x87().tag_word, 0xffff);
        // The return value of a double function stays in ST0.
        let out = run(
            build(),
            &[0xdd, 0x44, 0x24, 0x08, 0xdc, 0x4c, 0x24, 0x10],
            2,
        );
        assert_eq!(out.exit, BUDGET);
        assert_eq!(out.st(0), ext_f64(3.0), "{env:?}");
        assert_eq!(out.x87().top(), 7);
        assert_eq!(out.x87().tag(7), Some(X87Tag::Valid));
        // The operands are untouched.
        assert_eq!(out.bytes(ESP + 8, 8), 1.5f64.to_le_bytes());
    }
}

#[test]
fn ftol2_truncates_through_a_modified_control_word_and_restores_it() {
    // fld qword [ebp+8]; fnstcw [esp]; fnstcw [esp+2]; or word [esp+2], 0x0c00; fldcw [esp+2];
    // fistp qword [esp+8]; fldcw [esp]
    let code = [
        0xdd, 0x45, 0x08, // fld qword [ebp+8]
        0xd9, 0x3c, 0x24, // fnstcw [esp]
        0xd9, 0x7c, 0x24, 0x02, // fnstcw [esp+2]
        0x66, 0x81, 0x4c, 0x24, 0x02, 0x00, 0x0c, // or word [esp+2], 0x0c00
        0xd9, 0x6c, 0x24, 0x02, // fldcw [esp+2]
        0xdf, 0x7c, 0x24, 0x08, // fistp qword [esp+8]
        0xd9, 0x2c, 0x24, // fldcw [esp]
    ];
    for env in ENVS {
        for (value, expected) in [(-2.7f64, -2i64), (2.7, 2), (-0.5, 0), (123456.999, 123456)] {
            let mut fx = fixture(env);
            put_f64(&mut fx.memory, EBP + 8, value);
            let out = run(fx, &code, 7);
            assert_eq!(
                (out.exit.clone(), out.retired),
                (BUDGET, 7),
                "{env:?} {value}"
            );
            assert_eq!(
                i64::from_le_bytes(out.bytes(ESP + 8, 8).try_into().unwrap()),
                expected,
                "{env:?} {value}"
            );
            let x87 = out.x87();
            assert_eq!(
                x87.control_word, 0x027f,
                "{env:?}: the control word is restored"
            );
            assert_eq!(out.word(ESP), 0x027f);
            assert_eq!(out.word(ESP + 2), 0x0e7f);
            assert_eq!(x87.tag_word, 0xffff);
            assert_ne!(
                x87.status_word & 0x20,
                0,
                "{env:?} {value}: precision exception flag"
            );
        }
    }
}

#[test]
fn an_integer_division_through_the_fpu() {
    // fild dword [ebp-12]; fild dword [ebp-8]; fdivp st(1), st; fistp dword [ebp-16]
    for env in ENVS {
        let mut fx = fixture(env);
        put_i32(&mut fx.memory, EBP - 12, 21);
        put_i32(&mut fx.memory, EBP - 8, 3);
        let out = run(
            fx,
            &[
                0xdb, 0x45, 0xf4, 0xdb, 0x45, 0xf8, 0xde, 0xf9, 0xdb, 0x5d, 0xf0,
            ],
            4,
        );
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 4), "{env:?}");
        assert_eq!(out.dword(EBP - 16), 7, "{env:?}");
        assert_eq!(out.x87().tag_word, 0xffff);
    }
}

#[test]
fn fcomp_fnstsw_sahf_gives_the_flags_of_the_comparison() {
    // fld qword [ebp-8]; fcomp qword [ebp-16]; fnstsw ax; sahf
    let code = [0xdd, 0x45, 0xf8, 0xdc, 0x5d, 0xf0, 0xdf, 0xe0, 0x9e];
    for env in ENVS {
        for (a, b, flags) in [(1.0, 2.0, CF), (2.0, 1.0, 0), (2.0, 2.0, ZF)] {
            let mut fx = fixture(env);
            put_f64(&mut fx.memory, EBP - 8, a);
            put_f64(&mut fx.memory, EBP - 16, b);
            let out = run(fx, &code, 4);
            assert_eq!(
                (out.exit.clone(), out.retired),
                (BUDGET, 4),
                "{env:?} {a} {b}"
            );
            assert_eq!(out.state.rflags & (ZF | PF | CF), flags, "{env:?} {a} {b}");
            assert_eq!(out.x87().tag_word, 0xffff);
        }
    }
}

#[test]
fn fucomip_sets_zf_pf_cf_and_clears_of_sf_af() {
    for env in ENVS {
        // (first, second, flags): ST0 is the one loaded last.
        for (code, flags) in [
            ([0xd9, 0xee, 0xd9, 0xee], ZF), // fldz; fldz: equal
            ([0xd9, 0xee, 0xd9, 0xe8], 0),  // fldz; fld1: ST0 = 1 > ST1 = 0
            ([0xd9, 0xe8, 0xd9, 0xee], CF), // fld1; fldz: ST0 = 0 < ST1 = 1
        ] {
            let mut fx = fixture(env);
            fx.state.rflags |= STATUS;
            let mut bytes = code.to_vec();
            bytes.extend_from_slice(&[0xdf, 0xe9]); // fucomip st, st(1)
            let out = run(fx, &bytes, 3);
            assert_eq!(
                (out.exit.clone(), out.retired),
                (BUDGET, 3),
                "{env:?} {code:02x?}"
            );
            assert_eq!(out.state.rflags & STATUS, flags, "{env:?} {code:02x?}");
            let x87 = out.x87();
            assert_eq!(x87.top(), 7, "one value is left");
        }
    }
}

#[test]
fn fcmovcc_moves_on_the_condition_of_eflags() {
    for env in ENVS {
        // fld1; fldz; stc|clc; fcmovb st, st(1)
        for (flag, moved) in [(0xf9u8, true), (0xf8, false)] {
            let fx = fixture(env);
            let out = run(fx, &[0xd9, 0xe8, 0xd9, 0xee, flag, 0xda, 0xc1], 4);
            assert_eq!((out.exit.clone(), out.retired), (BUDGET, 4), "{env:?}");
            assert_eq!(
                out.st(0),
                if moved { ext_f64(1.0) } else { ext_f64(0.0) },
                "{env:?} fcmovb"
            );
        }
        // fcmovnb moves with CF clear.
        let fx = fixture(env);
        let out = run(fx, &[0xd9, 0xe8, 0xd9, 0xee, 0xf8, 0xdb, 0xc1], 4);
        assert_eq!(out.st(0), ext_f64(1.0), "{env:?} fcmovnb");
    }
}

#[test]
fn fyl2xp1_runs_at_cpl0_and_cpl3() {
    // fld1; fld qword [ebp-8]; fyl2xp1: ST0 = 1 * log2(0.25 + 1).
    for env in ENVS {
        let mut fx = fixture(env);
        put_f64(&mut fx.memory, EBP - 8, 0.25);
        let out = run(fx, &[0xd9, 0xe8, 0xdd, 0x45, 0xf8, 0xd9, 0xf9], 3);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 3), "{env:?}");
        let result = Ext80::from_bytes(out.st(0));
        // log2(1.25) = 0.32192809...: 1.2877 * 2^-2.
        assert!(!result.sign && result.significand >> 63 == 1, "{env:?}");
        assert_eq!(result.exponent, 0x3fff - 2, "{env:?}");
        assert_eq!(out.x87().top(), 7, "{env:?}: one value is left");
    }
}

// ------------------------------------------------------------------------- operand forms and prefixes

#[test]
fn disp32_sib_and_stack_operands() {
    for env in ENVS {
        // fld qword [disp32] (SIB without base and index: the form of an absolute address).
        let mut fx = fixture(env);
        put_f64(&mut fx.memory, DATA + 0x100, 6.25);
        let out = run(fx, &[0xdd, 0x04, 0x25, 0x00, 0x01, 0x50, 0x00], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        assert_eq!(out.st(0), ext_f64(6.25));
        // fld dword [eax+ecx*4+8]
        let mut fx = fixture(env);
        fx.state.gpr[Register::Rax as usize] = DATA + 0x200;
        fx.state.gpr[Register::Rcx as usize] = 3;
        fx.memory.put(DATA + 0x200 + 12 + 8, &0.5f32.to_le_bytes());
        let out = run(fx, &[0xd9, 0x44, 0x88, 0x08], 1);
        assert_eq!(out.exit, BUDGET, "{env:?}");
        assert_eq!(out.st(0), ext_f64(0.5));
    }
}

#[test]
fn an_fs_operand_reads_through_the_fs_base() {
    // fld qword fs:[eax] / [rax]
    for env in ENVS {
        let mut fx = fixture(env);
        fx.memory.map(FS_BASE, true, true);
        fx.memory.put(FS_BASE + 0x40, &7.5f64.to_le_bytes());
        fx.state.gpr[Register::Rax as usize] = 0x40;
        let out = run(fx, &[0x64, 0xdd, 0x00], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        assert_eq!(out.st(0), ext_f64(7.5), "{env:?}");
    }
}

#[test]
fn a_gs_override_fild_executes_in_long_mode() {
    for env in [Env::Long64User, Env::Long64Kernel] {
        let mut fx = fixture(env);
        fx.memory.map(GS_BASE, true, true);
        put_i32(&mut fx.memory, GS_BASE + 0x100, 12345);
        fx.state.gpr[Register::Rax as usize] = 0x100;
        let out = run(fx, &[0x65, 0xdb, 0x00], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        assert_eq!(out.st(0), ext_f64(12345.0), "{env:?}");
    }
}

#[test]
fn a_rex_prefix_without_w_is_ignored_and_rex_w_is_refused() {
    for env in [Env::Long64User, Env::Long64Kernel] {
        // 40 DB E3: fninit.
        let mut fx = fixture(env);
        fx.fp().x87.control_word = 0x0e7f;
        let out = run(fx, &[0x40, 0xdb, 0xe3], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        assert_eq!(out.x87().control_word, 0x037f);
        assert_eq!(out.state.rip, RIP + 3);
        // 41 DF E0: fnstsw ax with a REX.B byte.
        let fx = fixture(env);
        let out = run(fx, &[0x41, 0xdf, 0xe0], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        assert_eq!(out.eax() & 0xffff, 0);
        // 48 D9 E8: REX.W.
        let fx = fixture(env);
        let before = fx.cells.fp.borrow().clone();
        let out = run(fx, &[0x48, 0xd9, 0xe8], 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{env:?}: {:?}",
            out.exit
        );
        assert_eq!(*out.cells.fp.borrow(), before);
        assert_eq!(out.state.rip, RIP);
    }
}

#[test]
fn an_operand_size_prefix_on_an_environment_image_stays_unsupported() {
    // 66 D9 75 C0 (16-bit fnstenv), 66 DD 75 90 (16-bit fnsave), 66 D9 65 C0 (fldenv), 66 DD 65 90 (frstor).
    for env in ENVS {
        for code in [
            [0x66, 0xd9, 0x75, 0xc0],
            [0x66, 0xdd, 0x75, 0x90],
            [0x66, 0xd9, 0x65, 0xc0],
            [0x66, 0xdd, 0x65, 0x90],
        ] {
            let fx = fixture(env);
            let before = fx.cells.fp.borrow().clone();
            let out = run(fx, &code, 1);
            assert!(
                matches!(out.exit, RunExit::Unsupported { .. }),
                "{env:?} {code:02x?}: {:?}",
                out.exit
            );
            assert_eq!((out.retired, out.state.rip), (0, RIP));
            assert_eq!(*out.cells.fp.borrow(), before);
            assert!(out.memory.writes.is_empty());
        }
    }
}

// ------------------------------------------------------------------------------------ faults

#[test]
fn a_page_fault_on_the_operand_read_changes_nothing() {
    for env in ENVS {
        let mut fx = fixture(env);
        fx.memory.absent(ABSENT);
        fx.state.gpr[Register::Rbp as usize] = ABSENT + 8;
        let before_state = fx.state.clone();
        let before_fp = fx.cells.fp.borrow().clone();
        let out = run(fx, &[0xdd, 0x45, 0xf8], 1); // fld qword [ebp-8]
        let code = if env.user() { 4 } else { 0 };
        assert_eq!(out.exit, page_fault(code, ABSENT), "{env:?}");
        assert_eq!(out.retired, 0);
        assert_eq!(out.state, before_state, "{env:?}");
        assert_eq!(*out.cells.fp.borrow(), before_fp, "{env:?}");
    }
}

#[test]
fn a_page_fault_on_the_result_write_leaves_the_register_on_the_stack() {
    for env in ENVS {
        let mut fx = fixture(env);
        fx.memory.absent(ABSENT);
        fx.state.gpr[Register::Rbp as usize] = ABSENT + 8;
        let after_fld1 = {
            let alone = run(
                {
                    let mut other = fixture(env);
                    other.memory.absent(ABSENT);
                    other.state.gpr[Register::Rbp as usize] = ABSENT + 8;
                    other
                },
                &[0xd9, 0xe8],
                1,
            );
            alone.x87()
        };
        let out = run(fx, &[0xd9, 0xe8, 0xdd, 0x5d, 0xf8], 2); // fld1; fstp qword [ebp-8]
        let code = if env.user() { 6 } else { 2 };
        assert_eq!(out.exit, page_fault(code, ABSENT), "{env:?}");
        assert_eq!(out.retired, 1);
        assert_eq!(out.state.rip, RIP + 2, "{env:?}: RIP is at the FSTP");
        assert_eq!(out.x87(), after_fld1, "{env:?}: the FSTP did not pop");
        assert!(out.memory.writes.is_empty());
    }
}

#[test]
fn a_segment_limit_violation_is_gp0() {
    // Compat32: DS limit 0xfff, fld qword [0x500000].
    let mut fx = fixture(Env::Compat32);
    let mut ds = fx.state.ds_cache.unwrap();
    ds.limit = 0xfff;
    fx.state.ds_cache = Some(ds);
    let before_fp = fx.cells.fp.borrow().clone();
    let out = run(fx, &[0xdd, 0x04, 0x25, 0x00, 0x00, 0x50, 0x00], 1);
    assert_eq!(out.exit, gp0());
    assert_eq!(out.retired, 0);
    assert_eq!(*out.cells.fp.borrow(), before_fp);
    // An access that crosses the limit is #GP(0) too (8 bytes at 0xffc).
    let mut fx = fixture(Env::Compat32);
    let mut ds = fx.state.ds_cache.unwrap();
    ds.limit = 0xfff;
    fx.state.ds_cache = Some(ds);
    let out = run(fx, &[0xdd, 0x04, 0x25, 0xfc, 0x0f, 0x00, 0x00], 1);
    assert_eq!(out.exit, gp0());
}

#[test]
fn a_segment_the_model_does_not_know_stops_honestly() {
    // An FS operand without an FS descriptor cache (Compat32): the set does not guess a limit.
    let mut fx = fixture(Env::Compat32);
    fx.state.fs_cache = None;
    fx.state.gpr[Register::Rax as usize] = 0x40;
    let before_fp = fx.cells.fp.borrow().clone();
    let before = fx.state.clone();
    let out = run(fx, &[0x64, 0xdd, 0x00], 1);
    assert!(
        matches!(out.exit, RunExit::Unsupported { .. }),
        "{:?}",
        out.exit
    );
    assert_eq!(out.state, before);
    assert_eq!(*out.cells.fp.borrow(), before_fp);
}

#[test]
fn cr0_ts_and_em_raise_nm_and_change_nothing() {
    for env in ENVS {
        for (label, bits) in [("TS", 8u64), ("EM", 4)] {
            for code in [
                &[0xd9u8, 0xe8][..], // fld1
                &[0xd9, 0x7d, 0xfc], // fnstcw [ebp-4]
                &[0xdf, 0xe0],       // fnstsw ax
                &[0xdb, 0xe3],       // fninit
                &[0xd9, 0x75, 0xc0], // fnstenv [ebp-64]
            ] {
                let mut fx = fixture(env);
                fx.state.cr0 = Some(fx.state.cr0.unwrap() | bits);
                let before = fx.state.clone();
                let before_fp = fx.cells.fp.borrow().clone();
                let out = run(fx, code, 1);
                assert_eq!(out.exit, fault(7), "{env:?} {label} {code:02x?}");
                assert_eq!(out.retired, 0);
                assert_eq!(out.state, before);
                assert_eq!(*out.cells.fp.borrow(), before_fp);
                assert!(out.memory.writes.is_empty());
            }
        }
        // FWAIT: #NM for MP and TS, nothing for EM alone.
        let mut fx = fixture(env);
        fx.state.cr0 = Some(fx.state.cr0.unwrap() | 8);
        let out = run(fx, &[0x9b], 1);
        assert_eq!(out.exit, fault(7), "{env:?} fwait TS");
        let mut fx = fixture(env);
        fx.state.cr0 = Some(fx.state.cr0.unwrap() | 4);
        let out = run(fx, &[0x9b], 1);
        assert_eq!(
            (out.exit.clone(), out.retired),
            (BUDGET, 1),
            "{env:?} fwait EM"
        );
    }
}

#[test]
fn a_pending_exception_is_mf_before_the_operand_is_touched() {
    for env in ENVS {
        let build = || {
            let mut fx = fixture(env);
            {
                let mut fp = fx.fp();
                fp.x87.control_word = 0x027e; // IM unmasked
                fp.x87.status_word = 0x0081; // IE and ES
            }
            fx.memory.absent(ABSENT);
            fx
        };
        // A waiting form whose operand would fault is #MF, not #PF.
        let mut fx = build();
        fx.state.gpr[Register::Rbp as usize] = ABSENT + 8;
        let before_fp = fx.cells.fp.borrow().clone();
        let out = run(fx, &[0xdd, 0x45, 0xf8], 1);
        assert_eq!(out.exit, fault(16), "{env:?}");
        assert_eq!(out.retired, 0);
        assert_eq!(*out.cells.fp.borrow(), before_fp);
        // FWAIT too.
        let out = run(build(), &[0x9b], 1);
        assert_eq!(out.exit, fault(16), "{env:?} fwait");
        // The non-waiting control forms run: fnstcw [ebp-4].
        let out = run(build(), &[0xd9, 0x7d, 0xfc], 1);
        assert_eq!(
            (out.exit.clone(), out.retired),
            (BUDGET, 1),
            "{env:?} fnstcw"
        );
        assert_eq!(out.word(EBP - 4), 0x027e);
        // fnstsw ax, fnclex and fninit run as well.
        let out = run(build(), &[0xdf, 0xe0], 1);
        assert_eq!(
            (out.exit.clone(), out.eax() & 0xffff),
            (BUDGET, 0x0081),
            "{env:?} fnstsw"
        );
        let out = run(build(), &[0xdb, 0xe2], 1);
        assert_eq!(out.exit, BUDGET);
        assert_eq!(out.x87().status_word & 0x80ff, 0, "{env:?} fnclex");
    }
}

#[test]
fn an_unmasked_exception_stops_without_a_change() {
    for env in ENVS {
        let mut fx = fixture(env);
        {
            let mut fp = fx.fp();
            fp.x87.control_word = 0x027e; // IM unmasked
            fp.x87.tag_word = 0x0000; // every register valid: FLD1 overflows the stack
        }
        let before = fx.state.clone();
        let before_fp = fx.cells.fp.borrow().clone();
        let out = run(fx, &[0xd9, 0xe8], 1);
        assert!(
            matches!(out.exit, RunExit::Unsupported { .. }),
            "{env:?}: {:?}",
            out.exit
        );
        assert_eq!(out.retired, 0);
        assert_eq!(out.state, before);
        assert_eq!(*out.cells.fp.borrow(), before_fp);
    }
}

#[test]
fn a_masked_stack_overflow_pushes_the_indefinite() {
    // FILD dword [ebp-8] with ST(7) occupied (the old narrow handler refused this).
    for env in ENVS {
        let mut fx = fixture(env);
        {
            let mut fp = fx.fp();
            fp.x87.tag_word = 0x3fff; // physical register 7 (= ST(7) at TOP 0) is valid
        }
        put_i32(&mut fx.memory, EBP - 8, 5);
        let out = run(fx, &[0xdb, 0x45, 0xf8], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        let x87 = out.x87();
        assert_eq!(x87.top(), 7);
        assert_eq!(x87.status_word & 0x0241, 0x0241, "{env:?}: IE, SF and C1");
        assert_eq!(
            out.st(0),
            [0, 0, 0, 0, 0, 0, 0, 0xc0, 0xff, 0xff],
            "{env:?}: the real indefinite"
        );
    }
}

// ------------------------------------------------------------------------- pointers and images

/// The 32-bit protected-mode environment image: FCW, FSW, FTW, FIP, FCS (+ FOP), FDP, FDS.
fn env_image(out: &Out, address: u64) -> [u32; 7] {
    let mut image = [0u32; 7];
    for (index, dword) in image.iter_mut().enumerate() {
        *dword = out.dword(address + 4 * index as u64);
    }
    image
}

#[test]
fn fip_fcs_fdp_fds_are_recorded_by_the_data_instructions_and_seen_by_fnstenv() {
    for env in ENVS {
        let mut fx = fixture(env);
        put_f64(&mut fx.memory, EBP - 8, 1.0);
        // fld qword [ebp-8]; fnstenv [ebp-64]
        let out = run(fx, &[0xdd, 0x45, 0xf8, 0xd9, 0x75, 0xc0], 2);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 2), "{env:?}");
        let image = env_image(&out, EBP - 64);
        assert_eq!(image[0] & 0xffff, 0x027f);
        assert_eq!(
            image[3], RIP as u32,
            "{env:?}: FIP is the address of the FLD, not of the FNSTENV"
        );
        assert_eq!(image[4] & 0xffff, u32::from(env.cs()), "{env:?}: FCS");
        assert_eq!(image[5], (EBP - 8) as u32, "{env:?}: FDP");
        assert_eq!(
            image[6] & 0xffff,
            u32::from(env.ss()),
            "{env:?}: FDS is SS for an EBP operand"
        );
        // The pointers of the state stay those of the FLD (FNSTENV does not record its own).
        let x87 = out.x87();
        assert_eq!(x87.instruction_pointer & 0xffff_ffff, RIP & 0xffff_ffff);
        // A register-only instruction records FIP/FCS and leaves FDP/FDS.
        let mut fx = fixture(env);
        put_f64(&mut fx.memory, EBP - 8, 1.0);
        let out = run(fx, &[0xdd, 0x45, 0xf8, 0xd9, 0xe8, 0xd9, 0x75, 0xc0], 3);
        let image = env_image(&out, EBP - 64);
        assert_eq!(image[3], (RIP + 3) as u32, "{env:?}: FIP is the FLD1");
        assert_eq!(image[5], (EBP - 8) as u32, "{env:?}: FDP is kept");
    }
}

#[test]
fn the_control_forms_do_not_record_pointers() {
    for env in ENVS {
        let mut fx = fixture(env);
        {
            let mut fp = fx.fp();
            fp.x87.instruction_pointer = 0x1234;
            fp.x87.data_pointer = 0x5678;
        }
        // fnstcw [ebp-4]; fldcw [ebp-4]; fnstsw ax; fnclex; fninit is separate (it clears them)
        let out = run(
            fx,
            &[0xd9, 0x7d, 0xfc, 0xd9, 0x6d, 0xfc, 0xdf, 0xe0, 0xdb, 0xe2],
            4,
        );
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 4), "{env:?}");
        let x87 = out.x87();
        assert_eq!(
            (x87.instruction_pointer, x87.data_pointer),
            (0x1234, 0x5678),
            "{env:?}"
        );
    }
}

#[test]
fn fnstenv_fldenv_and_fnsave_frstor_round_trip_with_the_32_bit_layouts() {
    const THREE: [u8; 6] = [0xd9, 0xe8, 0xd9, 0xeb, 0xd9, 0xee]; // fld1; fldpi; fldz
    for env in ENVS {
        let pre = run(fixture(env), &THREE, 3).x87();
        assert_eq!(pre.top(), 5);
        let with = |tail: &[u8]| {
            let mut code = THREE.to_vec();
            code.extend_from_slice(tail);
            code
        };

        // FNSTENV [ebp-64]: 28 bytes; FNINIT; FLDENV [ebp-64].
        let mut fx = fixture(env);
        fx.memory.put(EBP - 64 + 28, &[0xaa; 4]); // a canary after the image
        fx.memory.put(EBP - 64 - 4, &[0xaa; 4]); // and one before it
        let out = run(fx, &with(&[0xd9, 0x75, 0xc0]), 4);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 4), "{env:?}");
        assert_eq!(
            out.bytes(EBP - 64 + 28, 4),
            [0xaa; 4],
            "{env:?}: the image is 28 bytes"
        );
        assert_eq!(out.bytes(EBP - 64 - 4, 4), [0xaa; 4], "{env:?}");
        let image = env_image(&out, EBP - 64);
        assert_eq!(image[0] as u16, pre.control_word, "{env:?}: FCW");
        assert_eq!(image[1] as u16, pre.status_word, "{env:?}: FSW");
        assert_eq!(image[2] as u16, pre.tag_word, "{env:?}: FTW");
        assert_eq!(out.x87(), pre, "{env:?}: FNSTENV does not change the state");
        let out = run(
            fixture(env),
            &with(&[0xd9, 0x75, 0xc0, 0xdb, 0xe3, 0xd9, 0x65, 0xc0]),
            6,
        );
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 6), "{env:?}");
        let restored = out.x87();
        assert_eq!(
            (
                restored.control_word,
                restored.status_word,
                restored.tag_word
            ),
            (pre.control_word, pre.status_word, pre.tag_word),
            "{env:?}: FLDENV"
        );
        assert_eq!(
            restored.instruction_pointer, pre.instruction_pointer,
            "{env:?}"
        );
        for index in 0..3usize {
            assert_eq!(
                restored.registers[(5 + index) & 7],
                pre.registers[(5 + index) & 7]
            );
        }

        // FNSAVE [ebp-112]: 108 bytes and an initialized FPU; FRSTOR [ebp-112].
        let mut fx = fixture(env);
        fx.memory.put(EBP - 112 + 108, &[0xaa; 4]);
        fx.memory.put(EBP - 112 - 4, &[0xaa; 4]);
        let out = run(fx, &with(&[0xdd, 0x75, 0x90]), 4);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 4), "{env:?}");
        assert_eq!(
            out.bytes(EBP - 112 + 108, 4),
            [0xaa; 4],
            "{env:?}: the image is 108 bytes"
        );
        assert_eq!(out.bytes(EBP - 112 - 4, 4), [0xaa; 4]);
        let image = env_image(&out, EBP - 112);
        assert_eq!(image[0] as u16, pre.control_word);
        assert_eq!(image[2] as u16, pre.tag_word);
        for index in 0..3u8 {
            let physical = usize::from((pre.top() + index) & 7);
            assert_eq!(
                out.bytes(EBP - 112 + 28 + 10 * u64::from(index), 10),
                pre.registers[physical].to_vec(),
                "{env:?}: ST({index}) of the image"
            );
        }
        let after = out.x87();
        assert_eq!(
            after.tag_word, 0xffff,
            "{env:?}: FNSAVE initializes the FPU"
        );
        assert_eq!(after.control_word, 0x037f);
        assert_eq!(after.status_word, 0);
        let out = run(
            fixture(env),
            &with(&[0xdd, 0x75, 0x90, 0xdd, 0x65, 0x90]),
            5,
        );
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 5), "{env:?}");
        assert_eq!(out.x87(), pre, "{env:?}: FRSTOR");
    }
}

#[test]
fn a_waiting_spelling_is_fwait_followed_by_the_non_waiting_form() {
    for env in ENVS {
        // 9B D9 7D FC: fwait; fnstcw [ebp-4].
        let fx = fixture(env);
        let out = run(fx, &[0x9b, 0xd9, 0x7d, 0xfc], 2);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 2), "{env:?}");
        assert_eq!(out.word(EBP - 4), 0x027f);
        assert_eq!(out.state.rip, RIP + 4);
        // With a pending exception FWAIT is #MF and the store does not happen.
        let mut fx = fixture(env);
        {
            let mut fp = fx.fp();
            fp.x87.control_word = 0x027e;
            fp.x87.status_word = 0x0081;
        }
        fx.memory.put(EBP - 4, &[0xaa; 2]);
        let out = run(fx, &[0x9b, 0xd9, 0x7d, 0xfc], 2);
        assert_eq!(out.exit, fault(16), "{env:?}");
        assert_eq!(
            (out.retired, out.state.rip),
            (0, RIP),
            "{env:?}: RIP is at the FWAIT"
        );
        assert_eq!(out.bytes(EBP - 4, 2), [0xaa; 2]);
        // 9B D9 75 C0: fwait; fnstenv [ebp-64] (two instructions).
        let fx = fixture(env);
        let out = run(fx, &[0x9b, 0xd9, 0x75, 0xc0], 2);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 2), "{env:?}");
        assert_eq!(out.dword(EBP - 64) & 0xffff, 0x027f);
    }
}

#[test]
fn the_exact_fwait_environment_spellings_stay_one_instruction() {
    // 9B D9 30 (fstenv [rax]) and 9B DD 30 (fsave [rax]) are one instruction of three bytes in 64-bit mode.
    for env in [Env::Long64User, Env::Long64Kernel] {
        for (escape, image) in [(0xd9u8, 28u64), (0xdd, 108)] {
            let mut fx = fixture(env);
            fx.state.gpr[Register::Rax as usize] = DATA + 0x100;
            fx.memory.put(DATA + 0x100 + image, &[0xaa; 4]);
            let out = run(fx, &[0x9b, escape, 0x30], 1);
            assert_eq!(
                (out.exit.clone(), out.retired),
                (BUDGET, 1),
                "{env:?} {escape:02x}"
            );
            assert_eq!(out.state.rip, RIP + 3);
            assert_eq!(out.dword(DATA + 0x100) & 0xffff, 0x027f);
            assert_eq!(out.bytes(DATA + 0x100 + image, 4), [0xaa; 4]);
        }
    }
}

// ------------------------------------------------------------------- the machine's access widths

/// The 28-byte environment image of the 32-bit protected-mode layout with FCW 0x027F and an empty tag word.
fn env_bytes() -> Vec<u8> {
    let mut image = vec![0u8; 28];
    image[..2].copy_from_slice(&0x027fu16.to_le_bytes());
    image[8..10].copy_from_slice(&0xffffu16.to_le_bytes());
    image
}

/// The forms with operands of 10, 28 and 108 bytes that the machine's adapter cannot take in one access:
/// (name, instructions before it, the instruction, bytes it loads, bytes it stores, operand length).
type WideForm = (
    &'static str,
    &'static [u8],
    &'static [u8],
    Option<Vec<u8>>,
    bool,
    usize,
);

fn wide_forms() -> Vec<WideForm> {
    let fld1: &[u8] = &[0xd9, 0xe8];
    let mut frstor_image = env_bytes();
    frstor_image.extend([0u8; 80]);
    let mut tbyte = ext_f64(2.5).to_vec();
    tbyte.truncate(10);
    vec![
        (
            "fld tbyte",
            &[],
            &[0xdb, 0x6d, 0x00],
            Some(tbyte),
            false,
            10,
        ),
        ("fstp tbyte", fld1, &[0xdb, 0x7d, 0x00], None, true, 10),
        ("fnstenv", fld1, &[0xd9, 0x75, 0x00], None, true, 28),
        (
            "fldenv",
            &[],
            &[0xd9, 0x65, 0x00],
            Some(env_bytes()),
            false,
            28,
        ),
        ("fnsave", fld1, &[0xdd, 0x75, 0x00], None, true, 108),
        (
            "frstor",
            &[],
            &[0xdd, 0x65, 0x00],
            Some(frstor_image),
            false,
            108,
        ),
        (
            "fbld",
            &[],
            &[0xdf, 0x65, 0x00],
            Some(vec![0x21, 0x43, 0x65, 0x87, 0x09, 0, 0, 0, 0, 0]),
            false,
            10,
        ),
        ("fbstp", fld1, &[0xdf, 0x75, 0x00], None, true, 10),
    ]
}

/// The set's FP member takes the wide x87 operands in pieces of at most 8 bytes: the fixture memory refuses every
/// other width (as the machine's paged adapter does), so a form that transferred its operand in one access
/// would stop here. Each form runs on an operand across a page boundary, faults on the second page with the
/// first piece possibly written and nothing else changed, and runs again to the same result as at an address
/// inside one page.
#[test]
fn the_wide_operands_cross_a_page_and_a_fault_on_the_second_page_is_retried_unchanged() {
    const LOW: u64 = ABSENT - 4;
    for env in ENVS {
        for (name, before, instruction, loads, writes, length) in wide_forms() {
            let label = format!("{env:?} {name}");
            let counted = before.len() as u64 / 2;
            let prepare = |address: u64, absent: bool| {
                let mut fx = fixture(env);
                fx.memory.map(ABSENT - 0x1000, true, true);
                fx.memory.map(ABSENT, true, true);
                if let Some(bytes) = &loads {
                    fx.memory.put(address, bytes);
                }
                if absent {
                    fx.memory.pages.get_mut(&ABSENT).expect("page").present = false;
                }
                fx.state.gpr[Register::Rbp as usize] = address;
                fx
            };
            let code = [before, instruction].concat();
            // The reference: the same instruction at an address inside one page.
            let inside = run(prepare(DATA + 0x100, false), &code, counted + 1);
            assert_eq!(inside.exit, BUDGET, "{label}: inside one page");
            // The fault on the second page: the instructions before it ran, the form changed nothing.
            let faulted = run(prepare(LOW, true), &code, counted + 1);
            let code_error = match (writes, env.user()) {
                (true, true) => 6,
                (true, false) => 2,
                (false, true) => 4,
                (false, false) => 0,
            };
            assert_eq!(faulted.exit, page_fault(code_error, ABSENT), "{label}");
            assert_eq!(faulted.retired, counted, "{label}");
            assert_eq!(
                faulted.state.rip,
                RIP + before.len() as u64,
                "{label}: RIP is at the faulting instruction"
            );
            let only_before = run(prepare(DATA + 0x100, false), before, counted.max(1));
            if counted > 0 {
                assert_eq!(faulted.x87(), only_before.x87(), "{label}: x87 state");
            } else {
                assert_eq!(faulted.x87(), fresh_fp().x87, "{label}: x87 state");
            }
            assert_eq!(faulted.state.rflags, only_before.state.rflags, "{label}");
            // The retry with the page present.
            let Out {
                state,
                mut memory,
                cells,
                ..
            } = faulted;
            memory.pages.get_mut(&ABSENT).expect("page").present = true;
            let retried = run(
                Fixture {
                    env,
                    state,
                    memory,
                    cells,
                },
                instruction,
                1,
            );
            assert_eq!(retried.exit, BUDGET, "{label}: retry");
            assert!(
                retried
                    .memory
                    .accesses
                    .iter()
                    .all(|access| matches!(access.len, 1 | 2 | 4 | 8 | 16)),
                "{label}: every access has a width of the machine's adapter"
            );
            assert!(
                retried.memory.accesses.iter().any(|access| access.len > 0),
                "{label}"
            );
            // FDP differs by the two addresses; everything else is the same.
            let (mut retried_x87, mut inside_x87) = (retried.x87(), inside.x87());
            retried_x87.data_pointer = 0;
            inside_x87.data_pointer = 0;
            assert_eq!(
                retried_x87, inside_x87,
                "{label}: x87 state after the retry"
            );
            assert_eq!(retried.state.rip, inside.state.rip, "{label}: RIP");
            assert_eq!(
                retried.bytes(LOW, length),
                inside.bytes(DATA + 0x100, length),
                "{label}: the operand across the boundary"
            );
        }
    }
}

// ---------------------------------------------------------------------------- pointers and prefixes

#[test]
fn fdp_is_the_offset_for_a_67_operand_and_an_fs_or_gs_override() {
    // `67 DD 00` (fld qword [eax]) in 64-bit mode: the address is EAX, so FDP is 32 bits wide.
    for env in [Env::Long64User, Env::Long64Kernel] {
        let mut fx = fixture(env);
        fx.state.gpr[Register::Rax as usize] = 0x1_0000_0000 | (DATA + 0x40);
        let out = run(fx, &[0x67, 0xdd, 0x00], 1);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 1), "{env:?}");
        assert_eq!(
            out.x87().data_pointer,
            DATA + 0x40,
            "{env:?}: FDP of a 67 operand"
        );
    }
    // An FS or GS operand: FDP is the offset without the base, FDS the selector of the segment register.
    for env in ENVS {
        for (prefix, base, selector) in [(0x64u8, FS_BASE, 0x53u16), (0x65, GS_BASE, 0x2b)] {
            if prefix == 0x65 && env == Env::Compat32 {
                continue;
            }
            for (opcode, modrm, label) in
                [(0xddu8, 0x00u8, "fld qword"), (0xdd, 0x08, "fisttp qword")]
            {
                let mut fx = fixture(env);
                fx.memory.map(base, true, true);
                fx.memory.put(base + 0x40, &7.5f64.to_le_bytes());
                fx.state.gpr[Register::Rax as usize] = 0x40;
                fx.state.fs_selector = if prefix == 0x64 { selector } else { 0x23 };
                fx.state.gs_selector = if prefix == 0x65 { selector } else { 0x23 };
                let code: Vec<u8> = if modrm == 0x08 {
                    vec![0xd9, 0xe8, prefix, opcode, modrm] // fld1; fisttp
                } else {
                    vec![prefix, opcode, modrm]
                };
                let steps = if modrm == 0x08 { 2 } else { 1 };
                let out = run(fx, &code, steps);
                let name = format!("{env:?} {prefix:#x} {label}");
                assert_eq!((out.exit.clone(), out.retired), (BUDGET, steps), "{name}");
                let x87 = out.x87();
                assert_eq!(x87.data_pointer, 0x40, "{name}: FDP is the offset");
                assert_eq!(x87.data_selector, Some(selector), "{name}: FDS");
                if modrm == 0x08 {
                    assert_eq!(out.bytes(base + 0x40, 8), 1u64.to_le_bytes(), "{name}");
                }
            }
        }
    }
}

#[test]
fn feni_fdisi_and_fsetpm_are_non_waiting_no_operations() {
    // DB E0 (FENI), DB E1 (FDISI), DB E4 (FSETPM): no pending-exception check, no change of any pointer, flag
    // or register (a 387 and later treat them as FNOP).
    for env in ENVS {
        for second in [0xe0u8, 0xe1, 0xe4] {
            let mut fx = fixture(env);
            {
                let mut fp = fx.fp();
                fp.x87.control_word = 0x027e;
                fp.x87.status_word = 0x0081; // IE pending and unmasked: ES set
                fp.x87.instruction_pointer = 0x1234;
                fp.x87.data_pointer = 0x5678;
            }
            let before = fx.cells.fp.borrow().clone();
            let flags = fx.state.rflags;
            let out = run(fx, &[0xdb, second], 1);
            assert_eq!(
                (out.exit.clone(), out.retired),
                (BUDGET, 1),
                "{env:?} {second:02x}"
            );
            assert_eq!(out.state.rip, RIP + 2);
            assert_eq!(out.state.rflags, flags);
            assert_eq!(*out.cells.fp.borrow(), before, "{env:?} {second:02x}");
        }
    }
}

#[test]
fn fldenv_and_frstor_replace_an_unmasked_current_control_word() {
    // The instructions replace the whole environment, so a control word with unmasked exceptions (and no
    // pending exception) is no obstacle; only the loaded image must be admitted.
    for env in ENVS {
        for (opcode, image) in [(0xd9u8, 28usize), (0xdd, 108)] {
            let mut bytes = env_bytes();
            bytes.resize(image, 0);
            let mut fx = fixture(env);
            fx.fp().x87.control_word = 0x027e;
            fx.memory.put(EBP - 128, &bytes);
            let out = run(fx, &[opcode, 0x65, 0x80], 1); // fldenv/frstor [ebp-128]
            assert_eq!(
                (out.exit.clone(), out.retired),
                (BUDGET, 1),
                "{env:?} {opcode:02x}"
            );
            assert_eq!(out.x87().control_word, 0x027f, "{env:?} {opcode:02x}");
            // An unmasked control word in the image: FLDENV loads it (since ae30bf3 the
            // general x87 step runs these forms in Long64 and Compat32; the load itself
            // raises nothing), while FRSTOR still refuses the image without a change.
            let mut bad = bytes.clone();
            bad[0] = 0x7e;
            let mut fx = fixture(env);
            fx.memory.put(EBP - 128, &bad);
            let before = fx.cells.fp.borrow().clone();
            let out = run(fx, &[opcode, 0x65, 0x80], 1);
            if opcode == 0xd9 {
                assert_eq!(
                    (out.exit.clone(), out.retired),
                    (BUDGET, 1),
                    "{env:?} {opcode:02x}"
                );
                assert_eq!(out.x87().control_word, 0x027e, "{env:?} {opcode:02x}");
            } else {
                assert!(
                    matches!(out.exit, RunExit::Unsupported { .. }),
                    "{env:?} {opcode:02x}"
                );
                assert_eq!(*out.cells.fp.borrow(), before, "{env:?} {opcode:02x}");
            }
        }
    }
}

#[test]
fn the_fwait_environment_spellings_in_compatibility_mode_are_fwait_and_the_eax_form() {
    // In 32-bit code `9B D9 30` is FWAIT and then `fnstenv [eax]` (`9B DD 30`: `fnsave [eax]`); it is one
    // three-byte instruction only in 64-bit mode (`the_exact_fwait_environment_spellings_stay_one_instruction`).
    for (escape, image) in [(0xd9u8, 28u64), (0xdd, 108)] {
        let mut fx = fixture(Env::Compat32);
        fx.state.gpr[Register::Rax as usize] = DATA + 0x100;
        fx.memory.put(DATA + 0x100 + image, &[0xaa; 4]);
        let mut probe = fixture(Env::Compat32);
        let decoded = decode_for(Env::Compat32, &mut probe.memory, &[0x9b, escape, 0x30]).unwrap();
        assert_eq!(
            (decoded.length, decoded.operation),
            (1, od_isa::long_decode::Operation::Fwait),
            "{escape:02x}"
        );
        let out = run(fx, &[0x9b, escape, 0x30], 2);
        assert_eq!((out.exit.clone(), out.retired), (BUDGET, 2), "{escape:02x}");
        assert_eq!(out.state.rip, RIP + 3);
        assert_eq!(out.dword(DATA + 0x100) & 0xffff, 0x027f);
        assert_eq!(out.bytes(DATA + 0x100 + image, 4), [0xaa; 4]);
    }
}

#[test]
fn a_segment_prefix_on_a_register_form_is_ignored_in_32_bit_code_and_refused_in_64_bit_mode() {
    // `26 DF C0` (a segment override on FFREEP ST0): a register form has no operand to select a
    // segment for. 32-bit code ignores the override (S8-24, as the processor does); 64-bit mode
    // keeps its refusal (ISSUE-810).
    for env in ENVS {
        let mut probe = fixture(env);
        let decoded = decode_for(env, &mut probe.memory, &[0x26, 0xdf, 0xc0]);
        let is_x87 = decoded.is_ok_and(|instruction| {
            matches!(
                instruction.operation,
                od_isa::long_decode::Operation::X87 { .. }
            )
        });
        assert_eq!(is_x87, matches!(env, Env::Compat32), "{env:?}");
    }
}

// ----------------------------------------------------------------------------- the differential

/// The 80-bit values of the random FPU states: zeros, ones, exact and inexact values, extremes, denormals,
/// infinities, NaNs and unnormals.
fn interesting(random: u64) -> [u8; 10] {
    let pick = random % 20;
    let sign = (random >> 8) & 1 == 1;
    let mantissa = random.rotate_left(17) | (1 << 63);
    match pick {
        0 => Ext80::zero(sign).to_bytes(),
        1 => ext_f64(if sign { -1.0 } else { 1.0 }),
        2 => ext_f64(if sign { -0.5 } else { 0.5 }),
        3 => ext_f64(if sign { -3.75 } else { 3.75 }),
        4 => ext_f64(if sign { -1e300 } else { 1e300 }),
        5 => ext_f64(if sign { -1e-300 } else { 1e-300 }),
        6 => Ext80::new(sign, 0x7ffe, mantissa).to_bytes(), // huge
        7 => Ext80::new(sign, 1, mantissa).to_bytes(),      // smallest normal range
        8 => Ext80::new(sign, 0, mantissa >> 5).to_bytes(), // denormal
        9 => Ext80::new(sign, 0x7fff, 1 << 63).to_bytes(),  // infinity
        10 => Ext80::new(sign, 0x7fff, (1 << 63) | (1 << 62) | (random >> 20)).to_bytes(), // QNaN
        11 => Ext80::new(sign, 0x7fff, (1 << 63) | 1).to_bytes(), // SNaN
        12 => Ext80::new(sign, 0x4000, mantissa >> 1).to_bytes(), // unnormal
        13 => ext_f64(if sign { -123456.789 } else { 123456.789 }),
        14 => ext_f64(if sign { -2.0 } else { 2.0 }),
        15 => ext_f64(if sign { -0.25 } else { 0.25 }),
        16 => ext_f64(if sign { -1e9 } else { 1e9 }),
        17 => ext_f64(if sign { -65536.5 } else { 65536.5 }),
        _ => {
            let mut bytes = [0u8; 10];
            for (index, byte) in bytes.iter_mut().enumerate() {
                *byte = (splitmix(random ^ index as u64) >> 24) as u8;
            }
            bytes
        }
    }
}

use cpl3_sweep::splitmix;

/// A random, internally consistent x87 state (tags follow the contents), with the FCW chosen from the usual
/// values and, now and then, with unmasked exceptions or a pending one.
fn random_state(seed: u64) -> X87State {
    let mut state = X87State::fixture_seed();
    let mut next = {
        let mut counter = 0u64;
        move || {
            counter += 1;
            splitmix(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ counter)
        }
    };
    let top = (next() % 8) as u16;
    let mut tags = 0u16;
    for physical in 0..8 {
        let random = next();
        let (bytes, tag) = if random % 3 == 0 {
            ([0u8; 10], X87Tag::Empty)
        } else {
            let bytes = interesting(random >> 4);
            (bytes, tag_for(bytes))
        };
        state.registers[physical] = bytes;
        tags |= (tag as u16) << (2 * physical);
    }
    state.tag_word = tags;
    let rounding = (next() % 4) as u16;
    let precision = [0u16, 2, 3, 2][(next() % 4) as usize];
    let mut control = 0x003f | (rounding << 10) | (precision << 8);
    if next() % 8 == 0 {
        control &= !((next() % 64) as u16); // unmask some exceptions
    }
    state.control_word = control;
    let mut status = top << 11 | ((next() % 8) as u16) << 8 & 0x0700 | ((next() % 2) as u16) << 14;
    if next() % 4 == 0 {
        status |= (next() % 64) as u16;
    }
    // ES (and B) is the OR of the unmasked exception flags, as on a processor.
    if status & 0x003f & !control != 0 {
        status |= 0x8080;
    }
    state.status_word = status;
    state.instruction_selector = Some(0);
    state.data_selector = Some(0);
    state.instruction_pointer = 0;
    state.data_pointer = 0;
    state.last_opcode = 0;
    state
}

const EBX_OFFSET: u64 = 0x8c0; // gpr_value(3) = DATA + 0x800 + 0x40 * 3

/// The decoded instruction of `code` in the mode of the environment.
fn decode_for(
    env: Env,
    memory: &mut SweepMemory,
    code: &[u8],
) -> Result<od_isa::long_decode::Instruction, od_isa::long_decode::DecodeError> {
    memory.put(RIP, code);
    od_isa::long_decode::decode(
        memory,
        RIP,
        AccessContext {
            mode: env.mode(),
            privilege: PrivilegeLevel::Ring3,
            origin: AccessOrigin::Explicit,
        },
    )
}

#[test]
fn every_x87_encoding_in_the_set_equals_the_pure_step() {
    // Opcodes D8..DF, every ModRM of the register forms and the memory forms [ebx] and [ebx+0x10] with every
    // /r, on random states and random operand bytes; in the three environments.
    let mut encodings = 0usize;
    let mut stepped = 0usize;
    let mut stops = 0usize;
    for env in ENVS {
        let mode = env.mode();
        for opcode in 0xd8u8..=0xdf {
            for modrm in 0u8..=255 {
                let (mod_bits, rm) = (modrm >> 6, modrm & 7);
                let code: Vec<u8> = match (mod_bits, rm) {
                    (3, _) => vec![opcode, modrm],
                    (0, 3) => vec![opcode, modrm],
                    (1, 3) => vec![opcode, modrm, 0x10],
                    _ => continue,
                };
                let displacement = if mod_bits == 1 { 0x10 } else { 0 };
                let address = DATA + EBX_OFFSET + displacement;
                let mut probe = fixture(env);
                let Ok(instruction) = decode_for(env, &mut probe.memory, &code) else {
                    continue;
                };
                encodings += 1;
                for variant in 0..6u64 {
                    let seed = (u64::from(opcode) << 40)
                        ^ (u64::from(modrm) << 32)
                        ^ (variant << 8)
                        ^ env as u64;
                    let before = random_state(seed);
                    let mut operand = [0u8; 10];
                    let random = splitmix(seed ^ 0x5555);
                    let bytes = match random % 3 {
                        0 => interesting(random >> 3),
                        _ => {
                            let mut raw = [0u8; 10];
                            for (index, byte) in raw.iter_mut().enumerate() {
                                *byte = (splitmix(random ^ (index as u64) << 4) >> 16) as u8;
                            }
                            raw
                        }
                    };
                    operand.copy_from_slice(&bytes);
                    let mut fx = fixture(env);
                    fx.state.rflags = 0x202 | (splitmix(seed ^ 0xf1a9) & STATUS);
                    let rflags = fx.state.rflags;
                    fx.fp().x87 = before.clone();
                    fx.memory.put(address, &operand);
                    let window_before = fx.memory.peek(address - 16, 48).expect("mapped");
                    let ds = fx.state.ds_selector;
                    let out = run(fx, &code, 1);
                    let cell_after = out.x87();

                    // The expectation: the pure function over the decoded form.
                    let Some((form, _)) =
                        od_isa::long_decode::x87_form_of(&instruction.operation, mode, rflags)
                    else {
                        // An image form (tested above) or one of the eight bounded transcendental forms (the
                        // bare step of `s2_32_x87_transcend`): no pure step here.
                        use od_isa::long_decode::Operation as Op;
                        assert!(
                            matches!(
                                instruction.operation,
                                Op::F2xm1
                                    | Op::Fyl2x
                                    | Op::Fptan
                                    | Op::Fpatan
                                    | Op::Fyl2xp1
                                    | Op::Fsincos
                                    | Op::Fsin
                                    | Op::Fcos
                            ) || od_isa::long_decode::x87_image_of(&instruction.operation, mode)
                                .is_some(),
                            "{env:?} {code:02x?}: {:?}",
                            instruction.operation
                        );
                        continue;
                    };
                    let loaded = x87_exec::memory_operand(&form)
                        .filter(|(_, access)| *access == x87_exec::X87Access::Read)
                        .map(|(memory, _)| operand[..memory.len()].to_vec());
                    let expected = x87_exec::step(&before, &form, loaded.as_deref());
                    match expected {
                        Ok(step) => {
                            stepped += 1;
                            assert_eq!(
                                (out.exit.clone(), out.retired),
                                (BUDGET, 1),
                                "{env:?} {code:02x?} {form:?} variant {variant}"
                            );
                            assert_eq!(
                                cell_after.control_word, step.state.control_word,
                                "{env:?} {code:02x?} {form:?} variant {variant}: FCW"
                            );
                            assert_eq!(
                                cell_after.status_word, step.state.status_word,
                                "{env:?} {code:02x?} {form:?} variant {variant}: FSW"
                            );
                            assert_eq!(
                                cell_after.tag_word, step.state.tag_word,
                                "{env:?} {code:02x?} {form:?} variant {variant}: FTW"
                            );
                            for physical in 0..8 {
                                if (step.state.tag_word >> (2 * physical)) & 3 != 3 {
                                    assert_eq!(
                                        cell_after.registers[physical],
                                        step.state.registers[physical],
                                        "{env:?} {code:02x?} {form:?} variant {variant}: register {physical}"
                                    );
                                }
                            }
                            if let Some(store) = step.store {
                                assert_eq!(
                                    out.bytes(address, store.as_slice().len()),
                                    store.as_slice(),
                                    "{env:?} {code:02x?} {form:?} variant {variant}: store"
                                );
                            }
                            if let Some(ax) = step.ax {
                                assert_eq!(
                                    out.eax() as u16,
                                    ax,
                                    "{env:?} {code:02x?} {form:?}: AX"
                                );
                            }
                            let flags_mask = STATUS;
                            match step.eflags {
                                Some(flags) => {
                                    let expected = (rflags & !flags_mask)
                                        | if flags.zf { ZF } else { 0 }
                                        | if flags.pf { PF } else { 0 }
                                        | if flags.cf { CF } else { 0 };
                                    assert_eq!(
                                        out.state.rflags, expected,
                                        "{env:?} {code:02x?} {form:?}: EFLAGS"
                                    );
                                }
                                None => assert_eq!(
                                    out.state.rflags, rflags,
                                    "{env:?} {code:02x?} {form:?}: EFLAGS"
                                ),
                            }
                            // RIP after the instruction.
                            assert_eq!(
                                out.state.rip,
                                RIP + code.len() as u64,
                                "{env:?} {code:02x?} {form:?}: RIP"
                            );
                            // FIP/FCS/FDP/FDS: recorded by every form but the control ones (FNINIT clears
                            // them, the others leave them alone); FDP is the offset of the operand.
                            let label = format!("{env:?} {code:02x?} {form:?} variant {variant}");
                            let records = !matches!(
                                form,
                                x87_exec::X87Form::Fninit
                                    | x87_exec::X87Form::Fnclex
                                    | x87_exec::X87Form::Fnop387
                                    | x87_exec::X87Form::Fldcw
                                    | x87_exec::X87Form::Fnstcw
                                    | x87_exec::X87Form::FnstswMem
                                    | x87_exec::X87Form::FnstswAx
                            );
                            if records {
                                assert_eq!(cell_after.instruction_pointer, RIP, "{label}: FIP");
                                assert_eq!(
                                    cell_after.instruction_selector,
                                    Some(env.cs()),
                                    "{label}: FCS"
                                );
                                if x87_exec::memory_operand(&form).is_some() {
                                    assert_eq!(cell_after.data_pointer, address, "{label}: FDP");
                                    assert_eq!(cell_after.data_selector, Some(ds), "{label}: FDS");
                                } else {
                                    assert_eq!(
                                        (before.data_pointer, before.data_selector),
                                        (cell_after.data_pointer, cell_after.data_selector),
                                        "{label}: FDP/FDS kept"
                                    );
                                }
                            } else if form != x87_exec::X87Form::Fninit {
                                assert_eq!(
                                    (
                                        before.instruction_pointer,
                                        before.instruction_selector,
                                        before.data_pointer,
                                        before.data_selector
                                    ),
                                    (
                                        cell_after.instruction_pointer,
                                        cell_after.instruction_selector,
                                        cell_after.data_pointer,
                                        cell_after.data_selector
                                    ),
                                    "{label}: the pointers are kept"
                                );
                            }
                            // The memory outside the stored bytes is untouched, and only the store was written.
                            let stored = step.store.map_or(0, |store| store.as_slice().len());
                            let mut expected_window = window_before.clone();
                            if let Some(store) = step.store {
                                expected_window[16..16 + stored].copy_from_slice(store.as_slice());
                            }
                            assert_eq!(
                                out.bytes(address - 16, 48),
                                expected_window,
                                "{label}: memory"
                            );
                            let written: usize =
                                out.memory.writes.iter().map(|(_, bytes)| bytes.len()).sum();
                            assert_eq!(written, stored, "{label}: written bytes");
                        }
                        Err(x87_exec::X87Stop::PendingException) => {
                            stops += 1;
                            assert_eq!(
                                out.exit,
                                fault(16),
                                "{env:?} {code:02x?} {form:?} variant {variant}"
                            );
                            assert_eq!(cell_after, before, "{env:?} {code:02x?}");
                        }
                        Err(x87_exec::X87Stop::Unsupported(_)) => {
                            stops += 1;
                            assert!(
                                matches!(out.exit, RunExit::Unsupported { .. }),
                                "{env:?} {code:02x?} {form:?} variant {variant}: {:?}",
                                out.exit
                            );
                            assert_eq!(cell_after, before, "{env:?} {code:02x?}");
                        }
                    }
                }
            }
        }
    }
    println!("encodings {encodings}, stepped {stepped}, stopped {stops}");
    assert!(encodings > 1500 && stepped > 5000 && stops > 100);
}

//! The tests of the pinned guest registers of generated code (`jit::PIN`): RAX..RDI, R8..R11 live
//! in host registers while generated code runs (R9 not with feature `turbo-frame-pointer`), the
//! entry trampoline loads them, every exit and every helper call stores them, a helper call loads
//! them again, and the templates read and write them in place.
//!
//! Every program runs through the general step and through the engine and is compared as
//! [`difference`] compares it (state, RAM with the accessed and dirty bits, the device's log,
//! interrupts), in both memory orders and, where the path differs by the instruction at which a
//! run ends, with every budget up to the whole call. Most tests also assert the exact final
//! registers or memory they expect, and white-box counters of the engine show that the path under
//! test (helper, device, lookup, slow exit) was taken.
//! A child module of the differential tests: it uses their machine, cases and encoder as they are.

use super::*;
use crate::turbo::{MemoryOrder, jit};

const ORDERS: [MemoryOrder; 2] = [MemoryOrder::Relaxed, MemoryOrder::Tso];

/// The high byte registers in a ModRM field without REX.
const AH: u8 = 4;
const CH: u8 = 5;
const DH: u8 = 6;
const BH: u8 = 7;

/// A value with every byte different from register to register and dirty upper halves.
fn distinct(index: usize) -> u64 {
    (index as u64 + 1).wrapping_mul(0x0123_4567_89AB_CDEF) ^ 0xF0F0_0000_0000_0000
}

/// Every register except RSP set to `distinct`; RSP at `STACK_TOP`.
fn distinct_registers(machine: &mut Machine) {
    for index in 0..16 {
        machine.state.gpr[index] = distinct(index);
    }
    machine.state.gpr[usize::from(RSP)] = STACK_TOP;
}

/// Run `program` at `CODE` (after `prepare`) through the general step and the engine in `order`
/// with the whole budget, then with every budget from 1 to what the whole call retires; the
/// outcome of the whole call, which must have run in generated code.
fn check_every_budget_at(
    name: &str,
    program: &[u8],
    prepare: &dyn Fn(&mut Machine),
    order: MemoryOrder,
) -> Outcome {
    let setup = |machine: &mut Machine| {
        machine.code(CODE, program);
        prepare(machine);
    };
    let case = |budget: u64| {
        Case::new(format!("{name} ({order:?}), budget {budget}"), 1, &setup)
            .program(program)
            .budget(budget)
            .memory_order(order)
    };
    let whole = case(100_000).check();
    assert_generated(&whole, name);
    for budget in 1..whole.retired {
        case(budget).check();
    }
    whole
}

/// [`check_every_budget_at`] in both memory orders: the outcomes (Relaxed, TSO).
fn check_every_budget(
    name: &str,
    program: &[u8],
    prepare: &dyn Fn(&mut Machine),
) -> (Outcome, Outcome) {
    (
        check_every_budget_at(name, program, prepare, MemoryOrder::Relaxed),
        check_every_budget_at(name, program, prepare, MemoryOrder::Tso),
    )
}

/// The whole call only, in both memory orders.
fn check_whole(name: &str, program: &[u8], prepare: &dyn Fn(&mut Machine)) -> (Outcome, Outcome) {
    let setup = |machine: &mut Machine| {
        machine.code(CODE, program);
        prepare(machine);
    };
    let (relaxed, tso) = Case::new(name, 1, &setup)
        .program(program)
        .check_both_orders();
    assert_generated(&relaxed, name);
    assert_generated(&tso, name);
    (relaxed, tso)
}

fn qword_at(machine: &Machine, linear: u64) -> u64 {
    // The test pages used here are identity-mapped (linear = physical in space A).
    get_qword(&machine.bus, linear)
}

/// `PUSHFQ`: the flags of the instruction before it are live and land in RAM (compared).
fn pushfq(asm: &mut Asm) {
    asm.raw(&[0x9C]);
}

/// `MOV r8, imm8` (REX: SPL..DIL and R8B..R15B).
fn mov_byte_imm(asm: &mut Asm, reg: u8, value: u8) {
    asm.raw(&[0x40 | (reg >> 3), 0xB0 + (reg & 7), value]);
}

/// `MOV r16, imm16`.
fn mov_word_imm(asm: &mut Asm, reg: u8, value: u16) {
    asm.raw(&[0x66]);
    if reg >= 8 {
        asm.raw(&[0x41]);
    }
    asm.raw(&[0xB8 + (reg & 7)]);
    asm.raw(&value.to_le_bytes());
}

/// `PUSH r64` / `POP r64`.
fn push(asm: &mut Asm, reg: u8) {
    if reg >= 8 {
        asm.raw(&[0x41]);
    }
    asm.raw(&[0x50 + (reg & 7)]);
}

fn pop(asm: &mut Asm, reg: u8) {
    if reg >= 8 {
        asm.raw(&[0x41]);
    }
    asm.raw(&[0x58 + (reg & 7)]);
}

/// The registers of the tests by class: pinned with a high byte, pinned without, unpinned.
const PINNED_HIGH: [u8; 4] = [RAX, RCX, RDX, RBX];
const PINNED_LOW: [u8; 7] = [RSI, RDI, RBP, R8, R9, R10, R11];
const UNPINNED: [u8; 4] = [R12, R13, R14, R15];

// ---- the PIN table ---------------------------------------------------------------------------------

/// A decoded `LDR/STR Xt, [Xn, #imm]` or `LDP/STP Xt, Xt2, [Xn, #imm]` (signed offset).
#[derive(Debug)]
struct PinWord {
    load: bool,
    registers: Vec<u32>,
    base: u32,
    offset: u32,
}

fn decode_pin_word(word: u32) -> PinWord {
    let rt = word & 31;
    let rn = (word >> 5) & 31;
    match word & 0xFFC0_0000 {
        // STP/LDP X, signed offset.
        0xA900_0000 | 0xA940_0000 => {
            let load = word & 0x0040_0000 != 0;
            let rt2 = (word >> 10) & 31;
            let imm7 = ((word >> 15) & 0x7F) as i32;
            let offset = ((imm7 << 25) >> 25) * 8;
            assert!(offset >= 0, "a negative pair offset {word:#x}");
            let decoded = PinWord {
                load,
                registers: vec![rt, rt2],
                base: rn,
                offset: offset as u32,
            };
            let again = if load {
                od_jit::arm64::a64::ldp(rt, rt2, rn, offset)
            } else {
                od_jit::arm64::a64::stp(rt, rt2, rn, offset)
            };
            assert_eq!(again, word, "the decoder agrees with the emitter");
            decoded
        }
        // STR/LDR X, unsigned offset.
        0xF900_0000 | 0xF940_0000 => {
            let load = word & 0x0040_0000 != 0;
            let offset = ((word >> 10) & 0xFFF) * 8;
            let again = if load {
                od_jit::arm64::a64::ldr_imm(8, rt, rn, offset)
            } else {
                od_jit::arm64::a64::str_imm(8, rt, rn, offset)
            };
            assert_eq!(again, word, "the decoder agrees with the emitter");
            PinWord {
                load,
                registers: vec![rt],
                base: rn,
                offset,
            }
        }
        _ => panic!("not a load or store of the pinned registers: {word:#010x}"),
    }
}

/// The pinned host registers are distinct and none of them is a register generated code or the
/// platform owns otherwise: x0 (helper result), x9..x24 (template temporaries, scratch x13..x17,
/// x16 the exit RIP and the call target, x18 the macOS platform register, x19..x24 the state,
/// budget, context, TLBs and definedness), x26/x27 (PF/AF), x31 (SP/XZR). The guest registers
/// RAX..RDI are always pinned, R12..R15 never; R9 (x29, the frame pointer) only without feature
/// `turbo-frame-pointer`. The words that load and store them move exactly the pinned registers
/// at their `LongModeState` offsets, pairs where the offset allows `LDP/STP`.
#[test]
fn the_pin_table_is_a_valid_host_register_assignment() {
    let mut seen = Vec::new();
    for (guest, &host) in jit::PIN.iter().enumerate() {
        if host == 0 {
            continue;
        }
        assert!(
            !(host == 0 || (9..=24).contains(&host) || host == 26 || host == 27 || host >= 31),
            "guest register {guest} pinned to reserved x{host}"
        );
        assert!(!seen.contains(&host), "x{host} pinned twice");
        seen.push(host);
    }
    for guest in [RAX, RCX, RDX, RBX, RSP, RBP, RSI, RDI] {
        assert_ne!(jit::PIN[usize::from(guest)], 0, "guest {guest} is pinned");
    }
    for guest in UNPINNED {
        assert_eq!(
            jit::PIN[usize::from(guest)],
            0,
            "guest {guest} is not pinned"
        );
    }
    if cfg!(feature = "turbo-frame-pointer") {
        assert_eq!(jit::PIN[usize::from(R9)], 0, "R9 stays in the state");
        assert!(!seen.contains(&29), "x29 stays the frame pointer");
    } else {
        assert_eq!(jit::PIN[usize::from(R9)], 29);
    }
    assert!(
        !seen.contains(&jit::EXIT_RIP),
        "the exit RIP is not a guest register"
    );
    assert_eq!(jit::EXIT_RIP, 16);

    let gpr = std::mem::offset_of!(LongModeState, gpr) as u32;
    // The offset of the engine and one beyond the reach of LDP/STP (single words only).
    for base in [gpr, 4096] {
        for load in [true, false] {
            let mut moved = Vec::new();
            for word in jit::pin_words(base, load) {
                let decoded = decode_pin_word(word);
                assert_eq!(decoded.load, load, "{decoded:?}");
                assert_eq!(decoded.base, 19, "{decoded:?}");
                if base > 504 {
                    assert_eq!(decoded.registers.len(), 1, "no pair beyond LDP/STP reach");
                }
                for (slot, &host) in decoded.registers.iter().enumerate() {
                    moved.push((host, decoded.offset + 8 * slot as u32));
                }
            }
            let mut expected: Vec<(u32, u32)> = jit::PIN
                .iter()
                .enumerate()
                .filter(|&(_, &host)| host != 0)
                .map(|(guest, &host)| (host, base + 8 * guest as u32))
                .collect();
            moved.sort_unstable();
            expected.sort_unstable();
            assert_eq!(moved, expected, "base {base}, load {load}");
        }
    }
}

/// The engine's own state offset is the one the table test above uses.
#[test]
fn the_engine_pins_at_the_gpr_offset_of_the_state() {
    let engine = TurboEngine::new(super::super::test_arena().expect("test arena")).expect("engine");
    assert_eq!(
        engine.offsets.gpr as usize,
        std::mem::offset_of!(LongModeState, gpr)
    );
}

// ---- round trips -----------------------------------------------------------------------------------

/// Sixteen distinct values go through the entry, generated code and every kind of exit and come
/// back exact: a budget exit at every instruction (every budget), the slow exits of
/// `PUSH/POP [m]` (general path), the boundary after a device store, the lookup of a `RET` and
/// the chain of a backward branch, in both memory orders. Every register is read and written in
/// generated code between the exits.
#[test]
fn sixteen_registers_round_trip_through_every_kind_of_exit() {
    let mut asm = Asm::new(CODE);
    let mut expected: Vec<u64> = (0..16).map(distinct).collect();
    expected[usize::from(RSP)] = STACK_TOP;
    // The callee runs first: xor r12, r13.
    expected[usize::from(R12)] ^= expected[usize::from(R13)];
    let call_at = asm.pc();
    asm.raw(&[0xE8, 0, 0, 0, 0]); // call function (patched below)
    let after_call = asm.pc();
    for reg in 0..16u8 {
        if reg != RSP {
            // add r64, imm8
            asm.op(&[], 8, &[0x83], 0, Rm::R(reg), &[reg + 1]);
            expected[usize::from(reg)] =
                expected[usize::from(reg)].wrapping_add(u64::from(reg) + 1);
        }
    }
    pushfq(&mut asm);
    expected[usize::from(RSP)] -= 8;
    // A device store: the run ends at the boundary after it.
    asm.enc(
        &[],
        false,
        false,
        &[0xC7],
        0,
        Rm::Abs(MMIO_LINEAR as i32 + 0x40),
        &0x1234_5678u32.to_le_bytes(),
    );
    // PUSH [m]; POP [m]: the general path (slow exits).
    asm.enc(&[], false, false, &[0xFF], 6, Rm::Abs(DATA as i32), &[]);
    asm.enc(&[], false, false, &[0x8F], 0, Rm::Abs(DATA as i32 + 8), &[]);
    // A loop: R15 = 3; again: add rax, rcx; dec r15; jnz again (the branch back is a chain).
    asm.mov_imm32(R15, 3);
    let again = asm.pc();
    asm.op(&[], 8, &[0x01], RCX, Rm::R(RAX), &[]);
    asm.op(&[], 8, &[0xFF], 1, Rm::R(R15), &[]);
    let rel = (again as i64 - (asm.pc() as i64 + 2)) as i8;
    asm.raw(&[0x75, rel as u8]);
    for _ in 0..3 {
        expected[usize::from(RAX)] =
            expected[usize::from(RAX)].wrapping_add(expected[usize::from(RCX)]);
    }
    expected[usize::from(R15)] = 0;
    for reg in 0..16u8 {
        if reg != RSP {
            // sub r64, imm8: every register once more after the exits.
            asm.op(&[], 8, &[0x83], 5, Rm::R(reg), &[0x10]);
            expected[usize::from(reg)] = expected[usize::from(reg)].wrapping_sub(0x10);
        }
    }
    asm.hlt();
    // function: xor r12, r13 (unpinned registers inside the callee); ret (a lookup).
    let function = asm.pc();
    asm.op(&[], 8, &[0x31], R13, Rm::R(R12), &[]);
    asm.raw(&[0xC3]);
    let rel = (function - after_call) as u32;
    let at = (call_at - CODE) as usize + 1;
    asm.bytes[at..at + 4].copy_from_slice(&rel.to_le_bytes());

    let prepare = |machine: &mut Machine| {
        distinct_registers(machine);
        machine.state.rflags = 2 | CF | ZF;
    };
    let (relaxed, tso) = check_every_budget("round trip", &asm.bytes, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        for index in 0..16 {
            assert_eq!(
                outcome.state.gpr[index], expected[index],
                "gpr[{index}] after the round trip"
            );
        }
        assert!(outcome.stats.lookups > 0, "{:?}", outcome.stats);
        assert!(outcome.stats.slow_exits > 0, "{:?}", outcome.stats);
        assert!(outcome.stats.mmio_accesses > 0, "{:?}", outcome.stats);
    }
}

// ---- partial registers -----------------------------------------------------------------------------

/// Byte, high byte, word and dword writes and reads of pinned and unpinned registers whose upper
/// bits are dirty: a byte or word write keeps the rest of the register, a dword write clears the
/// upper half (long mode), and reads see exactly the view (`MOVZX`, `MOV r/m, r` of a view, ALU
/// forms of every width).
#[test]
fn partial_register_writes_and_reads_keep_the_rest_of_the_register() {
    let mut asm = Asm::new(CODE);
    for reg in PINNED_HIGH
        .iter()
        .chain(&PINNED_LOW)
        .chain(&UNPINNED)
        .copied()
    {
        let other = if reg == R12 { RAX } else { R12 };
        // Writes of the low byte, word and dword by immediates, each recorded.
        mov_byte_imm(&mut asm, reg, 0x5A);
        push(&mut asm, reg);
        mov_word_imm(&mut asm, reg, 0xA55A);
        push(&mut asm, reg);
        // add r8, imm8; add r16, imm16 (flags recorded too).
        asm.op(&[], 1, &[0x80], 0, Rm::R(reg), &[0x81]);
        pushfq(&mut asm);
        asm.op(&[], 2, &[0x81], 0, Rm::R(reg), &0x8001u16.to_le_bytes());
        pushfq(&mut asm);
        push(&mut asm, reg);
        // Reads of each view into the other register, and the other way round.
        asm.op(&[], 4, &[0x0F, 0xB6], other, Rm::R(reg), &[]); // movzx e(other), r8
        push(&mut asm, other);
        asm.enc(&[], true, true, &[0x0F, 0xB6], other, Rm::R(reg), &[]);
        push(&mut asm, other);
        asm.op(&[], 8, &[0x0F, 0xBF], other, Rm::R(reg), &[]); // movsx r(other), r16
        push(&mut asm, other);
        asm.op(&[], 1, &[0x00], reg, Rm::R(other), &[]); // add other8, reg8
        asm.op(&[], 2, &[0x31], other, Rm::R(reg), &[]); // xor reg16, other16
        asm.op(&[], 1, &[0xFE], 0, Rm::R(reg), &[]); // inc r8
        asm.op(&[], 1, &[0xF6], 2, Rm::R(reg), &[]); // not r8
        pushfq(&mut asm);
        push(&mut asm, reg);
        push(&mut asm, other);
        // A dword write zero-extends; the value comes back to the low half only.
        asm.op(&[], 8, &[0x8B], other, Rm::R(reg), &[]); // dirty copy
        asm.mov_imm32(reg, 0x8765_4321);
        push(&mut asm, reg);
        asm.op(&[], 4, &[0x01], other, Rm::R(reg), &[]); // add reg32, other32
        push(&mut asm, reg);
        // Byte and word stores of the views.
        asm.op(&[], 1, &[0x88], reg, Rm::M(RSP, -0x40), &[]);
        asm.op(&[], 2, &[0x89], reg, Rm::M(RSP, -0x48), &[]);
        // Restore a dirty upper half for the next register (a qword write).
        asm.mov_imm(reg, distinct(usize::from(reg)));
    }
    // The high bytes of RAX..RBX: writes, reads, ALU forms and stores, with the low byte
    // and the upper half dirty.
    for (high, reg) in [(AH, RAX), (CH, RCX), (DH, RDX), (BH, RBX)] {
        asm.raw(&[0xB0 + high, 0xC3]); // mov high, 0xC3
        push(&mut asm, reg);
        asm.enc(&[], false, false, &[0x80], 0, Rm::R(high), &[0x7F]); // add high, 0x7F
        pushfq(&mut asm);
        push(&mut asm, reg);
        asm.enc(&[], false, false, &[0x0F, 0xB6], RSI, Rm::R(high), &[]); // movzx esi, high
        push(&mut asm, RSI);
        asm.enc(&[], false, false, &[0x0F, 0xBE], RDI, Rm::R(high), &[]); // movsx edi, high
        push(&mut asm, RDI);
        asm.enc(&[], false, false, &[0x00], high, Rm::R(0), &[]); // add al, high
        asm.enc(&[], false, false, &[0x28], 1, Rm::R(high), &[]); // sub high, cl
        pushfq(&mut asm);
        push(&mut asm, RAX);
        push(&mut asm, reg);
        asm.enc(&[], false, false, &[0x88], high, Rm::M(RSP, -0x40), &[]); // mov [rsp-0x40], high
        asm.enc(&[], false, false, &[0x8A], high, Rm::M(RSP, -0x40), &[]); // mov high, [rsp-0x40]
        push(&mut asm, reg);
    }
    asm.hlt();
    let prepare = |machine: &mut Machine| {
        distinct_registers(machine);
        machine.state.rflags = 2 | CF | AF;
    };
    let (relaxed, tso) = check_every_budget("partial registers", &asm.bytes, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(
            outcome.stats.general_steps, 1,
            "only the HLT: {:?}",
            outcome.stats
        );
    }
}

// ---- helper calls ----------------------------------------------------------------------------------

/// `MOV CR8, r64` (as in the CR8 tests).
fn mov_to_cr8(asm: &mut Asm, src: u8) {
    asm.raw(&[0x4C | (src >> 3), 0x0F, 0x22, 0xC0 | (src & 7)]);
}

/// `MOV r64, CR8`.
fn mov_from_cr8(asm: &mut Asm, dst: u8) {
    asm.raw(&[0x4C | (dst >> 3), 0x0F, 0x20, 0xC0 | (dst & 7)]);
}

/// `CMP r13, r14`: defines every arithmetic flag, changes no register.
fn define_flags(asm: &mut Asm) {
    asm.op(&[], 8, &[0x39], R14, Rm::R(R13), &[]);
}

/// REP MOVS/STOS: RCX, RSI and RDI written just before the helper are what it uses, what it
/// writes is what the code after it reads, and the flags of the CMP before it survive it (they are
/// saved in the context around the call).
#[test]
fn rep_movs_and_stos_see_the_pinned_registers_and_keep_live_flags() {
    // (prefix and opcode, element bytes, count)
    let forms: [(&[u8], u64); 5] = [
        (&[0xF3, 0xA4], 1),       // rep movsb
        (&[0xF3, 0x48, 0xA5], 8), // rep movsq
        (&[0xF3, 0xAA], 1),       // rep stosb
        (&[0xF3, 0xAB], 4),       // rep stosd
        (&[0xF3, 0x48, 0xAB], 8), // rep stosq
    ];
    for (form, element) in forms {
        for count in [0u64, 1, 7, 0x230] {
            let source = DATA + 0x100;
            // Crossing into the next page for the long counts.
            let target = DATA + 0x1F00;
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RCX, count);
            asm.mov_imm(RSI, source);
            asm.mov_imm(RDI, target);
            define_flags(&mut asm);
            asm.raw(form);
            pushfq(&mut asm);
            // Read what the helper wrote, in generated code.
            asm.op(&[], 8, &[0x8D], R8, Rm::Sib(RCX, RSI, 0, 0), &[]); // lea r8, [rcx + rsi]
            asm.op(&[], 8, &[0x8D], R9, Rm::M(RDI, 1), &[]); // lea r9, [rdi + 1]
            asm.hlt();
            let name = format!("rep {form:x?} count {count}");
            let prepare = |machine: &mut Machine| {
                distinct_registers(machine);
                machine.state.rflags = 2 | OF | SF;
            };
            let (relaxed, tso) = if count <= 7 {
                check_every_budget(&name, &asm.bytes, &prepare)
            } else {
                check_whole(&name, &asm.bytes, &prepare)
            };
            let movs = form.last() == Some(&0xA4) || form.last() == Some(&0xA5);
            for outcome in [&relaxed, &tso] {
                let state = &outcome.state;
                assert_eq!(state.gpr[usize::from(RCX)], 0, "{name}");
                assert_eq!(
                    state.gpr[usize::from(RDI)],
                    target + count * element,
                    "{name}"
                );
                let rsi = if movs {
                    source + count * element
                } else {
                    source
                };
                assert_eq!(state.gpr[usize::from(RSI)], rsi, "{name}");
                assert_eq!(state.gpr[usize::from(R8)], rsi, "{name}");
                assert_eq!(
                    state.gpr[usize::from(R9)],
                    target + count * element + 1,
                    "{name}"
                );
                if count > 1 {
                    assert!(outcome.stats.rep_calls > 0, "{name}: {:?}", outcome.stats);
                }
            }
        }
    }
}

/// REPE CMPS through its helper: the pinned RCX/RSI/RDI in and out; with a count of 0 the flags
/// before it are kept (through the context), otherwise they are the last compare's.
#[test]
fn repe_cmps_sees_the_pinned_registers_and_keeps_flags_on_a_zero_count() {
    for (count, equal_prefix) in [(0u64, 0u64), (1, 1), (16, 16), (16, 5), (0x40, 0x40)] {
        let mut asm = Asm::new(CODE);
        // Two equal buffers on the stack (written in generated code), the second one changed at
        // `equal_prefix`.
        asm.mov_imm(RSI, DATA + 0x400);
        asm.mov_imm(RDI, DATA + 0xC00);
        asm.mov_imm(RCX, count);
        define_flags(&mut asm);
        asm.raw(&[0xF3, 0xA6]); // repe cmpsb
        pushfq(&mut asm);
        push(&mut asm, RCX);
        push(&mut asm, RSI);
        push(&mut asm, RDI);
        asm.hlt();
        let name = format!("repe cmpsb count {count} equal {equal_prefix}");
        let prepare = |machine: &mut Machine| {
            distinct_registers(machine);
            let mut bytes: Vec<u8> = (0..0x40u8).map(|i| i.wrapping_mul(7)).collect();
            put(&machine.bus, DATA + 0x400, &bytes);
            if (equal_prefix as usize) < bytes.len() {
                bytes[equal_prefix as usize] ^= 0x80;
            }
            put(&machine.bus, DATA + 0xC00, &bytes);
            machine.state.rflags = 2 | CF | PF;
        };
        let (relaxed, tso) = check_every_budget(&name, &asm.bytes, &prepare);
        let compared = count.min(equal_prefix + 1);
        for outcome in [&relaxed, &tso] {
            let state = &outcome.state;
            assert_eq!(state.gpr[usize::from(RCX)], count - compared, "{name}");
            assert_eq!(
                state.gpr[usize::from(RSI)],
                DATA + 0x400 + compared,
                "{name}"
            );
            assert_eq!(
                state.gpr[usize::from(RDI)],
                DATA + 0xC00 + compared,
                "{name}"
            );
            if count > 0 {
                assert!(outcome.stats.cmps_calls > 0, "{name}: {:?}", outcome.stats);
            }
        }
    }
}

/// REPE SCAS through its helper: the pinned RCX/RDI in and out; with a count of 0 the flags before
/// it are kept (through the context), otherwise they are the last compare's, and the helper counts
/// the execution (`scas_calls`).
#[test]
fn repe_scas_sees_the_pinned_registers_and_keeps_flags_on_a_zero_count() {
    for (count, equal) in [(0u64, false), (1, true), (16, true), (16, false)] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, DATA + 0x400);
        asm.mov_imm(RCX, count);
        asm.mov_imm(RAX, if equal { 0 } else { 1 });
        asm.raw(&[0xF3, 0xAE]); // repe scasb
        asm.hlt();
        let name = format!("repe scasb count {count} equal {equal}");
        let prepare = |machine: &mut Machine| {
            distinct_registers(machine);
            put(&machine.bus, DATA + 0x400, &[0u8; 0x40]);
            machine.state.rflags = 2 | CF | PF;
        };
        let (relaxed, tso) = check_every_budget(&name, &asm.bytes, &prepare);
        let compared = count.min(if equal { count } else { 1 });
        for outcome in [&relaxed, &tso] {
            let state = &outcome.state;
            assert_eq!(state.gpr[usize::from(RCX)], count - compared, "{name}");
            assert_eq!(
                state.gpr[usize::from(RDI)],
                DATA + 0x400 + compared,
                "{name}"
            );
            if count == 0 {
                // Nothing ran: CF and PF are those of the seed.
                assert_eq!(state.rflags & (CF | PF), CF | PF, "{name}");
                assert_eq!(state.rflags & ZF, 0, "{name}");
            } else {
                // The last compare: 0 - 0 (equal) or 1 - 0 clears CF and sets ZF only in the
                // first case.
                assert_eq!(state.rflags & CF, 0, "{name}");
                assert_eq!(state.rflags & ZF != 0, equal, "{name}");
                assert!(outcome.stats.scas_calls > 0, "{name}: {:?}", outcome.stats);
            }
        }
    }
}

/// RDTSC through its helper (with and without the fast transition between quanta): RAX and RDX
/// written by the helper are what the code after it reads; the flags before it survive it.
#[test]
fn rdtsc_writes_the_pinned_rax_and_rdx_and_keeps_live_flags() {
    for fast in [false, true] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, distinct(9));
        asm.mov_imm(RDX, distinct(10));
        define_flags(&mut asm);
        asm.raw(&[0x0F, 0x31]);
        pushfq(&mut asm);
        push(&mut asm, RAX);
        push(&mut asm, RDX);
        asm.op(&[], 8, &[0x8D], R8, Rm::Sib(RAX, RDX, 0, 0), &[]); // lea r8, [rax + rdx]
        asm.raw(&[0x0F, 0x31]);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(R8), &[]); // add r8, rax
        pushfq(&mut asm);
        asm.hlt();
        let prepare = |machine: &mut Machine| {
            distinct_registers(machine);
            machine.fast_quantum = fast;
        };
        let name = format!("rdtsc fast {fast}");
        let (relaxed, tso) = check_every_budget(&name, &asm.bytes, &prepare);
        for outcome in [&relaxed, &tso] {
            assert!(outcome.stats.rdtsc_calls > 0, "{name}: {:?}", outcome.stats);
            assert_eq!(outcome.state.gpr[usize::from(RAX)] >> 32, 0, "{name}");
            assert_eq!(outcome.state.gpr[usize::from(RDX)] >> 32, 0, "{name}");
        }
    }
}

/// DIV and IDIV through their helper: RDX:RAX written just before, the divisor in a pinned
/// register, an unpinned one, RAX itself or memory, 64 and 32 bits; the quotient and remainder the
/// helper writes are what the code after it reads.
#[test]
fn div_and_idiv_see_and_write_the_pinned_rax_and_rdx() {
    let divisors: [(&str, Rm); 4] = [
        ("rcx", Rm::R(RCX)),
        ("r12", Rm::R(R12)),
        ("rax", Rm::R(RAX)),
        ("[rbx]", Rm::M(RBX, 0x18)),
    ];
    for (name, divisor) in divisors {
        for size in [4u8, 8] {
            for ext in [6u8, 7] {
                let mut asm = Asm::new(CODE);
                asm.mov_imm(RAX, 0xFEDC_BA98_7654_3210);
                asm.mov_imm(RDX, 0x0000_0000_0000_0123);
                asm.mov_imm(RCX, 0x0000_7000_0000_1234);
                asm.mov_imm(R12, 0xFFFF_FFFF_FFFF_FF3D);
                asm.op(&[], size, &[0xF7], ext, divisor, &[]);
                push(&mut asm, RAX);
                push(&mut asm, RDX);
                asm.op(&[], 8, &[0x8D], R8, Rm::Sib(RAX, RDX, 0, 0), &[]); // lea r8, [rax + rdx]
                asm.hlt();
                let label = format!(
                    "{} {name} size {size}",
                    if ext == 6 { "div" } else { "idiv" }
                );
                let prepare = |machine: &mut Machine| {
                    distinct_registers(machine);
                    machine.state.gpr[usize::from(RBX)] = DATA_PTR;
                    put_qword(&machine.bus, DATA_PTR + 0x18, 0x0000_0001_0000_0007);
                };
                // Division by RAX in 32 bits and the signed forms may fault (#DE): the
                // comparison then covers the precise state at the fault.
                let (relaxed, tso) = check_every_budget(&label, &asm.bytes, &prepare);
                if size == 8 && ext == 6 && name == "rcx" {
                    let dividend = (0x123u128 << 64) | 0xFEDC_BA98_7654_3210u128;
                    let divisor = 0x0000_7000_0000_1234u128;
                    for outcome in [&relaxed, &tso] {
                        assert_eq!(
                            outcome.state.gpr[usize::from(RAX)],
                            (dividend / divisor) as u64
                        );
                        assert_eq!(
                            outcome.state.gpr[usize::from(RDX)],
                            (dividend % divisor) as u64
                        );
                    }
                }
            }
        }
    }
}

/// `MOV CR8` through its helper (a TPR change): the pinned or unpinned source written just before
/// is the value it sees; the flags before it survive it; RAX..RDX written around it stay.
#[test]
fn mov_cr8_sees_the_pinned_source_and_keeps_live_flags() {
    let mut asm = Asm::new(CODE);
    for (src, value) in [(RCX, 5u32), (R12, 9), (RAX, 2), (R9, 14), (RDX, 0)] {
        asm.mov_imm32(src, value);
        define_flags(&mut asm);
        mov_to_cr8(&mut asm, src);
        pushfq(&mut asm);
        mov_from_cr8(&mut asm, RSI);
        push(&mut asm, RSI);
        push(&mut asm, src);
    }
    asm.hlt();
    let prepare = |machine: &mut Machine| {
        distinct_registers(machine);
        machine.state.rflags = 2 | CF;
        machine.idt();
        machine.sse(1);
        machine.cr8(0x30, &[]);
    };
    let (relaxed, tso) = check_every_budget("mov cr8", &asm.bytes, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.state.gpr[usize::from(RSI)], 0);
        assert_eq!(
            outcome
                .turbo
                .lapic
                .as_ref()
                .expect("the CR8 machine")
                .local()
                .tpr,
            0
        );
    }
}

/// STI through its helper: registers written before it are seen after the boundary it ends at,
/// and the flags before it survive it.
#[test]
fn sti_keeps_the_pinned_registers_and_live_flags() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RCX, distinct(20));
    asm.mov_imm(R8, distinct(21));
    define_flags(&mut asm);
    asm.raw(&[0xFB, 0x90]); // sti; nop (its shadow)
    pushfq(&mut asm);
    asm.op(&[], 8, &[0x01], RCX, Rm::R(R8), &[]); // add r8, rcx
    asm.raw(&[0xFA]); // cli
    define_flags(&mut asm);
    asm.raw(&[0xFB, 0x90]);
    push(&mut asm, R8);
    pushfq(&mut asm);
    asm.hlt();
    let prepare = |machine: &mut Machine| {
        distinct_registers(machine);
        machine.state.rflags = 2 | ZF;
    };
    let (relaxed, tso) = check_every_budget("sti", &asm.bytes, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(
            outcome.state.gpr[usize::from(R8)],
            distinct(21).wrapping_add(distinct(20))
        );
        assert_ne!(outcome.state.rflags & IF, 0);
    }
}

// ---- the memory helper and devices -------------------------------------------------------------------

/// The linear address of slot `k` of 8 KiB in the 2 MiB page (RBP's page), over RAM.
fn slot(k: u64) -> u64 {
    BIG + BIG_DATA - 0x1_0000 + k * 0x2000
}

/// The RAM bytes at linear `linear` of the 2 MiB page, as a machine of seed 1 has them before a run.
fn initial_bytes(linear: u64, len: usize) -> Vec<u8> {
    let machine = Machine::new(1);
    let mut bytes = vec![0u8; len];
    machine
        .bus
        .physical_memory()
        .load_bytes(at(linear - BIG), &mut bytes)
        .unwrap();
    bytes
}

fn turbo_bytes(outcome: &Outcome, linear: u64, len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    outcome
        .turbo
        .bus
        .physical_memory()
        .load_bytes(at(linear - BIG), &mut bytes)
        .unwrap();
    bytes
}

/// Stores through the memory helper (a store across a page and the first store into a page, both
/// a TLB miss) whose value is in RAX, RCX, RDX or RBX — x1..x4, the registers the helper call
/// passes its arguments in — of 1, 2, 4 and 8 bytes with dirty bits above the stored size: exactly
/// the stored bytes reach memory, the byte after them is unchanged, and the registers are intact.
#[test]
fn helper_stores_from_rax_rcx_rdx_rbx_write_exactly_the_stored_bytes() {
    let mut asm = Asm::new(CODE);
    let mut stores = Vec::new();
    let mut k = 0;
    for reg in [RAX, RCX, RDX, RBX] {
        for size in [1u8, 2, 4, 8] {
            let linear = if size == 1 {
                slot(k) + 0x10
            } else {
                slot(k) + 0x1000 - u64::from(size) + 1
            };
            asm.op(
                &[],
                size,
                &[wide(0x88, size)],
                reg,
                Rm::Abs(linear as i32),
                &[],
            );
            stores.push((linear, usize::from(size), distinct(usize::from(reg))));
            k += 1;
        }
    }
    // The high byte of RAX (through a temporary).
    let linear = slot(k) + 0x20;
    asm.enc(&[], false, false, &[0x88], AH, Rm::Abs(linear as i32), &[]);
    stores.push((linear, 1, distinct(usize::from(RAX)) >> 8));
    asm.hlt();
    let (relaxed, tso) = check_every_budget("helper stores", &asm.bytes, &distinct_registers);
    for outcome in [&relaxed, &tso] {
        for &(linear, size, value) in &stores {
            assert_eq!(
                turbo_bytes(outcome, linear, size),
                value.to_le_bytes()[..size].to_vec(),
                "the stored bytes at {linear:#x}"
            );
            assert_eq!(
                turbo_bytes(outcome, linear + size as u64, 1),
                initial_bytes(linear + size as u64, 1),
                "the byte after the store at {linear:#x}"
            );
        }
        for reg in [RAX, RCX, RDX, RBX] {
            assert_eq!(
                outcome.state.gpr[usize::from(reg)],
                distinct(usize::from(reg))
            );
        }
        assert!(
            outcome.stats.helper_writes >= stores.len() as u64,
            "{:?}",
            outcome.stats
        );
    }
}

/// Loads through the memory helper straight into pinned destinations (and an unpinned one, a
/// partial one and `POP`): the values are exactly the memory's, zero- or sign-extended as the form
/// says.
#[test]
fn helper_loads_go_straight_into_pinned_destinations() {
    let cross = |k: u64, size: u64| slot(k) + 0x1000 - size + 1;
    let le = |bytes: Vec<u8>| {
        let mut word = [0u8; 8];
        word[..bytes.len()].copy_from_slice(&bytes);
        u64::from_le_bytes(word)
    };
    let mut asm = Asm::new(CODE);
    let mut expected: Vec<(u8, u64)> = Vec::new();
    // mov rax, [cross 8]
    asm.op(&[], 8, &[0x8B], RAX, Rm::Abs(cross(0, 8) as i32), &[]);
    expected.push((RAX, le(initial_bytes(cross(0, 8), 8))));
    // mov ecx, [cross 4]: zero-extended.
    asm.op(&[], 4, &[0x8B], RCX, Rm::Abs(cross(1, 4) as i32), &[]);
    expected.push((RCX, le(initial_bytes(cross(1, 4), 4))));
    // mov dx, [cross 2]: the rest of RDX stays.
    asm.op(&[], 2, &[0x8B], RDX, Rm::Abs(cross(2, 2) as i32), &[]);
    let rdx = distinct(usize::from(RDX)) & !0xFFFF | le(initial_bytes(cross(2, 2), 2));
    expected.push((RDX, rdx));
    // movzx esi, word [cross 2]
    asm.op(&[], 4, &[0x0F, 0xB7], RSI, Rm::Abs(cross(3, 2) as i32), &[]);
    expected.push((RSI, le(initial_bytes(cross(3, 2), 2))));
    // movzx rdi, byte [new page]
    asm.op(
        &[],
        8,
        &[0x0F, 0xB6],
        RDI,
        Rm::Abs(slot(4) as i32 + 0x33),
        &[],
    );
    expected.push((RDI, le(initial_bytes(slot(4) + 0x33, 1))));
    // movsx r8, word [cross 2]
    asm.op(&[], 8, &[0x0F, 0xBF], R8, Rm::Abs(cross(5, 2) as i32), &[]);
    expected.push((
        R8,
        le(initial_bytes(cross(5, 2), 2)) as u16 as i16 as i64 as u64,
    ));
    // movsxd r9, dword [cross 4]
    asm.op(&[], 8, &[0x63], R9, Rm::Abs(cross(6, 4) as i32), &[]);
    expected.push((
        R9,
        le(initial_bytes(cross(6, 4), 4)) as u32 as i32 as i64 as u64,
    ));
    // mov r12, [cross 8]: unpinned.
    asm.op(&[], 8, &[0x8B], R12, Rm::Abs(cross(7, 8) as i32), &[]);
    expected.push((R12, le(initial_bytes(cross(7, 8), 8))));
    // pop r10 from a stack across a page: mov rsp, cross; pop r10; mov rsp, STACK_TOP.
    asm.mov_imm(RSP, cross(8, 8));
    pop(&mut asm, R10);
    asm.mov_imm(RSP, STACK_TOP);
    expected.push((R10, le(initial_bytes(cross(8, 8), 8))));
    asm.hlt();
    let (relaxed, tso) = check_every_budget("helper loads", &asm.bytes, &distinct_registers);
    for outcome in [&relaxed, &tso] {
        for &(reg, value) in &expected {
            assert_eq!(outcome.state.gpr[usize::from(reg)], value, "register {reg}");
        }
        assert!(
            outcome.stats.helper_reads >= expected.len() as u64,
            "{:?}",
            outcome.stats
        );
    }
}

/// Device loads straight into pinned registers (the `Direct` and sign-extending tails), into an
/// unpinned and a partial one, and device stores from pinned registers with dirty upper bits (the
/// device gets exactly the stored bytes); every access ends the run at the boundary after it.
#[test]
fn device_loads_into_and_stores_from_pinned_registers() {
    let device = |offset: u64, len: usize| {
        let mut word = [0u8; 8];
        for (i, byte) in word[..len].iter_mut().enumerate() {
            let i = offset as usize + i;
            *byte = (i.wrapping_mul(0x3B) ^ (i >> 3)) as u8;
        }
        u64::from_le_bytes(word)
    };
    let mmio = |offset: u64| Rm::Abs((MMIO_LINEAR + offset) as i32);
    let mut asm = Asm::new(CODE);
    asm.op(&[], 4, &[0x8B], RAX, mmio(0x10), &[]); // mov eax, [dev]
    asm.op(&[], 8, &[0x8B], RCX, mmio(0x18), &[]); // mov rcx, [dev]
    asm.op(&[], 4, &[0x0F, 0xB6], RDX, mmio(0x21), &[]); // movzx edx, byte [dev]
    asm.op(&[], 8, &[0x0F, 0xBF], RBX, mmio(0x22), &[]); // movsx rbx, word [dev]
    asm.op(&[], 4, &[0x8B], R12, mmio(0x24), &[]); // mov r12d, [dev]
    asm.op(&[], 2, &[0x8B], RSI, mmio(0x28), &[]); // mov si, [dev]
    asm.op(&[], 1, &[0x88], RDI, mmio(0x40), &[]); // mov [dev], dil
    asm.op(&[], 2, &[0x89], R8, mmio(0x48), &[]); // mov [dev], r8w
    asm.op(&[], 4, &[0x89], R9, mmio(0x50), &[]); // mov [dev], r9d
    asm.op(&[], 8, &[0x89], R10, mmio(0x58), &[]); // mov [dev], r10
    asm.enc(&[], false, false, &[0x88], AH, mmio(0x60), &[]); // mov [dev], ah
    asm.hlt();
    let (relaxed, tso) = check_every_budget("device accesses", &asm.bytes, &distinct_registers);
    let rax = device(0x10, 4);
    for outcome in [&relaxed, &tso] {
        let gpr = &outcome.state.gpr;
        assert_eq!(gpr[usize::from(RAX)], rax);
        assert_eq!(gpr[usize::from(RCX)], device(0x18, 8));
        assert_eq!(gpr[usize::from(RDX)], device(0x21, 1));
        assert_eq!(
            gpr[usize::from(RBX)],
            device(0x22, 2) as u16 as i16 as i64 as u64
        );
        assert_eq!(gpr[usize::from(R12)], device(0x24, 4));
        assert_eq!(
            gpr[usize::from(RSI)],
            distinct(usize::from(RSI)) & !0xFFFF | device(0x28, 2)
        );
        let log = outcome.turbo.mmio.lock().unwrap().log.clone();
        let stores: Vec<_> = log.iter().filter(|entry| entry.0).copied().collect();
        assert_eq!(
            stores,
            vec![
                (true, 0x40, 1, distinct(usize::from(RDI)) & 0xFF),
                (true, 0x48, 2, distinct(usize::from(R8)) & 0xFFFF),
                (true, 0x50, 4, distinct(usize::from(R9)) & 0xFFFF_FFFF),
                (true, 0x58, 8, distinct(usize::from(R10))),
                (true, 0x60, 1, (rax >> 8) & 0xFF),
            ]
        );
        assert!(outcome.stats.mmio_accesses >= 11, "{:?}", outcome.stats);
    }
}

// ---- precise state on a fault ------------------------------------------------------------------------

/// A faulting access in generated code (through the memory helper: the page is not present)
/// leaves every register, the flags and RIP as they were after the instruction before it: no
/// pinned destination, RSP or RBP is written before the access that faults. The machine has no
/// IDT, so the run ends at the fault with the state of the faulting instruction.
#[test]
fn a_faulting_access_writes_no_register_of_its_instruction() {
    struct Fault {
        name: &'static str,
        bytes: Vec<u8>,
        /// The register that points at the absent page.
        pointer: u8,
    }
    let op = |size: u8, opcode: &[u8], reg: u8, rm: Rm| {
        let mut asm = Asm::new(0);
        asm.op(&[], size, opcode, reg, rm, &[]);
        asm.bytes
    };
    let at_rdi = Rm::M(RDI, 0);
    let faults = vec![
        Fault {
            name: "mov rax, [rdi]",
            bytes: op(8, &[0x8B], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "mov eax, [rdi]",
            bytes: op(4, &[0x8B], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "mov ax, [rdi]",
            bytes: op(2, &[0x8B], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "mov r12, [rdi]",
            bytes: op(8, &[0x8B], R12, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "mov rdi, [rdi]",
            bytes: op(8, &[0x8B], RDI, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "add rax, [rdi]",
            bytes: op(8, &[0x03], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "add ecx, [rdi]",
            bytes: op(4, &[0x03], RCX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "add r12, [rdi]",
            bytes: op(8, &[0x03], R12, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "cmove rax, [rdi]",
            bytes: op(8, &[0x0F, 0x44], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "cmovne rax, [rdi]",
            bytes: op(8, &[0x0F, 0x45], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "cmovne ecx, [rdi]",
            bytes: op(4, &[0x0F, 0x45], RCX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "cmovp rdx, [rdi]",
            bytes: op(8, &[0x0F, 0x4A], RDX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "movzx eax, byte [rdi]",
            bytes: op(4, &[0x0F, 0xB6], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "movzx rcx, word [rdi]",
            bytes: op(8, &[0x0F, 0xB7], RCX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "movsx rdx, byte [rdi]",
            bytes: op(8, &[0x0F, 0xBE], RDX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "movsxd rsi, [rdi]",
            bytes: op(8, &[0x63], RSI, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "movsx r12d, word [rdi]",
            bytes: op(4, &[0x0F, 0xBF], R12, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "imul rax, [rdi]",
            bytes: op(8, &[0x0F, 0xAF], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "mul qword [rdi]",
            bytes: op(8, &[0xF7], 4, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "imul dword [rdi]",
            bytes: op(4, &[0xF7], 5, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "mov [rdi], rax",
            bytes: op(8, &[0x89], RAX, at_rdi),
            pointer: RDI,
        },
        Fault {
            name: "pop rax",
            bytes: vec![0x58],
            pointer: RSP,
        },
        Fault {
            name: "pop r12",
            bytes: vec![0x41, 0x5C],
            pointer: RSP,
        },
        Fault {
            name: "pop rsp",
            bytes: vec![0x5C],
            pointer: RSP,
        },
        Fault {
            name: "push rsp",
            bytes: vec![0x54],
            pointer: RSP,
        },
        Fault {
            name: "push rax",
            bytes: vec![0x50],
            pointer: RSP,
        },
        Fault {
            name: "leave",
            bytes: vec![0xC9],
            pointer: RBP,
        },
        Fault {
            name: "ret",
            bytes: vec![0xC3],
            pointer: RSP,
        },
        Fault {
            name: "ret 8",
            bytes: vec![0xC2, 8, 0],
            pointer: RSP,
        },
        Fault {
            name: "call rel32",
            bytes: vec![0xE8, 0, 0, 0, 0],
            pointer: RSP,
        },
        Fault {
            name: "call rax",
            bytes: vec![0xFF, 0xD0],
            pointer: RSP,
        },
    ];
    // Translated work before the fault: add rcx, 1 (defines the flags).
    let before = op(8, &[0x83], 0, Rm::R(RCX));
    for fault in &faults {
        let mut program = before.clone();
        program.push(1);
        let fault_rip = CODE + program.len() as u64;
        program.extend_from_slice(&fault.bytes);
        program.push(0xF4);
        let pointer = fault.pointer;
        // The target of `call rax` is canonical (the push faults, not the target).
        let rax = if fault.name == "call rax" {
            CODE
        } else {
            distinct(usize::from(RAX))
        };
        let prepare = |machine: &mut Machine| {
            distinct_registers(machine);
            machine.state.gpr[usize::from(RAX)] = rax;
            machine.state.gpr[usize::from(pointer)] = UNMAPPED + 0x100;
        };
        let (relaxed, tso) = check_whole(fault.name, &program, &prepare);
        let mut expected: Vec<u64> = (0..16).map(distinct).collect();
        expected[usize::from(RSP)] = STACK_TOP;
        expected[usize::from(RAX)] = rax;
        expected[usize::from(pointer)] = UNMAPPED + 0x100;
        expected[usize::from(RCX)] = expected[usize::from(RCX)].wrapping_add(1);
        for outcome in [&relaxed, &tso] {
            assert!(
                outcome
                    .report
                    .exit
                    .starts_with("Run(Fault(ArchitecturalFault { vector: 14"),
                "{}: {}",
                fault.name,
                outcome.report.exit
            );
            assert_eq!(outcome.state.rip, fault_rip, "{}", fault.name);
            for index in 0..16 {
                assert_eq!(
                    outcome.state.gpr[index], expected[index],
                    "{}: gpr[{index}]",
                    fault.name
                );
            }
        }
    }
}

// ---- flags -------------------------------------------------------------------------------------------

/// The flag forms on `dst` and `src` of `size` bytes, every result and every flag state recorded on
/// the stack (`PUSH`, `PUSHFQ` with all six flags defined; `SETcc` of only the defined ones after
/// shifts and rotates): ADD/SUB/AND/OR/XOR/ADC/SBB/CMP/TEST with registers, imm8 and imm32
/// (negative, 4095, 4096, 4097 and larger constants), each with live and with dead flags (dead:
/// a CMP overwrites them), INC/DEC after STC and CLC, shifts and rotates by constants and by CL,
/// and CMOVcc (CMOVP/CMOVNP among them).
fn flag_program(dst: u8, src: u8, size: u8) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    let record = |asm: &mut Asm| {
        pushfq(asm);
        push(asm, dst);
    };
    let imm8s = [1u8, 0x7F, 0x80, 0xFF];
    let imm32s: [u32; 8] = [
        0x1000,
        0xFFF,
        0x1001,
        0x7FFF_FFFF,
        0x8000_0000,
        0xFFFF_F000,
        0xFFFF_EFFF,
        0x1234_5678,
    ];
    for live in [true, false] {
        let end = |asm: &mut Asm| {
            if !live {
                define_flags(asm);
            }
            record(asm);
        };
        for opcode in [0x01u8, 0x29, 0x21, 0x09, 0x31, 0x11, 0x19, 0x39, 0x85] {
            asm.op(&[], size, &[opcode], src, Rm::R(dst), &[]);
            end(&mut asm);
        }
        for ext in 0..8u8 {
            for imm in imm8s {
                asm.op(&[], size, &[0x83], ext, Rm::R(dst), &[imm]);
                end(&mut asm);
            }
            for imm in imm32s {
                asm.op(&[], size, &[0x81], ext, Rm::R(dst), &imm.to_le_bytes());
                end(&mut asm);
            }
        }
        for imm in imm32s {
            asm.op(&[], size, &[0xF7], 0, Rm::R(dst), &imm.to_le_bytes()); // test
            end(&mut asm);
        }
        for (carry, ext) in [(0xF9u8, 0u8), (0xF8, 0), (0xF9, 1), (0xF8, 1)] {
            asm.raw(&[carry]); // stc / clc
            asm.op(&[], size, &[0xFF], ext, Rm::R(dst), &[]); // inc / dec
            end(&mut asm);
        }
    }
    // SETcc into R14B and SIL (unpinned and pinned byte registers), recorded.
    let set = |asm: &mut Asm, cc: u8, target: u8| {
        asm.op(&[], 1, &[0x0F, 0x90 + cc], 0, Rm::R(target), &[]);
        push(asm, target);
    };
    const B: u8 = 2;
    const O: u8 = 0;
    const E: u8 = 4;
    const S: u8 = 8;
    const P: u8 = 0xA;
    let width = u32::from(size) * 8;
    for ext in [0u8, 1, 4, 5, 7] {
        let rotate = ext < 2;
        let consume = |asm: &mut Asm, count: u32| {
            if count == 0 {
                return;
            }
            push(asm, dst);
            set(asm, B, R14);
            if count == 1 {
                set(asm, O, RSI);
            }
            if !rotate {
                set(asm, E, R14);
                set(asm, S, RSI);
                set(asm, P, R14);
            }
        };
        define_flags(&mut asm);
        for count in [1u32, 3, 31, width - 1] {
            asm.op(&[], size, &[0xC1], ext, Rm::R(dst), &[count as u8]);
            consume(&mut asm, count);
        }
        asm.op(&[], size, &[0xD1], ext, Rm::R(dst), &[]);
        consume(&mut asm, 1);
        if dst != RCX && src != RCX {
            for count in [0u32, 1, 5, 33, 63] {
                asm.mov_imm32(RCX, count);
                asm.op(&[], size, &[0xD3], ext, Rm::R(dst), &[]);
                consume(&mut asm, count & (width - 1));
            }
        }
    }
    // CMOVcc after a full producer (PF included).
    for cc in [0xAu8, 0xB, 0x4, 0xC, 0x7] {
        asm.op(&[], 8, &[0x39], src, Rm::R(R13), &[]); // cmp r13, src
        asm.op(&[], size, &[0x0F, 0x40 + cc], dst, Rm::R(src), &[]);
        record(&mut asm);
    }
    asm.hlt();
    asm.bytes
}

/// [`flag_program`] on pinned, unpinned and mixed pairs (a register with itself among them), 32
/// and 64 bits, in both memory orders: every result and every flag (PF and AF included) as the
/// general step has them.
#[test]
fn flag_forms_on_pinned_and_unpinned_registers_match_the_general_step() {
    let pairs = [
        (RAX, RCX),
        (R8, R12),
        (R12, RDX),
        (RSI, RSI),
        (R11, R9),
        (RBX, R10),
    ];
    for (dst, src) in pairs {
        for size in [4u8, 8] {
            let program = flag_program(dst, src, size);
            let prepare = |machine: &mut Machine| {
                distinct_registers(machine);
                machine.state.rflags = 2 | AF | PF;
            };
            let name = format!("flags dst {dst} src {src} size {size}");
            let (relaxed, tso) = check_whole(&name, &program, &prepare);
            for outcome in [&relaxed, &tso] {
                assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
                // Rotates by CL and a few counts go to the general step; the rest is generated.
                assert!(
                    outcome.stats.general_steps * 50 < outcome.retired,
                    "{name}: {:?}",
                    outcome.stats
                );
            }
        }
    }
}

// ---- LEA, multiplies, extensions ---------------------------------------------------------------------

/// LEA into pinned and unpinned destinations that are also the base or the index, with unpinned
/// bases and indexes, 32-bit destinations of 64-bit addresses, 32-bit address sizes, a 16-bit
/// destination, RIP-relative and absolute forms, an index without a base, RSP as base and
/// destination; every result recorded.
#[test]
fn lea_forms_with_pinned_and_unpinned_operands_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    let lea = |asm: &mut Asm, prefixes: &[u8], size: u8, dst: u8, rm: Rm| {
        asm.op(prefixes, size, &[0x8D], dst, rm, &[]);
        push(asm, dst);
    };
    lea(&mut asm, &[], 8, RAX, Rm::Sib(RAX, RCX, 1, 8));
    lea(&mut asm, &[], 8, RCX, Rm::Sib(RAX, RCX, 2, -0x1000));
    lea(&mut asm, &[], 8, RAX, Rm::Sib(R12, R13, 3, 0x12345));
    lea(&mut asm, &[], 8, R12, Rm::Sib(RAX, RAX, 0, 0));
    lea(&mut asm, &[], 8, R13, Rm::Sib(R13, R14, 0, 7));
    lea(&mut asm, &[], 8, R9, Rm::Sib(R15, R9, 3, -8));
    lea(&mut asm, &[], 4, RAX, Rm::Sib(RAX, RCX, 0, 0x7FFF_0000));
    lea(&mut asm, &[], 4, R8, Rm::Sib(R12, R13, 1, 0));
    lea(&mut asm, &[], 4, R14, Rm::Sib(RAX, RCX, 0, 0));
    lea(&mut asm, &[0x67], 8, RAX, Rm::Sib(RAX, RCX, 1, 0x10));
    lea(&mut asm, &[0x67], 4, RDX, Rm::M(RDX, -16));
    lea(&mut asm, &[0x67], 8, R10, Rm::Sib(R12, R10, 2, -0x80));
    lea(&mut asm, &[], 2, RBX, Rm::Sib(RBX, RSI, 0, 1));
    lea(&mut asm, &[], 8, RAX, Rm::M(R12, 0));
    let target = asm.pc() + 0x100;
    lea(&mut asm, &[], 8, R11, Rm::Rip(target));
    lea(&mut asm, &[], 8, R10, Rm::Abs(0x12345));
    // lea rdx, [rdx * 8 + 5] (SIB without a base).
    asm.raw(&[0x48, 0x8D, 0x14, 0xD5, 5, 0, 0, 0]);
    push(&mut asm, RDX);
    // RSP as base and destination (net zero).
    asm.op(&[], 8, &[0x8D], RSP, Rm::M(RSP, -0x20), &[]);
    lea(&mut asm, &[], 8, RSI, Rm::M(RSP, 0));
    asm.op(&[], 8, &[0x8D], RSP, Rm::M(RSP, 0x20), &[]);
    asm.hlt();
    let (relaxed, tso) = check_every_budget("lea", &asm.bytes, &distinct_registers);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
}

/// One-operand MUL/IMUL of 64 and 32 bits whose operand is RAX, RDX, a pinned, an unpinned
/// register or memory (RAX and RDX are written from the product: the high half first), and
/// IMUL r, r/m with live and dead flags; results and CF/OF recorded.
#[test]
fn multiplies_with_every_kind_of_operand_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    let operands = [
        Rm::R(RAX),
        Rm::R(RDX),
        Rm::R(RCX),
        Rm::R(R12),
        Rm::R(R9),
        Rm::M(RBX, 0x18),
    ];
    let cf_of = |asm: &mut Asm| {
        asm.op(&[], 1, &[0x0F, 0x92], 0, Rm::R(R14), &[]); // setc r14b
        asm.op(&[], 1, &[0x0F, 0x90], 0, Rm::R(RSI), &[]); // seto sil
        push(asm, R14);
        push(asm, RSI);
    };
    for (rax, rdx) in [(distinct(0), distinct(2)), (3u64, 0xFFFF_FFFF_FFFF_FFFD)] {
        for size in [8u8, 4] {
            for ext in [4u8, 5] {
                for operand in operands {
                    asm.mov_imm(RAX, rax);
                    asm.mov_imm(RDX, rdx);
                    asm.op(&[], size, &[0xF7], ext, operand, &[]);
                    push(&mut asm, RAX);
                    push(&mut asm, RDX);
                    cf_of(&mut asm);
                }
            }
        }
    }
    let two = [
        (8u8, RAX, Rm::R(RCX)),
        (8, RAX, Rm::R(RAX)),
        (8, R12, Rm::R(RAX)),
        (8, RCX, Rm::M(RBX, 0x10)),
        (4, RAX, Rm::R(RCX)),
        (4, R8, Rm::R(R12)),
        (4, RDX, Rm::M(RBX, 0x10)),
    ];
    for live in [true, false] {
        for (size, dst, src) in two {
            asm.op(&[], size, &[0x0F, 0xAF], dst, src, &[]);
            push(&mut asm, dst);
            if live {
                cf_of(&mut asm);
            } else {
                define_flags(&mut asm);
                pushfq(&mut asm);
            }
        }
    }
    asm.hlt();
    let prepare = |machine: &mut Machine| {
        distinct_registers(machine);
        machine.state.gpr[usize::from(RBX)] = DATA_PTR;
    };
    let (relaxed, tso) = check_whole("multiplies", &asm.bytes, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
}

/// MOVZX/MOVSX/MOVSXD from every source size — low bytes with and without REX, AH, words,
/// dwords, memory — into pinned and unpinned destinations of 32 and 64 bits, the destination the
/// source register among them; every result recorded.
#[test]
fn extensions_from_every_source_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    // (opcode, w, force REX, dst, source)
    let mut forms: Vec<(&[u8], bool, bool, u8, Rm)> = Vec::new();
    for opcode in [&[0x0F, 0xB6][..], &[0x0F, 0xBE]] {
        for (dst, w) in [
            (RCX, false),
            (RCX, true),
            (R14, false),
            (R14, true),
            (RAX, true),
        ] {
            for source in [RAX, RSI, R12, R9, RBX] {
                forms.push((opcode, w, true, dst, Rm::R(source)));
            }
            forms.push((opcode, w, false, dst, Rm::M(RBX, 0x21)));
        }
        // AH and BH (no REX: 32-bit destinations below R8).
        for dst in [RCX, RDI, RAX] {
            forms.push((opcode, false, false, dst, Rm::R(AH)));
            forms.push((opcode, false, false, dst, Rm::R(BH)));
        }
    }
    for opcode in [&[0x0F, 0xB7][..], &[0x0F, 0xBF]] {
        for (dst, w) in [
            (RDX, false),
            (RDX, true),
            (R13, false),
            (R13, true),
            (RAX, false),
        ] {
            for source in [RAX, R13, R9, RDI] {
                forms.push((opcode, w, false, dst, Rm::R(source)));
            }
            forms.push((opcode, w, false, dst, Rm::M(RBX, 0x33)));
        }
    }
    for (dst, source) in [(RAX, RAX), (RCX, R12), (R12, R10), (R8, RDX)] {
        forms.push((&[0x63], true, false, dst, Rm::R(source)));
    }
    forms.push((&[0x63], true, false, RSI, Rm::M(RBX, 0x45)));
    for (opcode, w, force_rex, dst, source) in forms {
        asm.enc(&[], w, force_rex, opcode, dst, source, &[]);
        push(&mut asm, dst);
        // Back to a dirty value for the next form.
        asm.mov_imm(dst, distinct(usize::from(dst)) ^ 0x8080);
    }
    asm.hlt();
    let prepare = |machine: &mut Machine| {
        distinct_registers(machine);
        machine.state.gpr[usize::from(RBX)] = DATA_PTR;
    };
    let (relaxed, tso) = check_whole("extensions", &asm.bytes, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
}

// ---- the lookup table ----------------------------------------------------------------------------------

/// Indirect jumps and calls through pinned and unpinned registers and RET go through the lookup
/// table (its pointer read from the context, not a host register): a loop of four rounds misses
/// the first time and hits after, in both memory orders.
#[test]
fn indirect_jumps_and_ret_go_through_the_lookup_table() {
    // Two passes: the addresses of the labels are known after the first.
    let build = |labels: [u64; 3]| {
        let [first, second, function] = labels;
        let mut asm = Asm::new(CODE);
        asm.mov_imm32(R15, 4);
        let top = asm.pc();
        asm.mov_imm(RAX, first);
        asm.raw(&[0xFF, 0xE0]); // jmp rax
        let at_first = asm.pc();
        asm.mov_imm(RCX, function);
        asm.raw(&[0xFF, 0xD1]); // call rcx
        asm.mov_imm(R12, second);
        asm.raw(&[0x41, 0xFF, 0xE4]); // jmp r12
        let at_second = asm.pc();
        asm.op(&[], 4, &[0xFF], 1, Rm::R(R15), &[]); // dec r15d
        let rel = (top as i64 - (asm.pc() as i64 + 6)) as i32;
        asm.raw(&[0x0F, 0x85]);
        asm.raw(&rel.to_le_bytes()); // jnz top
        asm.hlt();
        let at_function = asm.pc();
        asm.op(&[], 8, &[0x83], 0, Rm::R(RDX), &[3]); // add rdx, 3
        asm.raw(&[0xC3]);
        (asm.bytes, [at_first, at_second, at_function])
    };
    let (_, labels) = build([0; 3]);
    let (program, again) = build(labels);
    assert_eq!(labels, again);
    let (relaxed, tso) = check_every_budget("lookup", &program, &distinct_registers);
    for outcome in [&relaxed, &tso] {
        assert_eq!(
            outcome.state.gpr[usize::from(RDX)],
            distinct(usize::from(RDX)).wrapping_add(12)
        );
        assert!(outcome.stats.lookups > 0, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
}

// ---- the slow stub and the stop byte ------------------------------------------------------------------

/// A branch to a RIP whose first instruction the plan refuses: the first pass misses the lookup
/// table and the engine installs the shared slow stub as that RIP's entry; every later pass
/// reaches the entry from generated code (`JMP RAX`: the inline probe in Relaxed, the lookup stub
/// in TSO) and leaves through the slow stub with x16 = RIP. All sixteen registers, written in
/// generated code just before the branch, come back exact through each of those exits.
#[test]
fn a_branch_to_a_refused_rip_leaves_through_the_installed_slow_entry() {
    const ROUNDS: u64 = 6;
    // RAX holds the branch target, R15 counts the rounds, RSP stays; the other 13 change.
    let changed: Vec<u8> = (0..16u8)
        .filter(|&reg| reg != RAX && reg != RSP && reg != R15)
        .collect();
    let build = |target: u64, rounds: u64| {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, target);
        asm.mov_imm32(R15, rounds as u32);
        let top = asm.pc();
        for &reg in &changed {
            asm.op(&[], 8, &[0x83], 0, Rm::R(reg), &[reg + 1]); // add reg, imm8
        }
        asm.raw(&[0xFF, 0xE0]); // jmp rax
        let at_target = asm.pc();
        // PUSH m16; POP m16: refused by the plan (the general step), the first one at the target
        // (REG-PIN stage 4 made PUSH m64 a template).
        asm.enc(&[0x66], false, false, &[0xFF], 6, Rm::Abs(DATA as i32), &[]);
        asm.enc(
            &[0x66],
            false,
            false,
            &[0x8F],
            0,
            Rm::Abs(DATA as i32 + 8),
            &[],
        );
        for &reg in &changed {
            asm.op(&[], 8, &[0x83], 5, Rm::R(reg), &[0x10]); // sub reg, 0x10
        }
        asm.op(&[], 4, &[0xFF], 1, Rm::R(R15), &[]); // dec r15d
        let rel = (top as i64 - (asm.pc() as i64 + 6)) as i32;
        asm.raw(&[0x0F, 0x85]);
        asm.raw(&rel.to_le_bytes()); // jnz top
        asm.hlt();
        (asm.bytes, at_target)
    };
    let (_, target) = build(0, ROUNDS);
    let (program, again) = build(target, ROUNDS);
    assert_eq!(target, again);
    // The same loop with twice the rounds (the whole call only).
    let (longer, again) = build(target, 2 * ROUNDS);
    assert_eq!(target, again);

    let mut expected: Vec<u64> = (0..16).map(distinct).collect();
    expected[usize::from(RSP)] = STACK_TOP;
    expected[usize::from(RAX)] = target;
    expected[usize::from(R15)] = 0;
    for &reg in &changed {
        let step = (u64::from(reg) + 1).wrapping_sub(0x10);
        expected[usize::from(reg)] =
            expected[usize::from(reg)].wrapping_add(step.wrapping_mul(ROUNDS));
    }
    let (relaxed, tso) = check_every_budget("slow entry", &program, &distinct_registers);
    let (relaxed_longer, tso_longer) =
        check_whole("slow entry, longer", &longer, &distinct_registers);
    for (outcome, longer) in [(&relaxed, &relaxed_longer), (&tso, &tso_longer)] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        for index in 0..16 {
            assert_eq!(
                outcome.state.gpr[index], expected[index],
                "gpr[{index}] after the slow entry"
            );
        }
        // Each round leaves twice for the general step (PUSH, POP). The engine looks code up
        // itself only while the first rounds fill the table (and again after the general step
        // first sets accessed and dirty bits in the leaf table of the code); the later rounds
        // reach the target through its installed entry, so more rounds add slow exits but no
        // lookups.
        assert!(
            outcome.stats.slow_exits >= 2 * ROUNDS,
            "{:?}",
            outcome.stats
        );
        assert_eq!(
            longer.stats.slow_exits,
            outcome.stats.slow_exits + 2 * ROUNDS,
            "{:?}",
            longer.stats
        );
        assert_eq!(
            longer.stats.lookups, outcome.stats.lookups,
            "the later rounds must not look the target up again: {:?} / {:?}",
            outcome.stats, longer.stats
        );
    }
}

/// The TSO stop byte, placed in guest RAM at `STOP` so that the guest itself sets it at a known
/// instruction (the scheduler stores the same byte from another thread).
const STOP: u64 = DATA + 0x700;
/// The round counter the kick programs count down in RAM.
const KICK_COUNTER: u64 = DATA + 0x710;

/// One loop round of the kick programs: `dec dword [KICK_COUNTER]` (ZF on the last round),
/// `setz r14b`, `mov [STOP], r14b` (the stop byte becomes 1 on that round), then `add` to the 14
/// registers other than RSP and R14; `ROUND_BODY` instructions.
const ROUND_BODY: u64 = 17;

fn kick_round(asm: &mut Asm) {
    asm.enc(
        &[],
        false,
        false,
        &[0xFF],
        1,
        Rm::Abs(KICK_COUNTER as i32),
        &[],
    );
    asm.op(&[], 1, &[0x0F, 0x94], 0, Rm::R(R14), &[]);
    asm.op(&[], 1, &[0x88], R14, Rm::Abs(STOP as i32), &[]);
    for reg in (0..16u8).filter(|&reg| reg != RSP && reg != R14) {
        asm.op(&[], 8, &[0x83], 0, Rm::R(reg), &[reg + 1]);
    }
}

/// Run `program` once on a TSO engine whose stop byte is the guest RAM byte `STOP`, from 16
/// distinct registers and a round counter of `rounds`; the outcome, the state and the stop byte
/// after the run.
fn run_kicked(
    program: &[u8],
    rounds: u32,
) -> (crate::turbo::TurboOutcome, LongModeState, u8, Machine) {
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, program);
        distinct_registers(machine);
        machine.state.rflags = 2 | CF | PF;
        put(&machine.bus, STOP, &[0]);
        put(&machine.bus, KICK_COUNTER, &rounds.to_le_bytes());
    };
    let mut machine = Machine::new(1);
    prepare(&mut machine);
    let window = machine
        .bus
        .physical_memory()
        .atomic_operand_window(at(STOP), 1)
        .expect("the stop byte is RAM");
    // SAFETY: the byte is guest RAM of `machine`, which outlives every use of the reference (the
    // run below); guest stores and this atomic view address the same host byte, and the engine
    // only loads it (`LDRB`) and stores 0 to it after the run, as it does to the scheduler's byte.
    let stop: &std::sync::atomic::AtomicU8 =
        unsafe { &*window.host_ptr().cast::<std::sync::atomic::AtomicU8>() };
    let mut engine = Engine::take_order(&machine, MemoryOrder::Tso);
    let mut state = machine.state.clone();
    let mut defined = machine.defined;
    let mut quantum_base = 0;
    let mut instruction_budget = 1_000_000;
    let mut env = scalar_helper_env(&machine, &mut quantum_base, &mut instruction_budget);
    env.native_stop = Some(stop);
    let outcome = engine
        .get()
        .run(&mut env, &mut state, &mut defined, 1_000_000, false);
    let byte = stop.load(std::sync::atomic::Ordering::SeqCst);
    let mut reference = Machine::new(1);
    prepare(&mut reference);
    run_reference(&mut reference, outcome.retired);
    (outcome, state, byte, reference)
}

/// A kick (the TSO stop byte set while generated code loops) leaves with `TurboExit::Kick` at the
/// next stop check, and the state it leaves is the general step's after the same instruction
/// count: all sixteen registers, RIP and the flags. Both checks are covered: the in-block check
/// before the patched self-link of a same-page `JMP` (without it the patched branch would loop
/// until the budget), and the shared lookup stub reached by a `JMP` to another page.
#[test]
fn a_kick_leaves_every_register_as_the_general_step_has_it() {
    const ROUNDS: u32 = 3;
    // The same-page loop: `top: round; jmp top` (a link site, patched once the block exists).
    let mut same_page = Asm::new(CODE);
    kick_round(&mut same_page);
    let rel = (CODE as i64 - (same_page.pc() as i64 + 2)) as i8;
    same_page.raw(&[0xEB, rel as u8]);
    // The cross-page loop: `top: round; jmp next_page; ... next_page: jmp top`.
    let next_page = CODE + 0x1000;
    let mut cross_page = Asm::new(CODE);
    kick_round(&mut cross_page);
    let rel = (next_page as i64 - (cross_page.pc() as i64 + 5)) as i32;
    cross_page.raw(&[0xE9]);
    cross_page.raw(&rel.to_le_bytes());
    cross_page.bytes.resize((next_page - CODE) as usize, 0x90);
    let rel = (CODE as i64 - (next_page as i64 + 5)) as i32;
    cross_page.raw(&[0xE9]);
    cross_page.raw(&rel.to_le_bytes());

    let rounds = u64::from(ROUNDS);
    for (name, program, retired, rip) in [
        // The JMP of the last round retires; the in-block check sends it to the stub.
        (
            "same-page link",
            &same_page.bytes,
            rounds * (ROUND_BODY + 1),
            CODE,
        ),
        // The first JMP of the last round retires; the stub's check stops at the next page.
        (
            "cross-page lookup",
            &cross_page.bytes,
            (rounds - 1) * (ROUND_BODY + 2) + ROUND_BODY + 1,
            next_page,
        ),
    ] {
        let (outcome, state, stop, reference) = run_kicked(program, ROUNDS);
        assert_eq!(
            outcome.exit,
            crate::turbo::TurboExit::Kick,
            "{name}: {outcome:?}"
        );
        assert_eq!(outcome.retired, retired, "{name}: {outcome:?}");
        assert_eq!(stop, 0, "{name}: the kick is consumed");
        assert_eq!(state.rip, rip, "{name}");
        assert_eq!(reference.state.rip, rip, "{name}");
        assert_eq!(
            get_qword(&reference.bus, STOP) & 0xFF,
            1,
            "{name}: the guest set the stop byte"
        );
        for index in 0..16 {
            assert_eq!(
                state.gpr[index], reference.state.gpr[index],
                "{name}: gpr[{index}] at the kick"
            );
        }
        assert_eq!(
            state.rflags, reference.state.rflags,
            "{name}: flags at the kick"
        );
        // Every register but RSP went through generated code (R14: its low byte, the SETZ).
        for index in (0..16).filter(|&index| index != usize::from(RSP) && index != 14) {
            assert_ne!(state.gpr[index], distinct(index), "{name}: gpr[{index}]");
        }
        assert_eq!(state.gpr[usize::from(R14)] & 0xFF, 1, "{name}: setz r14b");
    }
}

//! S7-32 J1c: the differential tests of `MOV CR8` in generated code (plan
//! `work/s7-32/jit/plan-jit.md`, J1c-4, J1c-5): the general step against the engine on the
//! machine of [`Machine::cr8`], whose set has the CR8 member bound to the TPR of a local APIC that
//! is the interrupt source of the hook, as on the board's Windows run. Besides everything
//! [`difference`] compares for every case, it compares every counter of the hook (refusals at
//! IF = 0 and in the STI shadow, deliveries) and the state of the local APIC (TPR, IRR, ISR). A
//! child module of the differential tests: it uses their machine, cases and templates as they are.

use super::*;
use crate::turbo::{CodeMode, jit};

/// A vector of priority class 3 (eligible while TPR[7:4] < 3).
const CLASS3: u8 = 0x30;
/// A vector of priority class 2.
const CLASS2: u8 = 0x21;

/// `MOV CR8, r64` (`REX.R [REX.W REX.B] 0F 22 /r`, mod = 11).
fn mov_to_cr8(asm: &mut Asm, src: u8, w: bool) {
    asm.raw(&[
        0x44 | u8::from(w) << 3 | (src >> 3),
        0x0F,
        0x22,
        0xC0 | (src & 7),
    ]);
}

/// `MOV r64, CR8`.
fn mov_from_cr8(asm: &mut Asm, dst: u8, w: bool) {
    asm.raw(&[
        0x44 | u8::from(w) << 3 | (dst >> 3),
        0x0F,
        0x20,
        0xC0 | (dst & 7),
    ]);
}

/// `INC r64` (defines every flag but CF).
fn inc(asm: &mut Asm, reg: u8) {
    asm.op(&[], 8, &[0xFF], 0, Rm::R(reg), &[]);
}

/// `RDTSC` (a template at CPL0: the helper ends the quantum, with the fast transition the next
/// one starts at the boundary after it).
fn rdtsc(asm: &mut Asm) {
    asm.raw(&[0x0F, 0x31]);
}

/// `MOV RAX, CR0`: no template (the general step), so the run ends before it.
fn mov_rax_cr0(asm: &mut Asm) {
    asm.raw(&[0x0F, 0x20, 0xC0]);
}

/// The machine of a CR8 case: `program` at `CODE`, registers random from `seed`, `rflags_if`, the
/// IDT of [`Machine::idt`] (the handler halts), the FP member, and the CR8 member over a local
/// APIC with TPR `tpr` and `request` pending.
fn prepare_cr8(
    machine: &mut Machine,
    seed: u64,
    program: &[u8],
    rflags_if: bool,
    tpr: u8,
    request: &[u8],
) {
    machine.code(CODE, program);
    randomize(machine, &mut Rng::new(seed ^ 0xC8));
    machine.state.rflags &= !IF;
    if rflags_if {
        machine.state.rflags |= IF;
    }
    machine.idt();
    machine.sse(seed);
    machine.cr8(tpr, request);
}

/// Run the CR8 case `name` with `budget`; `Err` describes the first difference.
fn run_cr8(
    name: &str,
    seed: u64,
    program: &[u8],
    rflags_if: bool,
    tpr: u8,
    request: &[u8],
    budget: u64,
) -> Result<Outcome, String> {
    let prepare =
        |machine: &mut Machine| prepare_cr8(machine, seed, program, rflags_if, tpr, request);
    Case::new(name, seed, &prepare)
        .program(program)
        .budget(budget)
        .run()
}

/// [`run_cr8`] with every budget from 1 to the instructions the whole call retires, then the
/// whole call; the outcome of the whole call.
fn check_cr8_every_budget(
    name: &str,
    seed: u64,
    program: &[u8],
    rflags_if: bool,
    tpr: u8,
    request: &[u8],
) -> Outcome {
    check_cr8_every_budget_with(name, seed, program, rflags_if, tpr, request, false)
}

/// [`check_cr8_every_budget`]; with `fast_quantum` the turbo runs have the fast transition between
/// RDTSC quanta ([`Machine::fast_quantum`]).
fn check_cr8_every_budget_with(
    name: &str,
    seed: u64,
    program: &[u8],
    rflags_if: bool,
    tpr: u8,
    request: &[u8],
    fast_quantum: bool,
) -> Outcome {
    let run = |name: &str, budget: u64| {
        let prepare = |machine: &mut Machine| {
            prepare_cr8(machine, seed, program, rflags_if, tpr, request);
            machine.fast_quantum = fast_quantum;
        };
        Case::new(name, seed, &prepare)
            .program(program)
            .budget(budget)
            .run()
    };
    let whole = run(name, 100_000).unwrap_or_else(|message| panic!("turbo mismatch: {message}"));
    let mut failures = Vec::new();
    for budget in 1..=whole.retired {
        if let Err(message) = run(&format!("{name}, budget {budget}"), budget) {
            failures.push(message);
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
    whole
}

fn tpr_of(machine: &Machine) -> u8 {
    machine.lapic.as_ref().expect("the CR8 machine").local().tpr
}

fn irq_counters_of(machine: &Machine) -> crate::irq_source::IrqCounters {
    machine.lapic.as_ref().expect("the CR8 machine").counters
}

/// J1c-5 (a): CR8 writes of every value 0..=15 and reads, from and into every free register (with
/// and without REX.B and REX.W), no vector pending: all of them in generated code (the final
/// `HLT` is the only general step), the TPR the last value << 4 and every read the value
/// written before it (the low four bits of the cell).
#[test]
fn cr8_reads_and_writes_run_in_generated_code() {
    for seed in 0..6u64 {
        let mut rng = Rng::new(seed);
        let mut asm = Asm::new(CODE);
        let mut values: Vec<u32> = (0..16).collect();
        for index in (1..values.len()).rev() {
            values.swap(index, rng.below(index as u64 + 1) as usize);
        }
        // A write of the value the cell holds too (no change).
        values.push(*values.last().unwrap());
        for &value in &values {
            let (src, dst) = two(&mut rng);
            asm.mov_imm32(src, value);
            mov_to_cr8(&mut asm, src, rng.chance(50));
            if rng.chance(50) {
                producer(&mut asm, &mut rng);
            }
            mov_from_cr8(&mut asm, dst, rng.chance(50));
            asm.op(&[], 8, &[0x01], dst, Rm::R(R15), &[]);
        }
        let last = *values.last().unwrap() as u8;
        asm.hlt();
        let outcome = run_cr8(
            "cr8 in code",
            seed,
            &asm.bytes,
            seed % 2 == 0,
            0,
            &[],
            100_000,
        )
        .unwrap_or_else(|message| panic!("turbo mismatch: {message}"));
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert!(
            outcome.stats.general_steps <= 1,
            "only the HLT on the general path: {:?}",
            outcome.stats
        );
        assert_eq!(tpr_of(&outcome.turbo), last << 4);
    }
}

/// J1c-5 (b): with vector 0x30 pending, CR8 = 15 and IF = 1, lowering CR8 to 0 (and to 2, and to 3
/// then 2: class 3 is held back by TPR[7:4] = 3) releases the vector at the boundary after the
/// write — before the next instruction — with every budget; the engine ran the write in
/// generated code.
#[test]
fn lowering_cr8_releases_a_pending_vector_at_the_boundary_after() {
    for (case, lowered) in [&[0u32][..], &[2], &[3, 2], &[15, 9, 3, 2]]
        .iter()
        .enumerate()
    {
        let mut asm = Asm::new(CODE);
        inc(&mut asm, RDX);
        asm.mov_imm32(RSI, 7);
        let mut release = 0;
        for &value in lowered.iter() {
            asm.mov_imm32(RCX, value);
            inc(&mut asm, RDI);
            mov_to_cr8(&mut asm, RCX, case % 2 == 1);
            release = asm.pc();
            inc(&mut asm, RDX);
        }
        for _ in 0..4 {
            inc(&mut asm, RDX);
        }
        asm.hlt();
        let name = format!("lower cr8 {lowered:?}");
        let outcome =
            check_cr8_every_budget(&name, 11 + case as u64, &asm.bytes, true, 0xF0, &[CLASS3]);
        let turbo = &outcome.turbo;
        assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        assert_eq!(irq_counters_of(turbo).irqs_delivered, 1, "{name}");
        let rsp = turbo.state.gpr[Register::Rsp as usize];
        assert_eq!(rsp, STACK_TOP - 40, "{name}");
        assert_eq!(
            get_qword(&turbo.bus, rsp),
            release,
            "{name}: delivered before the next instruction"
        );
        assert!(
            outcome.stats.general_steps <= 1,
            "{name}: {:?}",
            outcome.stats
        );
    }
}

/// J1c-5 (c): with IF = 0 and vector 0x30 pending, raising CR8 above class 3 holds it back (no
/// more refusals), lowering it below releases it to the IF refusals again, writes of the same
/// value and of a still-eligible class change nothing: `irq_refused_masked` equals the general
/// step's with every budget (the segments of the run between the writes are counted as the loop
/// counts its boundaries).
#[test]
fn cr8_writes_with_if_clear_count_the_refusals_like_the_general_step() {
    for seed in 0..3u64 {
        let mut rng = Rng::new(seed + 0x30);
        let mut asm = Asm::new(CODE);
        for value in [1u32, 1, 5, 4, 3, 2, 2, 0, 9, 1] {
            for _ in 0..1 + rng.below(4) {
                producer(&mut asm, &mut rng);
            }
            asm.mov_imm32(RCX, value);
            mov_to_cr8(&mut asm, RCX, rng.chance(50));
        }
        inc(&mut asm, RDX);
        asm.hlt();
        let outcome = check_cr8_every_budget(
            &format!("masked {seed}"),
            seed,
            &asm.bytes,
            false,
            0,
            &[CLASS3],
        );
        let counters = irq_counters_of(&outcome.turbo);
        assert!(counters.irq_refused_masked > 10, "{counters:?}");
        assert_eq!(counters.irqs_delivered, 0);
        assert!(outcome.stats.general_steps <= 1, "{:?}", outcome.stats);
    }
}

/// J1c-5 (d): a TPR written through the device before the call (0x2B: the link's cell holds
/// 0x82) reads as CR8 = 2; `MOV CR8, 2` (the same class) still changes the cell and clears
/// TPR[3:0] (SDM Vol. 3A 11.8.6.5): TPR = 0x20; CR8 then reads 2.
#[test]
fn a_cr8_write_after_a_tpr_write_through_the_device_clears_its_low_bits() {
    let mut asm = Asm::new(CODE);
    mov_from_cr8(&mut asm, RAX, false);
    asm.mov_imm32(RCX, 2);
    mov_to_cr8(&mut asm, RCX, false);
    mov_from_cr8(&mut asm, RSI, true);
    asm.hlt();
    let outcome = check_cr8_every_budget("tpr 0x2b", 3, &asm.bytes, true, 0x2B, &[]);
    assert_eq!(outcome.state.gpr[Register::Rax as usize], 2);
    assert_eq!(outcome.state.gpr[Register::Rsi as usize], 2);
    assert_eq!(tpr_of(&outcome.turbo), 0x20);
    assert!(outcome.stats.general_steps <= 1, "{:?}", outcome.stats);
}

/// J1c-5 (e): CR8 writes in the STI shadow (the engine runs one instruction there) — raising it
/// with a vector eligible (a refusal for the shadow, then none), lowering it with a vector held
/// (delivered at the boundary after it) — and a CR8 write as the last instruction of the budget
/// (the TPR has it after the call: the link's `flush`), with every budget.
#[test]
fn a_cr8_write_in_the_sti_shadow_and_at_the_end_of_the_budget() {
    // Raise in the shadow: vector 0x30 eligible at IF = 0, then STI.
    let mut asm = Asm::new(CODE);
    inc(&mut asm, RDX);
    asm.mov_imm32(RAX, 15);
    asm.raw(&[0xFB]);
    mov_to_cr8(&mut asm, RAX, false);
    inc(&mut asm, RDX);
    asm.hlt();
    let outcome =
        check_cr8_every_budget("raise in the shadow", 21, &asm.bytes, false, 0, &[CLASS3]);
    let counters = irq_counters_of(&outcome.turbo);
    assert_eq!(counters.irq_refused_shadow, 1, "{counters:?}");
    assert_eq!(counters.irqs_delivered, 0, "{counters:?}");
    assert_eq!(tpr_of(&outcome.turbo), 0xF0);
    // Lower in the shadow: held back by TPR 0xF0 until the write.
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 0);
    asm.raw(&[0xFB]);
    mov_to_cr8(&mut asm, RCX, true);
    let after = asm.pc();
    inc(&mut asm, RDX);
    asm.hlt();
    let outcome = check_cr8_every_budget(
        "lower in the shadow",
        22,
        &asm.bytes,
        false,
        0xF0,
        &[CLASS3],
    );
    let turbo = &outcome.turbo;
    assert_eq!(irq_counters_of(turbo).irqs_delivered, 1);
    let rsp = turbo.state.gpr[Register::Rsp as usize];
    assert_eq!(get_qword(&turbo.bus, rsp), after);
    // The last instruction of the budget: blocks of one and of several instructions.
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RAX, 6);
    inc(&mut asm, RDX);
    mov_to_cr8(&mut asm, RAX, false);
    asm.mov_imm32(RAX, 1);
    mov_to_cr8(&mut asm, RAX, false);
    inc(&mut asm, RDX);
    asm.hlt();
    for (budget, tpr) in [(3, 0x60), (5, 0x10)] {
        let outcome = run_cr8(
            "end of the budget",
            23,
            &asm.bytes,
            true,
            0xF0,
            &[CLASS2],
            budget,
        )
        .unwrap_or_else(|message| panic!("turbo mismatch: {message}"));
        assert_eq!(outcome.report.exit, "Run(InstructionBudgetExhausted)");
        assert_eq!(tpr_of(&outcome.turbo), tpr, "budget {budget}");
    }
    check_cr8_every_budget("end of the budget", 23, &asm.bytes, true, 0xF0, &[CLASS2]);
}

/// J1c-5 (f): a CR8 write with one of bits 63:4 set is `#GP(0)` of the general step (the code
/// leaves before it; with the IDT the handler halts); without the CR8 member every MOV to or from
/// CR8 is `Unsupported` for both.
#[test]
fn an_invalid_cr8_value_and_a_set_without_the_member_go_to_the_general_step() {
    for (index, value) in [16u64, 0x8000_0000_0000_0000, 0x1_0000_0003, 0xFF]
        .iter()
        .enumerate()
    {
        let mut asm = Asm::new(CODE);
        inc(&mut asm, RDX);
        asm.mov_imm(RDI, *value);
        mov_to_cr8(&mut asm, RDI, index % 2 == 0);
        inc(&mut asm, RDX);
        asm.hlt();
        let outcome = check_cr8_every_budget("invalid cr8", 31, &asm.bytes, true, 0, &[]);
        assert_eq!(outcome.report.delivered.2, 1, "#GP(0) delivered");
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(tpr_of(&outcome.turbo), 0);
    }
    for write in [true, false] {
        let mut asm = Asm::new(CODE);
        inc(&mut asm, RDX);
        asm.mov_imm32(RAX, 3);
        if write {
            mov_to_cr8(&mut asm, RAX, false);
        } else {
            mov_from_cr8(&mut asm, RAX, false);
        }
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.sse(4);
        };
        let outcome = Case::new("no cr8 member", 4, &prepare)
            .program(&program)
            .check();
        assert!(
            outcome.report.exit.contains("Unsupported"),
            "{}",
            outcome.report.exit
        );
        assert_eq!(outcome.retired, 2);
    }
}

/// J1c-5 (g): at CPL3 MOV to and from CR8 are `#GP(0)` of the general step (class
/// `Privileged`: no template in the user plan), delivered through RSP0.
#[test]
fn cr8_at_cpl3_is_a_general_protection_fault() {
    for write in [true, false] {
        let mut asm = Asm::new(CODE);
        inc(&mut asm, RDX);
        asm.mov_imm32(RAX, 3);
        if write {
            mov_to_cr8(&mut asm, RAX, false);
        } else {
            mov_from_cr8(&mut asm, RAX, false);
        }
        asm.hlt();
        let instruction = decode_all(CODE, &asm.bytes).unwrap()[2];
        assert!(jit::admitted(&instruction, CodeMode::Supervisor));
        assert!(!jit::admitted(&instruction, CodeMode::User));
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.sse(5);
            machine.cr8(0x30, &[CLASS2]);
        };
        let outcome = Case::new("cr8 at cpl3", 5, &prepare)
            .user()
            .program(&program)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.report.delivered.2, 1, "#GP(0) delivered");
        assert_eq!(outcome.report.cpl3_retired, 2);
        assert_eq!(tpr_of(&outcome.turbo), 0x30);
    }
}

/// The program of the CR8 sequences: templates of `pool` with CR8 writes (random values, now and
/// then the value the cell holds) and reads between them, then a terminator.
fn cr8_sequence(seed: u64, pool: &[&Template]) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let mut asm = Asm::new(CODE);
    let mut defined = ARITHMETIC_FLAGS;
    let mut cr8 = 0u32;
    for _ in 0..20 + rng.below(30) {
        let template = rng.pick(pool);
        let variant = rng.below(template.variants);
        defined = emit(&mut asm, &mut rng, template, variant, defined);
        if rng.chance(40) {
            let reg = rng.pick(&[RAX, RDX, RSI, RDI, R8, R11, R14]);
            if rng.chance(70) {
                if rng.chance(70) {
                    cr8 = rng.below(16) as u32;
                }
                asm.mov_imm32(reg, cr8);
                mov_to_cr8(&mut asm, reg, rng.chance(50));
            } else {
                mov_from_cr8(&mut asm, reg, rng.chance(50));
            }
            // MOV CR8 leaves the six flags undefined.
            defined = 0;
        }
        if rng.chance(20) {
            consumers(&mut asm, &mut rng, defined);
        }
    }
    terminator(&mut asm, &mut rng, defined);
    asm.bytes
}

/// J1c-5: random template sequences with CR8 writes and reads on the CR8 machine: vectors of class
/// 2 and 3 pending or not, any TPR, IF = 0 or 1 — the same deliveries, refusals, TPR and state as
/// the general step.
#[test]
fn random_sequences_with_cr8_writes_match_the_general_step() {
    let pool: Vec<&Template> = [
        "alu_rr",
        "alu_mr",
        "mov",
        "stack",
        "setcc",
        "shift_imm",
        "shift_cl",
        "locked_rmw",
        "sse_scalar",
    ]
    .iter()
    .map(|name| template(name))
    .collect();
    let (mut delivered, mut in_code) = (0, 0);
    for seed in 0..32u64 {
        let program = cr8_sequence(0xC800 + seed, &pool);
        let mut rng = Rng::new(seed);
        let request: &[u8] =
            [&[][..], &[CLASS3], &[CLASS2], &[CLASS2, CLASS3]][(seed % 4) as usize];
        let tpr = (rng.below(16) as u8) << 4 | if rng.chance(20) { 0xB } else { 0 };
        let outcome = run_cr8(
            &format!("cr8 sequence {seed}"),
            seed,
            &program,
            rng.chance(50),
            tpr,
            request,
            100_000,
        )
        .unwrap_or_else(|message| panic!("turbo mismatch: {message}"));
        delivered += irq_counters_of(&outcome.turbo).irqs_delivered;
        in_code += outcome.stats.retired;
    }
    assert!(delivered > 4, "the sequences deliver vectors: {delivered}");
    assert!(
        in_code > 500,
        "the sequences run in generated code: {in_code}"
    );
}

/// J1c-5: every budget inside blocks with CR8 writes (a vector pending, IF = 0 and IF = 1).
#[test]
fn every_budget_inside_a_block_with_cr8_writes_matches_the_general_step() {
    let pool: Vec<&Template> = ["alu_rr", "mov", "shift_cl", "sse_gpr"]
        .iter()
        .map(|name| template(name))
        .collect();
    for (seed, rflags_if) in [(0xC8A0u64, false), (0xC8A1, true), (0xC8A2, false)] {
        let program = cr8_sequence(seed, &pool);
        check_cr8_every_budget(
            &format!("cr8 budget {seed:#x}"),
            seed,
            &program,
            rflags_if,
            0x40,
            &[CLASS3],
        );
    }
}

/// J1-B review (scenario S2): a lowering CR8 write at IF = 0 (vector 0x30 becomes eligible and is
/// refused) followed by an instruction that leaves before it — `mov cr8, 16` (`#GP(0)`) or
/// `mov rax, cr0` (no template) — so the run ends at the boundary after the write: that boundary
/// counts one refusal, as the general step's; every budget.
#[test]
fn a_cr8_write_followed_by_an_instruction_that_leaves_before_it() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 0);
    asm.mov_imm32(RDI, 16);
    inc(&mut asm, RDX);
    mov_to_cr8(&mut asm, RCX, false);
    mov_to_cr8(&mut asm, RDI, false);
    asm.hlt();
    let outcome = check_cr8_every_budget("lower then #GP", 41, &asm.bytes, false, 0xF0, &[CLASS3]);
    assert_eq!(outcome.report.delivered.2, 1, "#GP(0) delivered");
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 0);
    inc(&mut asm, RDX);
    mov_to_cr8(&mut asm, RCX, true);
    mov_rax_cr0(&mut asm);
    inc(&mut asm, RDX);
    inc(&mut asm, RDX);
    asm.hlt();
    let outcome = check_cr8_every_budget("lower then cr0", 42, &asm.bytes, false, 0xF0, &[CLASS3]);
    // The boundaries before MOV RAX, CR0, the two INC and the HLT.
    assert_eq!(irq_counters_of(&outcome.turbo).irq_refused_masked, 4);
}

/// J1-B review (S3): CR8 writes back to back (lower, raise, lower, raise, the same value again),
/// vectors of class 3 and 2 pending, IF = 0 and 1; every budget.
#[test]
fn cr8_writes_back_to_back() {
    for rflags_if in [false, true] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm32(RCX, 0);
        asm.mov_imm32(RSI, 15);
        inc(&mut asm, RDX);
        for src in [RCX, RSI, RCX, RSI, RSI] {
            mov_to_cr8(&mut asm, src, false);
        }
        inc(&mut asm, RDX);
        inc(&mut asm, RDX);
        asm.hlt();
        let outcome = check_cr8_every_budget(
            &format!("back to back, IF {rflags_if}"),
            43,
            &asm.bytes,
            rflags_if,
            0xF0,
            &[CLASS3, CLASS2],
        );
        let counters = irq_counters_of(&outcome.turbo);
        if rflags_if {
            assert_eq!(counters.irqs_delivered, 1, "{counters:?}");
        } else {
            assert!(counters.irq_refused_masked > 0, "{counters:?}");
        }
    }
}

/// J1-B review (S4): CR8 writes before and after three RDTSC (raise, lower, raise, lower), IF = 0
/// and 1, with the fast transition between RDTSC quanta (the helper of each RDTSC polls the first
/// boundary of the next quantum) and without it; every budget, the full comparison.
#[test]
fn cr8_writes_next_to_rdtsc_with_and_without_the_fast_transition() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 0);
    asm.mov_imm32(RSI, 15);
    inc(&mut asm, RDI);
    mov_to_cr8(&mut asm, RSI, false);
    rdtsc(&mut asm);
    mov_to_cr8(&mut asm, RCX, false);
    rdtsc(&mut asm);
    mov_to_cr8(&mut asm, RSI, false);
    rdtsc(&mut asm);
    inc(&mut asm, RDI);
    mov_to_cr8(&mut asm, RCX, false);
    inc(&mut asm, RDI);
    asm.hlt();
    for fast in [false, true] {
        for rflags_if in [false, true] {
            let outcome = check_cr8_every_budget_with(
                &format!("cr8 next to rdtsc, fast {fast}, IF {rflags_if}"),
                44,
                &asm.bytes,
                rflags_if,
                0xF0,
                &[CLASS3],
                fast,
            );
            assert!(outcome.stats.rdtsc_calls > 0, "{:?}", outcome.stats);
            assert_eq!(
                outcome.stats.fast_transitions > 0,
                fast,
                "{:?}",
                outcome.stats
            );
            let counters = irq_counters_of(&outcome.turbo);
            if rflags_if {
                assert_eq!(counters.irqs_delivered, 1, "{counters:?}");
            } else {
                // The boundaries after the lowering writes up to the raise (2) and to the HLT (2).
                assert_eq!(counters.irq_refused_masked, 4, "{counters:?}");
            }
        }
    }
}

/// J1-B review (S5): STI, then CR8 writes (lower, raise) right after it — in the shadow with IF = 0
/// at the start, outside it with IF = 1 already; every budget.
#[test]
fn cr8_writes_after_sti() {
    for rflags_if in [false, true] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm32(RCX, 0);
        asm.mov_imm32(RSI, 15);
        inc(&mut asm, RDX);
        asm.raw(&[0xFB]);
        mov_to_cr8(&mut asm, RCX, false);
        mov_to_cr8(&mut asm, RSI, false);
        inc(&mut asm, RDX);
        asm.hlt();
        let outcome = check_cr8_every_budget(
            &format!("sti then cr8, IF {rflags_if}"),
            45,
            &asm.bytes,
            rflags_if,
            0xF0,
            &[CLASS3],
        );
        assert_eq!(irq_counters_of(&outcome.turbo).irqs_delivered, 1);
    }
}

/// REG-PIN stage 3: STI with IF = 0 and no vector deliverable (none requested, or one held back by
/// TPR 0xF0), so the run goes on after it (`sti_helper`); the CR8 write right after it is the
/// instruction of its shadow: it ends the shadow before the boundary it polls, so lowering CR8
/// there releases the held vector at the boundary after the write (delivered, no refusal for the
/// shadow), and raising it holds the vector back; every budget.
#[test]
fn a_cr8_write_in_the_shadow_of_an_sti_the_run_went_on_after() {
    for request in [&[][..], &[CLASS3][..]] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm32(RCX, 0);
        asm.mov_imm32(RSI, 15);
        inc(&mut asm, RDX);
        asm.raw(&[0xFB]);
        mov_to_cr8(&mut asm, RCX, false);
        inc(&mut asm, RDX);
        mov_to_cr8(&mut asm, RSI, false);
        inc(&mut asm, RDX);
        asm.hlt();
        let outcome = check_cr8_every_budget(
            &format!("sti, then cr8 in its shadow, request {request:x?}"),
            47,
            &asm.bytes,
            false,
            0xF0,
            request,
        );
        assert_eq!(outcome.stats.sti_inline, 1, "{:?}", outcome.stats);
        let counters = irq_counters_of(&outcome.turbo);
        assert_eq!(counters.irq_refused_shadow, 0, "{counters:?}");
        assert_eq!(
            counters.irqs_delivered,
            request.len() as u64,
            "{counters:?}"
        );
    }
}

/// J1-B review (S6): CR8 writes around stores to the device page (each store ends the run at the
/// boundary after it, where the loop polls), IF = 0 and 1; every budget.
#[test]
fn cr8_writes_around_device_stores() {
    for rflags_if in [false, true] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm32(RCX, 0);
        asm.mov_imm32(RSI, 15);
        asm.mov_imm(RDI, MMIO_LINEAR);
        inc(&mut asm, RDX);
        mov_to_cr8(&mut asm, RCX, false);
        asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0x20), &[]);
        mov_to_cr8(&mut asm, RSI, false);
        asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0x28), &[]);
        mov_to_cr8(&mut asm, RCX, false);
        inc(&mut asm, RDX);
        asm.hlt();
        let outcome = check_cr8_every_budget(
            &format!("cr8 around device stores, IF {rflags_if}"),
            46,
            &asm.bytes,
            rflags_if,
            0xF0,
            &[CLASS3],
        );
        assert!(outcome.report.mmio_written || rflags_if);
    }
}

/// A `MOV CR8` inside a run polls the source at the boundary after it, and with a vector held
/// back by IF = 0 the boundaries after it in the segment count as refused at the run's end
/// (`ctx.masked`). A run that polls between segments (`run_with_boundary`, the boot processor's
/// exact polling) counts refusals only at the boundaries its callback polls: the helper leaves
/// `ctx.masked` at 0 there, so a long segment counts no refusal it did not poll.
#[test]
fn a_cr8_write_marks_the_segment_masked_only_outside_the_exact_polling() {
    let Some(arena) = crate::turbo::test_arena() else {
        return;
    };
    let mut engine = TurboEngine::new(arena).expect("turbo engine");
    let machine = Machine::new(1);
    let paging = crate::page_walk::Long64ProbeConfig::new(CR0, machine.cr3, CR4, machine.efer)
        .expect("test paging configuration");
    for exact in [false, true] {
        let mut source = TestSource {
            pending: Some(CLASS3),
            acknowledged: Vec::new(),
            line: DeviceLine::default(),
        };
        let mut counters = crate::irq_source::IrqCounters::default();
        let device_accesses = std::sync::atomic::AtomicU64::new(0);
        let mut hook = crate::irq_source::IrqBoundaryHook {
            source: &mut source,
            counters: &mut counters,
            delivered_mirror: None,
            boundary_flags: 0,
            device_accesses: Some(&device_accesses),
            polled: None,
            observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
            cr8: None,
        };
        let cell = std::cell::Cell::new(0u8);
        let (mut quantum_base, mut instruction_budget) = (0, 100);
        let mut env =
            super::scalar_helper_env(&machine, &mut quantum_base, &mut instruction_budget);
        env.ram = machine.bus.physical_memory();
        env.paging = paging;
        // SAFETY (the transmute): lifetime only; the hook outlives the helper call below.
        env.irq = Some(unsafe {
            std::mem::transmute::<
                &mut crate::irq_source::IrqBoundaryHook<'_>,
                *mut crate::irq_source::IrqBoundaryHook<'static>,
            >(&mut hook)
        });
        env.engine = &mut *engine;
        engine.exact_run = exact;
        // SAFETY: all-zero is valid for the integer and nullable raw-pointer fields of the
        // context; the helper reads only `env`, `cr8`, `seg_start`, `run_retired` and `masked`.
        let mut ctx: super::super::TurboCtx = unsafe { std::mem::zeroed() };
        ctx.env = (&mut env as *mut super::super::RunEnv<'_>).cast();
        ctx.cr8 = &cell as *const std::cell::Cell<u8> as usize;
        ctx.seg_start = 10;
        let mut state = machine.state.clone();
        state.rflags &= !IF;
        state.sti_shadow = Some(StiShadow::Clear);
        // SAFETY: the context points at a live RunEnv whose engine, hook and CR8 cell outlive the
        // call.
        let deliverable = unsafe { super::super::cr8_helper(&mut ctx, &mut state, 2, 6) };
        assert_eq!(
            deliverable, 0,
            "exact {exact}: IF = 0 holds the vector back"
        );
        assert_eq!(cell.get(), 2);
        assert_eq!(
            ctx.run_retired, 4,
            "exact {exact}: the segment before the write"
        );
        assert_eq!(ctx.seg_start, 6);
        assert_eq!(ctx.masked, u64::from(!exact), "exact {exact}");
        assert_eq!(
            counters.irq_refused_masked, 0,
            "exact {exact}: the poll counts nothing"
        );
    }
    engine.exact_run = false;
}

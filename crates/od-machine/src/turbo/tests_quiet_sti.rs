//! The tests of REG-PIN stage 3 (`docs/reports/S7-32-REG-PIN.md`): accesses of generated code to
//! a device whose accesses are quiet (`BusDevice::quiet_accesses`, NVRAM) go on in the run, an STI
//! that finds no vector at the boundary after it goes on in the run (`sti_helper`, the shadow
//! settled by `sti_shadow_settle`), the direct-mapped memo of page-table frames
//! (`TableWatchMemo`) and the cached words of the pinned registers (`jit::emit_pins`).
//!
//! Every program runs through the general step and through the engine and is compared as
//! [`difference`] compares it (state with the STI shadow, RAM, the device's log, the interrupt
//! source and every counter of the hook), in both memory orders and, where the path differs by the
//! instruction at which a run ends, with every budget up to the whole call; the engine's counters
//! then show that the path under test was taken.
//! A child module of the differential tests: it uses their machine, cases and encoder as they are.

use super::*;
use crate::turbo::{TableWatchMemo, jit};

/// `INC RDX`.
const INC_RDX: [u8; 3] = [0x48, 0xFF, 0xC2];
const STI: u8 = 0xFB;
const CLI: u8 = 0xFA;
/// `RDTSC`.
const RDTSC: [u8; 2] = [0x0F, 0x31];

/// The device of the machine answers every access quietly, as NVRAM does (its writes leave the
/// board nothing to do either).
fn quiet(machine: &mut Machine) {
    let mut device = machine.mmio.lock().unwrap();
    device.quiet = true;
    device.quiet_writes = true;
}

/// The pieces one after another, then HLT.
fn program(pieces: &[&[u8]]) -> Vec<u8> {
    let mut bytes: Vec<u8> = pieces.concat();
    bytes.push(0xF4);
    bytes
}

/// `DEC ECX`; `JNZ rel32` to `target`.
fn loop_back(asm: &mut Asm, target: u64) {
    asm.op(&[], 4, &[0xFF], 1, Rm::R(RCX), &[]);
    let end = asm.pc() + 6;
    asm.raw(&[0x0F, 0x85]);
    asm.raw(&(target.wrapping_sub(end) as i32).to_le_bytes());
}

/// A loop of device reads and writes of every width through `MMIO_LINEAR` (RDI) with RAM work
/// between them: six device accesses per iteration.
fn device_loop(iterations: u32) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    asm.mov_imm32(RCX, iterations);
    let top = asm.pc();
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x01], RAX, Rm::R(R10), &[]);
    asm.op(&[], 4, &[0x89], R10, Rm::M(RDI, 0x48), &[]);
    asm.op(&[], 8, &[0x01], RAX, Rm::M(RBX, 0x10), &[]);
    asm.op(&[], 2, &[0x8B], RDX, Rm::M(RDI, 0x52), &[]);
    asm.op(&[], 1, &[0x88], RDX, Rm::M(RDI, 0x61), &[]);
    asm.op(&[], 8, &[0x8B], RSI, Rm::M(RDI, 0x78), &[]);
    asm.op(&[], 8, &[0x89], RSI, Rm::M(RDI, 0x80), &[]);
    loop_back(&mut asm, top);
    asm.hlt();
    asm.bytes
}

/// `program` at `CODE` (after `prepare`) through the general step and the engine in both memory
/// orders, with every budget from 1 to what the whole call retires: the outcomes (Relaxed, TSO),
/// the one of budget `b` at index `b - 1`, the whole call's last; the whole call ran in generated
/// code.
fn every_budget(
    name: &str,
    program: &[u8],
    prepare: &dyn Fn(&mut Machine),
) -> Vec<(Outcome, Outcome)> {
    let setup = |machine: &mut Machine| {
        machine.code(CODE, program);
        prepare(machine);
    };
    let case = |budget: u64| {
        Case::new(format!("{name}, budget {budget}"), 1, &setup)
            .program(program)
            .budget(budget)
    };
    let whole = case(100_000).check_both_orders();
    assert_generated(&whole.0, name);
    assert_generated(&whole.1, name);
    let mut outcomes: Vec<_> = (1..whole.0.retired)
        .map(|budget| case(budget).check_both_orders())
        .collect();
    outcomes.push(whole);
    outcomes
}

/// The interrupt counters of the hook of a machine with the test source.
fn counters(machine: &Machine) -> crate::irq_source::IrqCounters {
    machine.irq.as_ref().expect("the test source").counters
}

// ---- quiet device accesses ------------------------------------------------------------------------

/// Device reads and writes of every width in a loop: with a quiet device the run goes on after
/// each of them (the whole loop is one run after the first boundary) and nothing is counted as a
/// device access; the writes are reported as every write is; with an ordinary device each access ends the run at
/// the boundary after it, as before. Both match the general step (the device's log included) in
/// both memory orders, through the device cache (interleaved mode) and through the walk of every
/// access (parallel mode, no cache).
#[test]
fn quiet_device_accesses_go_on_in_the_run_and_match_the_general_step() {
    let program = device_loop(10);
    for parallel in [false, true] {
        for quiet_device in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x9E1));
                if parallel {
                    machine
                        .bus
                        .set_execution_mode(crate::ExecutionMode::Parallel);
                }
                if quiet_device {
                    quiet(machine);
                }
            };
            let name = format!("device loop, parallel {parallel}, quiet {quiet_device}");
            let (relaxed, tso) = Case::new(&name, 1, &prepare)
                .program(&program)
                .check_both_orders();
            for outcome in [&relaxed, &tso] {
                let stats = &outcome.stats;
                assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
                assert_eq!(stats.mmio_accesses, 60, "{name}: {stats:?}");
                // A write to a quiet device is reported as every write is (the loop of this
                // harness does not end its quantum after device writes: it goes on in the run).
                assert!(outcome.report.mmio_written, "{name}");
                let counted = outcome
                    .turbo
                    .device_accesses
                    .load(std::sync::atomic::Ordering::Relaxed);
                if quiet_device {
                    assert_eq!(stats.mmio_quiet_accesses, 60, "{name}: {stats:?}");
                    assert!(stats.runs <= 2, "{name}: {stats:?}");
                    assert_eq!(counted, 0, "{name}");
                } else {
                    assert_eq!(stats.mmio_quiet_accesses, 0, "{name}: {stats:?}");
                    assert!(stats.runs >= 60, "{name}: {stats:?}");
                    assert_eq!(counted, 60, "{name}");
                }
            }
        }
    }
}

/// Quiet device accesses with every budget: a run that ends anywhere in the loop (after a quiet
/// access, before it, inside a block) matches the general step.
#[test]
fn quiet_device_accesses_match_the_general_step_with_every_budget() {
    let program = device_loop(2);
    let outcomes = every_budget("quiet device loop", &program, &|machine| {
        randomize(machine, &mut Rng::new(0x9E2));
        quiet(machine);
    });
    let (relaxed, tso) = outcomes.last().unwrap();
    assert_eq!(relaxed.stats.mmio_quiet_accesses, 12, "{:?}", relaxed.stats);
    assert_eq!(tso.stats.mmio_quiet_accesses, 12, "{:?}", tso.stats);
}

/// A quiet device refuses a read and a write (its refusing registers) after quiet accesses that
/// went on in the run: the refusal ends the run as the general step's does, as for any device;
/// the accesses before it were quiet.
#[test]
fn a_refusal_of_a_quiet_device_matches_the_general_step() {
    for (name, refused) in [
        ("read", &[0x8B, 0x87, 0xE0, 0x0F, 0x00, 0x00][..]), // mov eax, [rdi + 0xFE0]
        ("write", &[0x89, 0x87, 0xE4, 0x0F, 0x00, 0x00][..]), // mov [rdi + 0xFE4], eax
    ] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, MMIO_LINEAR);
        for _ in 0..2 {
            asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
            asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, 0x44), &[]);
        }
        asm.raw(refused);
        asm.bump(RSI);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            quiet(machine);
        };
        let (relaxed, tso) = Case::new(format!("quiet device refusal, {name}"), 1, &prepare)
            .program(&program)
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_ne!(outcome.report.exit, "Run(Halted)", "{name}");
            assert_eq!(outcome.stats.mmio_quiet_accesses, 4, "{:?}", outcome.stats);
            // The quiet writes before the refusal are reported as every write is.
            assert!(outcome.report.mmio_written, "{name}");
        }
    }
}

/// A vector held back by IF = 0 while quiet device accesses go on in the run: every boundary of
/// the run counts a refusal at the end of the run as the general step's polls count them (a quiet
/// access does not move the device-access count, so the saved answer stands); then STI, and the
/// vector is delivered after the instruction in its shadow.
#[test]
fn quiet_device_accesses_with_a_vector_held_back_count_the_refusals() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    for _ in 0..3 {
        asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
        asm.raw(&INC_RDX);
        asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, 0x44), &[]);
    }
    asm.raw(&[STI]);
    asm.raw(&INC_RDX);
    asm.raw(&INC_RDX);
    asm.hlt();
    let outcomes = every_budget("quiet accesses, vector held", &asm.bytes, &|machine| {
        quiet(machine);
        machine.idt();
        machine.state.rflags &= !IF;
        machine.irq.as_mut().unwrap().source.pending = Some(0x30);
    });
    let (relaxed, tso) = outcomes.last().unwrap();
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.acknowledged, [0x30]);
        assert_eq!(outcome.stats.mmio_quiet_accesses, 6, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.sti_inline, 0, "{:?}", outcome.stats);
        let counters = counters(&outcome.turbo);
        assert!(counters.irq_refused_masked >= 8, "{counters:?}");
        assert_eq!(counters.irq_refused_shadow, 1, "{counters:?}");
    }
}

// ---- STI that goes on in the run ------------------------------------------------------------------

/// STI with IF = 0 and no vector: the run goes on after it. With the STI the last instruction of
/// the budget the shadow still blocks after the call (the next instruction is the loop's, in the
/// shadow); with one instruction after it the shadow is over. Every budget matches the general
/// step (the shadow is part of the compared state).
#[test]
fn sti_without_a_vector_goes_on_in_the_run() {
    let program = program(&[&INC_RDX, &INC_RDX, &[STI], &INC_RDX, &INC_RDX]);
    let outcomes = every_budget("sti, no vector", &program, &|machine| {
        machine.state.rflags &= !IF;
    });
    // Budget 3: the STI is the last instruction (the first one ran alone: the first boundary of
    // the call asked the source).
    for (budget, shadow) in [(3, StiShadow::Blocking), (4, StiShadow::Clear)] {
        let (relaxed, tso) = &outcomes[budget - 1];
        for outcome in [relaxed, tso] {
            assert_eq!(outcome.state.sti_shadow, Some(shadow), "budget {budget}");
            assert_ne!(outcome.state.rflags & IF, 0, "budget {budget}");
            assert_eq!(outcome.stats.sti_inline, 1, "{:?}", outcome.stats);
        }
    }
    let (relaxed, tso) = outcomes.last().unwrap();
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.sti_inline, 1, "{:?}", outcome.stats);
        assert!(outcome.stats.runs <= 2, "{:?}", outcome.stats);
        assert_eq!(outcome.state.sti_shadow, Some(StiShadow::Clear));
    }
}

/// STI with IF = 1 already: no shadow, the run goes on; not counted as an STI that set IF.
#[test]
fn sti_with_interrupts_enabled_goes_on_without_a_shadow() {
    let program = program(&[&INC_RDX, &INC_RDX, &[STI], &INC_RDX, &INC_RDX]);
    let outcomes = every_budget("sti, IF 1", &program, &|machine| {
        machine.state.rflags |= IF;
    });
    let (relaxed, tso) = &outcomes[2];
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.state.sti_shadow, Some(StiShadow::Clear));
    }
    let (relaxed, tso) = outcomes.last().unwrap();
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.stats.sti_inline, 0, "{:?}", outcome.stats);
        assert!(outcome.stats.runs <= 2, "{:?}", outcome.stats);
    }
}

/// STI with a vector waiting (held back by IF = 0 until then): the boundary after the STI is the
/// loop's, as before (a refusal for the shadow there, the delivery after the next instruction);
/// the refusals, the delivery and the state match the general step with every budget.
#[test]
fn sti_with_a_vector_waiting_leaves_at_the_boundary_after_it() {
    for first in [false, true] {
        // `first`: the STI is the first instruction of the call.
        let pieces: Vec<&[u8]> = if first {
            vec![&[STI], &INC_RDX, &INC_RDX]
        } else {
            vec![&INC_RDX, &INC_RDX, &[STI], &INC_RDX, &INC_RDX]
        };
        let program = program(&pieces);
        let outcomes = every_budget(
            &format!("sti, vector waiting, first {first}"),
            &program,
            &|machine| {
                machine.idt();
                machine.state.rflags &= !IF;
                machine.irq.as_mut().unwrap().source.pending = Some(0x30);
            },
        );
        let (relaxed, tso) = outcomes.last().unwrap();
        for outcome in [relaxed, tso] {
            assert_eq!(outcome.acknowledged, [0x30]);
            assert_eq!(outcome.stats.sti_inline, 0, "{:?}", outcome.stats);
            let counters = counters(&outcome.turbo);
            assert_eq!(counters.irq_refused_shadow, 1, "{counters:?}");
            assert_eq!(counters.irqs_delivered, 1, "{counters:?}");
        }
    }
}

/// STI without an interrupt hook (no source): the boundary after it is the loop's, as before.
#[test]
fn sti_without_an_interrupt_hook_leaves_at_the_boundary_after_it() {
    let program = program(&[&INC_RDX, &INC_RDX, &[STI], &INC_RDX, &INC_RDX]);
    let outcomes = every_budget("sti, no hook", &program, &|machine| {
        machine.state.rflags &= !IF;
        machine.irq = None;
    });
    let (relaxed, tso) = outcomes.last().unwrap();
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.sti_inline, 0, "{:?}", outcome.stats);
    }
}

/// `sti_helper` asks the source itself when the hook keeps an answer (`polled` is `Some`), and
/// that question finds a vector the start of the run did not see: the helper returns 2 (the
/// boundary after the STI is the loop's) with IF and the shadow set, takes back the refusal its
/// question counted (the loop polls that boundary again and counts it there), does not count an
/// STI that went on in the run and leaves no shadow to settle; nothing is acknowledged. Two ways
/// to that answer: a source stable between device accesses whose kept answer is stale (a device
/// access since), and a source without a cache contract under `RetainLast`, which keeps its
/// answer but asks again every time. The same calls with the source quiet return 0 (the run goes
/// on, one STI counted, the shadow left to settle after the next instruction).
#[test]
fn sti_helper_whose_own_question_finds_a_vector_leaves_at_the_boundary() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Source {
        pending: Arc<AtomicBool>,
        stable: bool,
        acknowledged: usize,
    }
    impl crate::irq_source::BoardIrqSource for Source {
        fn stable_between_device_accesses(&self) -> bool {
            self.stable
        }
        fn pending_vector(&self) -> Option<u8> {
            self.pending.load(Ordering::Relaxed).then_some(0x41)
        }
        fn acknowledge(&mut self, _: u8) {
            self.acknowledged += 1;
        }
        fn next_deadline_ns(&self) -> Option<u64> {
            None
        }
    }

    for (stable, policy) in [
        (true, crate::irq_source::IrqObservationPolicy::CacheableOnly),
        (false, crate::irq_source::IrqObservationPolicy::RetainLast),
    ] {
        for raised in [true, false] {
            let what = format!("stable {stable}, vector {raised}");
            let machine = Machine::new(1);
            let mut engine = Engine::take(&machine);
            let pending = Arc::new(AtomicBool::new(false));
            let mut source = Source {
                pending: Arc::clone(&pending),
                stable,
                acknowledged: 0,
            };
            let mut counters = crate::irq_source::IrqCounters::default();
            let mut hook = crate::irq_source::IrqBoundaryHook {
                source: &mut source,
                counters: &mut counters,
                delivered_mirror: None,
                boundary_flags: 0,
                device_accesses: Some(&machine.device_accesses),
                polled: None,
                observation_policy: policy,
                cr8: None,
            };
            let mut state = LongModeState::default();
            state.rip = CODE + 0x40;
            state.rflags = 0x2;
            state.sti_shadow = Some(StiShadow::Clear);
            // The first boundary of the run: no vector, the answer is kept.
            assert_eq!(
                crate::paged_memory_adapter::poll_pending_irq(&mut hook, &state),
                None,
                "{what}"
            );
            assert!(hook.polled.is_some(), "{what}");
            if stable {
                // A device access since the kept answer: the stable source is asked again.
                machine.device_accesses.fetch_add(1, Ordering::Relaxed);
            }
            pending.store(raised, Ordering::Relaxed);
            let mut quantum_base = 0;
            let mut instruction_budget = 10;
            let mut env = crate::turbo::RunEnv {
                ram: machine.bus.physical_memory(),
                paging: crate::page_walk::Long64ProbeConfig::new(
                    0x8000_0033,
                    machine.cr3,
                    1 << 5,
                    (1 << 8) | (1 << 10) | (1 << 11),
                )
                .unwrap(),
                context: context(),
                engine: engine.get(),
                rdtsc: None,
                parallel_rdtsc: None,
                fast: None,
                // SAFETY: the hook and everything it refers to outlive the helper call below.
                irq: Some(unsafe {
                    std::mem::transmute::<
                        &mut crate::irq_source::IrqBoundaryHook<'_>,
                        *mut crate::irq_source::IrqBoundaryHook<'static>,
                    >(&mut hook)
                }),
                executed_at_start: 0,
                quantum_base: &mut quantum_base,
                instruction_budget: &mut instruction_budget,
                cpl: 0,
                mode: crate::turbo::CodeMode::Supervisor,
                tick: None,
                tsc_next: None,
                fp: None,
                fp_sse_declared: false,
                mmio: None,
                port: None,
                cr8: None,
                native_stop: None,
                kick_peer: None,
                privileged: None,
            };
            // SAFETY: all-zero is valid for the integer and nullable raw-pointer fields of
            // TurboCtx; the helper reads `env`, the segment counters, `masked` and the STI fields.
            let mut ctx: crate::turbo::TurboCtx = unsafe { std::mem::zeroed() };
            ctx.env = (&mut env as *mut crate::turbo::RunEnv<'_>).cast();
            ctx.seg_start = 5;
            ctx.run_retired = 7;
            let inline_before = engine.get().stats.sti_inline;

            // SAFETY: ctx points to the live RunEnv; the state, the hook and the engine outlive
            // the call. Two instructions of the segment retired before the STI.
            let status = unsafe { crate::turbo::sti_helper(&mut ctx, &mut state, 3) };

            assert_ne!(state.rflags & IF, 0, "{what}");
            assert_eq!(state.sti_shadow, Some(StiShadow::Blocking), "{what}");
            // SAFETY: the hook is not used by anything else after the call.
            let hook = unsafe { &mut *env.irq.unwrap() };
            assert_eq!(hook.counters.irq_refused_masked, 0, "{what}");
            assert_eq!(hook.counters.irq_refused_shadow, 0, "{what}");
            assert_eq!(hook.counters.irqs_delivered, 0, "{what}");
            let sti_inline = engine.get().stats.sti_inline - inline_before;
            if raised {
                assert_eq!(status, 2, "{what}");
                assert_eq!((ctx.sti_pending, sti_inline), (0, 0), "{what}");
            } else {
                assert_eq!(status, 0, "{what}");
                assert_eq!(
                    (ctx.sti_pending, ctx.sti_mark, sti_inline),
                    (1, 10, 1),
                    "{what}"
                );
            }
            assert_eq!(source.acknowledged, 0, "{what}");
        }
    }
}

/// STI; STI after an STI the run went on after: the second one is in the shadow of the first,
/// the general step's (it refuses it); both runs stop there with the shadow blocking.
#[test]
fn sti_in_the_shadow_of_an_sti_the_run_went_on_after() {
    let program = program(&[&INC_RDX, &INC_RDX, &[STI, STI], &INC_RDX]);
    let outcomes = every_budget("sti sti", &program, &|machine| {
        machine.state.rflags &= !IF;
    });
    let (relaxed, tso) = outcomes.last().unwrap();
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.stats.sti_inline, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.state.rip, CODE + 7, "stopped at the second STI");
        assert_eq!(outcome.state.sti_shadow, Some(StiShadow::Blocking));
    }
}

/// An RDTSC right after an STI the run went on after is the instruction of its shadow: the code
/// leaves before it at the loop's boundary and the loop runs it in a run of its own (one
/// instruction in the shadow), as when the STI left; an RDTSC one instruction later runs in the
/// same run (the shadow is over). With and without the fast transition between RDTSC quanta;
/// every budget.
#[test]
fn rdtsc_in_the_shadow_of_an_sti_the_run_went_on_after() {
    for fast_quantum in [false, true] {
        for later in [false, true] {
            let pieces: Vec<&[u8]> = if later {
                vec![&INC_RDX, &INC_RDX, &[STI], &INC_RDX, &RDTSC, &INC_RDX]
            } else {
                vec![&INC_RDX, &INC_RDX, &[STI], &RDTSC, &INC_RDX, &INC_RDX]
            };
            let program = program(&pieces);
            let outcomes = every_budget(
                &format!("sti rdtsc, later {later}, fast {fast_quantum}"),
                &program,
                &|machine| {
                    machine.state.rflags &= !IF;
                    machine.fast_quantum = fast_quantum;
                },
            );
            let (relaxed, tso) = outcomes.last().unwrap();
            for outcome in [relaxed, tso] {
                assert_eq!(outcome.report.exit, "Run(Halted)");
                assert_eq!(outcome.stats.sti_inline, 1, "{:?}", outcome.stats);
                // The RDTSC of generated code: in the run, or (in the shadow) in the loop's
                // one-instruction run after the code left before it.
                assert_eq!(outcome.stats.rdtsc_calls, 1, "{:?}", outcome.stats);
                if later {
                    assert!(outcome.stats.runs <= 2, "{:?}", outcome.stats);
                } else {
                    assert_eq!(outcome.stats.runs, 3, "{:?}", outcome.stats);
                }
            }
        }
    }
}

/// STI, then CLI and STI again in the same run (the CLI right in the shadow, and after one more
/// instruction): each STI sets IF again and the run goes on after both; every budget.
#[test]
fn sti_cli_sti_in_one_run() {
    for gap in [false, true] {
        let pieces: Vec<&[u8]> = if gap {
            vec![&INC_RDX, &[STI], &INC_RDX, &[CLI, STI], &INC_RDX]
        } else {
            vec![&INC_RDX, &[STI, CLI, STI], &INC_RDX, &INC_RDX]
        };
        let program = program(&pieces);
        let outcomes = every_budget(&format!("sti cli sti, gap {gap}"), &program, &|machine| {
            machine.state.rflags &= !IF;
        });
        let (relaxed, tso) = outcomes.last().unwrap();
        for outcome in [relaxed, tso] {
            assert_eq!(outcome.report.exit, "Run(Halted)");
            assert_eq!(outcome.stats.sti_inline, 2, "{:?}", outcome.stats);
            assert!(outcome.stats.runs <= 2, "{:?}", outcome.stats);
        }
    }
}

/// A quiet device access in the shadow of an STI the run went on after and one after it: the run
/// goes on through both (the access is the instruction of the shadow).
#[test]
fn a_quiet_device_access_in_the_shadow_of_an_sti() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    asm.raw(&INC_RDX);
    asm.raw(&[STI]);
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, 0x44), &[]);
    asm.raw(&INC_RDX);
    asm.hlt();
    let outcomes = every_budget("sti, quiet access in its shadow", &asm.bytes, &|machine| {
        machine.state.rflags &= !IF;
        quiet(machine);
    });
    let (relaxed, tso) = outcomes.last().unwrap();
    for outcome in [relaxed, tso] {
        assert_eq!(outcome.stats.sti_inline, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.mmio_quiet_accesses, 2, "{:?}", outcome.stats);
        assert!(outcome.stats.runs <= 2, "{:?}", outcome.stats);
    }
}

// ---- the table watch memo -------------------------------------------------------------------------

/// The memo is direct-mapped by the frame: a frame with the same index takes the entry of another
/// (that one is then a miss, its membership stays `pt_frames`'), a frame with another index keeps
/// its entry, `forget` of a frame whose entry another frame holds leaves that entry, a role changes
/// in place, `clear` empties every entry, and frames of all the indices are held at once.
#[test]
fn table_watch_memo_is_direct_mapped_by_the_frame() {
    let a = PT_A >> 12;
    let b = (a + 1..)
        .find(|&frame| TableWatchMemo::index(frame) == TableWatchMemo::index(a))
        .unwrap();
    let c = a + 1;
    assert_ne!(TableWatchMemo::index(c), TableWatchMemo::index(a));
    let mut memo = TableWatchMemo::new();
    memo.remember(a, 1);
    memo.remember(c, 2);
    assert_eq!(memo.levels_for(a), Some(1));
    assert_eq!(memo.levels_for(c), Some(2));
    // The collision: `b` takes the entry of `a`.
    memo.remember(b, 3);
    assert_eq!(memo.levels_for(a), None);
    assert!(!memo.has_role(a, 1));
    assert_eq!(memo.levels_for(b), Some(3));
    assert!(memo.has_role(b, 2));
    assert_eq!(memo.levels_for(c), Some(2));
    // Forgetting `a` leaves the entry of `b`; forgetting `b` empties it.
    memo.forget(a);
    assert_eq!(memo.levels_for(b), Some(3));
    memo.forget(b);
    assert_eq!(memo.levels_for(b), None);
    assert_eq!(memo.levels_for(c), Some(2));
    // A role change in place.
    memo.remember(c, 1);
    assert!(memo.has_role(c, 1) && !memo.has_role(c, 2));
    memo.remember(c, 3);
    assert!(memo.has_role(c, 1) && memo.has_role(c, 2));
    // `clear`.
    memo.remember(a, 1);
    memo.clear();
    for frame in [a, b, c] {
        assert_eq!(memo.levels_for(frame), None);
    }
    // One frame of every index at once.
    let frames: Vec<u64> = (0..super::super::TABLE_WATCH_MEMO_SIZE as u64).collect();
    let mut indices: Vec<usize> = frames.iter().map(|&f| TableWatchMemo::index(f)).collect();
    indices.sort_unstable();
    indices.dedup();
    assert_eq!(indices.len(), frames.len());
    for &frame in &frames {
        memo.remember(frame, 1 + (frame % 3) as u8);
    }
    for &frame in &frames {
        assert_eq!(memo.levels_for(frame), Some(1 + (frame % 3) as u8));
    }
}

// ---- the cached words of the pinned registers -----------------------------------------------------

/// `jit::emit_pins` emits exactly `jit::pin_words` for both directions, at the offset of the
/// registers in the state (the words it keeps) and at another one (built for the call), after
/// what the buffer held, again and again.
#[test]
fn emit_pins_emits_the_pin_words_in_both_directions() {
    let gpr = std::mem::offset_of!(LongModeState, gpr) as u32;
    const NOP: u32 = 0xD503_201F;
    for base in [gpr, 4096, gpr, 8] {
        for load in [true, false] {
            let mut asm = od_jit::arm64::a64::Asm::new();
            asm.emit(NOP);
            jit::emit_pins(&mut asm, base, load);
            jit::emit_pins(&mut asm, base, load);
            let words = jit::pin_words(base, load);
            assert!(!words.is_empty());
            assert_eq!(asm.words[0], NOP);
            assert_eq!(
                &asm.words[1..=words.len()],
                words.as_slice(),
                "{base} {load}"
            );
            assert_eq!(
                &asm.words[1 + words.len()..],
                words.as_slice(),
                "{base} {load}"
            );
        }
    }
}

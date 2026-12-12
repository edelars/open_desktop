//! ADR-0023 slices C5a and C5b: the differential tests of the turbo engine at CPL3 (plan C5,
//! `work/s7-32/c5/plan-c5.md`, C5a-5, C5b-1, C5b-3, C5b-4) on the CPL3 machine of
//! [`Machine::user`]: the general step against the engine with its CPL3 code modes (`User`, the
//! templates of class `Neutral`; `UserNoCode`, none). A child module of the differential tests: it
//! uses their machine, cases and templates as they are.

use super::*;
use crate::turbo::MemoryOrder;
use crate::turbo::{CodeMode, jit};
use od_isa::long_decode::Operation;

const CPL3_MEMORY_ORDERS: [MemoryOrder; 2] = [MemoryOrder::Relaxed, MemoryOrder::Tso];

/// Run a CPL3 differential program with the same inputs under both turbo memory orders.
fn run_program_user_both_orders(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
) -> Result<(Outcome, Outcome), String> {
    run_program_user_iopl_both_orders(name, seed, rip, program, budget, 0)
}

fn run_program_user_iopl_both_orders(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
    iopl: u64,
) -> Result<(Outcome, Outcome), String> {
    let relaxed = super::run_program_user_iopl_at_order(
        name,
        seed,
        rip,
        program,
        budget,
        iopl,
        MemoryOrder::Relaxed,
    )?;
    let tso = super::run_program_user_iopl_at_order(
        name,
        seed,
        rip,
        program,
        budget,
        iopl,
        MemoryOrder::Tso,
    )?;
    assert_order_parity(&relaxed, &tso);
    Ok((relaxed, tso))
}

fn assert_order_parity(relaxed: &Outcome, tso: &Outcome) {
    assert_eq!(relaxed.report, tso.report, "Relaxed/TSO report parity");
    assert_eq!(relaxed.state, tso.state, "Relaxed/TSO guest state parity");
    assert_eq!(
        relaxed.retired, tso.retired,
        "Relaxed/TSO retirement parity"
    );
}

fn assert_both_outcomes(pair: &(Outcome, Outcome), assert_outcome: impl Fn(&Outcome)) {
    assert_outcome(&pair.0);
    assert_outcome(&pair.1);
}

trait Cpl3BothOrderCheck {
    fn check_cpl3_both_orders(&self) -> Outcome;

    fn check_cpl3_both_orders_with(&self, assert_outcome: impl Fn(&Outcome)) -> Outcome;
}

/// Check each order against the general step separately, then compare the visible outcome and
/// generated-code coverage summaries before returning the TSO outcome to existing assertions.
fn run_case_order(case: &Case<'_>, order: MemoryOrder) -> Outcome {
    case.with_order(order)
        .run()
        .unwrap_or_else(|message| panic!("turbo mismatch: {message}"))
}

impl Cpl3BothOrderCheck for Case<'_> {
    fn check_cpl3_both_orders(&self) -> Outcome {
        self.check_cpl3_both_orders_with(|_| {})
    }

    fn check_cpl3_both_orders_with(&self, assert_outcome: impl Fn(&Outcome)) -> Outcome {
        let relaxed = run_case_order(self, MemoryOrder::Relaxed);
        assert_outcome(&relaxed);
        let relaxed_summary = outcome_order_summary(&relaxed);
        drop(relaxed);
        let tso = run_case_order(self, MemoryOrder::Tso);
        assert_outcome(&tso);
        assert_eq!(
            relaxed_summary,
            outcome_order_summary(&tso),
            "Relaxed/TSO CPL3 outcome parity"
        );
        tso
    }
}

fn outcome_order_summary(outcome: &Outcome) -> (String, LongModeState, u64) {
    (
        format!("{:?}", outcome.report),
        outcome.state.clone(),
        outcome.retired,
    )
}

fn check_templates_user_both_orders(names: &[&str], seeds: u64, slow: &[&str]) {
    for order in CPL3_MEMORY_ORDERS {
        super::check_templates_user_at(names, seeds, slow, order);
    }
}

// ---- slice C5a: the engine at CPL3 without templates (C5a-0, C5a-1, C5a-2, C5a-5; reviews F1-F3) ----

#[test]
fn user_machine_runs_a_user_program_through_the_general_step() {
    // mov eax, [rbx]; add [rbx+8], eax; hlt (#GP(0) at CPL3, delivered through TSS.RSP0).
    let mut machine = Machine::user(5);
    machine.code(CODE, &[0x8B, 0x03, 0x01, 0x43, 0x08, 0xF4]);
    let user_rsp = machine.state.gpr[Register::Rsp as usize];
    let report = run_reference(&mut machine, 1_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    assert_eq!(report.cpl3_retired, 2);
    assert_eq!(report.delivered_general_protection_faults, 1);
    assert_eq!(report.delivered_page_faults, 0);
    assert_eq!(
        machine.state.cs_selector,
        Some(0x08),
        "the handler runs at CPL0"
    );
    let rsp = machine.state.gpr[Register::Rsp as usize];
    assert_eq!(rsp, KSTACK_TOP - 48, "the frame is on the RSP0 stack");
    let frame: Vec<u64> = (0..6)
        .map(|index| get_qword(&machine.bus, rsp + 8 * index))
        .collect();
    assert_eq!(frame[0], 0, "#GP(0)");
    assert_eq!(frame[1], CODE + 5, "the RIP of the HLT");
    assert_eq!(frame[2], 0x33);
    assert_eq!(frame[4], user_rsp);
    assert_eq!(frame[5], 0x2b);
    // mov eax, [SUPERVISOR]: #PF with U = 1, P = 1 (W = 0), CR2 the address.
    let mut machine = Machine::user(5);
    let mut asm = Asm::new(CODE);
    asm.op(&[], 4, &[0x8B], RAX, Rm::Abs(SUPERVISOR as i32), &[]);
    asm.hlt();
    machine.code(CODE, &asm.bytes);
    let report = run_reference(&mut machine, 1_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    assert_eq!(report.cpl3_retired, 0);
    assert_eq!(report.delivered_page_faults, 1);
    let rsp = machine.state.gpr[Register::Rsp as usize];
    assert_eq!(get_qword(&machine.bus, rsp), P | US);
    assert_eq!(get_qword(&machine.bus, rsp + 8), CODE);
    assert_eq!(machine.state.cr2, Some(SUPERVISOR));
}

/// The fast walk of the engine agrees with the general walker (`translate_long64_2m_ram_read_only`)
/// on every combination of U/S and R/W on every level (4 KiB and 2 MiB leaves), the NX bit of the
/// leaf, EFER.NXE, CR0.WP, CPL0 and CPL3, and read, write and fetch; and on P = 0 at each level.
#[test]
fn fast_translate_agrees_with_the_general_walker_for_every_permission() {
    use crate::turbo::WalkKind;
    use od_isa::memory::AccessKind;
    // PML4_A[1] -> T_PDPT[0] -> T_PD[0] -> T_PT[0] -> FRAME; T_PD[1]: a 2 MiB leaf over frame 0.
    const T_PDPT: u64 = 0xA0000;
    const T_PD: u64 = 0xA1000;
    const T_PT: u64 = 0xA2000;
    const FRAME: u64 = 0xA3000;
    const LINEAR_4K: u64 = (1 << 39) | 0x123;
    const LINEAR_2M: u64 = (1 << 39) | (1 << 21) | FRAME | 0x123;
    fn agree(
        machine: &Machine,
        entries: &[(u64, u64)],
        linear: u64,
        wrong: &mut Vec<String>,
    ) -> u64 {
        for &(address, value) in entries {
            put_qword(&machine.bus, address, value);
        }
        let ram = machine.bus.physical_memory();
        let mut count = 0;
        for nxe in [false, true] {
            for wp in [false, true] {
                let cr0 = if wp { CR0 } else { CR0 & !CR0_WP };
                let efer = if nxe { EFER } else { EFER & !(1 << 11) };
                let paging = crate::Long64ProbeConfig::new(cr0, PML4_A, CR4, efer).unwrap();
                for user in [false, true] {
                    for (fast, kind) in [
                        (WalkKind::Read, AccessKind::Read),
                        (WalkKind::Write, AccessKind::Write),
                        (WalkKind::Fetch, AccessKind::Fetch),
                    ] {
                        let context = AccessContext {
                            privilege: if user {
                                PrivilegeLevel::Ring3
                            } else {
                                PrivilegeLevel::Ring0
                            },
                            ..context()
                        };
                        let expected = crate::page_walk::translate_long64_2m_ram_read_only(
                            ram,
                            &paging,
                            linear,
                            crate::GuestLinearAddress::new(linear),
                            context,
                            kind,
                        )
                        .ok()
                        .map(|physical| physical.get());
                        let actual = crate::turbo::fast_translate(ram, &paging, linear, fast, user)
                            .map(|walk| walk.physical);
                        if expected != actual {
                            wrong.push(format!(
                                "{linear:#x} entries {entries:x?} nxe {nxe} wp {wp} user {user} \
                                 {kind:?}: walker {expected:x?} fast {actual:x?}"
                            ));
                        }
                        count += 1;
                    }
                }
            }
        }
        count
    }
    let machine = Machine::new(3);
    let mut wrong = Vec::new();
    let mut checked = 0;
    let bits = |mask: u32, level: u32| {
        (if mask >> (2 * level) & 1 != 0 { US } else { 0 })
            | (if mask >> (2 * level + 1) & 1 != 0 {
                RW
            } else {
                0
            })
    };
    for nx in [0, NX] {
        for mask in 0..256u32 {
            let entries = [
                (PML4_A + 8, T_PDPT | P | bits(mask, 0)),
                (T_PDPT, T_PD | P | bits(mask, 1)),
                (T_PD, T_PT | P | bits(mask, 2)),
                (T_PT, FRAME | P | bits(mask, 3) | nx),
            ];
            checked += agree(&machine, &entries, LINEAR_4K, &mut wrong);
        }
        for mask in 0..64u32 {
            let entries = [
                (PML4_A + 8, T_PDPT | P | bits(mask, 0)),
                (T_PDPT, T_PD | P | bits(mask, 1)),
                (T_PD + 8, P | PS | bits(mask, 2) | nx),
            ];
            checked += agree(&machine, &entries, LINEAR_2M, &mut wrong);
        }
    }
    // P = 0 at each level (the other rights all granted).
    let full_4k = [
        (PML4_A + 8, T_PDPT | P | US | RW),
        (T_PDPT, T_PD | P | US | RW),
        (T_PD, T_PT | P | US | RW),
        (T_PT, FRAME | P | US | RW),
    ];
    for level in 0..4 {
        let mut entries = full_4k;
        entries[level].1 &= !P;
        checked += agree(&machine, &entries, LINEAR_4K, &mut wrong);
    }
    let full_2m = [
        (PML4_A + 8, T_PDPT | P | US | RW),
        (T_PDPT, T_PD | P | US | RW),
        (T_PD + 8, P | PS | US | RW),
    ];
    for level in 0..3 {
        let mut entries = full_2m;
        entries[level].1 &= !P;
        checked += agree(&machine, &entries, LINEAR_2M, &mut wrong);
    }
    assert!(
        wrong.is_empty(),
        "{} of {checked} differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
    println!("fast_translate: {checked} cases agree with the general walker");
    // 4 KiB: 2 NX × 256 × 24; 2 MiB: 2 NX × 64 × 24; P = 0: (4 + 3) × 24.
    assert_eq!(checked, 12_288 + 3_072 + 168);
}

#[test]
fn the_tlb_view_answers_only_the_privilege_of_its_slot() {
    let paging = crate::Long64ProbeConfig::new(CR0, PML4_A, CR4, EFER).unwrap();
    // CPL0: generated code reads `DATA_PTR` and fills the read TLB of the CPL0 context.
    let mut machine = Machine::new(77);
    machine.code(CODE, &[0x48, 0x8B, 0x03, 0xF4]); // mov rax, [rbx]; hlt
    let mut engine = Engine::take(&machine);
    let report = run_turbo(&mut machine, engine.get(), 1_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    let view = engine.get().tlbs();
    // SAFETY: the view of the live engine.
    assert_eq!(unsafe { (*view).privilege }, PrivilegeLevel::Ring0);
    assert!(
        crate::turbo::view_host(view, &paging, PrivilegeLevel::Ring0, false, DATA_PTR, 8).is_some()
    );
    assert!(
        crate::turbo::view_host(view, &paging, PrivilegeLevel::Ring3, false, DATA_PTR, 8).is_none()
    );
    // CPL3 (C5a-5 (i)): a call that ends at CPL3 leaves the context of CPL3 active; it answers no
    // supervisor access.
    let mut machine = Machine::user(77);
    machine.code(CODE, &[0x48, 0x8B, 0x03, 0x90, 0x90, 0xF4]); // mov rax, [rbx]; nop; nop; hlt
    let mut engine = Engine::take(&machine);
    let report = run_turbo(&mut machine, engine.get(), 2);
    assert_eq!(
        format!("{:?}", report.exit),
        "Run(InstructionBudgetExhausted)"
    );
    assert_eq!(machine.state.cs_selector, Some(0x33));
    let view = engine.get().tlbs();
    // SAFETY: as above.
    assert_eq!(unsafe { (*view).privilege }, PrivilegeLevel::Ring3);
    assert!(
        crate::turbo::view_host(view, &paging, PrivilegeLevel::Ring0, false, DATA_PTR, 8).is_none()
    );
}

/// C5a-5 (a): a loop of 4 instructions × 1 000 at CPL3 under turbo takes the engine's decode: the
/// general step's fetch walks no byte of it (the general step alone walks every byte).
#[test]
fn a_cpl3_loop_under_turbo_fetches_each_instruction_once() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 1_000);
    let top = asm.pc();
    asm.raw(&[0x48, 0x83, 0xC0, 0x01]); // add rax, 1
    asm.raw(&[0x48, 0x31, 0xC2]); // xor rdx, rax
    asm.raw(&[0xFF, 0xC9]); // dec ecx
    let rel = top.wrapping_sub(asm.pc() + 2) as u8;
    asm.raw(&[0x75, rel]); // jnz top
    asm.hlt();
    for order in CPL3_MEMORY_ORDERS {
        let mut reference = Machine::user(11);
        let mut turbo = Machine::user(11);
        reference.code(CODE, &asm.bytes);
        turbo.code(CODE, &asm.bytes);
        let mut engine = Engine::take_order(&turbo, order);
        assert_eq!(engine.get().memory_order(), order);
        let left = run_reference(&mut reference, 100_000);
        let right = run_turbo(&mut turbo, engine.get(), 100_000);
        if let Some(difference) = difference(&reference, &turbo, &view(&left), &view(&right)) {
            panic!("turbo mismatch ({order:?}): {difference}");
        }
        assert_eq!(left.cpl3_retired, 1 + 4 * 1_000);
        println!(
            "{order:?} fetch walks: general step {}, turbo {}",
            left.walk_counts.fetch, right.walk_counts.fetch
        );
        assert!(left.walk_counts.fetch >= 4_000, "{:?}", left.walk_counts);
        // Measured: 0 (every CPL3 instruction runs with the engine's decode; 11 007 without turbo).
        assert_eq!(right.walk_counts.fetch, 0, "{:?}", right.walk_counts);
        assert!(engine.get().stats.compiled_instructions > 0);
        assert!(engine.get().stats.cpl3_retired > 0);
    }
}

/// C5a-5 (b): a CPL3 store into its own (user, writable) code page changes the immediate of the
/// next instruction, which then runs with the new byte; the second pass changes the instruction
/// the engine decoded in the first.
#[test]
fn a_cpl3_store_into_its_own_code_is_seen() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 2);
    let top = asm.pc();
    // mov [rip + 2], cl: the low byte of the immediate of the `add` after it.
    asm.enc(&[], false, false, &[0x88], RCX, Rm::Rip(top + 8), &[]);
    asm.raw(&[0x81, 0xC2]); // add edx, 0x100
    asm.raw(&0x100u32.to_le_bytes());
    asm.raw(&[0xFF, 0xC9]); // dec ecx
    let rel = top.wrapping_sub(asm.pc() + 2) as u8;
    asm.raw(&[0x75, rel]); // jnz top
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.state.gpr[Register::Rdx as usize] = 0;
    };
    let outcome = Case::new("cpl3 self-modifying code", 17, &prepare)
        .user()
        .program(&program)
        .check_cpl3_both_orders();
    // 0x102 in the first pass, 0x101 in the second.
    assert_eq!(outcome.state.gpr[Register::Rdx as usize], 0x203);
    assert_eq!(outcome.report.cpl3_retired, 1 + 2 * 4);
}

/// C5a-5 (c): the same user code page `cli; mov rax, [SUPERVISOR]; hlt` at the same RIP, first at
/// CPL0 (the engine compiles the block and runs it), then at CPL3 with IOPL 0 without a reset of
/// the engine: `#GP(0)` at the `cli`, IF unchanged in the frame, as the general step.
#[test]
fn the_same_code_at_cpl0_and_cpl3_runs_by_the_rules_of_each() {
    let mut asm = Asm::new(CODE);
    asm.raw(&[0xFA]); // cli
    asm.op(&[], 8, &[0x8B], RAX, Rm::Abs(SUPERVISOR as i32), &[]);
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        ring0(&mut machine.state);
        machine.state.rflags = 2 | IF;
    };
    let between = |machine: &mut Machine, _call: usize| resume_user(machine, CODE);
    Case::new("cpl0 then cpl3", 19, &prepare)
        .user()
        .program(&program)
        .between(&between)
        .calls(2)
        .check_cpl3_both_orders_with(|outcome| {
            assert!(
                outcome.stats.compiled_blocks >= 1 && outcome.stats.retired >= 2,
                "the CPL0 call ran the block: {:?}",
                outcome.stats
            );
            assert_eq!(outcome.report.delivered.2, 1, "#GP at CPL3");
            let rsp = outcome.state.gpr[Register::Rsp as usize];
            let bus = &outcome.turbo.bus;
            assert_eq!(get_qword(bus, rsp), 0, "#GP(0)");
            assert_eq!(get_qword(bus, rsp + 8), CODE, "at the cli");
            assert_ne!(get_qword(bus, rsp + 24) & IF, 0, "IF unchanged");
        });
}

/// C5a-5 (d): after a CPL0 run read `SUPERVISOR` (an entry of the read TLB of the CPL0 context),
/// the view gives that entry to no user access.
#[test]
fn a_cpl3_access_never_uses_a_cpl0_translation() {
    let mut machine = Machine::user(23);
    ring0(&mut machine.state);
    let mut asm = Asm::new(CODE);
    asm.op(&[], 8, &[0x8B], RAX, Rm::Abs(SUPERVISOR as i32), &[]);
    // Review F2: a write too (an entry of the write TLB of the CPL0 context).
    asm.op(&[], 8, &[0x89], RAX, Rm::Abs(SUPERVISOR as i32 + 8), &[]);
    asm.hlt();
    machine.code(CODE, &asm.bytes);
    let mut engine = Engine::take(&machine);
    let report = run_turbo(&mut machine, engine.get(), 1_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    assert!(engine.get().stats.retired >= 1, "{:?}", engine.get().stats);
    let paging = crate::Long64ProbeConfig::new(CR0, PML4_A, CR4, EFER).unwrap();
    let view = engine.get().tlbs();
    assert!(
        crate::turbo::view_host(view, &paging, PrivilegeLevel::Ring0, false, SUPERVISOR, 8)
            .is_some()
    );
    assert!(
        crate::turbo::view_host(view, &paging, PrivilegeLevel::Ring3, false, SUPERVISOR, 8)
            .is_none()
    );
    assert!(
        crate::turbo::view_host(
            view,
            &paging,
            PrivilegeLevel::Ring0,
            true,
            SUPERVISOR + 8,
            8
        )
        .is_some()
    );
    assert!(
        crate::turbo::view_host(
            view,
            &paging,
            PrivilegeLevel::Ring3,
            true,
            SUPERVISOR + 8,
            8
        )
        .is_none()
    );
}

/// C5a-5 (e): between two CPL3 calls the PTE of the user code page is rewritten to another frame
/// (a write the engine sees in its journal, as a device's); the second call runs the code of the
/// new frame.
#[test]
fn a_remapped_user_code_page_is_fetched_from_the_new_frame() {
    let page = CODE + 0x3000;
    let frame = ALT + 0x6000;
    let prepare = |machine: &mut Machine| {
        machine.code(page, &[0xB8, 1, 0, 0, 0, 0xF4]); // mov eax, 1; hlt
        machine.code(frame, &[0xB8, 2, 0, 0, 0, 0xF4]); // mov eax, 2; hlt
        machine.state.rip = page;
    };
    let between = |machine: &mut Machine, _call: usize| {
        put_qword(&machine.bus, PT_A + (page >> 12) * 8, frame | P | RW | US);
        resume_user(machine, page);
    };
    let outcome = Case::new("remapped user code", 29, &prepare)
        .user()
        .between(&between)
        .calls(2)
        .check_cpl3_both_orders();
    let frame_rip = get_qword(
        &outcome.turbo.bus,
        outcome.state.gpr[Register::Rsp as usize] + 8,
    );
    assert_eq!(frame_rip, page + 5, "the HLT of the new frame");
    assert_eq!(outcome.state.gpr[Register::Rax as usize] as u32, 2);
}

/// C5a-5 (f), rewritten by slice C5b-3 item 4: template forms at CPL3 (`add`, `mov m, r`, `dec`,
/// `jnz`) run in generated code (the engine retires them at CPL3), `cli` at IOPL 0 (a CPL0 template,
/// none at CPL3) is the `#GP(0)` of the general step; turbo equals the general step.
#[test]
fn cpl3_runs_generated_code_except_the_forms_with_cpl0_rules() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 5);
    let top = asm.pc();
    asm.raw(&[0x01, 0xD8]); // add eax, ebx
    asm.raw(&[0x48, 0x89, 0x43, 0x10]); // mov [rbx+16], rax
    asm.raw(&[0xFF, 0xC9]); // dec ecx
    let rel = top.wrapping_sub(asm.pc() + 2) as u8;
    asm.raw(&[0x75, rel]); // jnz top
    let cli = asm.pc();
    asm.raw(&[0xFA]); // cli
    asm.hlt();
    let outcomes = run_program_user_both_orders("cpl3 templates", 31, CODE, &asm.bytes, 100_000)
        .unwrap_or_else(|message| panic!("turbo mismatch: {message}"));
    assert_both_outcomes(&outcomes, |outcome| {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.report.cpl3_retired, 1 + 5 * 4);
        assert_eq!(
            outcome.stats.cpl3_retired,
            1 + 5 * 4,
            "every instruction before the cli in code: {:?}",
            outcome.stats
        );
        assert!(outcome.stats.compiled_blocks >= 2, "{:?}", outcome.stats);
        assert_eq!(outcome.report.delivered.2, 1);
        let (error, rip, _) = delivered_page_fault(outcome);
        assert_eq!((error, rip), (0, cli), "#GP(0) at the cli");
    });
}

/// C5a-5 (h): the fetch rights of CPL3. After slice C5a the general step with the engine's decode
/// fetches nothing, so U and NX of a CPL3 fetch are decided by `code_for` and the lookup table of
/// the slot. CPL3 jumps from its page to a target page of a path of its own whose entries have
/// U = 0 at one level (PML4E, PDPTE, PDE, PTE; and the 2 MiB PDE leaf with its upper levels), or
/// NX = 1 at the leaf (with EFER.NXE = 1; with NXE = 0 the bit is reserved); A = 0 at every level
/// before the jump. And the same target RIP with U = 0,
/// first run at CPL0 (a block and a lookup entry of the CPL0 slot), then reached from CPL3. Every
/// case: the `#PF` of the fetch with U = 1 (I/D = 1 with NXE = 1), CR2 the target, the accessed
/// bits of the general step.
#[test]
fn cpl3_fetch_rights_match_the_general_step() {
    const T_PDPT: u64 = 0xA0000;
    const T_PD: u64 = 0xA1000;
    const T_PT: u64 = 0xA2000;
    const FRAME: u64 = 0xA3000;
    const TARGET_4K: u64 = 1 << 39;
    const TARGET_2M: u64 = (1 << 39) | (1 << 21) | FRAME;
    const ID: u64 = 1 << 4;
    const RSVD: u64 = 1 << 3;
    struct Fetch {
        name: &'static str,
        target: u64,
        /// The entry changed and the bits cleared and set in it.
        entry: u64,
        clear: u64,
        set: u64,
        nxe: bool,
        cpl0_first: bool,
        error: u64,
    }
    let user_fault = P | US | ID;
    let u0 = |name, target, entry| Fetch {
        name,
        target,
        entry,
        clear: US,
        set: 0,
        nxe: true,
        cpl0_first: false,
        error: user_fault,
    };
    let cases = [
        u0("u0 pml4e 4k", TARGET_4K, PML4_A + 8),
        u0("u0 pdpte 4k", TARGET_4K, T_PDPT),
        u0("u0 pde 4k", TARGET_4K, T_PD),
        u0("u0 pte 4k", TARGET_4K, T_PT),
        u0("u0 pml4e 2m", TARGET_2M, PML4_A + 8),
        u0("u0 pdpte 2m", TARGET_2M, T_PDPT),
        u0("u0 pde leaf 2m", TARGET_2M, T_PD + 8),
        Fetch {
            name: "nx leaf nxe 1",
            clear: 0,
            set: NX,
            ..u0("", TARGET_4K, T_PT)
        },
        // EFER.NXE = 0: bit 63 is reserved, a reserved-bit #PF; I/D = 0 (SDM Vol. 3A §4.7: I/D
        // is set for a fetch only with EFER.NXE = 1 or CR4.SMEP = 1).
        Fetch {
            name: "nx leaf nxe 0",
            clear: 0,
            set: NX,
            nxe: false,
            error: P | US | RSVD,
            ..u0("", TARGET_4K, T_PT)
        },
        Fetch {
            name: "u0 pte after cpl0",
            cpl0_first: true,
            ..u0("", TARGET_4K, T_PT)
        },
    ];
    for case in &cases {
        let prepare = |machine: &mut Machine| {
            for (address, value) in [
                (PML4_A + 8, T_PDPT | P | RW | US),
                (T_PDPT, T_PD | P | RW | US),
                (T_PD, T_PT | P | RW | US),
                (T_PD + 8, P | RW | US | PS),
                (T_PT, FRAME | P | RW | US),
            ] {
                let value = if address == case.entry {
                    (value & !case.clear) | case.set
                } else {
                    value
                };
                put_qword(&machine.bus, address, value);
            }
            if !case.nxe {
                // No NX bit may remain where the delivery walks (bit 63 is reserved then).
                machine.efer &= !(1 << 11);
                for linear in [TSS, KSTACK] {
                    put_qword(
                        &machine.bus,
                        PT_A + (linear >> 12) * 8,
                        linear | P | RW | US,
                    );
                }
            }
            machine.code(FRAME, &[0xB8, 7, 0, 0, 0, 0xF4]); // mov eax, 7; hlt
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RAX, case.target);
            asm.raw(&[0xFF, 0xE0]); // jmp rax
            machine.code(CODE, &asm.bytes);
            if case.cpl0_first {
                ring0(&mut machine.state);
                machine.state.rip = case.target;
            }
        };
        let between = |machine: &mut Machine, _call: usize| resume_user(machine, CODE);
        let mut run = Case::new(case.name, 37, &prepare).user();
        if case.cpl0_first {
            run = run.between(&between).calls(2);
        }
        let outcome = run.check_cpl3_both_orders();
        assert_eq!(outcome.report.exit, "Run(Halted)", "{}", case.name);
        assert_eq!(outcome.report.delivered.1, 1, "{}: one #PF", case.name);
        assert_eq!(
            delivered_page_fault(&outcome),
            (case.error, case.target, Some(case.target)),
            "{}",
            case.name
        );
    }
}

/// C5a-5 (k), revised by slice C5b: the slow-exit profile classifies a CPL3 form by whether a
/// template exists for it at CPL3. With CR0.AM and RFLAGS.AC (no generated code) `add eax, ebx` (a
/// CPL3 template) exits as `no-code` (the stub of `UserNoCode`) and `cpuid` (none) as
/// `no-template`, and so does `cli` (IOPL 3: a CPL0 template, none at CPL3); without them `add`
/// runs in code and `cli` exits as `no-template`.
#[test]
fn the_slow_exit_profile_classifies_cpl3_forms_by_their_template() {
    let profile = |code: &[u8], alignment_check: bool| {
        let mut machine = Machine::user(13);
        machine.sse(13);
        machine.code(CODE, code);
        machine.state.rflags |= 3 << 12;
        if alignment_check {
            machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 18);
            machine.state.rflags |= 1 << 18;
        }
        let mut engine = Engine::take(&machine);
        engine.get().enable_profile(false);
        let report = run_turbo(&mut machine, engine.get(), 1_000);
        let text = engine.get().report();
        engine.get().profile = None;
        assert_eq!(format!("{:?}", report.exit), "Run(Halted)", "{text}");
        text
    };
    let line = |text: &str, rip: u64| {
        let rip = format!("{rip:#018x}");
        text.lines()
            .find(|line| line.contains(&rip))
            .unwrap_or_else(|| panic!("no profile line of {rip}:\n{text}"))
            .to_owned()
    };
    // add eax, ebx; cpuid; hlt
    let text = profile(&[0x01, 0xD8, 0x0F, 0xA2, 0xF4], true);
    assert!(line(&text, CODE).contains(" no-code cpl3 "), "{text}");
    assert!(
        line(&text, CODE + 2).contains(" no-template cpl3 "),
        "{text}"
    );
    // add eax, ebx; cli; hlt
    let text = profile(&[0x01, 0xD8, 0xFA, 0xF4], false);
    assert!(
        !text.contains(&format!("{CODE:#018x}")),
        "add ran in code:\n{text}"
    );
    assert!(
        line(&text, CODE + 2).contains(" no-template cpl3 "),
        "{text}"
    );
    // Round F (review B, gap 3): `cli` (IOPL 3; a CPL0 template, none at CPL3) with CR0.AM and
    // RFLAGS.AC is classified as in a `User` run: `no-template`, not `no-code`.
    let text = profile(&[0xFA, 0xF4], true);
    assert!(line(&text, CODE).contains(" no-template cpl3 "), "{text}");
}

/// Review F2: a CPL3 write with RF = 1 (the engine does not run: the active context stays the CPL0
/// one of the same CR3, whose write TLB holds `SUPERVISOR` from the CPL0 call before) is a `#PF` as
/// at the general step: the adapter's write path takes no CPL0 entry for a user write.
#[test]
fn a_cpl3_write_with_rf_set_never_uses_a_cpl0_write_translation() {
    const RF: u64 = 1 << 16;
    let user_rip = CODE + 0x100;
    let mut asm = Asm::new(CODE);
    asm.op(&[], 8, &[0x89], RAX, Rm::Abs(SUPERVISOR as i32 + 8), &[]);
    asm.hlt();
    let kernel = asm.bytes;
    let mut asm = Asm::new(user_rip);
    asm.op(&[], 8, &[0x89], RAX, Rm::Abs(SUPERVISOR as i32 + 8), &[]);
    asm.hlt();
    let user = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &kernel);
        machine.code(user_rip, &user);
        ring0(&mut machine.state);
    };
    let between = |machine: &mut Machine, _call: usize| {
        resume_user(machine, user_rip);
        machine.state.rflags |= RF;
    };
    Case::new("cpl3 write with RF", 41, &prepare)
        .user()
        .between(&between)
        .calls(2)
        .check_cpl3_both_orders_with(|outcome| {
            assert!(
                outcome.stats.retired >= 1,
                "the CPL0 call wrote in generated code"
            );
            assert_eq!(outcome.report.delivered.1, 1, "#PF at CPL3");
            assert_eq!(
                delivered_page_fault(outcome),
                (P | RW | US, user_rip, Some(SUPERVISOR + 8))
            );
        });
}

/// Review F3: one instruction across a page boundary (`mov rax, imm64` from 4 bytes before the end
/// of a code page) at the same RIP, first at CPL0 (a crossing block of the engine runs it), then at
/// CPL3 without a reset of the engine: the CPL3 call runs it with a crossing block of its own code
/// mode (slice C5b; in C5a the general step), as the reference.
#[test]
fn a_page_crossing_instruction_at_cpl0_and_cpl3_runs_by_the_rules_of_each() {
    let rip = CODE + 0x1000 - 4;
    let mut asm = Asm::new(rip);
    asm.mov_imm(RAX, 0x1122_3344_5566_7788);
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(rip, &program);
        ring0(&mut machine.state);
        machine.state.rip = rip;
    };
    let between = |machine: &mut Machine, _call: usize| {
        resume_user(machine, rip);
        machine.state.gpr[Register::Rax as usize] = 0;
    };
    Case::new("crossing cpl0 then cpl3", 43, &prepare)
        .user()
        .program(&program)
        .between(&between)
        .calls(2)
        .check_cpl3_both_orders_with(|outcome| {
            assert!(
                outcome.stats.compiled_blocks >= 1 && outcome.stats.retired >= 1,
                "the CPL0 call ran the crossing block: {:?}",
                outcome.stats
            );
            assert_eq!(outcome.report.cpl3_retired, 1);
            assert_eq!(
                outcome.stats.cpl3_retired, 1,
                "the CPL3 crossing block: {:?}",
                outcome.stats
            );
            assert_eq!(
                outcome.state.gpr[Register::Rax as usize],
                0x1122_3344_5566_7788
            );
        });
}

/// Review F3: a CPL3 instruction across a page boundary whose second page is a supervisor page
/// (U = 0 at its PTE, A = 0 everywhere): the `#PF` of the fetch at the start of the second page
/// (U = 1, I/D = 1), with the accessed bits of the general step.
#[test]
fn a_page_crossing_cpl3_fetch_into_a_supervisor_page_faults_like_the_general_step() {
    let rip = CODE + 0x1000 - 4;
    let second = CODE + 0x1000;
    let mut asm = Asm::new(rip);
    asm.mov_imm(RAX, 0x1122_3344_5566_7788);
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(rip, &program);
        machine.state.rip = rip;
        put_qword(&machine.bus, PT_A + (second >> 12) * 8, second | P | RW);
    };
    let outcome = Case::new("crossing into a supervisor page", 47, &prepare)
        .user()
        .program(&program)
        .check_cpl3_both_orders();
    assert_eq!(outcome.report.delivered.1, 1, "one #PF");
    assert_eq!(
        delivered_page_fault(&outcome),
        (P | US | (1 << 4), rip, Some(second))
    );
}

/// Review F1: a CPL3 state the CPL3 entry refuses (CS.L = 0, compatibility mode; DPL of CS not 3)
/// is refused before anything happens, with turbo as without: the engine does not run on it (no
/// fetch walk with its accessed bits, no watch, no decode).
#[test]
fn a_cpl3_state_the_entry_refuses_leaves_the_engine_out() {
    for (name, flags, access) in [("cs.l 0", 4u8, 0xFBu8), ("cs dpl 0", 2, 0x9B)] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &[0x90, 0x90, 0xF4]);
            let cache = machine.state.cs_cache.as_mut().unwrap();
            cache.flags = flags;
            cache.access = access;
        };
        Case::new(name, 53, &prepare)
            .user()
            .check_cpl3_both_orders_with(|outcome| {
                assert_eq!(outcome.report.exit, "Rejected(WrongPrivilege)", "{name}");
                assert_eq!(outcome.stats.runs, 0, "{name}: {:?}", outcome.stats);
            });
    }
}

// ---- slice C5b-1: the plan at CPL3 -----------------------------------------------------------------

/// C5b-1 item 4: over every template variant (6 seeds, as `every_template_variant_is_admitted_as_
/// declared`), the operations with a CPL0 template and none at CPL3 are exactly those with a CPL0
/// rule (`CLI`, `STI`, `INVLPG`, `RDTSC`) and the REP strings of
/// `od_isa::execute::cpl3_rep_string_form` (only those: `rep movsq` keeps its template); the variants
/// are [`CPL3_EXCLUDED`]. No CPL3 template without a CPL0 one, none with CR0.AM and RFLAGS.AC.
/// S7-32 J1c: `MOV r64, CR8` and `MOV CR8, r64` (class `Privileged`, no template family: their
/// tests need the CR8 machine) are such operations too.
#[test]
fn cpl3_template_exclusions_are_the_forms_with_cpl0_rules() {
    use std::collections::BTreeSet;
    let mut operations = BTreeSet::new();
    let mut variants = BTreeSet::new();
    for template in TEMPLATES {
        for variant in 0..template.variants {
            for seed in 0..6 {
                let mut rng = Rng::new(seed * 7919 + variant);
                let mut asm = Asm::new(CODE);
                (template.emit)(&mut asm, &mut rng, variant);
                for instruction in &decode_all(CODE, &asm.bytes).unwrap() {
                    let supervisor = jit::admitted(instruction, CodeMode::Supervisor);
                    let user = jit::admitted(instruction, CodeMode::User);
                    let at = format!("{} {variant}: {}", template.name, hex(&asm.bytes));
                    assert!(supervisor || !user, "a CPL3 template only: {at}");
                    assert!(!jit::admitted(instruction, CodeMode::UserNoCode), "{at}");
                    if supervisor && !user {
                        let name = format!("{:?}", instruction.operation);
                        let name = name.split(|c: char| !c.is_ascii_alphanumeric()).next();
                        operations.insert(name.unwrap().to_owned());
                        variants.insert(format!("{} {variant}", template.name));
                        if matches!(
                            instruction.operation,
                            Operation::RepMovs { .. } | Operation::RepStos { .. }
                        ) {
                            assert!(od_isa::execute::cpl3_rep_string_form(instruction), "{at}");
                        }
                    }
                }
            }
        }
    }
    // S7-32 J1c: the CR8 forms (REX.R, with REX.B and REX.W too).
    for bytes in [
        &[0x44, 0x0F, 0x22, 0xC0][..],
        &[0x4D, 0x0F, 0x22, 0xC6],
        &[0x44, 0x0F, 0x20, 0xC1],
        &[0x4D, 0x0F, 0x20, 0xC7],
    ] {
        let instruction = decode_all(CODE, bytes).unwrap()[0];
        let at = hex(bytes);
        assert!(jit::admitted(&instruction, CodeMode::Supervisor), "{at}");
        assert!(!jit::admitted(&instruction, CodeMode::User), "{at}");
        assert!(!jit::admitted(&instruction, CodeMode::UserNoCode), "{at}");
        let name = format!("{:?}", instruction.operation);
        let name = name.split(|c: char| !c.is_ascii_alphanumeric()).next();
        operations.insert(name.unwrap().to_owned());
    }
    // ADR-0023 C2b/T1: the REP string forms lost their CPL3 exclusion (the traced
    // MOVS/STOS shapes run with iteration budgeting in the template fold).
    let expected: BTreeSet<String> = [
        "Cli",
        "Invlpg",
        "ReadControl",
        "Rdtsc",
        "PopFlags",
        "Sti",
        "WriteControl",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(operations, expected);
    let expected: BTreeSet<String> = CPL3_EXCLUDED.iter().map(|v| v.to_string()).collect();
    assert_eq!(variants, expected);
    for bytes in [
        &[0xF3, 0x48, 0xA5][..],
        &[0xF3, 0x66, 0xA5],
        &[0xF3, 0x66, 0xAB],
    ] {
        let instruction = decode_all(CODE, bytes).unwrap()[0];
        assert!(!od_isa::execute::cpl3_rep_string_form(&instruction));
        assert!(
            jit::admitted(&instruction, CodeMode::User),
            "{}",
            hex(bytes)
        );
    }
    for bytes in [
        &[0xF3, 0xA4][..],
        &[0xF3, 0xA5],
        &[0xF3, 0xAA],
        &[0xF3, 0xAB],
        &[0xF3, 0x48, 0xAB],
    ] {
        let instruction = decode_all(CODE, bytes).unwrap()[0];
        assert!(od_isa::execute::cpl3_rep_string_form(&instruction));
        assert!(
            jit::admitted(&instruction, CodeMode::Supervisor),
            "{}",
            hex(bytes)
        );
        // C2b/T1: admitted at CPL3 too, with iteration budgeting in the template.
        assert!(
            jit::admitted(&instruction, CodeMode::User),
            "{}",
            hex(bytes)
        );
    }
}

/// C5b-1 item 5: the forms whose CPL3 rule differs from CPL0 have no template in any code mode.
/// TURBO_GEEKBENCH T8 exception: `SYSCALL` (class `CplSpecific`, its executor carries the CPL
/// rules) runs through `privileged_helper` at CPL0 and CPL3; `SWAPGS` and `MOV CR3, RAX`
/// (class `Privileged`) through it at CPL0 only. TURBO_GEEKBENCH T9: `POPFQ` (class
/// `IoplSensitive(Popf)`) likewise through it at CPL0 only (the helper runs the CPL0 arm of
/// `popf_set`; at CPL3 the instruction stays the general step's).
#[test]
fn no_template_exists_for_forms_whose_cpl3_rule_differs() {
    let forms: [(&str, &[u8]); 6] = [
        ("Hlt", &[0xF4]),
        ("IretQ", &[0x48, 0xCF]),
        ("SoftwareInterrupt", &[0xCD, 0x2E]),
        ("Int3", &[0xCC]),
        ("MovToSreg", &[0x8E, 0x18]), // mov ds, [rax]
        ("ReadMsr", &[0x0F, 0x32]),
    ];
    for (name, bytes) in forms {
        let instruction = decode_all(CODE, bytes).unwrap()[0];
        let operation = format!("{:?}", instruction.operation);
        assert!(operation.starts_with(name), "{}: {operation}", hex(bytes));
        for mode in CodeMode::ALL {
            assert!(!jit::admitted(&instruction, mode), "{name} {mode:?}");
        }
    }
    let syscall = decode_all(CODE, &[0x0F, 0x05]).unwrap()[0];
    assert!(jit::admitted(&syscall, CodeMode::Supervisor));
    assert!(jit::admitted(&syscall, CodeMode::User));
    assert!(!jit::admitted(&syscall, CodeMode::UserNoCode));
    assert!(!jit::admitted(&syscall, CodeMode::Compatibility32));
    for (bytes, name) in [
        (&[0x0F, 0x01, 0xF8][..], "Swapgs"),
        (&[0x0F, 0x22, 0xD8][..], "WriteCr3"),
        (&[0x9D][..], "PopFlags"),
        (&[0x48, 0x9D][..], "PopFlags"),
    ] {
        let instruction = decode_all(CODE, bytes).unwrap()[0];
        let operation = format!("{:?}", instruction.operation);
        assert!(operation.starts_with(name), "{}: {operation}", hex(bytes));
        assert!(jit::admitted(&instruction, CodeMode::Supervisor), "{name}");
        assert!(!jit::admitted(&instruction, CodeMode::User), "{name}");
        assert!(!jit::admitted(&instruction, CodeMode::UserNoCode), "{name}");
        assert!(
            !jit::admitted(&instruction, CodeMode::Compatibility32),
            "{name}"
        );
    }
}

// ---- slice C5b-3: every template family at CPL3 -----------------------------------------------------

#[test]
fn alu_register_and_immediate_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["alu_rr", "alu_ri", "unary", "test"], 4, &[]);
}

#[test]
fn alu_memory_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["alu_rm", "alu_mr", "alu_mi"], 4, &[]);
}

#[test]
fn shifts_and_rotates_match_the_general_step_at_cpl3() {
    let slow = shift_cl_slow();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_user_both_orders(&["shift_imm", "shift_cl", "shld"], 4, &slow);
}

/// S7-32 J1d (review B): the high-byte shifts by CL, every budget with shifts by CL and the
/// definedness before a shift by CL, at CPL3 (`ror rax, cl` and `rol edx, cl` are forms of ntdll).
#[test]
fn narrow_shifts_by_cl_of_the_high_byte_registers_match_the_general_step_at_cpl3() {
    for order in CPL3_MEMORY_ORDERS {
        super::high_byte_shift_by_cl_cases_at_order(true, order);
    }
}

#[test]
fn every_budget_inside_a_block_with_shifts_by_cl_matches_the_general_step_at_cpl3() {
    for order in CPL3_MEMORY_ORDERS {
        super::every_budget_with_shifts_by_cl_at_order(true, order);
    }
}

#[test]
fn the_definedness_before_a_shift_by_cl_is_applied_first_at_cpl3() {
    for order in CPL3_MEMORY_ORDERS {
        super::definedness_before_a_shift_by_cl_cases_at_order(true, order);
    }
}

#[test]
fn bit_tests_scans_multiplies_and_divides_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(
        &["bit", "bitscan", "mul", "divide"],
        4,
        &["bitscan 2", "bitscan 5", "bitscan 8", "bitscan 11"],
    );
}

#[test]
fn condition_consumers_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["cmov", "setcc", "jcc", "jmp"], 4, &[]);
}

#[test]
fn stack_and_control_transfers_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["stack", "lea"], 6, &[]);
}

#[test]
fn moves_and_extensions_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["mov", "movx", "signext", "bswap", "sreg"], 4, &[]);
}

#[test]
fn atomic_forms_match_the_general_step_at_cpl3() {
    // S7-32 J1b: with the LOCK family of slice J1b (class `Neutral`).
    check_templates_user_both_orders(
        &[
            "cmpxchg",
            "xadd",
            "lock",
            "lock_bit",
            "locked_rmw",
            "xchg_mem",
            "cmpxchg16b",
        ],
        4,
        &[],
    );
}

/// A program at `CODE` on the CPL3 machine (with the FP member) whose access at `address` is a
/// `#PF` with `error`, after generated code before it: the helpers (`rep_run`, `cmps_helper`,
/// `fill128`, `mem_helper`) take the rights of the CPL3 context.
fn check_supervisor_access(name: &str, program: &[u8], error: u64, address: u64) {
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, program);
        machine.sse(3);
    };
    Case::new(name, 61, &prepare)
        .user()
        .program(program)
        .check_cpl3_both_orders_with(|outcome| {
            assert_eq!(outcome.report.delivered.1, 1, "{name}: one #PF");
            let (code, _, cr2) = delivered_page_fault(outcome);
            assert_eq!((code, cr2), (error, Some(address)), "{name}");
            assert!(
                outcome.stats.cpl3_retired > 0,
                "{name}: generated code before the access ({:?})",
                outcome.stats
            );
        });
}

/// The REP MOVS/STOS template family at CPL3 (the DF = 1 STOS variants of case 5 run in
/// generated code too, backward chunks), and REP MOVSQ/STOSW from and into the supervisor page.
#[test]
fn rep_string_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["rep"], 6, &[]);
    let at = SUPERVISOR + 0x40;
    for (name, rsi, rdi, bytes, error) in [
        (
            "rep movsq from supervisor",
            at,
            DATA + 0x100,
            &[0xF3, 0x48, 0xA5][..],
            P | US,
        ),
        (
            "rep movsq into supervisor",
            DATA + 0x100,
            at,
            &[0xF3, 0x48, 0xA5],
            P | RW | US,
        ),
        (
            "rep stosw into supervisor",
            DATA + 0x100,
            at,
            &[0xF3, 0x66, 0xAB],
            P | RW | US,
        ),
    ] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RCX, 4);
        asm.mov_imm(RSI, rsi);
        asm.mov_imm(RDI, rdi);
        asm.raw(bytes);
        asm.hlt();
        check_supervisor_access(name, &asm.bytes, error, at);
    }
}

#[test]
fn gs_relative_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["gs"], 6, &[]);
}

/// TURBO_SSE S5: the SSE4.1/SSE4.2 template families at CPL3 (the forms are of class `Neutral`;
/// the FP member's gate is the same at CPL3).
#[test]
fn sse4_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["sse4_reg", "sse4_mem"], 4, &[]);
}

/// TURBO_SSE S2b: the COMI, mixed-conversion, RCP/RSQRT and GP-conversion families at CPL3.
#[test]
fn sse_s2b_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(
        &[
            "sse_comi",
            "sse_rcp",
            "sse_mixed_cvt",
            "sse_cvt_to_si",
            "sse_cvt_from_si",
        ],
        4,
        &[],
    );
}

/// TURBO_SSE S4: the SSE2-int remainder, MASKMOVDQU and MMX template families at CPL3
/// (all of class `Neutral`).
#[test]
fn sse2_mmx_remainder_matches_the_general_step_at_cpl3() {
    check_templates_user_both_orders(
        &[
            "sse2_mul_reg",
            "sse2_mul_mem",
            "sse2_shift_reg",
            "sse2_shift_mem",
            "maskmovdqu",
            "mmx_reg",
            "mmx_mem",
            "mmx_shift_imm",
        ],
        4,
        &[],
    );
}

/// `misc` and `rdtsc`: `INVLPG` is `#GP(0)` at CPL3, `CLI`/`STI` `#GP(0)` with IOPL 0 and run with
/// IOPL 3, `RDTSC` runs: all of them general steps ([`CPL3_EXCLUDED`]).
#[test]
fn flag_and_system_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["misc", "rdtsc"], 6, &[]);
}

#[test]
fn general_path_forms_match_inside_generated_code_at_cpl3() {
    check_templates_user_both_orders(
        &["shift_mem", "shld_slow", "mul_narrow", "stack_slow", "xchg"],
        4,
        &[],
    );
}

/// REPE CMPS at CPL3 (elements across a page stay on the general path; DF = 1 runs in
/// generated code), and from the supervisor page at RSI or RDI.
#[test]
fn repe_cmps_matches_the_general_step_at_cpl3() {
    let slow: Vec<String> = (0..28)
        .filter(|v| matches!(v / 4 % 7, 5))
        .map(|v| format!("cmps {v}"))
        .collect();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_user_both_orders(&["cmps"], 6, &slow);
    let at = SUPERVISOR + 0x40;
    for (name, rsi, rdi) in [
        ("repe cmpsq at rsi", at, DATA + 0x100),
        ("repe cmpsq at rdi", DATA + 0x100, at),
    ] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RCX, 4);
        asm.mov_imm(RSI, rsi);
        asm.mov_imm(RDI, rdi);
        asm.raw(&[0xF3, 0x48, 0xA7]);
        asm.hlt();
        check_supervisor_access(name, &asm.bytes, P | US, at);
    }
}

/// Every variant of `name` runs on the CPL3 machine to its final HLT: one exception, the `#GP(0)`
/// of that HLT (the general step executes the form rather than both runs stopping on it alike).
fn runs_to_the_final_hlt_at_cpl3(name: &str) {
    let template = template(name);
    for variant in 0..template.variants {
        let program = template_program(template, variant, 7);
        let outcomes = run_program_user_both_orders(name, 7, CODE, &program, 100_000).unwrap();
        assert_both_outcomes(&outcomes, |outcome| {
            assert_eq!(outcome.report.exit, "Run(Halted)", "{name} {variant}");
            let (error, rip, _) = delivered_page_fault(outcome);
            assert_eq!(
                (outcome.report.delivered, error, rip),
                ((1, 0, 1), 0, CODE + program.len() as u64 - 1),
                "{name} {variant}: the #GP(0) of the final HLT"
            );
        });
    }
}

/// REPNE CMPS at 32-bit addresses (`67` spellings) at CPL3: class `Neutral` since the
/// set runs them at CPL0 and CPL3, through the same `cmps_helper` address32 form.
#[test]
fn repne_cmps_addr32_matches_the_general_step_at_cpl3() {
    let (src, dst) = (DATA + 0x100, DATA + 0x200);
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, src);
    asm.mov_imm(RDI, dst);
    asm.mov_imm(RCX, 5);
    asm.raw(&[0xF2, 0x67, 0xA6]); // repne cmpsb (addr32)
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put(&machine.bus, src, b"abca!");
        put(&machine.bus, dst, b"xyza?");
    };
    Case::new("repne cmpsb addr32 cpl3", 83, &prepare)
        .user()
        .program(&program)
        .calls(1)
        .fresh()
        .check_cpl3_both_orders_with(|outcome| {
            assert_eq!(
                outcome.report.exit, "Run(Halted)",
                "{}",
                outcome.report.exit
            );
            assert_eq!(outcome.state.gpr[usize::from(RCX)], 1);
            assert_eq!(outcome.state.gpr[usize::from(RSI)], src + 4);
            assert_ne!(
                outcome.state.rflags & ZF,
                0,
                "ZF set: {:#x}",
                outcome.state.rflags
            );
            // Three MOVs and the REPNE CMPSB itself retire in generated code (the HLT
            // is the general step's): a general-step CMPS would leave this at 3.
            assert_eq!(
                outcome.stats.cpl3_retired, 4,
                "the Addr32 CMPS retired in generated code: {:?}",
                outcome.stats
            );
        });
}

#[test]
fn repne_scas_matches_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["repne_scas"], 6, &[]);
    runs_to_the_final_hlt_at_cpl3("repne_scas");
}

#[test]
fn rep_lods_matches_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["rep_lods"], 6, &[]);
    runs_to_the_final_hlt_at_cpl3("rep_lods");
}

#[test]
fn loop_family_matches_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["loop_family"], 6, &[]);
    runs_to_the_final_hlt_at_cpl3("loop_family");
}

#[test]
fn sse_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["sse_mem", "sse_reg", "pcmpistri"], 6, &[]);
    runs_to_the_final_hlt_at_cpl3("pcmpistri");
}

/// S7-32 J1a: the moves of halves, scalars and general registers, MOVNTDQA and PREFETCHW at CPL3
/// (class `Neutral`: every variant in generated code).
#[test]
fn sse_part_moves_and_prefetchw_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(
        &["sse_half", "sse_scalar", "sse_gpr", "movntdqa", "prefetchw"],
        6,
        &[],
    );
}

/// S7-32 J1a: the shifts of an XMM register by an immediate at CPL3.
#[test]
fn sse_shifts_by_an_immediate_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(&["sse_shift_imm"], 3, &[]);
}

/// REG-PIN stage 4: the integer SSE2 forms in NEON (register and aligned memory, PMOVMSKB,
/// PSHUFLW/PSHUFHW/PSHUFD, PEXTRW), POPCNT and the shifts of `shift_any` at CPL3 (class
/// `Neutral`: every variant in generated code but the narrow shifts of memory by CL of the width
/// or more).
#[test]
fn stage4_forms_match_the_general_step_at_cpl3() {
    check_templates_user_both_orders(
        &[
            "sse_int",
            "sse_int_mem",
            "popcnt",
            "bmi",
            "bmi_slow",
            "pclmul",
        ],
        3,
        &[],
    );
    let slow = super::shift_any_slow();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_user_both_orders(&["shift_any", "shift_mem", "shld_slow"], 3, &slow);
}

#[test]
fn sse_forms_with_the_gate_closed_match_the_general_step_at_cpl3() {
    for order in CPL3_MEMORY_ORDERS {
        super::sse_gate_closed_cases_at_order(true, order);
    }
}

#[test]
fn sse_access_edges_match_the_general_step_at_cpl3() {
    for order in CPL3_MEMORY_ORDERS {
        super::sse_access_edge_cases_at_order(true, order);
    }
}

/// S7-32 J1b: [`lock_family_edge_cases`] on the CPL3 machine (with the supervisor page).
#[test]
fn lock_family_edges_match_the_general_step_at_cpl3() {
    for order in CPL3_MEMORY_ORDERS {
        super::lock_family_edge_cases_at_order(true, order);
    }
}

#[test]
fn random_sequences_of_translated_templates_match_the_general_step_at_cpl3() {
    let pool: Vec<&Template> = TEMPLATES
        .iter()
        .filter(|t| t.name != "rep" && !KNOWN_MISMATCHES.contains(&t.name))
        .collect();
    for order in CPL3_MEMORY_ORDERS {
        super::check_sequences_at_order(&pool, 0..300, true, order);
    }
}

#[test]
fn random_sequences_with_strings_and_general_path_forms_match_the_general_step_at_cpl3() {
    let pool: Vec<&Template> = TEMPLATES
        .iter()
        .filter(|t| !KNOWN_MISMATCHES.contains(&t.name))
        .collect();
    for order in CPL3_MEMORY_ORDERS {
        super::check_sequences_at_order(&pool, 1000..1200, true, order);
    }
}

/// A budget that ends inside a translated CPL3 block, at every instruction of a block of ALU,
/// memory and stack forms.
#[test]
fn every_budget_inside_a_block_matches_the_general_step_at_cpl3() {
    let pool: Vec<&Template> = ["alu_rr", "alu_mr", "stack", "mov", "setcc", "lock", "gs"]
        .iter()
        .map(|name| template(name))
        .collect();
    let program = sequence(CODE, 77, &pool);
    let probes = run_program_user_both_orders("budget probe", 77, CODE, &program, 100_000).unwrap();
    assert_both_outcomes(&probes, |probe| {
        assert!(probe.stats.cpl3_retired > 0, "{:?}", probe.stats);
    });
    let mut failures = Vec::new();
    for budget in 1..=probes.0.retired {
        if let Err(message) =
            run_program_user_both_orders(&format!("budget {budget}"), 77, CODE, &program, budget)
        {
            failures.push(message);
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
}

/// External interrupts at CPL3 (delivered through RSP0): pending from the start with IF = 1, and
/// pending while IF = 0 through translated CPL3 code until STI (IOPL 3, a general step; delivered
/// after the instruction in its shadow).
#[test]
fn an_external_interrupt_is_delivered_at_the_same_boundary_at_cpl3() {
    let pool: Vec<&Template> = [
        "alu_rr",
        "alu_mr",
        "mov",
        "stack",
        "setcc",
        "shift_imm",
        "gs",
    ]
    .iter()
    .map(|name| template(name))
    .collect();
    for seed in 0..12u64 {
        let (body, _) = sequence_body(CODE, &mut Rng::new(900 + seed), &pool);
        let mut program = body.bytes;
        program.extend([0xFB, 0x48, 0x01, 0xD0, 0x48, 0x01, 0xD0, 0xF4]);
        let early = seed % 3 == 0;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(seed));
            machine.state.rflags = (machine.state.rflags & !IF) | 3 << 12;
            if early {
                machine.state.rflags |= IF;
            }
            machine.irq = Some(TestIrq {
                source: TestSource {
                    pending: Some(0x30),
                    acknowledged: Vec::new(),
                    line: DeviceLine::default(),
                },
                counters: Default::default(),
            });
        };
        Case::new(format!("cpl3 irq {seed} early {early}"), seed, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                assert_eq!(outcome.report.exit, "Run(Halted)");
                assert_eq!(outcome.acknowledged, [0x30], "the interrupt was delivered");
                assert_eq!(outcome.state.cs_selector, Some(0x08), "in the handler");
                if !early {
                    assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
                }
            });
    }
}

// ---- slice C5b-4: the rules of decision 7 at CPL3 ---------------------------------------------------

/// The I/D bit of a page-fault error code.
const ID: u64 = 1 << 4;

/// C5b-4 (a): U = 0 and then R/W = 0 at each level of the path of a target page (PML4E, PDPTE, PDE,
/// PTE of a 4 KiB page; PML4E, PDPTE and the PDE leaf of a 2 MiB page), A = 0 everywhere before
/// the access, and once all rights: a load, a store, a read-modify-write read with write intent at
/// CPL3 (`add m64, r64`, ISSUE-726) and one read first (`xor m64, r64`), `lock xadd`, `push` and
/// `call` with the stack there, `rep movsq` into and from it, `movups` both ways and a fetch. The
/// same `#PF` (U = 1, P = 1, W of the access, I/D of the fetch, CR2 in the page) and the same
/// accessed and dirty bits as the general step (the RAM compare; plan question B12).
#[test]
fn user_and_write_rights_at_every_level_match_the_general_step_at_cpl3() {
    const T_PDPT: u64 = 0xA0000;
    const T_PD: u64 = 0xA1000;
    const T_PT: u64 = 0xA2000;
    const FRAME: u64 = 0xA3000;
    const TARGET_4K: u64 = (1 << 39) | 0x100;
    const TARGET_2M: u64 = (1 << 39) | (1 << 21) | FRAME | 0x100;
    type Build = fn(&mut Asm);
    // (name, the W bit of the fault with U = 0, whether R/W = 0 faults, a fetch, the access at RDI)
    let forms: [(&str, u64, bool, bool, Build); 21] = [
        ("load", 0, false, false, |asm| {
            asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[])
        }),
        ("store", RW, true, false, |asm| {
            asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0), &[])
        }),
        ("add with write intent", RW, true, false, |asm| {
            asm.op(&[], 8, &[0x01], RAX, Rm::M(RDI, 0), &[])
        }),
        ("xor read first", 0, true, false, |asm| {
            asm.op(&[], 8, &[0x31], RAX, Rm::M(RDI, 0), &[])
        }),
        ("lock xadd", RW, true, false, |asm| {
            asm.enc(&[0xF0], true, false, &[0x0F, 0xC1], RAX, Rm::M(RDI, 0), &[])
        }),
        // mov rsp, rdi; push rax / call +0
        ("push", RW, true, false, |asm| {
            asm.raw(&[0x48, 0x89, 0xFC, 0x50])
        }),
        ("call", RW, true, false, |asm| {
            asm.raw(&[0x48, 0x89, 0xFC, 0xE8, 0, 0, 0, 0])
        }),
        ("rep movsq into", RW, true, false, |asm| {
            asm.mov_imm(RSI, DATA_PTR);
            asm.mov_imm(RCX, 3);
            asm.raw(&[0xF3, 0x48, 0xA5]);
        }),
        ("rep movsq from", 0, false, false, |asm| {
            asm.raw(&[0x48, 0x89, 0xFE]); // mov rsi, rdi
            asm.mov_imm(RDI, DATA_PTR);
            asm.mov_imm(RCX, 3);
            asm.raw(&[0xF3, 0x48, 0xA5]);
        }),
        ("movups store", RW, true, false, |asm| {
            asm.enc(&[], false, false, &[0x0F, 0x11], 1, Rm::M(RDI, 0), &[])
        }),
        ("movups load", 0, false, false, |asm| {
            asm.enc(&[], false, false, &[0x0F, 0x10], 1, Rm::M(RDI, 0), &[])
        }),
        ("fetch", ID, false, true, |asm| asm.raw(&[0xFF, 0xE7])), // jmp rdi
        // S7-32 J1a: the 8-byte SSE parts.
        ("movsd load", 0, false, false, |asm| {
            asm.enc(&[0xF2], false, false, &[0x0F, 0x10], 2, Rm::M(RDI, 0), &[])
        }),
        ("movsd store", RW, true, false, |asm| {
            asm.enc(&[0xF2], false, false, &[0x0F, 0x11], 2, Rm::M(RDI, 0), &[])
        }),
        ("movq store", RW, true, false, |asm| {
            asm.enc(&[0x66], false, false, &[0x0F, 0xD6], 3, Rm::M(RDI, 0), &[])
        }),
        ("movhps store", RW, true, false, |asm| {
            asm.enc(&[], false, false, &[0x0F, 0x17], 4, Rm::M(RDI, 0), &[])
        }),
        // S7-32 J1b: the LOCK family (a locked access walks with write intent: W in the error
        // code for U = 0 too).
        ("lock btr dword", RW, true, false, |asm| {
            asm.op(&[0xF0], 4, &[0x0F, 0xBA], 6, Rm::M(RDI, 0), &[0])
        }),
        ("lock inc byte", RW, true, false, |asm| {
            asm.op(&[0xF0], 1, &[0xFE], 0, Rm::M(RDI, 0), &[])
        }),
        ("lock cmpxchg word", RW, true, false, |asm| {
            asm.op(&[0xF0], 2, &[0x0F, 0xB1], RCX, Rm::M(RDI, 0), &[])
        }),
        ("xchg qword", RW, true, false, |asm| {
            asm.op(&[], 8, &[0x87], RSI, Rm::M(RDI, 0), &[])
        }),
        ("cmpxchg16b", RW, true, false, |asm| {
            asm.op(&[0xF0], 8, &[0x0F, 0xC7], 1, Rm::M(RDI, 0), &[])
        }),
    ];
    let paths = [
        ("pml4e 4k", TARGET_4K, PML4_A + 8),
        ("pdpte 4k", TARGET_4K, T_PDPT),
        ("pde 4k", TARGET_4K, T_PD),
        ("pte 4k", TARGET_4K, T_PT),
        ("pml4e 2m", TARGET_2M, PML4_A + 8),
        ("pdpte 2m", TARGET_2M, T_PDPT),
        ("pde leaf 2m", TARGET_2M, T_PD + 8),
    ];
    let mut checked = 0;
    // Every form that differs from the general step (not only the first one): an injection shows
    // which forms the matrix covers.
    let mut failures: Vec<String> = Vec::new();
    for (path, target, entry) in paths {
        for (clear, rights) in [(0, "all rights"), (US, "u0"), (RW, "rw0")] {
            if clear == 0 && entry != PML4_A + 8 {
                continue;
            }
            for (form, u0_write, rw0_faults, fetch, build) in forms {
                let prepare = |machine: &mut Machine| {
                    for (address, value) in [
                        (PML4_A + 8, T_PDPT | P | RW | US),
                        (T_PDPT, T_PD | P | RW | US),
                        (T_PD, T_PT | P | RW | US),
                        (T_PD + 8, P | RW | US | PS),
                        (T_PT, FRAME | P | RW | US),
                    ] {
                        let value = if address == entry {
                            value & !clear
                        } else {
                            value
                        };
                        put_qword(&machine.bus, address, value);
                    }
                    machine.sse(5);
                    machine.code(FRAME + 0x100, &[0xB8, 7, 0, 0, 0, 0xF4]); // mov eax, 7; hlt
                    let mut asm = Asm::new(CODE);
                    asm.mov_imm(RDI, target);
                    build(&mut asm);
                    asm.hlt();
                    machine.code(CODE, &asm.bytes);
                };
                let name = format!("{path} {rights} {form}");
                let case = Case::new(&name, 67, &prepare).user();
                let mut outcomes = Vec::with_capacity(2);
                let mut failed = false;
                for order in CPL3_MEMORY_ORDERS {
                    match case.with_order(order).run() {
                        Ok(outcome) => outcomes.push(outcome),
                        Err(message) => {
                            if failures.is_empty() {
                                failures.push(message);
                            }
                            failures.push(format!("{name} ({order:?})"));
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    continue;
                }
                let [relaxed, tso] = outcomes.as_slice() else {
                    unreachable!("both memory orders ran")
                };
                assert_order_parity(relaxed, tso);
                let faults = clear == US || (clear == RW && rw0_faults);
                for (order, outcome) in [(MemoryOrder::Relaxed, relaxed), (MemoryOrder::Tso, tso)] {
                    assert!(
                        outcome.stats.cpl3_retired > 0,
                        "{name} ({order:?}): {:?}",
                        outcome.stats
                    );
                    if faults {
                        assert_eq!(outcome.report.delivered.1, 1, "{name}: one #PF");
                        let (error, _, cr2) = delivered_page_fault(outcome);
                        let write = if clear == RW { RW } else { u0_write };
                        let expected = P | US | if fetch { ID } else { write };
                        // `lock xadd` with U = 0 retains the general step's read-first W bit.
                        // CMPXCHG16B must probe with write intent first (ISSUE-687), so W = 1.
                        if form != "lock xadd" || clear == RW {
                            assert_eq!(error, expected, "{name}");
                        }
                        assert_eq!(cr2.map(|cr2| cr2 >> 12), Some(target >> 12), "{name}");
                    } else {
                        assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}: the final #GP");
                    }
                }
                checked += 1;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch in {} cases (the first in full):\n{}",
        failures.len() - 1,
        failures.join("\n")
    );
    assert_eq!(checked, (2 + 7 * 2) * 21);
}

/// C5b-4 (b): with CR0.WP = 0 a CPL0 store into the read-only page runs (in generated code, an
/// entry of the write TLB of the CPL0 context); the same store at CPL3 is `#PF` (P, W, U) at both.
#[test]
fn wp_clear_does_not_let_cpl3_write_a_read_only_page() {
    let user_rip = CODE + 0x200;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RAX, 0x5555);
    asm.op(&[], 8, &[0x89], RAX, Rm::Abs(READ_ONLY as i32 + 0x20), &[]);
    asm.hlt();
    let kernel = asm.bytes;
    let mut asm = Asm::new(user_rip);
    asm.mov_imm(RAX, 0x1234);
    asm.op(&[], 8, &[0x89], RAX, Rm::Abs(READ_ONLY as i32 + 0x20), &[]);
    asm.hlt();
    let user = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &kernel);
        machine.code(user_rip, &user);
        ring0(&mut machine.state);
        machine.state.cr0 = Some(CR0 & !CR0_WP);
    };
    let between = |machine: &mut Machine, _call: usize| resume_user(machine, user_rip);
    Case::new("wp 0: cpl0 then cpl3 store", 73, &prepare)
        .user()
        .between(&between)
        .calls(2)
        .check_cpl3_both_orders_with(|outcome| {
            assert!(
                outcome.stats.retired >= 2,
                "the CPL0 store ran in generated code: {:?}",
                outcome.stats
            );
            assert_eq!(
                get_qword(&outcome.turbo.bus, ALT + 0x9020),
                0x5555,
                "the CPL0 store"
            );
            // The CPL3 call ran its `mov rax, imm64` in generated code before the store's refusal.
            assert!(outcome.stats.cpl3_retired >= 1, "{:?}", outcome.stats);
            assert_eq!(outcome.report.delivered.1, 1, "#PF at CPL3");
            assert_eq!(
                delivered_page_fault(outcome),
                (P | RW | US, user_rip + 10, Some(READ_ONLY + 0x20))
            );
        });
}

/// The kernel entry of the SYSCALL machines (LSTAR): a code page with U = 0 in both spaces.
const KENTRY: u64 = CODE + 0x6000;
/// IA32_KERNEL_GS_BASE of the SYSCALL machines (the GS base of the kernel after `SWAPGS`).
const KGS: u64 = ALT + 0x3000;

/// A CPL3 machine with the SYSCALL member ([`Machine::syscall`]): `user` at `CODE`, `kernel` at
/// [`KENTRY`] (U = 0 at its PTE in both spaces).
fn syscall_machine(machine: &mut Machine, user: &[u8], kernel: &[u8]) {
    machine.syscall(KENTRY, KGS);
    machine.code(CODE, user);
    machine.code(KENTRY, kernel);
    for table in [PT_A, PT_B] {
        put_qword(&machine.bus, table + (KENTRY >> 12) * 8, KENTRY | P | RW);
    }
}

/// C5b-4 (c): KVA shadow, three translation contexts per process: the user code runs at CPL3 in
/// space B (the shadow CR3: templates over its data), `SYSCALL` enters `KENTRY` (U = 0, "KVASCODE")
/// at CPL0 in B, which writes CR3 = A and jumps to the kernel body at CPL0 in A (templates, a read
/// of `SUPERVISOR`), which jumps back to the exit stub (CR3 = B, `SYSRETQ`). The three keys and a
/// free context: no slot miss after the first round trip (50 round trips miss as many contexts as
/// one). A user read of `KENTRY` is `#PF` (P, U). The view after a CPL3 phase is that of the CPL3
/// context of B.
#[test]
fn kva_shadow_three_keys_match_the_general_step() {
    const KBODY: u64 = CODE + 0x4000;
    const KEXIT: u64 = KENTRY + 0x80;
    let mut asm = Asm::new(KENTRY);
    asm.mov_imm(RAX, PML4_A);
    asm.raw(&[0x0F, 0x22, 0xD8]); // mov cr3, rax
    asm.mov_imm(R10, KBODY);
    asm.raw(&[0x41, 0xFF, 0xE2]); // jmp r10
    let mut entry = asm.bytes;
    entry.resize((KEXIT - KENTRY) as usize, 0xCC);
    let mut asm = Asm::new(KEXIT);
    asm.mov_imm(RAX, PML4_B);
    asm.raw(&[0x0F, 0x22, 0xD8]); // mov cr3, rax
    asm.raw(&[0x48, 0x0F, 0x07]); // sysretq
    entry.extend(asm.bytes);
    let mut asm = Asm::new(KBODY);
    asm.op(&[], 8, &[0x8B], RAX, Rm::Abs(SUPERVISOR as i32), &[]);
    asm.op(&[], 8, &[0x01], RAX, Rm::M(RBX, 0x100), &[]);
    asm.mov_imm(R10, KEXIT);
    asm.raw(&[0x41, 0xFF, 0xE2]); // jmp r10
    let body = asm.bytes;
    let user = |rounds: u32, read_kentry: bool| {
        let mut asm = Asm::new(CODE);
        asm.mov_imm32(R14, rounds);
        let top = asm.pc();
        asm.op(&[], 8, &[0x03], RAX, Rm::M(RBX, 0), &[]); // add rax, [rbx]
        asm.op(&[], 8, &[0x89], RAX, Rm::M(RBX, 8), &[]); // mov [rbx+8], rax
        asm.raw(&[0x0F, 0x05]); // syscall
        asm.raw(&[0x49, 0xFF, 0xCE]); // dec r14
        let rel = top.wrapping_sub(asm.pc() + 2) as u8;
        asm.raw(&[0x75, rel]);
        if read_kentry {
            asm.op(&[], 8, &[0x8B], RAX, Rm::Abs(KENTRY as i32), &[]);
        }
        asm.hlt();
        asm.bytes
    };
    let run = |rounds: u32, read_kentry: bool| {
        let program = user(rounds, read_kentry);
        let slot_misses = std::cell::RefCell::new(Vec::with_capacity(2));
        let prepare = |machine: &mut Machine| {
            syscall_machine(machine, &program, &entry);
            machine.code(KBODY, &body);
            put_qword(&machine.bus, PT_A + (KBODY >> 12) * 8, KBODY | P | RW);
            machine.cr3 = PML4_B;
            machine.state.cr3 = Some(PML4_B);
        };
        let outcome = Case::new(format!("kva {rounds} {read_kentry}"), 79, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                assert_eq!(outcome.report.exit, "Run(Halted)");
                assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
                slot_misses.borrow_mut().push(outcome.stats.slot_misses);
            });
        let slot_misses = slot_misses.into_inner();
        assert_eq!(slot_misses.len(), 2, "one slot-miss count per memory order");
        (outcome, (slot_misses[0], slot_misses[1]))
    };
    let (_, one_slot_misses) = run(1, false);
    let (fifty, fifty_slot_misses) = run(50, false);
    assert_eq!(fifty.report.cpl3_retired, 1 + 50 * 5);
    assert_eq!(
        fifty_slot_misses.0, one_slot_misses.0,
        "no Relaxed slot miss after the first round trip"
    );
    assert_eq!(
        fifty_slot_misses.1, one_slot_misses.1,
        "no TSO slot miss after the first round trip"
    );
    let (read, _) = run(1, true);
    assert_eq!(read.report.delivered.1, 1);
    let (error, _, cr2) = delivered_page_fault(&read);
    assert_eq!((error, cr2), (P | US, Some(KENTRY)));
    // The view after a CPL3 phase: a budget that ends at the `dec r14` after the first round trip.
    let mut machine = Machine::user(79);
    syscall_machine(&mut machine, &user(2, false), &entry);
    machine.code(KBODY, &body);
    machine.cr3 = PML4_B;
    machine.state.cr3 = Some(PML4_B);
    let mut engine = Engine::take(&machine);
    run_turbo(&mut machine, engine.get(), 16);
    assert_eq!(machine.state.cs_selector, Some(0x33));
    assert_eq!(machine.state.cr3, Some(PML4_B));
    let view = engine.get().tlbs();
    // SAFETY: the view of the live engine.
    let (privilege, paging) = unsafe { ((*view).privilege, (*view).paging) };
    assert_eq!(privilege, PrivilegeLevel::Ring3);
    assert_eq!(paging.map(|paging| paging.cr3()), Some(PML4_B));
}

/// C5b-4 (d): CPL3 reads `X` (an entry of the read TLB of the CPL3 context), `SYSCALL`; the kernel
/// takes U off the PTE of `X` or maps `X` to another frame — by a store of generated code (into the
/// watched table: the helper refuses, the general step stores), by an FS-relative store of the
/// general step (FS base 0) or by a device between two calls (the kernel halts) — with and without
/// `INVLPG`, then `SYSRETQ`; the next CPL3 read of `X` is `#PF` (P, U) or reads the new frame.
#[test]
fn a_pte_change_after_caching_at_cpl3_is_seen() {
    const X: u64 = DATA + 0x3000;
    const NEW: u64 = ALT + 0x5000;
    let window = PT_WINDOW + (X >> 12) * 8;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, X);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RBX, 0), &[]);
    asm.raw(&[0x0F, 0x05]); // syscall
    let second = asm.pc();
    asm.op(&[], 8, &[0x8B], RDX, Rm::M(RBX, 0), &[]);
    asm.hlt();
    let user = asm.bytes;
    for remap in [false, true] {
        let entry = if remap {
            NEW | P | RW | US | NX
        } else {
            X | P | RW | NX
        };
        for way in ["template", "general step", "device"] {
            for invlpg in [false, true] {
                let mut asm = Asm::new(KENTRY);
                match way {
                    "template" => {
                        asm.mov_imm(RSI, window);
                        asm.mov_imm(RDX, entry);
                        asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
                    }
                    "general step" => {
                        asm.mov_imm(RAX, window);
                        asm.mov_imm(RDX, entry);
                        asm.raw(&[0x64, 0x48, 0x89, 0x10]); // mov fs:[rax], rdx
                    }
                    _ => asm.hlt(),
                }
                if invlpg {
                    asm.raw(&[0x0F, 0x01, 0x3B]); // invlpg [rbx]
                }
                asm.raw(&[0x48, 0x0F, 0x07]); // sysretq
                let kernel = asm.bytes;
                let prepare = |machine: &mut Machine| {
                    syscall_machine(machine, &user, &kernel);
                    machine.state.fs_base = 0;
                };
                let between = |machine: &mut Machine, _call: usize| {
                    put_qword(&machine.bus, PT_A + (X >> 12) * 8, entry);
                    machine.state.activity = Some(CpuActivity::Running);
                };
                let name = format!("pte remap {remap} by {way} invlpg {invlpg}");
                let mut case = Case::new(&name, 83, &prepare).user().program(&user);
                if way == "device" {
                    case = case.between(&between).calls(2);
                }
                let outcome = case.check_cpl3_both_orders_with(|outcome| {
                    assert!(
                        outcome.stats.cpl3_retired > 0,
                        "{name}: {:?}",
                        outcome.stats
                    );
                });
                if remap {
                    assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}");
                    assert_eq!(
                        outcome.state.gpr[RDX as usize],
                        get_qword(&outcome.turbo.bus, NEW),
                        "{name}: the new frame"
                    );
                } else {
                    assert_eq!(outcome.report.delivered.1, 1, "{name}");
                    assert_eq!(
                        delivered_page_fault(&outcome),
                        (P | US, second, Some(X)),
                        "{name}"
                    );
                }
            }
        }
    }
}

/// C5b-4 (e): CPL3 code that writes its own code: the mirror of
/// `a_store_into_translated_code_of_the_same_and_the_next_block_is_seen`, of
/// `a_rep_stos_over_translated_code_is_seen` with `rep stosb` (a form of the CPL3 entry's budgeted
/// path, a general step) and with `rep stosw` (`F3 66 AB`, a template at CPL3), and of
/// `s7_32_slice_r_a_patched_slow_decode_is_not_reused_by_the_general_step` (the user page is
/// writable: no WP window).
#[test]
fn cpl3_self_modifying_code_matches_the_general_step() {
    for through_alias in [false, true] {
        for next_block in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(R15, 2);
            asm.mov_imm(R14, 0);
            let again = asm.pc();
            if next_block {
                asm.raw(&[0xEB, 0]);
            }
            let patched = asm.pc() + 2;
            asm.mov_imm(RAX, 0x1111_1111_1111_1111);
            asm.op(&[], 8, &[0x01], RAX, Rm::R(R14), &[]);
            let base = if through_alias { HIGH } else { 0 };
            asm.mov_imm(RDI, base + patched);
            asm.op(&[], 1, &[0x88], R15, Rm::M(RDI, 0), &[]);
            asm.op(&[], 8, &[0xFF], 1, Rm::R(R15), &[]);
            let back = again.wrapping_sub(asm.pc() + 6) as i32;
            asm.raw(&[0x0F, 0x85]);
            asm.raw(&back.to_le_bytes());
            asm.hlt();
            let name = format!("cpl3 smc alias {through_alias} next block {next_block}");
            let setup = |machine: &mut Machine| machine.code(CODE, &asm.bytes);
            let outcome = Case::new(&name, 1, &setup)
                .user()
                .program(&asm.bytes)
                .check_cpl3_both_orders_with(|outcome| {
                    assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
                    assert!(outcome.stats.code_invalidations > 0, "{:?}", outcome.stats);
                });
            assert_eq!(
                outcome.state.gpr[R14 as usize],
                0x1111_1111_1111_1111u64.wrapping_add(0x1111_1111_1111_1102),
                "the second pass ran the patched immediate"
            );
        }
    }
    // rep stosb (C2b: budgeted template) and rep stosw over translated CPL3 code.
    for (store, count, template) in [
        (&[0xF3, 0xAA][..], 16, true),
        (&[0xF3, 0x66, 0xAB], 8, true),
    ] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(R15, 2);
        asm.mov_imm(RSI, 0);
        let again = asm.pc();
        let call_at = asm.bytes.len();
        asm.raw(&[0xE8, 0, 0, 0, 0]);
        asm.raw(&[0x66, 0xB8, 0x90, 0x90]); // mov ax, 0x9090
        let lea_at = asm.bytes.len();
        lea_rip(&mut asm, RDI, 0);
        asm.mov_imm32(RCX, count);
        asm.raw(store);
        asm.op(&[], 8, &[0xFF], 1, Rm::R(R15), &[]);
        let back = again.wrapping_sub(asm.pc() + 6) as i32;
        asm.raw(&[0x0F, 0x85]);
        asm.raw(&back.to_le_bytes());
        asm.hlt();
        let region = asm.pc();
        for _ in 0..8 {
            asm.raw(&[0xFF, 0xC6]);
        }
        asm.raw(&[0xC3]);
        let call_end = CODE + call_at as u64 + 5;
        asm.bytes[call_at + 1..call_at + 5]
            .copy_from_slice(&((region.wrapping_sub(call_end)) as i32).to_le_bytes());
        let lea_end = CODE + lea_at as u64 + 7;
        asm.bytes[lea_at + 3..lea_at + 7]
            .copy_from_slice(&((region.wrapping_sub(lea_end)) as i32).to_le_bytes());
        let name = format!("cpl3 rep stos over code, template {template}");
        let setup = |machine: &mut Machine| machine.code(CODE, &asm.bytes);
        let outcome = Case::new(&name, 1, &setup)
            .user()
            .program(&asm.bytes)
            .check_cpl3_both_orders_with(|outcome| {
                assert!(
                    outcome.stats.cpl3_retired > 0,
                    "{name}: {:?}",
                    outcome.stats
                );
                assert_eq!(
                    outcome.stats.rep_calls > 0,
                    template,
                    "{name}: {:?}",
                    outcome.stats
                );
                assert!(
                    outcome.stats.code_invalidations > 0,
                    "{name}: {:?}",
                    outcome.stats
                );
            });
        assert_eq!(outcome.state.gpr[RSI as usize], 8, "{name}: the first pass");
    }
    // A slow decode patched at CPL3: `mov eax, gs:[disp32]; ret` (no template: the engine keeps
    // its decode for the general step) is called, its displacement moved by 8 by a CPL3 store,
    // and called again: the general step runs the new bytes.
    const DISP: u32 = 0x100;
    let target_at = CODE + 0x1000;
    let mut target = vec![0x65, 0x8B, 0x04, 0x25];
    target.extend_from_slice(&DISP.to_le_bytes());
    target.push(0xC3);
    let mut asm = Asm::new(CODE);
    asm.mov_imm(R10, target_at);
    for _ in 0..2 {
        asm.raw(&[0x41, 0xFF, 0xD2]); // call r10
    }
    asm.op(&[], 8, &[0x89], RAX, Rm::R(R12), &[]);
    asm.mov_imm(RSI, target_at + 4);
    asm.raw(&[0xC7, 0x06]); // mov dword [rsi], imm32
    asm.raw(&(DISP + 8).to_le_bytes());
    asm.raw(&[0x41, 0xFF, 0xD2]); // call r10
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.code(target_at, &target);
    };
    let outcome = Case::new("cpl3 patched slow decode", 59, &prepare)
        .user()
        .program(&program)
        .check_cpl3_both_orders_with(|outcome| {
            assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
        });
    let qword = |address: u64| get_qword(&outcome.turbo.bus, address) as u32 as u64;
    assert_eq!(
        outcome.state.gpr[R12 as usize],
        qword(GS_BASE + u64::from(DISP))
    );
    assert_eq!(
        outcome.state.gpr[RAX as usize],
        qword(GS_BASE + u64::from(DISP) + 8),
        "the patched displacement"
    );
}

const CR0_AM: u64 = 1 << 18;
const RFLAGS_AC: u64 = 1 << 18;

/// C5b-4 (f): CR0.AM = 1 and RFLAGS.AC = 1 at CPL3 run no generated code (the templates do not
/// check alignment): a misaligned load is `#AC(0)` at both, the engine compiles no block and retires
/// nothing. A `POPF` (general step) that clears AC lets the templates run (in the CPL3 context of AC
/// = 0), one that sets it again sends the same code back to the general step: the same RIP, run in
/// code with AC = 0, is `#AC(0)` with AC = 1 (the code of the two modes lives in different
/// contexts: AC is a field of the slot key). With AM = 0 and AC = 1 the templates run, no `#AC`.
#[test]
fn alignment_check_at_cpl3_runs_no_generated_code() {
    let mut asm = Asm::new(CODE);
    asm.raw(&filler(RSI));
    let load = asm.pc();
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RBX, 1), &[]); // mov eax, [rbx+1]
    asm.op(&[], 4, &[0x01], RAX, Rm::R(RDX), &[]); // add edx, eax
    asm.hlt();
    let program = asm.bytes;
    for am in [true, false] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            if am {
                machine.state.cr0 = Some(CR0 | CR0_AM);
            }
            machine.state.rflags |= RFLAGS_AC;
        };
        let name = format!("ac 1, am {am}");
        Case::new(&name, 71, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                if am {
                    assert_eq!(outcome.report.delivered, (1, 0, 0), "{name}: #AC");
                    let (error, rip, _) = delivered_page_fault(outcome);
                    assert_eq!((error, rip), (0, load), "{name}: #AC(0) at the load");
                    assert_eq!(
                        outcome.stats.compiled_blocks, 0,
                        "{name}: {:?}",
                        outcome.stats
                    );
                    assert_eq!(outcome.stats.cpl3_retired, 0, "{name}: {:?}", outcome.stats);
                    assert_eq!(outcome.report.cpl3_retired, 1, "{name}");
                    // The engine ran there (`UserNoCode`: decode only), it was not left out.
                    assert!(outcome.stats.cpl3_runs > 0, "{name}: {:?}", outcome.stats);
                } else {
                    assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}: the final #GP");
                    assert!(
                        outcome.stats.cpl3_retired >= 3,
                        "{name}: {:?}",
                        outcome.stats
                    );
                }
            });
    }
    // AM = 1, AC = 1: POPF clears AC, `call x` runs in code; POPF sets AC, `call x` is #AC at the
    // load of x.
    let x = CODE + 0x800;
    let mut asm = Asm::new(CODE);
    asm.raw(&[0x9C, 0x81, 0x24, 0x24]); // pushfq; and dword [rsp], !AC
    asm.raw(&(!RFLAGS_AC as u32).to_le_bytes());
    asm.raw(&[0x9D]); // popfq
    asm.mov_imm(R10, x);
    asm.raw(&[0x41, 0xFF, 0xD2]); // call r10
    asm.raw(&[0x9C, 0x81, 0x0C, 0x24]); // pushfq; or dword [rsp], AC
    asm.raw(&(RFLAGS_AC as u32).to_le_bytes());
    asm.raw(&[0x9D]); // popfq
    asm.raw(&[0x41, 0xFF, 0xD2]); // call r10
    asm.hlt();
    let program = asm.bytes;
    let mut asm = Asm::new(x);
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RBX, 1), &[]);
    asm.op(&[], 4, &[0x01], RAX, Rm::R(RDX), &[]);
    asm.raw(&[0xC3]);
    let routine = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.code(x, &routine);
        machine.state.cr0 = Some(CR0 | CR0_AM);
        machine.state.rflags |= RFLAGS_AC;
    };
    Case::new("ac 1 -> 0 -> 1, am", 71, &prepare)
        .user()
        .program(&program)
        .check_cpl3_both_orders_with(|outcome| {
            assert_eq!(outcome.report.delivered, (1, 0, 0), "#AC");
            let (error, rip, _) = delivered_page_fault(outcome);
            assert_eq!(
                (error, rip),
                (0, x),
                "#AC(0) at the load of the second call"
            );
            assert!(
                outcome.stats.cpl3_retired >= 3,
                "the first call ran in code: {:?}",
                outcome.stats
            );
        });
}

/// S7-32 J1a: an SSE part under CR0.AM = 1 at CPL3: with RFLAGS.AC = 1 a misaligned MOVSD load is
/// `#AC(0)` at both and the engine runs no generated code (`UserNoCode`); with AC = 0 the MOVSD runs
/// in generated code and no `#AC` is raised (the final `HLT` is the one `#GP`).
#[test]
fn alignment_check_of_an_sse_part_at_cpl3_runs_no_generated_code() {
    let mut asm = Asm::new(CODE);
    asm.raw(&filler(RSI));
    let load = asm.pc();
    asm.enc(&[0xF2], false, false, &[0x0F, 0x10], 1, Rm::M(RBX, 1), &[]); // movsd xmm1, [rbx+1]
    asm.op(&[], 4, &[0x01], RAX, Rm::R(RDX), &[]); // add edx, eax
    asm.hlt();
    let program = asm.bytes;
    for ac in [true, false] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.sse(13);
            machine.state.cr0 = Some(CR0 | CR0_AM);
            if ac {
                machine.state.rflags |= RFLAGS_AC;
            }
        };
        let name = format!("movsd, am 1, ac {ac}");
        Case::new(&name, 73, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                if ac {
                    assert_eq!(outcome.report.delivered, (1, 0, 0), "{name}: #AC");
                    let (error, rip, _) = delivered_page_fault(outcome);
                    assert_eq!((error, rip), (0, load), "{name}: #AC(0) at the load");
                    assert_eq!(
                        outcome.stats.compiled_blocks, 0,
                        "{name}: {:?}",
                        outcome.stats
                    );
                    assert_eq!(outcome.stats.cpl3_retired, 0, "{name}: {:?}", outcome.stats);
                } else {
                    assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}: the final #GP");
                    assert!(
                        outcome.stats.cpl3_retired >= 3,
                        "{name}: {:?}",
                        outcome.stats
                    );
                }
            });
    }
}

/// S7-32 J1b: a misaligned LOCK BTR under CR0.AM = 1 and RFLAGS.AC = 1 at CPL3 is `#AC(0)` at both;
/// the engine runs no generated code (`UserNoCode`). With AC = 0, Relaxed runs the same misaligned
/// LOCK BTR in generated code, while TSO exits before the unaligned atomic operation to the general
/// step; both raise no `#AC` (the final `HLT` is the one `#GP`).
#[test]
fn alignment_check_of_a_lock_form_at_cpl3_runs_no_generated_code() {
    let mut asm = Asm::new(CODE);
    asm.raw(&filler(RSI));
    let access = asm.pc();
    asm.op(&[0xF0], 4, &[0x0F, 0xBA], 6, Rm::M(RBX, 9), &[0]); // lock btr dword [rbx+9], 0
    asm.hlt();
    let program = asm.bytes;
    for ac in [true, false] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.state.cr0 = Some(CR0 | CR0_AM);
            if ac {
                machine.state.rflags |= RFLAGS_AC;
            }
        };
        let name = format!("lock btr, am 1, ac {ac}");
        let order_index = std::cell::Cell::new(0);
        Case::new(&name, 75, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                let order = if order_index.replace(order_index.get() + 1) == 0 {
                    MemoryOrder::Relaxed
                } else {
                    MemoryOrder::Tso
                };
                if ac {
                    assert_eq!(outcome.report.delivered, (1, 0, 0), "{name}: #AC");
                    let (error, rip, _) = delivered_page_fault(outcome);
                    assert_eq!((error, rip), (0, access), "{name}: #AC(0) at the lock btr");
                    assert_eq!(outcome.stats.compiled_blocks, 0, "{:?}", outcome.stats);
                    assert_eq!(outcome.stats.cpl3_retired, 0, "{:?}", outcome.stats);
                } else {
                    assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}: the final #GP");
                    match order {
                        MemoryOrder::Relaxed => assert!(
                            outcome.stats.cpl3_retired >= 2 && outcome.stats.general_steps <= 2,
                            "{name} {order:?}: {:?}",
                            outcome.stats
                        ),
                        MemoryOrder::Tso => {
                            assert_eq!(
                                outcome.stats.cpl3_retired, 1,
                                "{name}: {:?}",
                                outcome.stats
                            );
                            assert_eq!(
                                outcome.stats.general_steps, 3,
                                "{name}: {:?}",
                                outcome.stats
                            );
                        }
                    }
                }
            });
    }
}

/// S7-32 J1a: PREFETCHW at CPL3 of the supervisor page, an unmapped page and a non-canonical
/// address is a hint at both (no `#PF`, no `#GP`): it runs in generated code, the final `HLT` is
/// the one `#GP`.
#[test]
fn prefetchw_at_cpl3_of_a_supervisor_page_does_nothing() {
    for (address, name) in [
        (SUPERVISOR + 0x30, "supervisor"),
        (UNMAPPED + 0x40, "unmapped"),
        (0x0000_8000_0000_0000, "non-canonical"),
    ] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, address);
        asm.enc(&[], false, false, &[0x0F, 0x0D], 1, Rm::M(RDI, 0), &[]);
        asm.raw(&filler(RSI));
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
        };
        Case::new(format!("prefetchw {name}"), 74, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}: the final #GP");
                assert!(
                    outcome.stats.cpl3_retired >= 3,
                    "{name}: {:?}",
                    outcome.stats
                );
            });
    }
}

/// C5b-4 (g): `PUSHF` (a template; VM and RF clear in the image) and `POPF` (a general step: IF
/// only with IOPL >= CPL, IOPL never at CPL3, AC and DF always) at IOPL 0 and 3, AC 0 and 1 (CR0.AM
/// = 0), DF 0 and 1, IF = 1. `POPF` never runs in generated code: three general steps (it, the
/// final HLT and the handler's HLT). VM and RF of the image are asserted clear but not exercised
/// by the state: with RF = 1 the engine does not run (`admits`, see
/// `a_cpl3_write_with_rf_set_never_uses_a_cpl0_write_translation`), and VM does not exist in long
/// mode.
#[test]
fn pushf_and_popf_at_cpl3_match_the_general_step() {
    const TOGGLE: u32 = (1 << 9) | (3 << 12) | (1 << 18) | (1 << 10); // IF, IOPL, AC, DF
    let mut asm = Asm::new(CODE);
    asm.raw(&[0x9C, 0x58]); // pushfq; pop rax
    asm.raw(&[0x48, 0x89, 0xC2]); // mov rdx, rax
    asm.raw(&[0x48, 0x81, 0xF2]); // xor rdx, TOGGLE
    asm.raw(&TOGGLE.to_le_bytes());
    asm.raw(&[0x52, 0x9D]); // push rdx; popfq
    asm.raw(&[0x9C, 0x41, 0x58]); // pushfq; pop r8
    asm.hlt();
    let program = asm.bytes;
    for iopl in [0u64, 3] {
        for ac in [0u64, 1] {
            for df in [0u64, 1] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    machine.state.rflags = 2 | IF | iopl << 12 | ac << 18 | df << 10;
                };
                let name = format!("pushf popf iopl {iopl} ac {ac} df {df}");
                let outcome = Case::new(&name, 89, &prepare)
                    .user()
                    .program(&program)
                    .check_cpl3_both_orders_with(|outcome| {
                        assert_eq!(
                            outcome.stats.general_steps, 3,
                            "{name}: {:?}",
                            outcome.stats
                        );
                        assert!(
                            outcome.stats.cpl3_retired >= 5,
                            "{name}: {:?}",
                            outcome.stats
                        );
                    });
                let gpr = |reg: u8| outcome.state.gpr[usize::from(reg)];
                let (image, after) = (gpr(RAX), gpr(R8));
                assert_eq!(image & (3 << 16), 0, "{name}: VM and RF clear in the image");
                assert_eq!(image & (3 << 12), iopl << 12, "{name}");
                assert_eq!(after & (3 << 12), iopl << 12, "{name}: IOPL unchanged");
                let flag = |value: u64, bit: u32| value >> bit & 1;
                assert_eq!(flag(after, 9), if iopl == 3 { 0 } else { 1 }, "{name}: IF");
                assert_eq!(flag(after, 18), 1 - ac, "{name}: AC");
                assert_eq!(flag(after, 10), 1 - df, "{name}: DF");
            }
        }
    }
}

/// C5b-4 (h): GS-relative templates at CPL3 with a user GS base (not IA32_KERNEL_GS_BASE), FS
/// forms (the general step), and `SWAPGS` on the `SYSCALL`/`SYSRETQ` path (the Windows shape: the
/// kernel reads its GS, the user GS is back after the return).
#[test]
fn gs_and_fs_operands_at_cpl3_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 0x100);
    asm.raw(&[0x65, 0x48, 0x8B, 0x04, 0x25, 0x30, 0, 0, 0]); // mov rax, gs:[0x30]
    asm.raw(&[0x65, 0x03, 0x41, 0x08]); // add eax, gs:[rcx+8]
    asm.raw(&[0x65, 0x48, 0x83, 0x3C, 0x25, 0x40, 0, 0, 0, 0x12]); // cmp qword gs:[0x40], 0x12
    asm.raw(&[0x65, 0xFF, 0x04, 0x25, 0x48, 0, 0, 0]); // inc dword gs:[0x48]
    asm.raw(&[0xF0, 0x65, 0xFF, 0x04, 0x25, 0x4C, 0, 0, 0]); // lock inc dword gs:[0x4c]
    asm.raw(&[0x64, 0x48, 0x8B, 0x14, 0x25, 0x20, 0, 0, 0]); // mov rdx, fs:[0x20]
    asm.raw(&[0x64, 0x48, 0x01, 0x04, 0x25, 0x28, 0, 0, 0]); // add fs:[0x28], rax
    asm.raw(&[0x0F, 0x05]); // syscall
    asm.raw(&[0x65, 0x4C, 0x8B, 0x04, 0x25, 0x30, 0, 0, 0]); // mov r8, gs:[0x30]
    asm.hlt();
    let user = asm.bytes;
    let mut asm = Asm::new(KENTRY);
    asm.raw(&[0x0F, 0x01, 0xF8]); // swapgs
    asm.raw(&[0x65, 0x4C, 0x8B, 0x0C, 0x25, 0x10, 0, 0, 0]); // mov r9, gs:[0x10]
    asm.raw(&[0x0F, 0x01, 0xF8]); // swapgs
    asm.raw(&[0x48, 0x0F, 0x07]); // sysretq
    let kernel = asm.bytes;
    let prepare = |machine: &mut Machine| {
        syscall_machine(machine, &user, &kernel);
        machine.state.fs_base = ALT;
    };
    Case::new("gs fs swapgs", 97, &prepare)
        .user()
        .program(&user)
        .check_cpl3_both_orders_with(|outcome| {
            let qword = |address: u64| get_qword(&outcome.turbo.bus, address);
            let gpr = |reg: u8| outcome.state.gpr[usize::from(reg)];
            assert_eq!(gpr(9), qword(KGS + 0x10), "the kernel's GS");
            assert_eq!(
                gpr(8),
                qword(GS_BASE + 0x30),
                "the user's GS after the return"
            );
            assert_eq!(gpr(RDX), qword(ALT + 0x20), "FS");
            assert_eq!(outcome.state.gs_base, GS_BASE);
            assert_eq!(
                outcome.turbo.msrs.map(|msrs| msrs.kernel_gs_base),
                Some(KGS)
            );
            assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
        });
}

/// C5b-4 (i): the forms with a CPL0 rule at CPL3 — `CLI` and `STI` at IOPL 0 (`#GP(0)`) and 3 (they
/// run), `INVLPG` (`#GP(0)`), `RDTSC` (the source's value), `HLT` (`#GP(0)`) — run through the
/// general step: each after one template (`lea rsi, [rsi + 1]`, which the engine retires at CPL3:
/// it ran) and before the final HLT, the engine retires exactly that one instruction at CPL3 and
/// calls no RDTSC helper. (`STI` at IOPL 3: the `#GP(0)` of the HLT in its shadow is a delivery the
/// set refuses, `StiShadowActive`, at both.)
#[test]
fn forms_with_cpl0_rules_at_cpl3_run_through_the_general_step() {
    let lea = filler(RSI);
    let form_at = CODE + lea.len() as u64;
    // (name, bytes, IOPL, the RIP of the #GP(0) or None for the refused delivery in the shadow)
    let forms: [(&str, &[u8], u64, Option<u64>); 7] = [
        ("cli iopl 0", &[0xFA], 0, Some(form_at)),
        ("cli iopl 3", &[0xFA], 3, Some(form_at + 1)),
        ("sti iopl 0", &[0xFB], 0, Some(form_at)),
        ("sti iopl 3", &[0xFB], 3, None),
        ("invlpg", &[0x0F, 0x01, 0x3B], 0, Some(form_at)),
        ("rdtsc", &[0x0F, 0x31], 0, Some(form_at + 2)),
        ("hlt", &[], 0, Some(form_at)),
    ];
    for (name, form, iopl, gp) in forms {
        let mut program = lea.clone();
        program.extend_from_slice(form);
        program.push(0xF4);
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.state.rflags |= iopl << 12;
        };
        Case::new(name, 101, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                match gp {
                    Some(at) => {
                        assert_eq!(outcome.report.delivered, (1, 0, 1), "{name}: one #GP");
                        let (error, rip, _) = delivered_page_fault(outcome);
                        assert_eq!((error, rip), (0, at), "{name}");
                    }
                    None => assert!(
                        outcome.report.exit.contains("StiShadowActive"),
                        "{name}: {}",
                        outcome.report.exit
                    ),
                }
                assert_eq!(
                    outcome.stats.cpl3_retired, 1,
                    "{name}: only the lea in code: {:?}",
                    outcome.stats
                );
                assert_eq!(outcome.stats.rdtsc_calls, 0, "{name}");
            });
    }
}

/// C5b-4 (j): the REP forms of the CPL3 entry's budgeted path (`rep stosb` of 3 000 bytes, `rep
/// movsb`) keep their rule under the engine (one budget unit per iteration until slice C2b): a
/// budget of 1 to 40 and random ones up to 3 000 end inside the string; `cpl3_retired`,
/// RCX/RSI/RDI and the RAM equal the general step's after each of two calls.
#[test]
fn cpl3_rep_string_forms_keep_their_budget_rule() {
    let mut rng = Rng::new(0xB0D6);
    let budgets: Vec<u64> = (1..=40)
        .chain((0..12).map(|_| 41 + rng.below(3_000 - 40)))
        .collect();
    for (name, bytes) in [("rep stosb", [0xF3, 0xAA]), ("rep movsb", [0xF3, 0xA4])] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RCX, 3_000);
        asm.mov_imm(RDI, DATA + 0x100);
        asm.mov_imm(RSI, BIG_PTR - 0x4000);
        asm.mov_imm(RAX, 0x5A);
        asm.raw(&bytes);
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| machine.code(CODE, &program);
        for &budget in &budgets {
            let outcome = Case::new(format!("{name} budget {budget}"), 103, &prepare)
                .user()
                .program(&program)
                .budget(budget)
                .calls(2)
                .between(&|_, _| {})
                .check_cpl3_both_orders();
            assert!(outcome.report.cpl3_retired > 0, "{name} {budget}");
        }
        Case::new(format!("{name} to the end"), 103, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                assert_eq!(outcome.report.cpl3_retired, 4 + 3_000 + 1, "{name}");
                assert!(
                    outcome.stats.cpl3_retired >= 4,
                    "{name}: {:?}",
                    outcome.stats
                );
            });
    }
}

/// C5b-4 (k): a fault on the third instruction of a CPL3 block of six — `#PF` of an unmapped page
/// and of the supervisor page (a load and a store), `#DE` (`div` by 0), `#GP(0)` (a non-canonical
/// address) — is delivered as the general step delivers it: the two instructions before retired at
/// CPL3, the frame on `KSTACK` (RSP0) with the RIP of the faulting instruction, CS `0x33` and SS
/// `0x2b`, CR2 and the error code with U = 1, the handler at CPL0. (`#AC`: no block, see
/// `alignment_check_at_cpl3_runs_no_generated_code`.)
#[test]
fn faults_inside_a_cpl3_block_are_delivered_like_the_general_step() {
    type Build = fn(&mut Asm);
    let load: Build = |asm| asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    let store: Build = |asm| asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0), &[]);
    let divide: Build = |asm| asm.raw(&[0xF7, 0xF7]); // div edi
    // (name, RDI, the fault, the error code, CR2, the delivered counts)
    let faults: [(&str, u64, Build, Option<u64>, Option<u64>, (u64, u64, u64)); 5] = [
        (
            "unmapped",
            UNMAPPED + 0x18,
            load,
            Some(US),
            Some(UNMAPPED + 0x18),
            (1, 1, 0),
        ),
        (
            "supervisor load",
            SUPERVISOR + 0x18,
            load,
            Some(P | US),
            Some(SUPERVISOR + 0x18),
            (1, 1, 0),
        ),
        (
            "supervisor store",
            SUPERVISOR + 0x18,
            store,
            Some(P | RW | US),
            Some(SUPERVISOR + 0x18),
            (1, 1, 0),
        ),
        ("divide by zero", 0, divide, None, None, (1, 0, 0)),
        (
            "non-canonical",
            0x8000_0000_0000_0000,
            load,
            Some(0),
            None,
            (1, 0, 1),
        ),
    ];
    for (name, rdi, fault, error, cr2, delivered) in faults {
        let mut asm = Asm::new(CODE);
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        asm.mov_imm(RDI, rdi);
        let at = asm.pc();
        fault(&mut asm);
        for _ in 0..3 {
            asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        }
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.state.gpr[Register::Rdx as usize] = 0;
        };
        Case::new(name, 107, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                assert_eq!(outcome.report.delivered, delivered, "{name}");
                assert_eq!(outcome.report.cpl3_retired, 2, "{name}");
                assert_eq!(outcome.state.cs_selector, Some(0x08), "{name}: the handler");
                let rsp = outcome.state.gpr[Register::Rsp as usize];
                let frame: Vec<u64> = (0..6)
                    .map(|index| get_qword(&outcome.turbo.bus, rsp + 8 * index))
                    .collect();
                let frame = match error {
                    Some(error) => {
                        assert_eq!(rsp, KSTACK_TOP - 48, "{name}");
                        assert_eq!(frame[0], error, "{name}: the error code");
                        &frame[1..]
                    }
                    None => {
                        assert_eq!(rsp, KSTACK_TOP - 40, "{name}");
                        &frame[..5]
                    }
                };
                assert_eq!((frame[0], frame[1], frame[4]), (at, 0x33, 0x2b), "{name}");
                if cr2.is_some() {
                    assert_eq!(outcome.state.cr2, cr2, "{name}");
                }
                assert!(
                    outcome.stats.cpl3_retired > 0,
                    "{name}: {:?}",
                    outcome.stats
                );
            });
    }
}

/// C5b-4 (l): 200 round trips CPL3 -> `SYSCALL` -> CPL0 -> `SYSRETQ` or `IRETQ` (alternately) over
/// the same physical data (the user through `DATA_PTR`, the kernel through its alias in the high
/// half), templates on both sides: turbo equals the general step.
#[test]
fn cpl0_and_cpl3_phases_alternate_without_state_leaking() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(R14, 200);
    let top = asm.pc();
    asm.op(&[], 8, &[0x01], RAX, Rm::M(RBX, 0), &[]); // add [rbx], rax
    asm.op(&[], 8, &[0x8B], RDX, Rm::M(RBX, 0x10), &[]); // mov rdx, [rbx+0x10]
    asm.op(&[], 8, &[0x01], RDX, Rm::R(RAX), &[]); // add rax, rdx
    asm.raw(&[0x0F, 0x05]); // syscall
    let rel = top.wrapping_sub(asm.pc() + 2) as u8;
    asm.raw(&[0xEB, rel]); // jmp top
    let user = asm.bytes;
    let mut asm = Asm::new(KENTRY);
    asm.mov_imm(RDX, HIGH + DATA_PTR);
    asm.op(&[], 8, &[0x01], RAX, Rm::M(RDX, 0x10), &[]); // add [rdx+0x10], rax
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDX, 0), &[]); // mov rax, [rdx]
    asm.raw(&[0x49, 0xFF, 0xCE]); // dec r14
    let done_jump = asm.bytes.len();
    asm.raw(&[0x74, 0]); // jz done
    asm.raw(&[0x41, 0xF6, 0xC6, 1]); // test r14b, 1
    asm.raw(&[0x74, 14]); // jz sysret
    asm.raw(&[0x49, 0x89, 0xE2]); // mov r10, rsp
    asm.raw(&[0x6A, 0x2B, 0x41, 0x52, 0x41, 0x53, 0x6A, 0x33, 0x51]); // push 0x2b, r10, r11, 0x33, rcx
    asm.raw(&[0x48, 0xCF]); // iretq
    asm.raw(&[0x48, 0x0F, 0x07]); // sysret: sysretq
    let done = asm.bytes.len();
    asm.bytes[done_jump + 1] = (done - done_jump - 2) as u8;
    asm.hlt();
    let kernel = asm.bytes;
    let prepare = |machine: &mut Machine| {
        syscall_machine(machine, &user, &kernel);
        // Null DS and ES (as the Windows user state): the `IRETQ` to CPL3 of the set refuses a
        // non-null data selector without a DPL 3 cache.
        (machine.state.ds_selector, machine.state.es_selector) = (0, 0);
    };
    Case::new("cpl0 cpl3 alternation", 109, &prepare)
        .user()
        .program(&user)
        .check_cpl3_both_orders_with(|outcome| {
            assert_eq!(outcome.report.exit, "Run(Halted)");
            assert_eq!(outcome.state.cs_selector, Some(0x08), "the kernel's HLT");
            assert_eq!(outcome.state.gpr[R14 as usize], 0);
            assert_eq!(outcome.report.cpl3_retired, 1 + 200 * 4 + 199);
            assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
            assert!(
                outcome.stats.retired > outcome.stats.cpl3_retired,
                "both sides in code: {:?}",
                outcome.stats
            );
        });
}

/// Coordinator item (c) of slice C5b (input of review P of C5a): a `User` block whose last
/// instruction crosses into the next page. With the second page supervisor (U = 0 at its PTE) or
/// unmapped: the instructions before it retire in code and the crossing instruction is the `#PF` of
/// the fetch of the general step (U = 1, I/D = 1, CR2 the start of the second page); with U = 1 the
/// crossing block runs in generated code (only the HLTs are general steps).
#[test]
fn a_page_crossing_cpl3_block_into_a_supervisor_page_faults_like_the_general_step() {
    let second = CODE + 0x1000;
    let start = second - 4 - 4 * 3;
    let mut asm = Asm::new(start);
    for _ in 0..4 {
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
    }
    let crossing = asm.pc();
    asm.mov_imm(RAX, 0x1122_3344_5566_7788);
    asm.hlt();
    let program = asm.bytes;
    for (name, pte) in [
        ("supervisor", Some(second | P | RW)),
        ("unmapped", Some(0)),
        ("user", None),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(start, &program);
            machine.state.rip = start;
            if let Some(pte) = pte {
                put_qword(&machine.bus, PT_A + (second >> 12) * 8, pte);
            }
        };
        let outcome = Case::new(format!("crossing block, {name}"), 113, &prepare)
            .user()
            .program(&program)
            .check_cpl3_both_orders_with(|outcome| {
                assert!(
                    outcome.stats.cpl3_retired >= 4,
                    "{name}: {:?}",
                    outcome.stats
                );
                if pte.is_none() {
                    assert_eq!(
                        outcome.stats.general_steps, 2,
                        "{name}: {:?}",
                        outcome.stats
                    );
                }
            });
        match pte {
            Some(pte) => {
                assert_eq!(outcome.report.cpl3_retired, 4, "{name}");
                assert_eq!(outcome.report.delivered.1, 1, "{name}: one #PF");
                assert_eq!(
                    delivered_page_fault(&outcome),
                    ((pte & P) | US | ID, crossing, Some(second)),
                    "{name}"
                );
            }
            None => {
                assert_eq!(outcome.report.cpl3_retired, 5, "{name}");
                assert_eq!(outcome.state.gpr[RAX as usize], 0x1122_3344_5566_7788);
            }
        }
    }
}

// ---- slice C5b, review round F -----------------------------------------------------------------------

/// Round F (review B, gap 1): an instruction with a CPL0 rule across a page boundary (`invlpg [rbx]`
/// from the last byte of a code page), first at CPL0 (a crossing block of the engine runs it), then
/// at CPL3 at the same RIP without a reset: `#GP(0)` at the `invlpg` as the general step (the
/// crossing cache is keyed by the code mode).
#[test]
fn a_crossing_form_with_a_cpl0_rule_is_not_reused_at_cpl3() {
    let rip = CODE + 0x1000 - 1;
    let program = [0x0F, 0x01, 0x3B, 0xF4]; // invlpg [rbx]; hlt
    let prepare = |machine: &mut Machine| {
        machine.code(rip, &program);
        ring0(&mut machine.state);
        machine.state.rip = rip;
    };
    let between = |machine: &mut Machine, _call: usize| resume_user(machine, rip);
    Case::new("crossing invlpg cpl0 then cpl3", 43, &prepare)
        .user()
        .program(&program)
        .between(&between)
        .calls(2)
        .check_cpl3_both_orders_with(|outcome| {
            assert!(
                outcome.stats.compiled_blocks >= 1 && outcome.stats.retired >= 1,
                "the CPL0 call ran the crossing block: {:?}",
                outcome.stats
            );
            assert_eq!(outcome.report.delivered.2, 1);
            let (error, at, _) = delivered_page_fault(outcome);
            assert_eq!((error, at), (0, rip), "#GP(0) at the invlpg");
        });
}

/// Round F (review B, gap 2): CPL3 code that patches the immediate of its next instruction
/// (`a_cpl3_store_into_its_own_code_is_seen`), run one instruction per call (the engine's
/// singles of the `User` code mode): the single of the patched instruction is dropped with the
/// code of its page.
#[test]
fn a_cpl3_store_into_its_own_code_is_seen_with_a_budget_of_one() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 2);
    let top = asm.pc();
    asm.enc(&[], false, false, &[0x88], RCX, Rm::Rip(top + 8), &[]);
    asm.raw(&[0x81, 0xC2]); // add edx, 0x100
    asm.raw(&0x100u32.to_le_bytes());
    asm.raw(&[0xFF, 0xC9]); // dec ecx
    let rel = top.wrapping_sub(asm.pc() + 2) as u8;
    asm.raw(&[0x75, rel]); // jnz top
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.state.gpr[Register::Rdx as usize] = 0;
    };
    let case = Case::new("cpl3 smc budget 1", 17, &prepare)
        .user()
        .program(&program)
        .budget(1)
        .calls(16)
        .between(&|_, _| {});
    let outcome = case.check_cpl3_both_orders_with(|outcome| {
        assert!(outcome.stats.singles > 0, "{:?}", outcome.stats);
        assert!(outcome.stats.cpl3_retired > 0, "{:?}", outcome.stats);
    });
    assert_eq!(outcome.state.gpr[Register::Rdx as usize], 0x203);
}

/// Round F (review B5, diagnostics): a CPL3 loop of templates without an interrupt hook (the
/// source's answer is never unknown, so one run takes the whole budget) and a budget that ends in
/// generated code: the engine's `cpl3_retired` and `cpl3_runs` are exactly the report's
/// `cpl3_retired` and one run.
#[test]
fn the_engine_counts_cpl3_runs_and_retirements_exactly() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 100_000);
    let top = asm.pc();
    asm.raw(&[0x48, 0x83, 0xC0, 0x01]); // add rax, 1
    asm.raw(&[0x48, 0x31, 0xC2]); // xor rdx, rax
    asm.raw(&[0xFF, 0xC9]); // dec ecx
    let rel = top.wrapping_sub(asm.pc() + 2) as u8;
    asm.raw(&[0x75, rel]); // jnz top
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.irq = None;
    };
    let outcome = Case::new("cpl3 counts", 19, &prepare)
        .user()
        .program(&program)
        .budget(1_000)
        .check_cpl3_both_orders_with(|outcome| {
            assert_eq!(outcome.report.exit, "Run(InstructionBudgetExhausted)");
            assert_eq!(outcome.report.cpl3_retired, 1_000);
            assert_eq!(outcome.stats.cpl3_retired, 1_000, "{:?}", outcome.stats);
            assert_eq!(outcome.stats.retired, 1_000, "{:?}", outcome.stats);
            assert_eq!(outcome.stats.cpl3_runs, 1, "{:?}", outcome.stats);
            assert_eq!(outcome.stats.runs, 1, "{:?}", outcome.stats);
            assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        });
    assert_eq!(outcome.report.exit, "Run(InstructionBudgetExhausted)");
    assert_eq!(outcome.report.cpl3_retired, 1_000);
}

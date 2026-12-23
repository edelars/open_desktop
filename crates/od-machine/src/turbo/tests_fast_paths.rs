//! The differential and white-box tests of the engine's fast paths of branch `perf-exp`:
//! block chaining inside a code page (`chain_sites`, `link_sites`, `resolve_links`), the first-way
//! lookup probe of the jump sites (`jit::Ctx::lookup_jump`), the shift-by-CL form with dead flags
//! (`jit::shift_by_cl_wide`), the reverse index of the write TLBs (`wtlb_pages`), the shadows of
//! upper table frames (`upper_shadow`) and the device translation cache (`mtlb`). Every program
//! runs through the general step and through the engine and is compared as [`difference`]
//! compares it (state, RAM with the accessed and dirty bits, the device's log, interrupts); the
//! white-box checks then look at the engine to show that the fast path under test was taken.
//! The sections after the review of the branch cover a frame that is an upper table and a leaf
//! table at once, links inside one-instruction blocks (`single_for`), the device cache across CPL
//! and page rights, and the shift-by-CL form in front of an exit.
//! A child module of the differential tests: it uses their machine, cases and encoder as they are.

use super::*;
use std::collections::HashSet;

/// `JMP rel32` from `asm`'s position to `target`.
fn jmp32(asm: &mut Asm, target: u64) {
    let end = asm.pc() + 5;
    asm.raw(&[0xE9]);
    asm.raw(&(target.wrapping_sub(end) as i32).to_le_bytes());
}

/// `Jcc rel32` (`0F 8x`) from `asm`'s position to `target`.
fn jcc32(asm: &mut Asm, condition: u8, target: u64) {
    let end = asm.pc() + 6;
    asm.raw(&[0x0F, 0x80 | condition]);
    asm.raw(&(target.wrapping_sub(end) as i32).to_le_bytes());
}

const JZ: u8 = 0x4;
const JNZ: u8 = 0x5;

/// `DEC ECX`.
fn dec_ecx(asm: &mut Asm) {
    asm.op(&[], 4, &[0xFF], 1, Rm::R(RCX), &[]);
}

/// `MOV CR3, RAX` after `MOV RAX, root`.
fn switch_space(asm: &mut Asm, root: u64) {
    asm.mov_imm(RAX, root);
    asm.raw(&[0x0F, 0x22, 0xD8]);
}

/// The branches of the engine's generated code that go straight to the entry of a translated
/// block: the link sites patched by `patch_link` (the code of a block reaches another block
/// otherwise only through the lookup stub or the inline probe's indirect branch).
/// Use a fresh arena for both code scans. A pooled arena can retain branch words
/// in the unwritten alignment gaps between the current blocks after reset.
fn linked_branches(engine: &TurboEngine) -> usize {
    let entries: HashSet<usize> = engine.blocks.values().map(|info| info.code).collect();
    let start = engine.arena.base + engine.stubs_end;
    let end = engine.arena.base + engine.arena.used;
    (start..end)
        .step_by(4)
        .filter(|&at| {
            // SAFETY: initialized words of the engine's executable mapping.
            let word = unsafe { (at as *const u32).read() };
            if word >> 26 != 0b000101 {
                return false;
            }
            let offset = (((word & 0x03FF_FFFF) << 6) as i32 >> 6) as isize * 4;
            entries.contains(&((at as isize + offset) as usize))
        })
        .count()
}

/// Whether the generated code after the stubs contains `BR X11` (the indirect branch of the
/// inline first-way probe; the lookup stub has its own, before `stubs_end`).
fn has_inline_probe(engine: &TurboEngine) -> bool {
    const BR_X11: u32 = 0xD61F_0160;
    let start = engine.arena.base + engine.stubs_end;
    let end = engine.arena.base + engine.arena.used;
    (start..end).step_by(4).any(|at| {
        // SAFETY: as above.
        let word = unsafe { (at as *const u32).read() };
        word == BR_X11
    })
}

// ---- 1. block chaining -----------------------------------------------------------------------

/// The blocks of one code page that jump to each other: a counted loop whose body branches
/// forward (JZ, JMP) and back (JNZ) to blocks of the same page, `L0..L4` at fixed offsets.
fn linked_loop(iterations: u32) -> Vec<(u64, Vec<u8>)> {
    let (l0, l1, l2, l3, l4) = (CODE, CODE + 0x100, CODE + 0x200, CODE + 0x300, CODE + 0x400);
    let mut blocks = Vec::new();
    let mut asm = Asm::new(l0);
    asm.mov_imm32(RCX, iterations);
    jmp32(&mut asm, l1);
    blocks.push((l0, asm.bytes));
    let mut asm = Asm::new(l1);
    asm.op(&[], 8, &[0x01], RDX, Rm::R(RAX), &[]); // add rax, rdx
    asm.raw(&[0xF6, 0xC1, 0x01]); // test cl, 1
    jcc32(&mut asm, JZ, l3);
    jmp32(&mut asm, l2);
    blocks.push((l1, asm.bytes));
    let mut asm = Asm::new(l2);
    asm.bump(RSI);
    jmp32(&mut asm, l4);
    blocks.push((l2, asm.bytes));
    let mut asm = Asm::new(l3);
    asm.bump(RDI);
    jmp32(&mut asm, l4);
    blocks.push((l3, asm.bytes));
    let mut asm = Asm::new(l4);
    dec_ecx(&mut asm);
    jcc32(&mut asm, JNZ, l1);
    asm.hlt();
    blocks.push((l4, asm.bytes));
    blocks
}

/// The jumps between the blocks of one page become direct branches (white box), and the
/// linked loop matches the general step for every budget: a run stops at the budget on any
/// block of the chain and retires exactly what the general step retires, and runs resumed call
/// after call over small budgets reach the same end.
#[test]
fn linked_blocks_of_one_page_match_the_general_step_with_every_budget() {
    let blocks = linked_loop(6);
    let prepare = |machine: &mut Machine| {
        for (address, bytes) in &blocks {
            machine.code(*address, bytes);
        }
        randomize(machine, &mut Rng::new(0xC4A1));
    };
    let mut machine = Machine::new(1);
    prepare(&mut machine);
    let mut engine = Engine::fresh(&machine, super::super::MemoryOrder::Relaxed);
    let report = run_turbo(&mut machine, engine.get(), 10_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    assert!(
        linked_branches(engine.get()) >= 4,
        "the jumps of the loop were linked ({} direct branches)",
        linked_branches(engine.get())
    );
    let whole = Case::new("linked loop", 1, &prepare).check();
    assert_eq!(whole.report.exit, "Run(Halted)");
    assert_generated(&whole, "linked loop");
    for budget in 1..=whole.retired {
        Case::new(format!("linked loop, budget {budget}"), 1, &prepare)
            .budget(budget)
            .check_both_orders();
    }
    let resume = |_: &mut Machine, _: usize| {};
    for budget in [1, 2, 3, 5, 7] {
        let outcome = Case::new(format!("linked loop, resumed by {budget}"), 1, &prepare)
            .budget(budget)
            .calls(whole.retired as usize / budget as usize + 2)
            .between(&resume)
            .check();
        assert_eq!(
            outcome.state.activity,
            Some(CpuActivity::Halted),
            "budget {budget}"
        );
    }
}

#[test]
fn rip_hit_diagnostic_disables_direct_and_inline_block_links() {
    let blocks = linked_loop(6);
    let mut machine = Machine::new(1);
    for (address, bytes) in &blocks {
        machine.code(*address, bytes);
    }
    let mut engine = Engine::fresh(&machine, super::super::MemoryOrder::Relaxed);
    assert!(engine.get().enable_guest_rip_hits(crate::GuestRipHitSpec {
        elf_sha256: "c7".repeat(32),
        load_bias: CODE,
        candidates: vec![
            crate::GuestRipHitCandidate {
                elf_vaddr: 0,
                expected_bytes: vec![0xb9, 6, 0, 0, 0],
                form_tag: "MOV.ECX.imm32".to_owned(),
                symbol: None,
            },
            crate::GuestRipHitCandidate {
                elf_vaddr: 0x100,
                expected_bytes: vec![0x48, 0x01, 0xd0],
                form_tag: "ADD.RAX.RDX".to_owned(),
                symbol: Some("loop_body".to_owned()),
            },
        ],
    }));

    let report = run_turbo(&mut machine, engine.get(), 10_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    assert_eq!(linked_branches(engine.get()), 0);
    assert!(!has_inline_probe(engine.get()));
    let counts = engine
        .get()
        .guest_rip_hit_counts()
        .expect("capture enabled");
    assert_eq!(counts[0].native_retired, 1);
    assert_eq!(counts[1].native_retired, 6);
}

/// A store into a device register raises an interrupt (IF = 1) in the middle of a linked loop:
/// it is delivered at the boundary after the store, with every budget, as by the general step.
#[test]
fn an_interrupt_raised_inside_a_linked_loop_is_delivered_at_the_next_boundary() {
    let mut blocks = linked_loop(6);
    // L4 becomes: cmp ecx, 3; jne +8; mov byte [r13 + 0xFF0], 0x30; dec ecx; jnz L1; hlt.
    let l4 = CODE + 0x400;
    let mut asm = Asm::new(l4);
    asm.raw(&[0x83, 0xF9, 0x03]);
    asm.raw(&[0x75, 0x08]);
    asm.raw(&[0x41, 0xC6, 0x85, 0xF0, 0x0F, 0x00, 0x00, 0x30]);
    dec_ecx(&mut asm);
    jcc32(&mut asm, JNZ, CODE + 0x100);
    asm.hlt();
    blocks[4] = (l4, asm.bytes);
    let prepare = |machine: &mut Machine| {
        for (address, bytes) in &blocks {
            machine.code(*address, bytes);
        }
        randomize(machine, &mut Rng::new(0x1A7));
        machine.state.gpr[usize::from(R13)] = MMIO_LINEAR;
        machine.idt();
        machine.state.rflags |= IF;
        machine.mmio.lock().unwrap().bytes[LINE_REGISTER] = 0;
        if let Some(irq) = machine.irq.as_mut() {
            irq.source.line = DeviceLine(Some(Arc::clone(&machine.mmio)));
        }
    };
    let whole = Case::new("interrupt in a linked loop", 1, &prepare).check();
    assert_eq!(whole.acknowledged, [0x30]);
    assert_generated(&whole, "interrupt in a linked loop");
    for budget in 1..=whole.retired {
        Case::new(
            format!("interrupt in a linked loop, budget {budget}"),
            1,
            &prepare,
        )
        .budget(budget)
        .check();
    }
}

/// Between two runs a block of the linked loop is rewritten (a logged write, as DMA): the
/// second run executes the new instruction, in both memory orders, although the other blocks
/// of the page held direct branches to the old code.
#[test]
fn a_rewritten_block_of_a_linked_page_is_seen_through_the_links() {
    let blocks = linked_loop(5);
    let prepare = |machine: &mut Machine| {
        for (address, bytes) in &blocks {
            machine.code(*address, bytes);
        }
        randomize(machine, &mut Rng::new(0x5E1F));
    };
    let rewrite = |machine: &mut Machine, _: usize| {
        // L3: lea rdi, [rdi + 1] becomes lea r11, [r11 + 1] (same length).
        put(&machine.bus, CODE + 0x300, &filler(R11));
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let (relaxed, tso) = Case::new("rewritten linked block", 1, &prepare)
        .between(&rewrite)
        .calls(2)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert!(outcome.stats.code_invalidations > 0, "{:?}", outcome.stats);
    }
}

/// A block stores a new leaf entry for its own code page (through the linear window onto the
/// leaf table) and then jumps to a block of the same linear page that its code holds a direct
/// branch to: the jump must reach the code of the new frame, as the general step does. The
/// first run translates and links both blocks over the old frame (the entry is rewritten with
/// its old frame); the second run remaps.
#[test]
fn a_remap_of_the_code_page_inside_a_linked_run_reaches_the_new_frame() {
    let page = CODE + 0x3000;
    let frame = ALT + 0x5000;
    let mut first = Asm::new(page);
    first.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]); // mov [rsi], rdx
    jmp32(&mut first, page + 0x100);
    let target = |value: u32| {
        let mut asm = Asm::new(0);
        asm.mov_imm32(RAX, value);
        asm.hlt();
        asm.bytes
    };
    let prepare = |machine: &mut Machine| {
        machine.code(page, &first.bytes);
        machine.code(page + 0x100, &target(1));
        // The new frame has the same first block (execution goes on in it after the store).
        put(&machine.bus, frame, &first.bytes);
        put(&machine.bus, frame + 0x100, &target(2));
        machine.state.rip = page;
        machine.state.gpr[usize::from(RSI)] = PT_WINDOW + (page >> 12) * 8;
        machine.state.gpr[usize::from(RDX)] = page | P | RW;
    };
    let remap = |machine: &mut Machine, _: usize| {
        machine.state.rip = page;
        machine.state.gpr[usize::from(RAX)] = 0;
        machine.state.gpr[usize::from(RDX)] = frame | P | RW;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let mut machine = Machine::new(1);
    prepare(&mut machine);
    let mut engine = Engine::fresh(&machine, super::super::MemoryOrder::Relaxed);
    run_turbo(&mut machine, engine.get(), 1_000);
    assert!(linked_branches(engine.get()) >= 1, "the jump was linked");
    let (relaxed, tso) = Case::new("remap inside a linked run", 1, &prepare)
        .between(&remap)
        .calls(2)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.state.gpr[usize::from(RAX)], 2);
    }
}

// ---- 5. the first-way probe of the jump sites ------------------------------------------------

/// Three targets of one lookup set (two ways) reached by `JMP R8` from a hub, in a pattern that
/// keeps evicting one of them: hits of the inline probe on the first way, misses that go to the
/// stub (second way, or an exit to translate again); between two runs one target is rewritten,
/// and the probe must not reach its old code. Both memory orders; the inline probe exists only
/// in the relaxed code (Tso jumps to the stub, whose stop check stays in the way).
#[test]
fn indirect_jumps_probe_the_first_way_and_fall_back_to_the_stub() {
    let hub = CODE;
    let targets = [CODE + 0x100, CODE + 0x2102, CODE + 0x4104];
    let hash = |rip: u64| (rip ^ (rip >> 12)) as usize & (super::super::LOOKUP_SIZE - 1);
    assert!(
        targets
            .iter()
            .all(|&target| hash(target) == hash(targets[0]))
    );
    let mut asm = Asm::new(hub);
    dec_ecx(&mut asm);
    let done = hub + 0x40;
    jcc32(&mut asm, JZ, done);
    asm.op(&[], 8, &[0x8B], R8, Rm::Sib(RBX, RCX, 3, 0), &[]); // mov r8, [rbx + rcx * 8]
    asm.raw(&[0x41, 0xFF, 0xE0]); // jmp r8
    let hub_bytes = asm.bytes;
    let target = |address: u64, increment: u8| {
        let mut asm = Asm::new(address);
        asm.raw(&[0x83, 0xC0, increment]); // add eax, imm8
        jmp32(&mut asm, hub);
        asm.bytes
    };
    const JUMPS: u64 = 40;
    let prepare = |machine: &mut Machine| {
        machine.code(hub, &hub_bytes);
        machine.code(done, &[0xF4]);
        for (index, &address) in targets.iter().enumerate() {
            machine.code(address, &target(address, 1 << index));
        }
        for slot in 0..JUMPS {
            let pick = [0usize, 1, 0, 2, 1, 2, 2, 0][slot as usize % 8];
            put_qword(&machine.bus, DATA_PTR + slot * 8, targets[pick]);
        }
        machine.state.gpr[usize::from(RCX)] = JUMPS;
        machine.state.gpr[usize::from(RAX)] = 0;
    };
    let rewrite = |machine: &mut Machine, _: usize| {
        put(&machine.bus, targets[0], &target(targets[0], 0x40));
        machine.state.rip = hub;
        machine.state.gpr[usize::from(RCX)] = JUMPS;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let (relaxed, tso) = Case::new("indirect jumps over one lookup set", 1, &prepare)
        .between(&rewrite)
        .calls(2)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        // A third target of the set keeps evicting another: misses reach the stub's exit.
        assert!(outcome.stats.lookups > 6, "{:?}", outcome.stats);
    }
    for (order, inline) in [
        (super::super::MemoryOrder::Relaxed, true),
        (super::super::MemoryOrder::Tso, false),
    ] {
        let mut machine = Machine::new(1);
        prepare(&mut machine);
        let mut engine = Engine::fresh(&machine, order);
        run_turbo(&mut machine, engine.get(), 1_000);
        assert_eq!(has_inline_probe(engine.get()), inline, "{order:?}");
    }
    // Between the runs the page of the second target is mapped to another frame whose code at
    // the same offset adds another value: the lookup entries of the old translation are dropped
    // through the leaf index, and neither the probe nor the stub reaches the old code.
    let frame = ALT + 0x5000;
    let remap = |machine: &mut Machine, _: usize| {
        let page = targets[1] & !0xFFF;
        put(
            &machine.bus,
            frame + (targets[1] & 0xFFF),
            &target(targets[1], 0x20),
        );
        put_qword(&machine.bus, PT_A + (page >> 12) * 8, frame | P | RW);
        machine.state.rip = hub;
        machine.state.gpr[usize::from(RCX)] = JUMPS;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let (relaxed, tso) = Case::new("indirect jumps, target page remapped", 1, &prepare)
        .between(&remap)
        .calls(2)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert!(outcome.stats.leaf_drops > 0, "{:?}", outcome.stats);
    }
}

// ---- 6. shifts by CL -------------------------------------------------------------------------

/// The masked counts the shift tests use: 0, 1, both sides of every width and of the 5-bit and
/// 6-bit masks, and large counts.
const SHIFT_COUNTS: [u8; 16] = [0, 1, 2, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65, 100, 255];

/// `SHL/SHR/SAR dst, CL` of `size` bytes (`D2`/`D3` with the extension of `kind`).
fn shift_by_cl(asm: &mut Asm, size: u8, extension: u8, dst: u8) {
    asm.op(&[], size, &[wide(0xD2, size)], extension, Rm::R(dst), &[]);
}

/// Shifts by CL of every kind (SHL, SHR, SAR), width and count, on a register and on RCX
/// itself, match the general step: when no flag they write is read and every flag's definedness
/// is overwritten before any exit (an `ADD` after each shift: the short form of the dword and
/// qword ones), and when the flags are live at the end of the block or read by `SETcc` of the
/// flags every nonzero count defines.
#[test]
fn shifts_by_cl_match_the_general_step_with_dead_and_live_flags() {
    for (name, extension) in [("shl", 4u8), ("shr", 5), ("sar", 7)] {
        for size in [1u8, 2, 4, 8] {
            for dst in [RAX, RCX] {
                let mut rng = Rng::new(u64::from(extension) << 8 | u64::from(size));
                // Dead flags: every count in one block, each result summed into R10 by ADD.
                let mut asm = Asm::new(CODE);
                for count in SHIFT_COUNTS {
                    if dst == RCX {
                        asm.mov_imm(RCX, rng.value() & !0xFF | u64::from(count));
                    } else {
                        asm.mov_imm32(RCX, u32::from(count));
                        asm.mov_imm(dst, rng.value());
                    }
                    shift_by_cl(&mut asm, size, extension, dst);
                    asm.op(&[], 8, &[0x01], dst, Rm::R(R10), &[]); // add r10, dst
                }
                asm.hlt();
                let program = asm.bytes;
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    randomize(machine, &mut Rng::new(u64::from(size) * 3 + 1));
                };
                let label = format!("{name} {size} dst {dst}, dead flags");
                let outcome = Case::new(label.clone(), 1, &prepare)
                    .program(&program)
                    .check();
                assert_generated(&outcome, &label);
                // Live flags: one shift per program, at the end of the block or before SETcc.
                for count in SHIFT_COUNTS {
                    for setcc in [false, true] {
                        let mut asm = Asm::new(CODE);
                        asm.mov_imm(RCX, rng.value() & !0xFF | u64::from(count));
                        if dst != RCX {
                            asm.mov_imm(dst, rng.value());
                        }
                        shift_by_cl(&mut asm, size, extension, dst);
                        if setcc && count & if size == 8 { 0x3F } else { 0x1F } != 0 {
                            asm.raw(&[0x41, 0x0F, 0x94, 0xC3]); // setz r11b
                            asm.raw(&[0x41, 0x0F, 0x98, 0xC1]); // sets r9b
                            asm.raw(&[0x41, 0x0F, 0x9A, 0xC0]); // setp r8b
                        }
                        asm.hlt();
                        let program = asm.bytes;
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &program);
                            randomize(machine, &mut Rng::new(u64::from(count) + 7));
                        };
                        Case::new(
                            format!("{name} {size} dst {dst} count {count}, live flags {setcc}"),
                            1,
                            &prepare,
                        )
                        .program(&program)
                        .check();
                    }
                }
            }
        }
    }
}

// ---- 3. the reverse index of the write TLBs --------------------------------------------------

/// No write TLB entry of any context holds the frame of a table the engine watches (a write
/// through it would not reach the log of `PhysicalMemory`).
fn assert_no_write_entry_on_a_table(engine: &TurboEngine) {
    let slots = engine.slots.iter().map(|slot| &slot.wtlb[..]);
    for (context, wtlb) in std::iter::once(&engine.wtlb[..]).chain(slots).enumerate() {
        for entry in wtlb.iter().filter(|entry| entry.tag != u64::MAX) {
            let frame = entry.frame & !super::super::SEEN;
            assert!(
                !engine.pt_frames.contains_key(&frame),
                "context {context}: write entry of page {:#x} holds table frame {frame:#x}",
                entry.tag
            );
        }
    }
}

/// A data frame written through the write TLBs of two contexts (spaces A and B) becomes a leaf
/// table (a directory entry of space A points at it): the walk that first goes through it drops
/// its write entries in both contexts, so the program's later writes of leaf entries through
/// its linear page reach the log (the translations through the new table follow each of them),
/// in space A and in space B.
#[test]
fn a_frame_that_becomes_a_table_loses_its_write_entries_in_every_context() {
    let frame = ALT + 0x1000;
    let window = 0x60_0000u64;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, frame);
    asm.mov_imm(RAX, 0x1234);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0x800), &[]); // write entry in space A
    switch_space(&mut asm, PML4_B);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0x808), &[]); // write entry in space B
    switch_space(&mut asm, PML4_A);
    asm.mov_imm(RSI, window);
    asm.op(&[], 8, &[0x8B], R8, Rm::M(RSI, 0), &[]); // the walk through the new table
    asm.mov_imm(RDX, (DATA + 0x2000) | P | RW | NX);
    asm.op(&[], 8, &[0x89], RDX, Rm::M(RDI, 0), &[]); // its entry 0, through space A
    asm.op(&[], 8, &[0x8B], R9, Rm::M(RSI, 0), &[]);
    switch_space(&mut asm, PML4_B);
    asm.mov_imm(RDX, (DATA + 0x3000) | P | RW | NX);
    asm.op(&[], 8, &[0x89], RDX, Rm::M(RDI, 0), &[]); // its entry 0, through space B
    switch_space(&mut asm, PML4_A);
    asm.op(&[], 8, &[0x8B], R10, Rm::M(RSI, 0), &[]);
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put_qword(&machine.bus, PD_A + 3 * 8, frame | P | RW);
        put_qword(&machine.bus, frame, (DATA + 0x1000) | P | RW | NX);
    };
    let outcome = Case::new("frame becomes a table", 1, &prepare)
        .program(&program)
        .check();
    let first = |at: u64| get_qword(&outcome.turbo.bus, at);
    assert_eq!(outcome.state.gpr[usize::from(R8)], first(DATA + 0x1000));
    assert_eq!(outcome.state.gpr[usize::from(R9)], first(DATA + 0x2000));
    assert_eq!(outcome.state.gpr[usize::from(R10)], first(DATA + 0x3000));
    let mut machine = Machine::new(1);
    prepare(&mut machine);
    let mut engine = Engine::take(&machine);
    run_turbo(&mut machine, engine.get(), 1_000);
    assert!(engine.get().pt_frames.contains_key(&(frame >> 12)));
    assert_no_write_entry_on_a_table(engine.get());
}

/// The compact list deduplicates indices. When it overflows, scan for every alias.
#[test]
fn write_pages_evict_the_noted_pages_or_every_entry_of_the_frame() {
    use super::super::{EMPTY_TLB, TLB_SIZE, TlbBitmap, TlbEntry, WritePages, evict_write_frame};
    let frame = 0x77;
    let other = 0x78;
    let extra = WritePages::INLINE + 1;
    let mut wtlb = vec![EMPTY_TLB; TLB_SIZE];
    let mut bitmap = TlbBitmap::EMPTY;
    bitmap.include(0);
    let mut pages = WritePages::default();
    for index in 1..=extra {
        bitmap.include(index);
        wtlb[index] = TlbEntry {
            tag: index as u64,
            frame,
            ..EMPTY_TLB
        };
        if index < extra {
            pages.note(index as u64);
            pages.note((TLB_SIZE + index) as u64);
        }
    }
    wtlb[0] = TlbEntry {
        tag: 0,
        frame: other,
        ..EMPTY_TLB
    };
    assert_eq!(usize::from(pages.count), WritePages::INLINE);
    let mut partial = wtlb.clone();
    evict_write_frame(&mut partial, &bitmap, frame, &pages);
    assert!(partial[1..extra].iter().all(|entry| entry.tag == u64::MAX));
    assert_eq!(partial[extra].tag, extra as u64);
    assert_eq!(partial[0].frame, other);
    pages.note(extra as u64);
    assert_eq!(pages.count, WritePages::MANY);
    evict_write_frame(&mut wtlb, &bitmap, frame, &pages);
    assert!(wtlb.iter().all(|entry| entry.frame != frame));
    assert_eq!(wtlb[0].frame, other);
}

/// Past `WRITE_INDEX_LIMIT` frames the reverse index is rebuilt from what the write TLBs of every context
/// hold. Colliding aliases of a frame share one index across contexts.
#[test]
fn the_write_page_index_is_rebuilt_from_the_write_tlbs_past_its_limit() {
    use super::super::{TLB_SIZE, WRITE_INDEX_LIMIT};
    let machine = Machine::new(1);
    let mut engine = Engine::take(&machine);
    let engine = engine.get();
    let entry = |tag: u64, frame: u64| super::super::TlbEntry {
        tag,
        addend: 0,
        leaf: 0,
        frame,
    };
    engine.wtlb[3] = entry(3, 0x1003);
    engine.wtlb[9] = entry(TLB_SIZE as u64 + 9, 0x1009);
    engine.slots[0].wtlb[3] = entry(2 * TLB_SIZE as u64 + 3, 0x1003);
    engine.slots[2].wtlb[5] = entry(5, 0x2005);
    engine.wtlb_bitmap.include(3);
    engine.wtlb_bitmap.include(9);
    engine.slots[0].wtlb_bitmap.include(3);
    engine.slots[2].wtlb_bitmap.include(5);
    for frame in 0..WRITE_INDEX_LIMIT as u64 {
        engine.note_write_page(0x10_0000 + frame, frame);
    }
    assert_eq!(
        engine.wtlb_pages.len(),
        WRITE_INDEX_LIMIT,
        "at the limit nothing is rebuilt"
    );
    engine.note_write_page(0x20_0000, 1);
    let mut rebuilt: Vec<(u64, Vec<u16>)> = engine
        .wtlb_pages
        .iter()
        .map(|(&frame, pages)| (frame, pages.indices[..usize::from(pages.count)].to_vec()))
        .collect();
    rebuilt.sort();
    assert_eq!(
        rebuilt,
        [(0x1003, vec![3]), (0x1009, vec![9]), (0x2005, vec![5]),]
    );
}

/// Model a completed WTLB fill in the active context (zero) or a saved one.
fn cache_write(e: &mut TurboEngine, context: usize, tag: u64, frame: u64) {
    use super::super::{EMPTY_TLB, TLB_SIZE, TlbEntry};
    let index = tag as usize & (TLB_SIZE - 1);
    let (tlb, bitmap) = if context == 0 {
        (&mut e.wtlb, &mut e.wtlb_bitmap)
    } else {
        let slot = &mut e.slots[context - 1];
        (&mut slot.wtlb, &mut slot.wtlb_bitmap)
    };
    tlb[index] = TlbEntry {
        tag,
        frame,
        ..EMPTY_TLB
    };
    bitmap.include(index);
    e.note_write_page(frame, tag);
}

#[test]
fn write_alias_eviction_preserves_replacements_across_contexts() {
    use super::super::{SLOTS, TLB_SIZE, WritePages};
    let m = Machine::new(0xb199);
    let mut engine = Engine::take(&m);
    let e = engine.get();
    for distinct in [1, WritePages::INLINE, WritePages::INLINE + 1] {
        let frame = 11;
        let other = 12;
        for i in 0..distinct {
            let index = i * (TLB_SIZE - 1) / distinct + 1;
            for context in 0..=SLOTS {
                cache_write(e, context, (context * TLB_SIZE + index) as u64, frame);
            }
        }
        let expected = if distinct > WritePages::INLINE {
            WritePages::MANY
        } else {
            distinct as u8
        };
        assert_eq!(e.wtlb_pages[&frame].count, expected);
        let replacement = (TLB_SIZE * (SLOTS + 2) + 1) as u64;
        cache_write(e, 1, replacement, other);
        e.evict_write_translations(frame);
        assert!(!e.wtlb_pages.contains_key(&frame));
        assert!(
            std::iter::once(&e.wtlb[..])
                .chain(e.slots.iter().map(|s| &s.wtlb[..]))
                .flatten()
                .all(|entry| entry.frame != frame)
        );
        assert_eq!(e.slots[0].wtlb[1].tag, replacement);
        e.evict_write_translations(other);
        assert_eq!(e.slots[0].wtlb[1].tag, u64::MAX);
    }
}

#[test]
fn write_index_rebuild_keeps_full_contexts_and_has_room_for_replacements() {
    use super::super::{SLOTS, TLB_SIZE};
    let m = Machine::new(0xb199);
    let mut engine = Engine::take(&m);
    let e = engine.get();
    let live = (SLOTS + 1) * TLB_SIZE;
    for pos in 0..live {
        cache_write(e, pos / TLB_SIZE, pos as u64, pos as u64);
    }
    assert_eq!(e.wtlb_pages.len(), live);
    // Replacing a whole active TLB should not rebuild once per new frame.
    for index in 0..TLB_SIZE {
        cache_write(e, 0, index as u64, (live + index) as u64);
        assert_eq!(e.wtlb_pages.len(), live + index + 1);
    }
    let latest = (live + TLB_SIZE) as u64;
    cache_write(e, 0, 0, latest);
    assert_eq!(e.wtlb_pages.len(), live);
    assert!(!e.wtlb_pages.contains_key(&(live as u64)));
    for entry in std::iter::once(&e.wtlb[..])
        .chain(e.slots.iter().map(|s| &s.wtlb[..]))
        .flatten()
    {
        assert!(e.wtlb_pages.contains_key(&entry.frame));
    }
    e.evict_write_translations(latest);
    assert_eq!(e.wtlb[0].tag, u64::MAX);
    let saved_frame = (live - 1) as u64;
    e.evict_write_translations(saved_frame);
    assert_eq!(e.slots[SLOTS - 1].wtlb[TLB_SIZE - 1].tag, u64::MAX);
}

#[test]
fn consecutive_write_alias_scans_keep_shared_bitmap_blocks_live() {
    use super::super::{BITMAP_WORD_BITS, BLOCK_ENTRIES, WritePages};
    let m = Machine::new(0xb199);
    let mut engine = Engine::take(&m);
    let e = engine.get();
    // Fill one bitmap word and one block of the next word with two distinct frames.
    for block in 0..=BITMAP_WORD_BITS {
        let index = (block * BLOCK_ENTRIES) as u64;
        cache_write(e, 0, index, 11);
        cache_write(e, 0, index + 1, 12);
    }
    assert_eq!(e.wtlb_pages[&11].count, WritePages::MANY);
    assert_eq!(e.wtlb_pages[&12].count, WritePages::MANY);
    let before = e.wtlb_bitmap;
    e.evict_write_translations(11);
    assert_eq!(e.wtlb_bitmap, before);
    for block in 0..=BITMAP_WORD_BITS {
        let index = block * BLOCK_ENTRIES;
        assert_eq!(e.wtlb[index].tag, u64::MAX);
        assert_eq!(e.wtlb[index + 1].frame, 12);
    }
    e.evict_write_translations(12);
    assert!(e.wtlb.iter().all(|entry| entry.tag == u64::MAX));
}

// ---- 4. the shadows of upper table frames ----------------------------------------------------

/// The program of the upper-table cases: a read and a write through R12, a jump to the second
/// code page, HLT.
fn upper_program() -> (Vec<u8>, Vec<u8>) {
    let mut asm = Asm::new(CODE);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(R12, 0), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(R12, 8), &[]);
    jmp32(&mut asm, CODE + 0x1000);
    let first = asm.bytes;
    let mut second = Asm::new(CODE + 0x1000);
    second.bump(RAX);
    second.hlt();
    (first, second.bytes)
}

const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;

/// Writes of upper table entries between two runs: a write that changes only bits no walker
/// reads (9..=11, 52..=62) of an entry with both the accessed and the dirty bit, or that fills
/// an entry which was not present, keeps every translation (no flush); a change of a bit a
/// walker reads, or an entry left without its accessed or dirty bit, flushes them. Outside the
/// interleaved execution mode every such write flushes. Each case also runs the program through
/// the new entry and matches the general step.
#[test]
fn upper_table_writes_keep_translations_only_when_no_walk_could_differ() {
    let (first, second) = upper_program();
    let low = DATA + 0x10;
    let high = 0x4000_0000 + DATA + 0x10;
    let cases: [(&str, u64, u64, u64, bool, bool); 9] = [
        (
            "unused PDPT entry rewritten",
            PDPT_A + 3 * 8,
            0,
            low,
            false,
            true,
        ),
        (
            "PDPT entry filled",
            PDPT_A + 8,
            PD_B | P | RW,
            high,
            false,
            true,
        ),
        (
            "ignored bits with A and D",
            PD_A,
            PT_A | P | RW | ACCESSED | DIRTY | (0b101 << 9) | (0x41 << 52),
            low,
            false,
            true,
        ),
        (
            "ignored bit without D",
            PD_A,
            PT_A | P | RW | ACCESSED | (1 << 9),
            low,
            true,
            true,
        ),
        ("accessed bit cleared", PD_A, PT_A | P | RW, low, true, true),
        (
            "U/S set",
            PD_A,
            PT_A | P | RW | US | ACCESSED | DIRTY,
            low,
            true,
            true,
        ),
        (
            "another table",
            PD_A,
            PT_B | P | RW | ACCESSED | DIRTY,
            low,
            true,
            true,
        ),
        (
            "ignored bits, parallel mode",
            PD_A,
            PT_A | P | RW | ACCESSED | DIRTY | (1 << 10),
            low,
            true,
            false,
        ),
        (
            "PDPT entry filled, parallel mode",
            PDPT_A + 8,
            PD_B | P | RW,
            high,
            true,
            false,
        ),
    ];
    for (name, entry, value, pointer, flush, interleaved) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &first);
            machine.code(CODE + 0x1000, &second);
            machine.state.gpr[usize::from(R12)] = low;
            if !interleaved {
                machine
                    .bus
                    .set_execution_mode(crate::ExecutionMode::Parallel);
            }
        };
        let write = |machine: &mut Machine, _: usize| {
            put_qword(&machine.bus, entry, value);
            machine.state.gpr[usize::from(R12)] = pointer;
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
        };
        let outcome = Case::new(name, 21, &prepare)
            .program(&first)
            .between(&write)
            .calls(2)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        assert_eq!(
            (outcome.stats.flushes_upper, outcome.stats.flushes),
            (u64::from(flush), u64::from(flush)),
            "{name}: {:?}",
            outcome.stats
        );
    }
}

/// The same from inside a run, with byte stores into one entry through the linear window onto
/// the directory: setting an ignored bit (byte 1) of an entry that has both the accessed and
/// the dirty bit keeps the translations; clearing its accessed bit (byte 0) flushes them; the
/// accesses after each store match the general step.
#[test]
fn byte_stores_into_an_upper_entry_inside_a_run_are_judged_by_the_entry() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, PD_WINDOW);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RBX, 0), &[]);
    asm.raw(&[0x80, 0x4E, 0x01, 0x02]); // or byte [rsi + 1], 2 (bit 9)
    asm.op(&[], 8, &[0x8B], RCX, Rm::M(RBX, 8), &[]);
    asm.op(&[], 8, &[0x89], RCX, Rm::M(RBX, 16), &[]);
    let kept = asm.bytes.len();
    asm.raw(&[0x80, 0x26, 0xDF]); // and byte [rsi], ~0x20 (the accessed bit)
    asm.op(&[], 8, &[0x8B], RDX, Rm::M(RBX, 24), &[]);
    asm.op(&[], 8, &[0x89], RDX, Rm::M(RBX, 32), &[]);
    asm.hlt();
    let program = asm.bytes;
    for (name, length, flushes) in [("ignored bit", kept, 0u64), ("then accessed bit", 0, 1)] {
        let mut bytes = program.clone();
        if length != 0 {
            bytes.truncate(length);
            bytes.push(0xF4);
        }
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &bytes);
            put_qword(&machine.bus, PD_A, PT_A | P | RW | ACCESSED | DIRTY);
        };
        let outcome = Case::new(name, 1, &prepare).program(&bytes).check();
        assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        assert_eq!(
            outcome.stats.flushes_upper, flushes,
            "{name}: {:?}",
            outcome.stats
        );
    }
}

// ---- 7. the device translation cache ---------------------------------------------------------

/// The leaf entry of `MMIO_LINEAR` in space A's table.
const MMIO_PTE: u64 = PT_A + (MMIO_LINEAR >> 12) * 8;

/// A loop of device reads and writes of every width through `MMIO_LINEAR` (RDI).
fn device_loop(iterations: u32) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    asm.mov_imm32(RCX, iterations);
    let top = asm.pc();
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x01], RAX, Rm::R(R10), &[]);
    asm.op(&[], 4, &[0x89], R10, Rm::M(RDI, 0x48), &[]);
    asm.op(&[], 2, &[0x8B], RDX, Rm::M(RDI, 0x52), &[]);
    asm.op(&[], 1, &[0x88], RDX, Rm::M(RDI, 0x61), &[]);
    asm.op(&[], 8, &[0x8B], RSI, Rm::M(RDI, 0x78), &[]);
    asm.op(&[], 8, &[0x89], RSI, Rm::M(RDI, 0x80), &[]);
    dec_ecx(&mut asm);
    jcc32(&mut asm, JNZ, top);
    asm.hlt();
    asm.bytes
}

/// Repeated device reads and writes of every width match the general step (values, the device's
/// log, the accessed and dirty bits); white box: the cache holds the page with both marks, and
/// a later access is served by it: with the leaf entry's accessed bit cleared behind the
/// engine's back (no logged write), a cached access leaves it clear, while a fresh engine walks
/// and sets it again.
#[test]
fn repeated_device_accesses_are_served_by_the_cache_and_match_the_general_step() {
    let program = device_loop(10);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0xDE1));
    };
    let outcome = Case::new("device loop", 1, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.stats.mmio_accesses, 60, "{:?}", outcome.stats);
    let mut once = Asm::new(CODE + 0x800);
    once.op(&[], 4, &[0x8B], R11, Rm::M(RDI, 0x40), &[]);
    once.hlt();
    for fresh in [false, true] {
        let mut machine = Machine::new(1);
        prepare(&mut machine);
        machine.code(CODE + 0x800, &once.bytes);
        let mut engine = Engine::take(&machine);
        run_turbo(&mut machine, engine.get(), 10_000);
        let index = (MMIO_LINEAR >> 12) as usize & (super::super::MTLB_SIZE - 1);
        let entry = engine.get().mtlb[index];
        assert_eq!(entry.tag, MMIO_LINEAR >> 12);
        assert_eq!(entry.frame & !super::super::SEEN, MMIO_PHYS >> 12);
        assert_eq!(
            entry.addend,
            super::super::MTLB_READ | super::super::MTLB_WRITE
        );
        let pte = get_qword(&machine.bus, MMIO_PTE);
        assert_eq!(pte & (ACCESSED | DIRTY), ACCESSED | DIRTY);
        let host = machine
            .bus
            .physical_memory()
            .ram_page_host_ptr(at(PT_A))
            .unwrap();
        // SAFETY: the leaf entry of a RAM page of tables; no run is in progress.
        unsafe {
            let entry = host.add((MMIO_LINEAR >> 12) as usize * 8).cast::<u64>();
            entry.write(entry.read() & !ACCESSED);
        }
        if fresh {
            engine
                .get()
                .flush_translations(machine.bus.physical_memory());
        }
        let log = machine.mmio.lock().unwrap().log.len();
        machine.state.rip = CODE + 0x800;
        machine.state.activity = Some(CpuActivity::Running);
        run_turbo(&mut machine, engine.get(), 10);
        assert_eq!(machine.mmio.lock().unwrap().log.len(), log + 1);
        assert_eq!(
            get_qword(&machine.bus, MMIO_PTE) & ACCESSED != 0,
            fresh,
            "fresh engine {fresh}"
        );
    }
}

/// Reads first (the cache entry is marked for reads only), then writes: the first write takes
/// the full path and sets the dirty bit of the leaf entry, as the general step does.
#[test]
fn a_write_after_cached_reads_takes_the_full_path_and_sets_the_dirty_bit() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    for _ in 0..3 {
        asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
    }
    for offset in [0x44, 0x48] {
        asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, offset), &[]);
    }
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let outcome = Case::new("write after cached reads", 1, &prepare)
        .program(&program)
        .check();
    assert_eq!(get_qword(&outcome.turbo.bus, MMIO_PTE) & DIRTY, DIRTY);
}

/// The leaf entry of the device page changes between two runs (to a RAM page, to the ROM page,
/// to a read-only RAM page) or inside a run through the window onto the leaf table (to RAM and
/// back): no access goes to the device through the old translation.
#[test]
fn a_changed_leaf_entry_of_a_cached_device_page_is_followed() {
    let program = device_loop(3);
    for (name, value) in [
        ("to RAM", (ALT + 0x6000) | P | RW | NX),
        ("to ROM", ROM_PHYS | P | RW | NX),
        ("to read-only RAM", (ALT + 0x6000) | P | NX),
    ] {
        let prepare = |machine: &mut Machine| machine.code(CODE, &program);
        let remap = |machine: &mut Machine, _: usize| {
            put_qword(&machine.bus, MMIO_PTE, value);
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
        };
        Case::new(format!("device leaf {name}"), 1, &prepare)
            .program(&program)
            .between(&remap)
            .calls(2)
            .check();
    }
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    asm.mov_imm(RSI, PT_WINDOW + (MMIO_LINEAR >> 12) * 8);
    for value in [(ALT + 0x6000) | P | RW | NX, MMIO_PHYS | P | RW | NX] {
        asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
        asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, 0x44), &[]);
        asm.mov_imm(RDX, value);
        asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
        asm.op(&[], 4, &[0x8B], RCX, Rm::M(RDI, 0x40), &[]);
        asm.op(&[], 4, &[0x89], RCX, Rm::M(RDI, 0x4C), &[]);
    }
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    Case::new("device leaf rewritten inside the run", 1, &prepare)
        .program(&program)
        .check_both_orders();
}

/// Space B maps `MMIO_LINEAR` to RAM: device accesses in space A, a switch to B (its own
/// context slot) and back, three times; each access reaches what its space maps.
#[test]
fn the_device_cache_follows_the_translation_context() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    asm.mov_imm32(RCX, 3);
    let top = asm.pc();
    asm.op(&[], 4, &[0x8B], R8, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x01], R8, Rm::R(R9), &[]);
    asm.op(&[], 4, &[0x89], R9, Rm::M(RDI, 0x48), &[]);
    switch_space(&mut asm, PML4_B);
    asm.op(&[], 4, &[0x8B], R10, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x01], R10, Rm::R(R9), &[]);
    asm.op(&[], 4, &[0x89], R9, Rm::M(RDI, 0x48), &[]);
    switch_space(&mut asm, PML4_A);
    dec_ecx(&mut asm);
    jcc32(&mut asm, JNZ, top);
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put_qword(
            &machine.bus,
            PT_B + (MMIO_LINEAR >> 12) * 8,
            (ALT + 0x7000) | P | RW | NX,
        );
    };
    let outcome = Case::new("device cache and CR3", 1, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.stats.mmio_accesses, 6, "{:?}", outcome.stats);
}

/// An upper entry over the device page's leaf table changes between two runs (the directory
/// points at a copy of the table that maps `MMIO_LINEAR` to RAM): every translation is flushed
/// and the second run reaches the RAM page.
#[test]
fn an_upper_table_change_flushes_the_device_cache() {
    let program = device_loop(3);
    const COPY: u64 = 0xC_0000;
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let redirect = |machine: &mut Machine, _: usize| {
        for index in 0..512u64 {
            let entry = get_qword(&machine.bus, PT_A + index * 8);
            put_qword(&machine.bus, COPY + index * 8, entry);
        }
        put_qword(
            &machine.bus,
            COPY + (MMIO_LINEAR >> 12) * 8,
            (ALT + 0x6000) | P | RW | NX,
        );
        put_qword(&machine.bus, PD_A, COPY | P | RW);
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let outcome = Case::new("device cache and an upper table", 1, &prepare)
        .program(&program)
        .between(&redirect)
        .calls(2)
        .check();
    assert_eq!(outcome.stats.flushes_upper, 1, "{:?}", outcome.stats);
    assert_eq!(
        outcome.stats.mmio_accesses, 18,
        "only the first run reached the device"
    );
}

/// The device window is no longer served between two runs (as after a moved BAR): the second
/// run does not reach the device through the cached translation; it ends as the general step's.
#[test]
fn a_device_window_that_is_no_longer_served_is_not_reached_through_the_cache() {
    let program = device_loop(3);
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let unserve = |machine: &mut Machine, _: usize| {
        machine.bus.serve_firmware_set_windows(&[]);
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let outcome = Case::new("device window withdrawn", 1, &prepare)
        .program(&program)
        .between(&unserve)
        .calls(2)
        .check();
    assert_eq!(outcome.stats.mmio_accesses, 18, "{:?}", outcome.stats);
}

/// The device refuses an access to a page the cache holds: the refusal ends the run as the
/// general step's does (a read and a write).
#[test]
fn a_device_refusal_through_the_cache_matches_the_general_step() {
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
        let prepare = |machine: &mut Machine| machine.code(CODE, &program);
        Case::new(format!("device refusal, {name}"), 1, &prepare)
            .program(&program)
            .check();
    }
}

/// In the parallel execution mode the cache is not used: the device loop matches the general
/// step and leaves no entry.
#[test]
fn the_device_cache_is_not_used_outside_the_interleaved_mode() {
    let program = device_loop(5);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Parallel);
    };
    Case::new("device loop, parallel mode", 1, &prepare)
        .program(&program)
        .check();
    let mut machine = Machine::new(1);
    prepare(&mut machine);
    let mut engine = Engine::take(&machine);
    run_turbo(&mut machine, engine.get(), 10_000);
    assert!(
        engine.get().mtlb.iter().all(|entry| entry.tag == u64::MAX),
        "an entry in the parallel mode"
    );
}

// ---- the switches of the parallel runner: exact polling, the end of a quantum after a write ---

/// An interrupt source that changes between two boundaries (asked at every boundary the loop or
/// the engine polls, never cached): vector `vector` is pending from the `at`-th question on until
/// it is acknowledged.
struct PendingFromPoll {
    polls: std::sync::atomic::AtomicU64,
    at: u64,
    vector: u8,
    acknowledged: Vec<u8>,
}

impl PendingFromPoll {
    fn new(at: u64, vector: u8) -> Self {
        Self {
            polls: std::sync::atomic::AtomicU64::new(0),
            at,
            vector,
            acknowledged: Vec::new(),
        }
    }
}

impl crate::irq_source::BoardIrqSource for PendingFromPoll {
    fn pending_vector(&self) -> Option<u8> {
        let poll = self
            .polls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        (self.acknowledged.is_empty() && poll >= self.at).then_some(self.vector)
    }

    fn acknowledge(&mut self, vector: u8) {
        self.acknowledged.push(vector);
    }

    fn next_deadline_ns(&self) -> Option<u64> {
        None
    }
}

/// One call of the shared-bus set loop through the engine with the switches of the parallel
/// runner's Windows quantum: `source` (the hook's source, unstable), `exact` (the boot processor's
/// exact polling of it, `run_with_boundary`), `stop_after_mmio` (a write to a device ends the
/// quantum: every write outside the parallel mode, one that asks for the board's service in it).
fn run_runner_loop(
    machine: &mut Machine,
    engine: &mut TurboEngine,
    budget: u64,
    source: Option<&mut dyn crate::irq_source::BoardIrqSource>,
    exact: bool,
    stop_after_mmio: bool,
) -> PagedCpl0SetReport {
    run_runner_loop_with_signature(
        machine,
        engine,
        budget,
        source,
        exact,
        stop_after_mmio,
        None,
        0,
        None,
    )
}

fn run_runner_loop_with_signature(
    machine: &mut Machine,
    engine: &mut TurboEngine,
    budget: u64,
    source: Option<&mut dyn crate::irq_source::BoardIrqSource>,
    exact: bool,
    stop_after_mmio: bool,
    page_fault_signature: Option<&[u8]>,
    vcpu: usize,
    fp_state: Option<&std::cell::RefCell<od_isa::execute::GuestFpState>>,
) -> PagedCpl0SetReport {
    let mut counters = crate::irq_source::IrqCounters::default();
    let mut tsc = machine.rdtsc;
    let device_accesses = Arc::clone(&machine.device_accesses);
    let report = with_set(
        fp_state.map(|fp| (fp, true)),
        true,
        machine.user,
        None,
        None,
        machine.pio,
        |set| {
            let mut rdtsc = || {
                tsc += 1000;
                tsc
            };
            let irq = source.map(|source| crate::irq_source::IrqBoundaryHook {
                source,
                counters: &mut counters,
                delivered_mirror: None,
                boundary_flags: 0,
                device_accesses: Some(&device_accesses),
                polled: None,
                observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
                cr8: None,
            });
            crate::paged_memory_adapter::run_cpl0_set_loop_turbo(
                &mut machine.state,
                crate::paged_memory_adapter::LoopBus::Exclusive(&mut machine.bus),
                None,
                vcpu,
                machine.cr3,
                machine.efer,
                context(),
                budget,
                machine.defined,
                set,
                Some(&mut rdtsc),
                || false,
                |_| {},
                false,
                None,
                irq,
                crate::turbo::TurboHook {
                    engine,
                    exact_irq_poll: exact,
                    short_quantum: false,
                    native_stop: None,
                    kick_peer: None,
                    tick: None,
                    fast_quantum: None,
                },
                crate::paged_memory_adapter::ExceptionDeliveryMode::Quantum,
                stop_after_mmio,
                None,
                None,
                None,
                page_fault_signature,
            )
        },
    );
    machine.rdtsc = tsc;
    report
}

#[test]
fn opt_in_rip_hit_counts_vmovddup_general_step_retirement() {
    let mut machine = Machine::new(7);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Parallel);
    machine.sse(0x887);
    machine.state.xcr0 = Some(0b110);
    // VMOVDDUP XMM0,XMM0; HLT. The configured set owns the existing v2 CPUID profile and FP
    // state, while CR4.OSXSAVE and XCR0.SSE|YMM make the architectural AVX gate true.
    machine.code(CODE, &[0xc5, 0xfb, 0x12, 0xc0, 0xf4]);
    let fp = std::cell::RefCell::new(machine.fp.clone().expect("SSE state"));
    let mut engine = Engine::take_order(&machine, crate::turbo::MemoryOrder::Tso);
    assert!(engine.get().guest_rip_hit_counts().is_none());
    assert!(engine.get().enable_guest_rip_hits(crate::GuestRipHitSpec {
        elf_sha256: "b6".repeat(32),
        load_bias: CODE,
        candidates: vec![crate::GuestRipHitCandidate {
            elf_vaddr: 0,
            expected_bytes: vec![0xc5, 0xfb, 0x12, 0xc0],
            form_tag: "VMOVDDUP_XMM".to_owned(),
            symbol: Some("test_general_step".to_owned()),
        }],
    }));

    let report = run_runner_loop_with_signature(
        &mut machine,
        engine.get(),
        8,
        None,
        false,
        false,
        None,
        0,
        Some(&fp),
    );
    assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    let counts = engine
        .get()
        .guest_rip_hit_counts()
        .expect("capture enabled");
    assert_eq!(counts.len(), 1);
    assert_eq!(counts[0].native_retired, 0);
    assert_eq!(counts[0].slow_step_retired, 1);
    assert_eq!(counts[0].capture_status, "captured");
}

#[test]
fn rip_hit_slow_step_rejects_a_truncated_candidate_prefix() {
    let mut machine = Machine::new(7);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Parallel);
    machine.sse(0x887);
    machine.state.xcr0 = Some(0b110);
    machine.code(CODE, &[0xc5, 0xfb, 0x12, 0xc0, 0xf4]);
    let fp = std::cell::RefCell::new(machine.fp.clone().expect("SSE state"));
    let mut engine = Engine::take_order(&machine, crate::turbo::MemoryOrder::Tso);
    assert!(engine.get().enable_guest_rip_hits(crate::GuestRipHitSpec {
        elf_sha256: "d8".repeat(32),
        load_bias: CODE,
        candidates: vec![crate::GuestRipHitCandidate {
            elf_vaddr: 0,
            // A matching first byte is not enough to prove a complete retired instruction.
            expected_bytes: vec![0xc5],
            form_tag: "VMOVDDUP_XMM_truncated".to_owned(),
            symbol: None,
        }],
    }));
    let report = run_runner_loop_with_signature(
        &mut machine,
        engine.get(),
        8,
        None,
        false,
        false,
        None,
        0,
        Some(&fp),
    );
    assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    let count = &engine.get().guest_rip_hit_counts().unwrap()[0];
    assert_eq!(count.slow_step_retired, 0);
    assert_eq!(count.capture_status, "byte_mismatch");
}

/// `loop: inc rbx (six times); dec ecx; jnz loop; hlt`: one block of eight instructions that
/// links to itself.
fn eight_instruction_loop() -> Vec<u8> {
    let mut code = [0x48, 0xff, 0xc3].repeat(6);
    code.extend_from_slice(&[0xff, 0xc9, 0x75, 0xea, 0xf4]);
    code
}

/// The exact polling of the boot processor runs at CPL3 too: a vector that becomes pending at a
/// segment's end is delivered at that boundary through the TSS's RSP0, with the frame of the
/// interrupted CPL3 loop. The boundary is the one of the segments (a poll after every eight-block
/// segment of 64 instructions; after every instruction with a segment of one).
#[test]
fn the_exact_polling_delivers_at_a_segment_end_at_cpl3_through_rsp0() {
    const ITERATIONS: u64 = 1 << 20;
    for (segment, at, retired) in [(64, 4, 3 * 64), (1, 6, 5), (4096, 2, 4096)] {
        let mut machine = Machine::user(7);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Parallel);
        machine.code(CODE, &eight_instruction_loop());
        machine.state.rflags |= IF;
        machine.state.gpr[Register::Rbx as usize] = 0;
        machine.state.gpr[Register::Rcx as usize] = ITERATIONS;
        let user_rsp = machine.state.gpr[Register::Rsp as usize];
        let mut engine = Engine::take_order(&machine, crate::turbo::MemoryOrder::Tso);
        engine.get().poll_segment = segment;
        // The first question is the loop's at the call's first boundary; the engine's callback
        // asks the next ones, one per segment.
        let mut source = PendingFromPoll::new(at, 0x30);
        let report = run_runner_loop(
            &mut machine,
            engine.get(),
            1 << 20,
            Some(&mut source),
            true,
            false,
        );
        let case = format!("segment {segment}: {report:?}");
        assert_eq!(format!("{:?}", report.exit), "Run(Halted)", "{case}");
        assert_eq!(source.acknowledged, [0x30], "{case}");
        // And once more at the handler's first boundary, before its HLT.
        assert_eq!(
            source.polls.load(std::sync::atomic::Ordering::Relaxed),
            at + 1,
            "{case}"
        );
        assert_eq!(report.cpl3_retired, retired, "{case}");
        assert_eq!(engine.get().stats.cpl3_retired, retired, "{case}");
        // In the handler (its HLT), on the RSP0 stack: RIP, CS, RFLAGS, RSP, SS of the loop.
        assert_eq!(machine.state.cs_selector, Some(0x08), "{case}");
        let frame = KSTACK_TOP - 40;
        assert_eq!(machine.state.gpr[Register::Rsp as usize], frame, "{case}");
        let (iterations, offset) = (retired / 8, retired % 8);
        let rip = CODE + if offset < 7 { offset * 3 } else { 20 };
        assert_eq!(get_qword(&machine.bus, frame), rip, "{case}");
        assert_eq!(get_qword(&machine.bus, frame + 8), 0x33, "{case}");
        assert_ne!(get_qword(&machine.bus, frame + 16) & IF, 0, "{case}");
        assert_eq!(get_qword(&machine.bus, frame + 24), user_rsp, "{case}");
        assert_eq!(get_qword(&machine.bus, frame + 32), 0x2b, "{case}");
        assert_eq!(
            machine.state.gpr[Register::Rbx as usize],
            iterations * 6 + offset.min(6),
            "{case}"
        );
    }
}

/// The optional diagnostic follows a real CPL3 user read fault through the Turbo set loop. It
/// captures the faulting state before the IDT delivery, while the original CPL0 handler still
/// runs to HLT. The harness is a single machine rather than an SMP scheduler integration; passing
/// vCPU 1 verifies the worker index survives the adapter. The same run with no opt-in or a
/// non-matching byte signature has identical CPU state and RAM, including page-table A/D bits and
/// the exception frame.
#[test]
fn signature_filtered_user_page_fault_is_captured_before_delivery_without_side_effects() {
    const SIGNATURE: [u8; 5] = [0x41, 0x0f, 0xb6, 0x46, 0x10];
    const FAULTING_ADDRESS: u64 = 0x1_0000_0000;

    let run = |signature: Option<&[u8]>| {
        let mut machine = Machine::user(0x861);
        machine.code(CODE, &SIGNATURE);
        machine.state.gpr[Register::R14 as usize] = FAULTING_ADDRESS - 0x10;
        let mut engine = Engine::take_order(&machine, crate::turbo::MemoryOrder::Tso);
        let report = run_runner_loop_with_signature(
            &mut machine,
            engine.get(),
            64,
            None,
            false,
            false,
            signature,
            1,
            None,
        );
        (machine, report, engine)
    };

    let (captured_machine, captured, mut captured_engine) = run(Some(&SIGNATURE));
    let (unobserved_machine, unobserved, _) = run(None);
    let mismatch = [0x41, 0x0f, 0xb6, 0x46, 0x18];
    let (mismatch_machine, mismatched, _) = run(Some(&mismatch));

    let snapshot = captured
        .page_fault_signature_snapshot
        .as_ref()
        .unwrap_or_else(|| panic!("expected matching #PF snapshot; report={captured:?}"));
    assert_eq!(snapshot.vcpu, 1);
    assert_eq!(snapshot.rip, CODE);
    assert_eq!(snapshot.cr2, FAULTING_ADDRESS);
    assert_eq!(snapshot.error_code, 4);
    assert_eq!(snapshot.cs_selector, Some(0x33));
    assert_eq!(
        snapshot.gprs[Register::R14 as usize],
        FAULTING_ADDRESS - 0x10
    );
    assert_eq!(snapshot.instruction_bytes, SIGNATURE);
    assert!(snapshot.page_walk.is_some());
    assert_eq!(captured.delivered_page_faults, 1);
    assert_eq!(format!("{:?}", captured.exit), "Run(Halted)");
    assert_eq!(captured_machine.state.cs_selector, Some(0x08));
    assert_eq!(captured_machine.state.activity, Some(CpuActivity::Halted));
    assert!(captured_engine.get().stats.general_steps > 0);

    assert!(unobserved.page_fault_signature_snapshot.is_none());
    assert!(mismatched.page_fault_signature_snapshot.is_none());
    for (other, report) in [
        (&unobserved_machine, &unobserved),
        (&mismatch_machine, &mismatched),
    ] {
        assert_eq!(report.delivered_page_faults, 1);
        assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
        assert_eq!(other.state.cs_selector, Some(0x08));
        assert_eq!(other.state.activity, Some(CpuActivity::Halted));
        assert_eq!(other.state, captured_machine.state);
        assert_eq!(other.ram(), captured_machine.ram());
    }
}

/// `inc rbx` three times; a store of EAX into the device register `0x10`; `inc rbx` three times;
/// HLT.
fn device_write_program() -> Vec<u8> {
    let mut code = [0x48, 0xff, 0xc3].repeat(3);
    code.extend_from_slice(&[0x89, 0x04, 0x25]);
    code.extend_from_slice(&((MMIO_LINEAR + 0x10) as u32).to_le_bytes());
    code.extend([0x48, 0xff, 0xc3].repeat(3));
    code.push(0xf4);
    code
}

/// A write to a device whose writes leave the board nothing to do (NVRAM) does not end the
/// quantum in the parallel mode, with and without the exact polling; a write to any other device
/// ends it after the write, at once (inside a long segment too), as every write does outside the
/// parallel mode. `mmio_written` reports every write.
#[test]
fn a_device_write_ends_the_quantum_unless_the_device_needs_no_service_in_the_parallel_mode() {
    let program = device_write_program();
    let after_write = CODE + 9 + 7;
    for (mode, order, exact) in [
        (
            crate::ExecutionMode::Parallel,
            crate::turbo::MemoryOrder::Tso,
            false,
        ),
        (
            crate::ExecutionMode::Parallel,
            crate::turbo::MemoryOrder::Tso,
            true,
        ),
        (
            crate::ExecutionMode::Interleaved,
            crate::turbo::MemoryOrder::Relaxed,
            false,
        ),
    ] {
        for quiet in [false, true] {
            let mut machine = Machine::new(3);
            machine.bus.set_execution_mode(mode);
            machine.code(CODE, &program);
            machine.state.gpr[Register::Rbx as usize] = 0;
            machine.state.gpr[Register::Rax as usize] = 0x1234_5678;
            machine.mmio.lock().unwrap().quiet_writes = quiet;
            let mut engine = Engine::take_order(&machine, order);
            let mut source = PendingFromPoll::new(u64::MAX, 0x30);
            let report = run_runner_loop(
                &mut machine,
                engine.get(),
                1000,
                exact.then_some(&mut source as &mut dyn crate::irq_source::BoardIrqSource),
                exact,
                true,
            );
            let case = format!("{mode:?}, exact {exact}, quiet {quiet}: {report:?}");
            assert!(report.mmio_written, "{case}");
            let device = machine.mmio.lock().unwrap();
            assert_eq!(
                &device.bytes[0x10..0x14],
                &0x1234_5678u32.to_le_bytes(),
                "{case}"
            );
            if quiet && mode == crate::ExecutionMode::Parallel {
                assert_eq!(format!("{:?}", report.exit), "Run(Halted)", "{case}");
                assert_eq!(machine.state.gpr[Register::Rbx as usize], 6, "{case}");
                assert_eq!(report.instructions_executed, 8, "{case}");
            } else {
                assert_eq!(format!("{:?}", report.exit), "Run(StopRequested)", "{case}");
                assert_eq!(machine.state.rip, after_write, "{case}");
                assert_eq!(machine.state.gpr[Register::Rbx as usize], 3, "{case}");
                assert_eq!(report.instructions_executed, 4, "{case}");
            }
        }
    }
}

/// REG-PIN stage 3: an STI with IF = 0 does not go on in the run when the source's answer cannot
/// be kept: with the exact polling (the run polls between segments, `exact_run`) and without it
/// (an unstable source: every run is one instruction); the boundary after it is the loop's, the
/// shadow ends after the next instruction, the program runs to its HLT. Without the exact polling
/// the source (it keeps no answer) is asked as often as by the general step: the STI does not ask
/// it a second time.
#[test]
fn an_sti_does_not_go_on_in_the_run_with_an_unstable_source() {
    let mut program = [0x48, 0xff, 0xc3].repeat(3);
    program.push(0xFB);
    program.extend([0x48, 0xff, 0xc3].repeat(3));
    program.push(0xf4);
    for (mode, order) in [
        (
            crate::ExecutionMode::Interleaved,
            crate::turbo::MemoryOrder::Relaxed,
        ),
        (
            crate::ExecutionMode::Parallel,
            crate::turbo::MemoryOrder::Tso,
        ),
    ] {
        for exact in [false, true] {
            let mut machine = Machine::new(5);
            machine.bus.set_execution_mode(mode);
            machine.code(CODE, &program);
            machine.state.rflags &= !IF;
            machine.state.gpr[Register::Rbx as usize] = 0;
            let mut engine = Engine::take_order(&machine, order);
            let mut source = PendingFromPoll::new(u64::MAX, 0x30);
            let report = run_runner_loop(
                &mut machine,
                engine.get(),
                1000,
                Some(&mut source),
                exact,
                false,
            );
            let stats = engine.get().stats;
            let case = format!("{mode:?}, exact {exact}: {report:?} {stats:?}");
            assert_eq!(format!("{:?}", report.exit), "Run(Halted)", "{case}");
            assert_eq!(report.instructions_executed, 8, "{case}");
            assert_eq!(machine.state.gpr[Register::Rbx as usize], 6, "{case}");
            assert_ne!(machine.state.rflags & IF, 0, "{case}");
            assert_eq!(machine.state.sti_shadow, Some(StiShadow::Clear), "{case}");
            assert!(stats.retired > 0, "{case}");
            assert_eq!(stats.sti_inline, 0, "{case}");
            if exact {
                continue;
            }
            // The source keeps no answer: `sti_helper` does not ask it (the loop asks it at the
            // boundary after the STI), so it is asked as often as by the general step.
            let mut reference = Machine::new(5);
            reference.bus.set_execution_mode(mode);
            reference.code(CODE, &program);
            reference.state.rflags &= !IF;
            reference.state.gpr[Register::Rbx as usize] = 0;
            let mut reference_source = PendingFromPoll::new(u64::MAX, 0x30);
            let expected =
                run_runner_loop_reference(&mut reference, 1000, Some(&mut reference_source), false);
            assert_eq!(format!("{:?}", expected.exit), "Run(Halted)", "{case}");
            assert_eq!(machine.state, reference.state, "{case}");
            assert_eq!(
                source.polls.load(std::sync::atomic::Ordering::Relaxed),
                reference_source
                    .polls
                    .load(std::sync::atomic::Ordering::Relaxed),
                "{case}"
            );
        }
    }
}

/// [`run_runner_loop`] without the engine: the general step of the same shared-bus set loop with
/// the same hook over `source` and the same `stop_after_mmio` (the reference).
fn run_runner_loop_reference(
    machine: &mut Machine,
    budget: u64,
    source: Option<&mut dyn crate::irq_source::BoardIrqSource>,
    stop_after_mmio: bool,
) -> PagedCpl0SetReport {
    let mut counters = crate::irq_source::IrqCounters::default();
    let mut tsc = machine.rdtsc;
    let device_accesses = Arc::clone(&machine.device_accesses);
    let report = with_set(None, false, machine.user, None, None, machine.pio, |set| {
        let mut rdtsc = || {
            tsc += 1000;
            tsc
        };
        let irq = source.map(|source| crate::irq_source::IrqBoundaryHook {
            source,
            counters: &mut counters,
            delivered_mirror: None,
            boundary_flags: 0,
            device_accesses: Some(&device_accesses),
            polled: None,
            observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
            cr8: None,
        });
        crate::paged_memory_adapter::run_cpl0_set_loop(
            &mut machine.state,
            crate::paged_memory_adapter::LoopBus::Exclusive(&mut machine.bus),
            None,
            0,
            machine.cr3,
            machine.efer,
            context(),
            budget,
            machine.defined,
            set,
            Some(&mut rdtsc),
            || false,
            |_| {},
            false,
            None,
            irq,
            None,
            None,
            crate::paged_memory_adapter::ExceptionDeliveryMode::Quantum,
            stop_after_mmio,
            None,
            None,
            None,
        )
    });
    machine.rdtsc = tsc;
    report
}

/// REG-PIN stage 3, review: the quanta of a quiet device's writes are laid out as before. With
/// `stop_after_mmio` outside the parallel mode the loop ends its quantum after every device write,
/// a quiet one too: generated code leaves at the boundary after the quiet write (it does not go
/// on to the HLT) and the call ends there as the general step's does. In the parallel mode (the
/// write needs no service) and without `stop_after_mmio` the quiet write goes on in the run. A
/// quiet read before it always goes on in the run. The engine matches the general step with
/// every budget (state, exit, retired count, `mmio_written`, the device's bytes).
#[test]
fn a_quiet_device_write_ends_the_quantum_where_every_device_write_does() {
    let read_at = (MMIO_LINEAR + 0x20) as u32;
    let write_at = (MMIO_LINEAR + 0x10) as u32;
    let mut program = [0x48, 0xff, 0xc3].repeat(3);
    program.extend_from_slice(&[0x8B, 0x14, 0x25]); // mov edx, [read_at]
    program.extend_from_slice(&read_at.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xff, 0xc3]);
    program.extend_from_slice(&[0x89, 0x04, 0x25]); // mov [write_at], eax
    program.extend_from_slice(&write_at.to_le_bytes());
    program.extend([0x48, 0xff, 0xc3].repeat(3));
    program.push(0xf4);
    let after_write = CODE + 9 + 7 + 3 + 7;
    for (mode, order) in [
        (
            crate::ExecutionMode::Interleaved,
            crate::turbo::MemoryOrder::Relaxed,
        ),
        (
            crate::ExecutionMode::Parallel,
            crate::turbo::MemoryOrder::Tso,
        ),
    ] {
        for stop_after_mmio in [false, true] {
            let ends = stop_after_mmio && mode != crate::ExecutionMode::Parallel;
            for budget in (1..=10).chain([1000]) {
                let prepare = || {
                    let mut machine = Machine::new(11);
                    machine.bus.set_execution_mode(mode);
                    machine.code(CODE, &program);
                    machine.state.gpr[Register::Rbx as usize] = 0;
                    machine.state.gpr[Register::Rax as usize] = 0x1234_5678;
                    let mut device = machine.mmio.lock().unwrap();
                    device.quiet = true;
                    device.quiet_writes = true;
                    device.bytes[0x20..0x24].copy_from_slice(&0xA5A5_0101u32.to_le_bytes());
                    drop(device);
                    machine
                };
                let mut reference = prepare();
                let expected =
                    run_runner_loop_reference(&mut reference, budget, None, stop_after_mmio);
                let mut machine = prepare();
                let mut engine = Engine::take_order(&machine, order);
                let report = run_runner_loop(
                    &mut machine,
                    engine.get(),
                    budget,
                    None,
                    false,
                    stop_after_mmio,
                );
                let stats = engine.get().stats;
                let case = format!(
                    "{mode:?}, stop_after_mmio {stop_after_mmio}, budget {budget}: \
                     {report:?} {expected:?} {stats:?}"
                );
                assert_eq!(
                    format!("{:?}", report.exit),
                    format!("{:?}", expected.exit),
                    "{case}"
                );
                assert_eq!(
                    report.instructions_executed, expected.instructions_executed,
                    "{case}"
                );
                assert_eq!(report.mmio_written, expected.mmio_written, "{case}");
                assert_eq!(machine.state, reference.state, "{case}");
                assert_eq!(
                    machine.mmio.lock().unwrap().bytes,
                    reference.mmio.lock().unwrap().bytes,
                    "{case}"
                );
                if budget < 1000 {
                    continue;
                }
                assert!(report.mmio_written, "{case}");
                assert_eq!(
                    machine.state.gpr[Register::Rdx as usize],
                    0xA5A5_0101,
                    "{case}"
                );
                if ends {
                    assert_eq!(format!("{:?}", report.exit), "Run(StopRequested)", "{case}");
                    assert_eq!(machine.state.rip, after_write, "{case}");
                    assert_eq!(report.instructions_executed, 6, "{case}");
                    // The read went on in the run; the write left it.
                    assert_eq!(stats.mmio_quiet_accesses, 1, "{case}");
                } else {
                    assert_eq!(format!("{:?}", report.exit), "Run(Halted)", "{case}");
                    assert_eq!(report.instructions_executed, 10, "{case}");
                    assert_eq!(stats.mmio_quiet_accesses, 2, "{case}");
                }
            }
        }
    }
}

// ---- review of d588b79, risk 1: a self-mapped table frame, an upper table and a leaf table at once

/// The PML4 index of the self-map entry of space A: `PML4_A[SELF]` points at `PML4_A` itself, as
/// the PML4 of Windows does; through it the PML4 frame is a table of every level of a walk.
const SELF: u64 = 2;

/// The linear address of table indices `(a, b, c, d)` (each below 256: canonical, low half).
const fn linear(a: u64, b: u64, c: u64, d: u64) -> u64 {
    (a << 39) | (b << 30) | (c << 21) | (d << 12)
}

/// `PML4_A[3]`: a copy of PDPT_A. `UPPER` reaches `DATA` through it: the role of an upper table.
const PDPT_C: u64 = 0x5000;
const UPPER: u64 = linear(3, 0, 0, 0) + DATA;
/// `PML4_A[4]`: a data frame. `LEAF` reaches it through the self map, with `PML4_A[4]` as the
/// leaf entry: the role of a leaf table.
const LEAF_FRAME: u64 = ALT + 0x3000;
const OTHER_FRAME: u64 = ALT + 0x4000;
const LEAF: u64 = linear(SELF, SELF, SELF, 4);
/// The PML4 frame itself through the self map: its entries as data.
const PML4_SELF: u64 = linear(SELF, SELF, SELF, SELF);

/// Bits of an entry no walker reads (9..=11 and 52..=62).
const IGNORED_BITS: u64 = (0b101 << 9) | (0x2A5 << 52);

/// The self map of space A with the two entries above.
fn self_map(machine: &mut Machine) {
    put_qword(&machine.bus, PML4_A + SELF * 8, PML4_A | P | RW);
    put_qword(&machine.bus, PML4_A + 3 * 8, PDPT_C | P | RW);
    put_qword(&machine.bus, PDPT_C, PD_A | P | RW);
    put_qword(&machine.bus, PML4_A + 4 * 8, LEAF_FRAME | P | RW);
}

/// A jump to the second code page (both pages are translated before any data access: the write
/// TLB is emptied when a code page is first registered), then reads and writes through the upper
/// role (`UPPER`) and the leaf role (`LEAF`) of the PML4 frame; HLT. The translations of the
/// first run stay in the TLBs for the second.
fn self_map_program() -> (Vec<u8>, Vec<u8>) {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, UPPER);
    asm.mov_imm(RDI, LEAF);
    jmp32(&mut asm, CODE + 0x1000);
    let first = asm.bytes;
    let mut second = Asm::new(CODE + 0x1000);
    second.op(&[], 8, &[0x8B], RAX, Rm::M(RSI, 0x10), &[]);
    second.op(&[], 8, &[0x8B], RDX, Rm::M(RDI, 0x20), &[]);
    second.op(&[], 8, &[0x89], RAX, Rm::M(RSI, 0x18), &[]);
    second.op(&[], 8, &[0x89], RDX, Rm::M(RDI, 0x28), &[]);
    second.hlt();
    (first, second.bytes)
}

/// The PML4 frame is an upper table and a leaf table at once (a self map). Between two runs one
/// of its entries is written: the leaf entry of `LEAF`, the upper entry of `UPPER`, or the self
/// entry (both roles). A write of bits no walker reads, with the accessed and dirty bits set,
/// keeps every translation; a write of P, R/W, U/S, the address, XD, or (the leaf role) a cleared
/// dirty bit flushes them, and the second run follows the new entry at once (a fault, another
/// frame, the dirty bit set again by the write). Each case matches the general step.
#[test]
fn a_self_mapped_frame_keeps_translations_only_for_writes_no_walk_reads() {
    let (first, second) = self_map_program();
    const AD: u64 = ACCESSED | DIRTY;
    let leaf = PML4_A + 4 * 8;
    let upper = PML4_A + 3 * 8;
    let selfmap = PML4_A + SELF * 8;
    let cases: [(&str, u64, u64, bool); 13] = [
        (
            "leaf entry, ignored bits",
            leaf,
            LEAF_FRAME | P | RW | AD | IGNORED_BITS,
            false,
        ),
        (
            "leaf entry, dirty bit cleared",
            leaf,
            LEAF_FRAME | P | RW | ACCESSED | (1 << 9),
            true,
        ),
        ("leaf entry, R/W cleared", leaf, LEAF_FRAME | P | AD, true),
        (
            "leaf entry, U/S set",
            leaf,
            LEAF_FRAME | P | RW | US | AD,
            true,
        ),
        (
            "leaf entry, XD set",
            leaf,
            LEAF_FRAME | P | RW | AD | NX,
            true,
        ),
        (
            "leaf entry, another frame",
            leaf,
            OTHER_FRAME | P | RW | AD,
            true,
        ),
        ("leaf entry, not present", leaf, LEAF_FRAME | RW | AD, true),
        (
            "upper entry, ignored bits",
            upper,
            PDPT_C | P | RW | AD | IGNORED_BITS,
            false,
        ),
        ("upper entry, R/W cleared", upper, PDPT_C | P | AD, true),
        ("upper entry, not present", upper, PDPT_C | RW | AD, true),
        (
            "self entry, ignored bits",
            selfmap,
            PML4_A | P | RW | AD | IGNORED_BITS,
            false,
        ),
        ("self entry, R/W cleared", selfmap, PML4_A | P | AD, true),
        (
            "self entry, XD set",
            selfmap,
            PML4_A | P | RW | AD | NX,
            true,
        ),
    ];
    for (name, entry, value, flush) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &first);
            machine.code(CODE + 0x1000, &second);
            self_map(machine);
        };
        let write = |machine: &mut Machine, _: usize| {
            put_qword(&machine.bus, entry, value);
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
        };
        let outcome = Case::new(name, 22, &prepare)
            .program(&first)
            .between(&write)
            .calls(2)
            .check();
        assert_eq!(
            (outcome.stats.flushes_upper, outcome.stats.flushes),
            (u64::from(flush), u64::from(flush)),
            "{name}: {:?}",
            outcome.stats
        );
        if !flush {
            assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        }
    }
}

/// The same from inside a run: the program writes through `LEAF` (a write TLB entry, the dirty
/// bit set), rewrites the leaf entry of `LEAF` through the PML4 frame's own linear page
/// (`PML4_SELF`), then reads and writes through `LEAF` again. An ignored bit keeps the
/// translations; a cleared dirty bit flushes them (the next write sets it again); a cleared R/W
/// flushes them (the next write faults). Every access matches the general step.
#[test]
fn stores_into_a_self_mapped_frame_inside_a_run_are_judged_by_the_entry() {
    const AD: u64 = ACCESSED | DIRTY;
    for (name, value, flushes) in [
        ("ignored bit", LEAF_FRAME | P | RW | AD | (1 << 10), 0u64),
        ("dirty bit cleared", LEAF_FRAME | P | RW | ACCESSED, 1),
        ("R/W cleared", LEAF_FRAME | P | AD, 1),
    ] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, LEAF);
        asm.mov_imm(RSI, PML4_SELF);
        asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0x20), &[]);
        asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0x28), &[]);
        asm.mov_imm(RDX, value);
        asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 4 * 8), &[]);
        asm.op(&[], 8, &[0x8B], RCX, Rm::M(RDI, 0x30), &[]);
        asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, 0x38), &[]);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            self_map(machine);
        };
        let outcome = Case::new(name, 23, &prepare).program(&program).check();
        assert_eq!(
            outcome.stats.flushes_upper, flushes,
            "{name}: {:?}",
            outcome.stats
        );
        if value & RW != 0 {
            assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        } else {
            assert_ne!(
                outcome.report.page_fault, "None",
                "{name}: the last write faults"
            );
        }
    }
}

// ---- risk 2: link sites inside the block of one instruction (`single_for`) -------------------

/// The direct branches of the singles (`TurboEngine::singles`) to the entry of a translated block:
/// link sites of a single patched by `link_sites` or `resolve_links`. A single's code ends where
/// the next translation of the arena begins.
fn linked_singles(engine: &TurboEngine) -> usize {
    let entries: HashSet<usize> = engine.blocks.values().map(|info| info.code).collect();
    let mut starts: Vec<usize> = engine
        .blocks
        .values()
        .chain(engine.singles.values())
        .map(|info| info.code)
        .collect();
    starts.push(engine.arena.base + engine.arena.used);
    starts.sort_unstable();
    engine
        .singles
        .values()
        .map(|single| {
            let end = starts
                .iter()
                .copied()
                .find(|&start| start > single.code)
                .unwrap();
            (single.code..end)
                .step_by(4)
                .filter(|&at| branches_to(at, &entries))
                .count()
        })
        .sum()
}

/// Whether the word at `at` of the arena is `B` to one of `entries`.
fn branches_to(at: usize, entries: &HashSet<usize>) -> bool {
    // SAFETY: an initialized word of the engine's executable mapping.
    let word = unsafe { (at as *const u32).read() };
    if word >> 26 != 0b000101 {
        return false;
    }
    let offset = (((word & 0x03FF_FFFF) << 6) as i32 >> 6) as isize * 4;
    entries.contains(&((at as isize + offset) as usize))
}

/// Runs both machines of `prepare` call after call with `budgets` (one call each), compared after
/// every call as [`Case`] compares them; the turbo machine and the instructions retired.
fn check_budgets(name: &str, prepare: &dyn Fn(&mut Machine), budgets: &[u64]) -> (Machine, u64) {
    let mut reference = Machine::new(1);
    let mut turbo = Machine::new(1);
    prepare(&mut reference);
    prepare(&mut turbo);
    let mut engine = Engine::take(&turbo);
    let mut retired = 0;
    for (call, &budget) in budgets.iter().enumerate() {
        let left = run_reference(&mut reference, budget);
        let right = run_turbo(&mut turbo, engine.get(), budget);
        let (left_view, right_view) = (view(&left), view(&right));
        if let Some(difference) = difference(&reference, &turbo, &left_view, &right_view) {
            panic!("turbo mismatch: {name}, call {call} (budget {budget}): {difference}");
        }
        carry(&mut reference, &left);
        carry(&mut turbo, &right);
        retired += left.instructions_executed;
    }
    (turbo, retired)
}

/// A loop of one code page whose blocks end in direct jumps to each other (link sites): `L0`
/// counts ECX down and goes to `L1` (`add eax, 1; jmp L0`) or, once at ECX = 6, to `W` on the
/// next page, which rewrites the displacement of the `jmp` of `L1` to reach `L2`
/// (`add eax, 0x10; jmp L0`) and goes back to `L1`. RAX ends at 5 + 6 * 0x11.
fn single_link_loop() -> Vec<(u64, Vec<u8>)> {
    let (l1, l2, done, w) = (CODE + 0x100, CODE + 0x200, CODE + 0x40, CODE + 0x1000);
    let mut l0 = Asm::new(CODE);
    dec_ecx(&mut l0);
    jcc32(&mut l0, JZ, done);
    l0.raw(&[0x83, 0xF9, 6]); // cmp ecx, 6
    jcc32(&mut l0, JNZ, l1);
    jmp32(&mut l0, w);
    let mut first = Asm::new(l1);
    first.raw(&[0x83, 0xC0, 0x01]); // add eax, 1
    jmp32(&mut first, CODE);
    let mut second = Asm::new(l2);
    second.raw(&[0x83, 0xC0, 0x10]); // add eax, 0x10
    jmp32(&mut second, CODE);
    let mut writer = Asm::new(w);
    let displacement = l2.wrapping_sub(l1 + 8) as i32;
    writer.raw(&[0xC7, 0x07]); // mov dword [rdi], imm32
    writer.raw(&displacement.to_le_bytes());
    jmp32(&mut writer, l1);
    vec![
        (CODE, l0.bytes),
        (done, vec![0xF4]),
        (l1, first.bytes),
        (l2, second.bytes),
        (w, writer.bytes),
    ]
}

/// Entries with a budget of one instruction run the single of the instruction at RIP, whose jump
/// to a block of its page is a link site like a block's (white box: patched into a direct branch).
/// The loop runs one instruction per call to the end, then in a mix of one-instruction calls and
/// larger budgets: every call retires exactly what the general step retires, and after the guest
/// rewrites the jump of `L1` (an invalidation of the page) the old jump is not taken again.
#[test]
fn links_inside_singles_keep_every_budget_and_follow_a_rewritten_jump() {
    let blocks = single_link_loop();
    let prepare = |machine: &mut Machine| {
        for (address, bytes) in &blocks {
            machine.code(*address, bytes);
        }
        machine.state.gpr[usize::from(RCX)] = 12;
        machine.state.gpr[usize::from(RAX)] = 0;
        machine.state.gpr[usize::from(RDI)] = CODE + 0x104;
    };
    let mut machine = Machine::new(1);
    prepare(&mut machine);
    let mut engine = Engine::take(&machine);
    for _ in 0..12 {
        let report = run_turbo(&mut machine, engine.get(), 1);
        assert_eq!(report.instructions_executed, 1);
    }
    assert!(engine.get().stats.singles >= 4, "{:?}", engine.get().stats);
    assert!(
        linked_singles(engine.get()) >= 1,
        "a jump of a single was linked ({} direct branches)",
        linked_singles(engine.get())
    );
    drop(engine);
    let expected = 5 + 6 * 0x11;
    let whole = Case::new("single links, whole", 1, &prepare).check();
    assert_eq!(whole.report.exit, "Run(Halted)");
    assert_eq!(whole.state.gpr[usize::from(RAX)], expected);
    assert!(whole.stats.code_invalidations > 0, "{:?}", whole.stats);
    let resume = |_: &mut Machine, _: usize| {};
    let ones = Case::new("single links, one instruction per call", 1, &prepare)
        .budget(1)
        .calls(whole.retired as usize + 2)
        .between(&resume)
        .check();
    assert_eq!(ones.state.activity, Some(CpuActivity::Halted));
    assert_eq!(ones.state.gpr[usize::from(RAX)], expected);
    for (name, budgets) in [
        ("ones then the rest", [&[1u64; 30][..], &[1_000]].concat()),
        (
            "mixed",
            [
                1, 2, 1, 3, 1, 1, 5, 1, 2, 7, 1, 1, 1, 4, 1, 9, 1, 1, 2, 1_000,
            ]
            .to_vec(),
        ),
        (
            "ones across the rewrite",
            [&[3u64; 15][..], &[1; 40], &[1_000]].concat(),
        ),
    ] {
        let (turbo, retired) = check_budgets(name, &prepare, &budgets);
        assert_eq!(retired, whole.retired, "{name}");
        assert_eq!(turbo.state.activity, Some(CpuActivity::Halted), "{name}");
        assert_eq!(turbo.state.gpr[usize::from(RAX)], expected, "{name}");
    }
}

// ---- risk 3: the device translation cache across CPL and the rights of a page ---------------

/// A linear page of the device without U/S (a supervisor page of the CPL3 machine) and one
/// without R/W (read-only, with U/S).
const SUPERVISOR_MMIO: u64 = 0x65000;
const READ_ONLY_MMIO: u64 = 0x66000;

fn device_pages(machine: &mut Machine) {
    put_qword(
        &machine.bus,
        PT_A + (SUPERVISOR_MMIO >> 12) * 8,
        MMIO_PHYS | P | RW | NX,
    );
    put_qword(
        &machine.bus,
        PT_A + (READ_ONLY_MMIO >> 12) * 8,
        MMIO_PHYS | P | US | NX,
    );
}

/// Device reads and writes through the linear page `page` (RDI): two reads (the second one served
/// by the cache), a write, a read, a write; HLT.
fn device_accesses(page: u64) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, page);
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x8B], RDX, Rm::M(RDI, 0x50), &[]);
    asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, 0x44), &[]);
    asm.op(&[], 4, &[0x8B], RCX, Rm::M(RDI, 0x40), &[]);
    asm.op(&[], 4, &[0x89], RDX, Rm::M(RDI, 0x48), &[]);
    asm.hlt();
    asm.bytes
}

/// The CPL3 machine runs the device accesses at CPL0 (the cache of the CPL0 context gets the
/// page), then the same code at CPL3 without a reset of the engine: through the page without
/// U/S the first access faults (`#PF` delivered, no device access), through the page with U/S
/// every access reaches the device. Both match the general step, the device's log included.
#[test]
fn the_device_cache_of_cpl0_serves_no_cpl3_access() {
    for (name, page, cpl3_accesses, faults) in [
        ("supervisor device page", SUPERVISOR_MMIO, 0usize, 1u64),
        ("user device page", MMIO_LINEAR, 5, 0),
    ] {
        let program = device_accesses(page);
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            device_pages(machine);
            ring0(&mut machine.state);
            machine.state.rflags = 2;
        };
        let between = |machine: &mut Machine, _: usize| resume_user(machine, CODE);
        let outcome = Case::new(name, 24, &prepare)
            .user()
            .program(&program)
            .between(&between)
            .calls(2)
            .check();
        assert!(
            outcome.stats.mmio_accesses >= 5,
            "{name}: {:?}",
            outcome.stats
        );
        assert_eq!(outcome.report.delivered.1, faults, "{name}");
        assert_eq!(
            outcome.turbo.mmio.lock().unwrap().log.len(),
            5 + cpl3_accesses,
            "{name}"
        );
    }
}

/// Reads of a read-only device page fill the cache for reads only; the write after them faults
/// (WP = 1) and never reaches the device, at CPL0 and at CPL3, as in the general step.
#[test]
fn a_write_after_cached_reads_of_a_read_only_device_page_faults() {
    let program = device_accesses(READ_ONLY_MMIO);
    for user in [false, true] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            device_pages(machine);
        };
        let mut case = Case::new(format!("read-only device page, CPL3 {user}"), 25, &prepare)
            .program(&program);
        if user {
            case = case.user();
        }
        let outcome = case.check();
        assert_eq!(
            outcome.turbo.mmio.lock().unwrap().log.len(),
            2,
            "only the two reads reached the device (CPL3 {user})"
        );
        if user {
            assert_eq!(outcome.report.delivered.1, 1, "#PF delivered at CPL3");
        } else {
            assert_ne!(
                outcome.report.page_fault, "None",
                "the write faults at CPL0"
            );
        }
    }
}

// ---- risk 4: the short form of a shift by CL before an instruction that may leave ------------

/// A shift by CL whose flags are dead in the block's flow (an `ADD` overwrites them all) but where
/// an instruction between the two may leave: a load that faults (`#PF`), a device load (the run
/// may end at the boundary after it), a jump to the next instruction (the end of the block), or
/// nothing (with the budget the run may end right after the shift). For every kind, dword and
/// qword width, counts 0, 1, width - 1, width, width + 1 and 255, and every budget, the flags,
/// their definedness and the registers where the run ends match the general step.
#[test]
fn shifts_by_cl_before_an_exit_keep_the_flags_of_the_general_step() {
    #[derive(Clone, Copy, Debug)]
    enum Between {
        Fault,
        Device,
        Jump,
        Nothing,
    }
    for (name, extension) in [("shl", 4u8), ("shr", 5), ("sar", 7)] {
        for size in [4u8, 8] {
            let width = u16::from(size) * 8;
            let counts = [0, 1, width - 1, width, width + 1, 255];
            for count in counts {
                for between in [
                    Between::Fault,
                    Between::Device,
                    Between::Jump,
                    Between::Nothing,
                ] {
                    let mut rng = Rng::new(u64::from(count) << 8 | u64::from(extension));
                    let mut asm = Asm::new(CODE);
                    asm.mov_imm(RCX, rng.value() & !0xFF | u64::from(count));
                    asm.mov_imm(RAX, rng.value());
                    match between {
                        Between::Fault => asm.mov_imm(RDI, UNMAPPED + 0x18),
                        Between::Device => asm.mov_imm(RDI, MMIO_LINEAR + 0x40),
                        _ => {}
                    }
                    asm.op(&[], 8, &[0x01], R9, Rm::R(R8), &[]); // add r8, r9
                    shift_by_cl(&mut asm, size, extension, RAX);
                    match between {
                        Between::Fault => asm.op(&[], 8, &[0x8B], R11, Rm::M(RDI, 0), &[]),
                        Between::Device => asm.op(&[], 4, &[0x8B], R11, Rm::M(RDI, 0), &[]),
                        Between::Jump => {
                            let next = asm.pc() + 5;
                            jmp32(&mut asm, next);
                        }
                        Between::Nothing => {}
                    }
                    asm.op(&[], 8, &[0x01], RAX, Rm::R(R10), &[]); // add r10, rax
                    asm.hlt();
                    let program = asm.bytes;
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &program);
                        randomize(machine, &mut Rng::new(u64::from(count) * 5 + 3));
                    };
                    let label = format!("{name} {size} count {count}, {between:?}");
                    let whole = Case::new(label.clone(), 1, &prepare)
                        .program(&program)
                        .check();
                    for budget in 1..whole.retired.max(1) {
                        Case::new(format!("{label}, budget {budget}"), 1, &prepare)
                            .program(&program)
                            .budget(budget)
                            .check();
                    }
                }
            }
        }
    }
}

//! The tests of REG-PIN stage 4 (`docs/reports/S7-32-REG-PIN.md`): scalar accesses of generated
//! code across a page boundary (`cross_page_access`), and the templates added for the forms that
//! left generated code most often on the boot of Windows and Linux.
//!
//! Every program runs through the general step and through the engine and is compared as
//! [`difference`] compares it, in both memory orders; the engine's counters then show that the
//! path under test was taken.
//! A child module of the differential tests: it uses their machine, cases and encoder as they are.

use super::*;

/// `program` at `CODE` through the general step and the engine in both memory orders, with every
/// budget from 1 to what the whole call retires; the outcomes of the whole call (Relaxed, TSO).
fn every_budget(name: &str, program: &[u8], prepare: &dyn Fn(&mut Machine)) -> (Outcome, Outcome) {
    let setup = |machine: &mut Machine| {
        machine.code(CODE, program);
        randomize(machine, &mut Rng::new(0x5745));
        prepare(machine);
    };
    let case = |budget: u64| {
        Case::new(format!("{name}, budget {budget}"), 1, &setup)
            .program(program)
            .budget(budget)
    };
    let whole = case(100_000).check_both_orders();
    for budget in 1..whole.0.retired {
        case(budget).check_both_orders();
    }
    whole
}

// ---- scalar accesses across a page ------------------------------------------------------------

/// `MOV` loads and stores of 2, 4 and 8 bytes (and an `ADD` read-modify-write and a `MOVZX`)
/// across the boundary of two RAM pages, at every split of the access: through 4 KiB pages of the
/// data and inside the 2 MiB page (RBP), with every budget. The engine makes them in generated
/// code (`cross_page_accesses`), with no general step but the final HLT.
#[test]
fn scalar_accesses_across_a_ram_page_boundary_match_the_general_step() {
    for (base, name) in [
        (DATA + 0x2000, "4 KiB pages"),
        (BIG_PTR + 0x1000, "2 MiB page"),
    ] {
        for split in 1..8i32 {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, base);
            // An 8-byte store, then loads of every width over the same bytes.
            asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, -split), &[]);
            asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, -split), &[]);
            if split < 4 {
                asm.op(&[], 4, &[0x89], RDX, Rm::M(RDI, -split), &[]);
                asm.op(&[], 4, &[0x8B], RSI, Rm::M(RDI, -split), &[]);
                asm.op(&[], 4, &[0x01], RSI, Rm::M(RDI, -split), &[]);
            }
            if split < 2 {
                asm.op(&[], 2, &[0x89], R8, Rm::M(RDI, -split), &[]);
                asm.op(&[], 2, &[0x8B], R9, Rm::M(RDI, -split), &[]);
                // MOVZX r32, m16.
                asm.op(&[], 4, &[0x0F, 0xB7], R10, Rm::M(RDI, -split), &[]);
            }
            asm.op(&[], 8, &[0x8B], R11, Rm::M(RDI, -split), &[]);
            asm.hlt();
            let program = asm.bytes;
            let case = format!("{name}, split {split}");
            let (relaxed, tso) = every_budget(&case, &program, &|_| {});
            for outcome in [&relaxed, &tso] {
                assert_eq!(outcome.report.exit, "Run(Halted)", "{case}");
                assert!(
                    outcome.stats.cross_page_accesses > 0,
                    "{case}: {:?}",
                    outcome.stats
                );
                assert_eq!(
                    outcome.stats.general_steps, 1,
                    "{case}: {:?}",
                    outcome.stats
                );
            }
        }
    }
}

/// A split store near generation exhaustion stays on the general step's byte-granular path, so
/// it cannot bulk-commit a later fragment that the general step would reject.
#[test]
fn split_store_near_generation_exhaustion_matches_the_general_step() {
    let second_page = DATA + 0x2000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, second_page - 4);
    asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, 0), &[]);
    asm.hlt();
    let program = asm.bytes;
    let run = |name: &str, generation_address: u64, generation: u64, alias_second_page: bool| {
        let setup = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(0x5749));
            if alias_second_page {
                let second_page_pte = PT_A + (second_page >> 12) * 8;
                put_qword(
                    &machine.bus,
                    second_page_pte,
                    (second_page - 0x1000) | P | RW | NX,
                );
            }
            let window = machine
                .bus
                .physical_memory()
                .atomic_operand_window(crate::GuestPhysicalAddress::new(generation_address), 1)
                .unwrap();
            window
                .generation()
                .store(generation, std::sync::atomic::Ordering::Relaxed);
        };
        let (relaxed, tso) = Case::new(name, 1, &setup)
            .program(&program)
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.stats.cross_page_accesses, 0, "{name}");
            assert_eq!(outcome.report.instructions_executed, 1, "{name}");
            assert!(
                outcome.report.exit.contains("MemoryError"),
                "{name}: {:?}",
                outcome.report.exit
            );
            assert!(
                outcome
                    .report
                    .memory_error
                    .contains("CodeGenerationExhausted"),
                "{name}: {:?}",
                outcome.report.memory_error
            );
        }
        assert_eq!(relaxed.report.exit, tso.report.exit, "{name}");
    };
    for generation in [u64::MAX - 1, u64::MAX] {
        run(
            "split store near second-page generation exhaustion",
            second_page,
            generation,
            false,
        );
    }
    run(
        "split store alias near generation exhaustion",
        second_page - 0x1000,
        u64::MAX - 4,
        true,
    );
}

/// Accesses across a page boundary that the engine leaves to the general step, each against it:
/// into or out of a page that is not present (`#PF` of the general step with nothing written),
/// a store whose first page is read-only, a load and a store reaching ROM, stores into the page
/// table windows and into the code page of the program (watched pages), a load out of the MMIO
/// page, and a non-canonical second page.
#[test]
fn scalar_accesses_across_a_page_the_engine_refuses_match_the_general_step() {
    let cases: [(&str, u64, bool); 11] = [
        ("load into unmapped", UNMAPPED - 4, false),
        ("store into unmapped", UNMAPPED - 4, true),
        ("load out of unmapped", READ_ONLY - 4, false),
        ("store out of read-only", AFTER_READ_ONLY - 4, true),
        ("load out of read-only", AFTER_READ_ONLY - 4, false),
        ("load into rom", ROM_LINEAR - 4, false),
        ("store into rom", ROM_LINEAR - 4, true),
        ("store into page table window", PD_WINDOW - 4, true),
        ("store into code", CODE + 0x1000 - 4, true),
        ("load out of mmio", MMIO_LINEAR + 0x1000 - 4, false),
        ("load into non-canonical", 0x0000_7FFF_FFFF_FFFC, false),
    ];
    for (name, address, store) in cases {
        for user in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, address);
            if store {
                asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, 0), &[]);
            } else {
                asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
            }
            asm.raw(&filler(RDX));
            asm.hlt();
            let program = asm.bytes;
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x5746));
                machine.idt();
            };
            let case = Case::new(format!("{name}, user {user}"), 1, &prepare).program(&program);
            if user { case.user() } else { case }.check_both_orders();
        }
    }
}

// ---- control register reads -------------------------------------------------------------------

/// `MOV RAX, CR0`, `MOV RAX, CR4` and `MOV r64, CR4` into other registers (a lone REX with REX.B
/// and REX.W, pinned and unpinned destinations), between producers and consumers of the
/// arithmetic flags (the reads leave them undefined with their values kept), with every budget:
/// in generated code, with no general step but the final HLT. At CPL3 each is the general step's
/// `#GP(0)`.
#[test]
fn control_register_reads_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.raw(&[0x48, 0x39, 0xD8]); // cmp rax, rbx
    asm.raw(&[0x0F, 0x20, 0xC0]); // mov rax, cr0
    asm.raw(&[0x0F, 0x92, 0xC1]); // setb cl
    asm.raw(&[0x0F, 0x20, 0xE0]); // mov rax, cr4 (ReadCr4)
    asm.raw(&[0x0F, 0x20, 0xE1]); // mov rcx, cr4
    asm.raw(&[0x41, 0x0F, 0x20, 0xE7]); // mov r15, cr4
    asm.raw(&[0x49, 0x0F, 0x20, 0xE3]); // mov r11, cr4
    asm.raw(&[0x0F, 0x20, 0xE4]); // mov rsp, cr4
    asm.raw(&[0x48, 0x89, 0xC4]); // mov rsp, rax
    asm.raw(&[0x0F, 0x20, 0xE5]); // mov rbp, cr4
    asm.raw(&[0x0F, 0x94, 0xC2]); // sete dl
    asm.hlt();
    let program = asm.bytes;
    let (relaxed, tso) = every_budget("control register reads", &program, &|_| {});
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.state.gpr[R15 as usize], outcome.state.cr4.unwrap());
    }
    for form in [&[0x0F, 0x20, 0xC0][..], &[0x41, 0x0F, 0x20, 0xE7]] {
        let mut asm = Asm::new(CODE);
        asm.raw(form);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(0x5747));
        };
        Case::new(
            format!("control register read at CPL3 {form:x?}"),
            1,
            &prepare,
        )
        .program(&program)
        .user()
        .check_both_orders();
    }
}

// ---- POPCNT ---------------------------------------------------------------------------------------

/// POPCNT of 16, 32 and 64 bits from registers (zero sources included) and memory (across a page
/// too), with the flag consumers of the templates after it, in both memory orders.
#[test]
fn popcnt_matches_the_general_step() {
    check_templates(&["popcnt"], 8);
    check_templates_at_order(&["popcnt"], 4, &[], false, crate::turbo::MemoryOrder::Tso);
}

/// TURBO_NEON_DIRECT N1: TZCNT/LZCNT in generated code against the general step (zero
/// sources included); the 16-bit forms have no template and ride the general step in both.
#[test]
fn tzcnt_lzcnt_matches_the_general_step() {
    check_templates_at_order_count(
        &["tzcnt"],
        8,
        &[],
        false,
        crate::turbo::MemoryOrder::Relaxed,
        true,
    );
    check_templates_at_order_count(
        &["tzcnt"],
        4,
        &[],
        false,
        crate::turbo::MemoryOrder::Tso,
        true,
    );
}

/// F3 bit scans use CPUID on each run, including a cached block reused with a different profile.
#[test]
fn count_scan_profile_controls_direct_path() {
    for opcode in [0xbc, 0xbd] {
        for count_cpuid in [false, true] {
            let program = [0xf3, 0x0f, opcode, 0xc1, 0xf4];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                machine.sse(1);
                machine.count_cpuid = count_cpuid;
                machine.state.gpr[0] = 0xfeed;
                machine.state.gpr[1] = 0;
            };
            let outcome = Case::new("count scan CPUID", 1, &prepare)
                .program(&program)
                .run()
                .unwrap();
            assert_eq!(outcome.state.gpr[0], if count_cpuid { 32 } else { 0xfeed });
            assert_eq!(
                outcome.state.rflags & (CF | ZF),
                if count_cpuid { CF } else { ZF }
            );
            if count_cpuid {
                assert_eq!(outcome.stats.general_steps, 1);
            } else {
                assert!(outcome.stats.general_steps >= 2);
            }
        }
    }
}

/// TURBO_NEON_DIRECT N1: the direct BMI forms in generated code against the general step
/// (BEXTR with a random control exercises the template bail path too); PDEP/PEXT ride the
/// general step in both engines.
#[test]
fn bmi_forms_match_the_general_step() {
    check_templates(&["bmi"], 8);
    check_templates_at_order(&["bmi"], 4, &[], false, crate::turbo::MemoryOrder::Tso);
    check_templates(&["bmi_slow"], 8);
}

/// Direct register BZHI covers both widths, byte-index boundaries and destination aliases.
#[test]
fn bzhi_register_forms_run_directly() {
    for wide in [false, true] {
        for index in [0u64, 1, 31, 32, 63, 64, 255, 256] {
            for (dst, aux, src) in [
                (R15, R14, R13),
                (R13, R14, R13),
                (R14, R14, R13),
                (R14, R14, R14),
            ] {
                let mut asm = Asm::new(CODE);
                asm.enc_vex3w(2, 0, wide, 0xf5, dst, aux, Rm::R(src), &[]);
                asm.hlt();
                let program = asm.bytes;
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    machine.state.cr4 = machine.state.cr4.map(|v| v & !(1 << 18));
                    machine.state.gpr[R14 as usize] = index;
                    machine.state.gpr[R13 as usize] = 0xfedc_ba98_f654_3211;
                    machine.state.gpr[R15 as usize] = 0xdead_beef_dead_beef;
                };
                let (relaxed, tso) = Case::new("register BZHI", 0xb271, &prepare)
                    .program(&program)
                    .budget(1)
                    .calls(1)
                    .check_both_orders();
                for outcome in [&relaxed, &tso] {
                    assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
                }
            }
        }
    }
}

/// BZHI writes defined flags consumed by SETcc; BMI2 PDEP and PEXT retain one general step.
#[test]
fn bzhi_flag_consumers_and_bmi2_fallbacks() {
    let mut asm = Asm::new(CODE);
    asm.enc_vex3w(2, 0, true, 0xf5, R15, R14, Rm::R(R13), &[]);
    for (cc, dst) in [(0x92, R11), (0x94, R12), (0x98, R8), (0x90, R9)] {
        asm.op(&[], 1, &[0x0f, cc], 0, Rm::R(dst), &[]);
    }
    asm.hlt();
    let program = asm.bytes;
    for (source, expected_zf) in [(0x1234_5678, 0), (0, 1)] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.state.cr4 = machine.state.cr4.map(|v| v & !(1 << 18));
            machine.state.rflags = CF | ZF | OF | 2;
            machine.state.gpr[R14 as usize] = 64;
            machine.state.gpr[R13 as usize] = source;
        };
        let (relaxed, tso) = Case::new("BZHI flags and consumers", 0xb273, &prepare)
            .program(&program)
            .budget(5)
            .calls(1)
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
            assert_eq!(outcome.state.gpr[R11 as usize] & 0xff, 1); // CF
            assert_eq!(
                outcome.state.gpr[R12 as usize] & 0xff,
                expected_zf,
                "ZF from result"
            );
            assert_eq!(outcome.state.gpr[R8 as usize] & 0xff, 0); // SF from result
            assert_eq!(outcome.state.gpr[R9 as usize] & 0xff, 0); // OF cleared
            assert_eq!(outcome.report.rflags_defined & (PF | AF), 0);
        }
    }

    for (name, pp, wide) in [("PDEP", 3, false), ("PEXT", 2, true)] {
        let mut asm = Asm::new(CODE);
        asm.enc_vex3w(2, pp, wide, 0xf5, R15, R14, Rm::R(R13), &[]);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.state.cr4 = machine.state.cr4.map(|v| v & !(1 << 18));
            machine.state.gpr[R14 as usize] = 0x55aa;
            machine.state.gpr[R13 as usize] = 0x0f0f;
        };
        let (relaxed, tso) = Case::new(name, 0xb274, &prepare)
            .program(&program)
            .budget(1)
            .calls(1)
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(
                outcome.stats.general_steps, 1,
                "{name}: {:?}",
                outcome.stats
            );
        }
    }
}

/// Register BZHI is direct; memory BZHI remains general at both privileges and memory orders.
#[test]
fn bzhi_register_and_memory_dispatch_at_both_privileges() {
    for user in [false, true] {
        for memory_source in [false, true] {
            let code = [
                0xc4,
                0xe2,
                0xf0,
                0xf5,
                if memory_source { 0x02 } else { 0xc2 },
            ];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.state.cr4 = Some(CR4); // OSXSAVE clear.
                machine.state.xcr0 = Some(0);
                machine.state.gpr[1] = 5;
                machine.state.gpr[2] = if memory_source { DATA_PTR } else { u64::MAX };
                put_qword(&machine.bus, DATA_PTR, u64::MAX);
            };
            let case = Case::new("BZHI", 1, &prepare)
                .program(&code)
                .budget(1)
                .calls(1)
                .fresh();
            let case = if user { case.user() } else { case };
            let (relaxed, tso) = case.check_both_orders();
            for outcome in [&relaxed, &tso] {
                assert_eq!(outcome.state.gpr[0], 31);
                assert_eq!(
                    outcome.stats.general_steps,
                    u64::from(memory_source),
                    "memory_source={memory_source}: {:?}",
                    outcome.stats
                );
                assert_eq!(outcome.state.rflags & (CF | ZF | SF | OF), 0);
            }
        }
    }
}

/// MOVBE is emitted as one segmented load/store plus a native byte reversal. Cover every
/// architectural width in both directions, including a destination that aliases the address
/// base, against both memory models. The flags are deliberately nontrivial and must survive.
#[test]
fn movbe_widths_directions_and_aliases_run_directly() {
    for (size, prefix, rex, opcode) in [
        (2u8, vec![0x66], vec![], 0xf0u8),
        (4, vec![], vec![], 0xf0),
        (8, vec![], vec![0x48], 0xf0),
    ] {
        for to_register in [false, true] {
            for alias in [false, true] {
                let register = if alias { 6 } else { 0 }; // RSI aliases [RSI], otherwise RAX/[RDI].
                let rm = if alias { 6 } else { 7 };
                let modrm = (register << 3) | rm;
                let op = if to_register { opcode } else { 0xf1 };
                let mut code = prefix.clone();
                code.extend_from_slice(&rex);
                code.extend_from_slice(&[0x0f, 0x38, op, modrm, 0xf4]);
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.state.rflags = CF | PF | AF | ZF | SF | OF | 2;
                    machine.state.gpr[RDI as usize] = DATA_PTR;
                    machine.state.gpr[RSI as usize] = DATA_PTR;
                    machine.state.gpr[RAX as usize] = 0x8877_6655_4433_2211;
                    put_qword(&machine.bus, DATA_PTR, 0x0123_4567_89ab_cdef);
                };
                let label = format!("MOVBE size={size} load={to_register} alias={alias}");
                let (relaxed, tso) = Case::new(&label, 0x906, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .check_both_orders();
                for outcome in [&relaxed, &tso] {
                    assert_eq!(
                        outcome.stats.general_steps, 0,
                        "{label}: {:?}",
                        outcome.stats
                    );
                    assert_eq!(
                        outcome.state.rflags,
                        CF | PF | AF | ZF | SF | OF | 2,
                        "{label}"
                    );
                }
            }
        }
    }
}

/// A REP prefix on MOVBE is invalid. The decoder and general path retain the architectural
/// #UD outcome instead of letting the native template ignore the prefix.
#[test]
fn movbe_invalid_prefix_stays_on_general_step() {
    let code = [0xf3, 0x0f, 0x38, 0xf0, 0x07];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.state.gpr[RDI as usize] = DATA_PTR;
    };
    let (relaxed, tso) = Case::new("MOVBE invalid REP prefix", 0x906, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
}

/// FS/GS bases are added after 32-bit address truncation when `67` is present. Exercise both
/// segment bases with a nonzero base and both MOVBE directions.
#[test]
fn movbe_fs_gs_addr32_uses_segment_base() {
    for (segment_prefix, is_fs) in [(0x64u8, true), (0x65, false)] {
        for to_register in [false, true] {
            let code = [
                segment_prefix,
                0x67,
                0x0f,
                0x38,
                if to_register { 0xf0 } else { 0xf1 },
                0x07,
            ];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                if is_fs {
                    machine.state.fs_base = DATA;
                } else {
                    machine.state.gs_base = DATA;
                }
                machine.state.gpr[RDI as usize] = 0x1_0000_0100;
                machine.state.gpr[RAX as usize] = 0x1122_3344;
                put_qword(&machine.bus, DATA + 0x100, 0x8877_6655_4433_2211);
            };
            let label = format!("MOVBE segment={segment_prefix:#x} addr32 load={to_register}");
            let (relaxed, tso) = Case::new(&label, 0x906, &prepare)
                .program(&code)
                .budget(1)
                .calls(1)
                .check_both_orders();
            for outcome in [&relaxed, &tso] {
                assert_eq!(
                    outcome.stats.general_steps, 0,
                    "{label}: {:?}",
                    outcome.stats
                );
            }
        }
    }
}

/// A miss/fault while loading MOVBE must leave the destination and flags uncommitted and report
/// the fault at the instruction's RIP, identically through the general step and Turbo.
#[test]
fn movbe_load_fault_preserves_state() {
    let code = [0x48, 0x0f, 0x38, 0xf0, 0x07]; // movbe rax, [rdi]
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.idt();
        machine.state.gpr[RDI as usize] = UNMAPPED;
        machine.state.gpr[RAX as usize] = 0xdead_beef_cafe_babe;
        machine.state.rflags = CF | ZF | 2;
    };
    let (relaxed, tso) = Case::new("MOVBE fault", 0x906, &prepare)
        .program(&code)
        .calls(1)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let (_, rip, cr2) = delivered_page_fault(outcome);
        assert_eq!(rip, CODE);
        assert_eq!(cr2, Some(UNMAPPED));
        assert_eq!(outcome.state.gpr[RAX as usize], 0xdead_beef_cafe_babe);
    }
}

/// The native scalar store path must reject a TLB hit that crosses into an absent page before
/// writing any fragment. The fault is delivered at MOVBE and matches the general step in Relaxed
/// and TSO modes.
#[test]
fn movbe_cross_page_store_fault_matches_general_step() {
    let code = [0x48, 0x0f, 0x38, 0xf1, 0x07]; // movbe [rdi], rax
    let address = DATA + 0x2ffc;
    let second_page = DATA + 0x3000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.idt();
        let second_page_pte = PT_A + (second_page >> 12) * 8;
        put_qword(&machine.bus, second_page_pte, 0);
        machine.state.gpr[RDI as usize] = address;
        machine.state.gpr[RAX as usize] = 0x0123_4567_89ab_cdef;
    };
    let (relaxed, tso) = Case::new("MOVBE cross-page store fault", 0x906, &prepare)
        .program(&code)
        .calls(1)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let (_, rip, cr2) = delivered_page_fault(outcome);
        assert_eq!(rip, CODE);
        assert_eq!(cr2, Some(second_page));
        assert_eq!(outcome.state.gpr[RAX as usize], 0x0123_4567_89ab_cdef);
    }
}

/// MOVBE and ordinary MOV dword/qword loads share the GPR scalar span. This mixed pair verifies
/// that a byte reversal happens after each load and before its destination commits.
#[test]
fn movbe_mixed_with_mov_uses_scalar_load_span() {
    let code = [
        0x48, 0x8b, 0x07, // mov rax, [rdi]
        0x48, 0x0f, 0x38, 0xf0, 0x4f, 0x08, // movbe rcx, [rdi+8]
        0xf4,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.state.gpr[RDI as usize] = DATA_PTR;
        put_qword(&machine.bus, DATA_PTR, 0x7654_3210_fedc_ba98);
        put_qword(&machine.bus, DATA_PTR + 8, 0x0123_4567_89ab_cdef);
    };
    let (relaxed, tso) = Case::new("MOV/MOVBE shared scalar span", 0x906, &prepare)
        .program(&code)
        .budget(2)
        .calls(1)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        assert_eq!(outcome.state.gpr[RAX as usize], 0x7654_3210_fedc_ba98);
        assert_eq!(outcome.state.gpr[RCX as usize], 0xefcd_ab89_6745_2301);
    }
}

/// A span that reaches an absent second page must fall back before the pair loads; the first MOV
/// retires, then the MOVBE faults on its own RIP without changing its destination.
#[test]
fn movbe_scalar_span_second_page_fault_matches_general_step() {
    let code = [
        0x48, 0x8b, 0x07, // mov rax, [rdi]
        0x48, 0x0f, 0x38, 0xf0, 0x4f, 0x08, // movbe rcx, [rdi+8]
    ];
    let address = DATA + 0x2ff8;
    let second_page = DATA + 0x3000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.idt();
        put_qword(&machine.bus, PT_A + (second_page >> 12) * 8, 0);
        machine.state.gpr[RDI as usize] = address;
        machine.state.gpr[RCX as usize] = 0xdead_beef_cafe_babe;
        put_qword(&machine.bus, address, 0x7654_3210_fedc_ba98);
    };
    let (relaxed, tso) = Case::new("MOVBE scalar span second page fault", 0x906, &prepare)
        .program(&code)
        .calls(1)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let (_, rip, cr2) = delivered_page_fault(outcome);
        assert_eq!(rip, CODE + 3);
        assert_eq!(cr2, Some(second_page));
        assert_eq!(outcome.state.gpr[RAX as usize], 0x7654_3210_fedc_ba98);
        assert_eq!(outcome.state.gpr[RCX as usize], 0xdead_beef_cafe_babe);
    }
}

/// An aliasing MOVBE load cannot join the following load: the first instruction changes RDI,
/// which is the base of the second instruction. Check the resulting second address and value.
#[test]
fn movbe_alias_load_refuses_scalar_span() {
    let code = [
        0x48, 0x0f, 0x38, 0xf0, 0x3f, // movbe rdi, [rdi]
        0x48, 0x8b, 0x4f, 0x08, // mov rcx, [rdi+8]
    ];
    let target = DATA + 0x4000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.state.gpr[RDI as usize] = DATA_PTR;
        put_qword(&machine.bus, DATA_PTR, target.swap_bytes());
        put_qword(&machine.bus, target + 8, 0x1122_3344_5566_7788);
    };
    let (relaxed, tso) = Case::new("MOVBE alias span refusal", 0x906, &prepare)
        .program(&code)
        .budget(2)
        .calls(1)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        assert_eq!(outcome.state.gpr[RDI as usize], target);
        assert_eq!(outcome.state.gpr[RCX as usize], 0x1122_3344_5566_7788);
    }
}

/// TURBO_NEON_DIRECT N2: the seed-0x10003 lane pattern (denormal multiplicands; lane 0
/// sums to an inexact denormal, so the host UFC bails the whole form to the general step
/// by the FpArith policy — states still compare equal).
#[test]
fn fma_denormal_lanes_bail_like_the_general_step() {
    let dst = [0xf1, 0, 0, 0, 0, 0, 0, 0, 0xff, 0x7f, 0, 0, 0, 0, 0, 0];
    let src1 = [
        0x80, 0, 0, 0, 0, 0, 0, 0, 0x35, 0x48, 0x99, 0x31, 0x5c, 0xd4, 0xd3, 0x8d,
    ];
    // vfmadd132ps xmm7, xmm1, xmm1 (src1 == rm): a=xmm7, b=c=xmm1.
    let code: &[u8] = &[0xc4, 0xe2, 0x71, 0x98, 0xf9, 0xf4];
    let placed = code.to_vec();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[7] = dst;
        fp.sse.xmm[1] = src1;
    };
    let out = Case::new("fma denormal lanes", 1, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1);
    assert_eq!(
        out.stats.retired, 0,
        "inexact denormal lane bails: {:?}",
        out.stats
    );
}

/// TURBO_NEON_DIRECT N2: directed FMA3 cases (denormal products, every rounding mode):
/// the fused result and MXCSR of both paths must agree bit for bit.
#[test]
fn fma_directed_cases_match_the_general_step() {
    fn words32(words: [u32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }
    for rc in 0..4u32 {
        for (name, dst, src1, rm, in_code) in [
            (
                "finite packed",
                words32([0x4000_0000, 0x4040_0000, 0x4080_0000, 0x40a0_0000]),
                words32([0x40e0_0000, 0x4100_0000, 0x4110_0000, 0x4120_0000]),
                words32([0x4130_0000, 0x4140_0000, 0x4150_0000, 0x4160_0000]),
                true,
            ),
            (
                "denormal product",
                words32([0x0080_0000, 0x3f80_0001, 0x4000_0000, 0x0080_0001]),
                words32([0x0000_0001, 0, 0x8000_0000, 0x3f80_0000]),
                words32([0x0080_0000, 0x4000_0000, 0x3f00_0000, 0x4000_0000]),
                // Lane 0 underflows to a denormal: the host UFC bail leaves it to the
                // general step (the FpArith policy), so nothing retires in the template.
                false,
            ),
            (
                "tiny cancellation",
                words32([0x3f80_0800, 0x4b00_0000, 0x0080_0000, 0x3f80_0000]),
                words32([0xbf80_0000, 0xcb00_0000, 0x0000_0001, 0x3f80_0000]),
                words32([0x3f80_0800, 0x3f80_0000, 0x4000_0000, 0x4000_0000]),
                true,
            ),
        ] {
            let code: &[u8] = &[0xc4, 0xe2, 0x71, 0x98, 0xc2, 0xf4];
            let placed = code.to_vec();
            let prepare = move |machine: &mut Machine| {
                machine.code(CODE, &placed);
                machine.sse(29);
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1f80 | (rc << 13);
                fp.sse.xmm[0] = dst;
                fp.sse.xmm[1] = src1;
                fp.sse.xmm[2] = rm;
            };
            let out = Case::new(format!("fma {name} rc={rc}"), 1, &prepare)
                .program(code)
                .budget(1)
                .calls(1)
                .fresh()
                .check();
            assert_eq!(out.retired, 1, "{name} rc={rc}");
            assert_eq!(
                out.stats.retired,
                u64::from(in_code),
                "{name} rc={rc}: {:?}",
                out.stats
            );
        }
    }
}

/// TURBO_NEON_DIRECT N2: the fma63 shape (Fnmsub PD-256 memory) with denormal lanes whose
/// exact result is a denormal rounding — the host UFC/IXC must bail to the general step.
#[test]
fn fma256_denormal_memory_case_bails_like_the_general_step() {
    let words64 = |words: [u64; 4]| {
        let mut bytes = [0u8; 32];
        for (lane, word) in words.iter().enumerate() {
            bytes[8 * lane..8 * lane + 8].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let dst = words64([0x0000_0000_0000_00e1, 0x0000_0000_0000_7fff, 0, 0]);
    let src1 = words64([0x0000_0000_0000_00db, 0x0000_0000_0000_0092, 0, 0]);
    let rm = words64([
        0xe8b2_ef0f_2429_46ec,
        0x3303_9c7c_30f0_9478,
        0x51ae_2495_845a_8827,
        0x307b_1e92_f9d2_660a,
    ]);
    // vfnmsub132pd ymm1, ymm14, [rbx-3744]
    let code: &[u8] = &[0xc4, 0xe2, 0x8d, 0x9e, 0x8b, 0x60, 0xf1, 0xff, 0xff, 0xf4];
    let placed = code.to_vec();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.code(DATA_PTR, &rm);
        machine.code(DATA_PTR + 32, &[0; 32]);
        machine.sse(29);
        machine.state.gpr[Register::Rbx as usize] = DATA_PTR + 3744;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[1][..16].copy_from_slice(&dst[..16]);
        fp.sse.xmm[14][..16].copy_from_slice(&src1[..16]);
    };
    let out = Case::new("fma256 denormal memory", 1, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1);
    assert_eq!(
        out.stats.retired, 0,
        "denormal inexact lane must bail: {:?}",
        out.stats
    );
}

#[test]
fn crypto_memory_alignment_matches_general_step() {
    for (code, commits) in [
        (&[0x66, 0x0f, 0x3a, 0x44, 0x03, 0][..], false),
        (&[0x66, 0x0f, 0x38, 0xdc, 0x03][..], false),
        (&[0x0f, 0x38, 0xc8, 0x03][..], false),
        (&[0xc4, 0xe3, 0x71, 0x44, 0x03, 0][..], true),
        (&[0xc4, 0xe2, 0x71, 0xdc, 0x03][..], true),
    ] {
        let placed = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.gpr[od_isa::Register::Rbx as usize] = DATA_PTR + 1;
        };
        let out = Case::new("crypto memory alignment", 1, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, u64::from(commits), "{code:02x?}");
    }
}

#[test]
fn pclmul_directed_case() {
    let qwords = |lo: u64, hi: u64| {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&lo.to_le_bytes());
        bytes[8..].copy_from_slice(&hi.to_le_bytes());
        bytes
    };
    directed_fp_case(
        "pclmulqdq imm0",
        7,
        &[0x66, 0x0f, 0x3a, 0x44, 0xc1, 0x00, 0xf4],
        qwords(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210),
        qwords(0x8000_0000_0000_0001, 0x00ff_00ff_00ff_00ff),
        0x1f80,
        true,
    );
}

#[test]
fn evex_xcr0_gate_distinguishes_vex_and_evex() {
    for (code, xcr0, commits) in [
        (&[0x62, 0xf3, 0x75, 0x08, 0x44, 0xc2, 0][..], 7, false),
        (&[0x62, 0xf3, 0x75, 0x08, 0x44, 0xc2, 0][..], 0xe7, true),
        (&[0xc4, 0xe3, 0x71, 0x44, 0xc2, 0][..], 7, true),
    ] {
        let placed = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.xcr0 = Some(xcr0);
        };
        let out = Case::new("evex xcr0 gate", 1, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, u64::from(commits), "xcr0={xcr0:x}");
    }
}

/// TURBO_NEON_DIRECT N4 (review B1): a VEX.128 AES form zeroes `ymm_hi[dst]` in both
/// engines even when the upper half was dirty.
#[test]
fn vaes128_zeroes_ymm_hi_like_the_general_step() {
    let code: &[u8] = &[0xc4, 0xe2, 0x71, 0xdc, 0xc2, 0xf4];
    let placed = code.to_vec();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[1] = [7u8; 16];
        fp.sse.xmm[2] = [9u8; 16];
        fp.sse.ymm_hi[0] = [0xa5; 16];
    };
    let out = Case::new("vaes128 zero hi", 1, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1);
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
}

#[test]
fn vcvtph2ps256_same_register_preserves_all_source_halves() {
    // VCVTPH2PS ymm0, xmm0; both output halves must come from the original XMM0.
    let code: &[u8] = &[0xc4, 0xe2, 0x7d, 0x13, 0xc0];
    let placed = code.to_vec();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        for (i, half) in [
            0x3c00u16, 0x4000, 0x4200, 0x4400, 0x4500, 0x4600, 0x4700, 0x4800,
        ]
        .iter()
        .enumerate()
        {
            fp.sse.xmm[0][i * 2..i * 2 + 2].copy_from_slice(&half.to_le_bytes());
        }
        fp.sse.ymm_hi[0] = [0xa5; 16];
    };
    let out = Case::new("vcvtph2ps alias", 1, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1);
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    let sse = &out.turbo.fp.as_ref().unwrap().sse;
    for (index, expected) in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]
        .iter()
        .enumerate()
    {
        let lane = if index < 4 {
            &sse.xmm[0]
        } else {
            &sse.ymm_hi[0]
        };
        let offset = (index % 4) * 4;
        assert_eq!(
            u32::from_le_bytes(lane[offset..offset + 4].try_into().unwrap()),
            expected.to_bits()
        );
    }
}

/// TURBO_NEON_DIRECT N3: CVTPS2PH forms commit in generated code on in-range inputs
/// (VEX.128 and VEX.256 registers) with a dirty ymm_hi[dst].
#[test]
fn vcvtps2ph_commits_in_generated_code() {
    let singles: [u8; 16] = {
        let mut v = [0u8; 16];
        for (i, s) in [0x3f80_0001u32, 0xbf80_0001, 0x4000_0000, 0xc000_0000]
            .iter()
            .enumerate()
        {
            v[i * 4..i * 4 + 4].copy_from_slice(&s.to_le_bytes());
        }
        v
    };
    let cases: [(&[u8], [u8; 16], [u8; 16], u32); 3] = [
        (
            &[0xc4, 0xe3, 0x79, 0x1d, 0xc8, 0x02],
            singles,
            [0xa5; 16],
            0x1f80,
        ),
        (
            &[0xc4, 0xe3, 0x7d, 0x1d, 0xc8, 0x00],
            singles,
            [0xa5; 16],
            0x1f80,
        ),
        (
            &[0xc4, 0xe3, 0x79, 0x1d, 0xc8, 0xfc],
            singles,
            [0xa5; 16],
            0x5f80,
        ),
    ];
    for (code, data, sentinel, mxcsr) in cases {
        let placed = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.code(DATA_PTR, &data);
            machine.code(DATA_PTR + 16, &data);
            machine.state.gpr[od_isa::Register::Rbx as usize] = DATA_PTR;
            machine.sse(29);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = mxcsr;
            fp.sse.xmm[1] = data;
            fp.sse.ymm_hi[1] = data;
            fp.sse.ymm_hi[0] = sentinel;
        };
        let out = Case::new("vcvtps2ph commit", 1, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1);
        assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    }
}

/// TURBO_EVEX E2: VPDPWSSD 256 in generated code on simple exact values
/// (the family failure that prompted this: lo-lane lanes 2/3).
#[test]
fn vpdpwssd256_commits_in_generated_code() {
    // vpdpwssd ymm1, ymm2, ymm3 (EVEX.256.66.0F38.W0 52): dst=1, src1=2, rm=3.
    let code: &[u8] = &[0x62, 0xf2, 0x6d, 0x28, 0x52, 0xcb];
    let placed = code.to_vec();
    let words = |v: [i16; 8]| {
        let mut out = [0u8; 16];
        for (i, w) in v.iter().enumerate() {
            out[i * 2..i * 2 + 2].copy_from_slice(&w.to_le_bytes());
        }
        out
    };
    let dpack = |v: [i32; 4]| {
        let mut out = [0u8; 16];
        for (i, w) in v.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    };
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[1] = dpack([10, 20, 30, 40]);
        fp.sse.ymm_hi[1] = dpack([50, 60, 70, 80]);
        fp.sse.xmm[2] = words([100, -200, 300, -400, 32767, -32768, 1, -1]);
        fp.sse.ymm_hi[2] = words([1000, 2000, 3000, 4000, 5000, 6000, 7000, 8000]);
        fp.sse.xmm[3] = words([2, 3, -4, 5, 2, 2, 100, 100]);
        fp.sse.ymm_hi[3] = words([1, 1, 1, 1, 1, 1, 1, 1]);
    };
    let out = Case::new("vpdpwssd256 commit", 1, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1);
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    let sse = &out.turbo.fp.as_ref().unwrap().sse;
    // lo: 10+200-600=-390, 20-1200-2000=-3180, 30+65534-65536=28, 40+100-100=40
    assert_eq!(sse.xmm[1], dpack([-390, -3180, 28, 40]));
    // hi: 50+1000+2000=3050, 60+3000+4000=7060, 70+5000+6000=11070, 80+7000+8000=15080
    assert_eq!(sse.ymm_hi[1], dpack([3050, 7060, 11070, 15080]));
}

#[test]
fn evex_forms_match_the_general_step() {
    check_templates(&["evex"], 12);
}

#[test]
fn vex_vpdpwssd_uses_native_template_at_both_widths_and_memory_orders() {
    fn dwords(values: [i32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn words(values: [i16; 8]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, value) in values.into_iter().enumerate() {
            bytes[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    for (bits, p1) in [(128, 0x71), (256, 0x75)] {
        let code = [0xc4, 0xe2, p1, 0x52, 0xc2]; // vpdpwssd xmm/ymm0, xmm/ymm1, xmm/ymm2
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(0x52);
            machine.state.xcr0 = Some(0b110); // SSE + YMM only; no AVX-512 state
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.xmm[0] = dwords([1, 2, 3, 4]);
            fp.sse.xmm[1] = words([2, 3, 2, 3, 2, 3, 2, 3]);
            fp.sse.xmm[2] = words([4, 5, 4, 5, 4, 5, 4, 5]);
            if bits == 256 {
                fp.sse.ymm_hi[0] = dwords([11, 12, 13, 14]);
                fp.sse.ymm_hi[1] = words([6, 7, 6, 7, 6, 7, 6, 7]);
                fp.sse.ymm_hi[2] = words([8, 9, 8, 9, 8, 9, 8, 9]);
            }
        };
        let (relaxed, tso) = Case::new(format!("VEX VPDPWSSD {bits}"), 0x52, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.retired, 1, "{bits} {:?}", outcome.stats);
            assert_eq!(outcome.stats.retired, 1, "{bits} {:?}", outcome.stats);
            assert_eq!(
                outcome.stats.general_steps, 0,
                "native template required: {bits} {:?}",
                outcome.stats
            );
            assert_eq!(
                outcome.turbo.fp.as_ref().unwrap().sse.xmm[0],
                dwords([24, 25, 26, 27])
            );
            if bits == 256 {
                assert_eq!(
                    outcome.turbo.fp.as_ref().unwrap().sse.ymm_hi[0],
                    dwords([122, 123, 124, 125])
                );
            }
        }
    }
}

#[test]
fn vex_logic_permute_addr32_matches_general_step_in_native_code() {
    let code = [0x67, 0xc5, 0xf4, 0x57, 0x02]; // vxorps ymm0, ymm1, [edx]
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x904);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[RDX as usize] = 0xdead_beef_0002_0400;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.xmm[0] = [0x31; 16];
        fp.sse.ymm_hi[0] = [0x42; 16];
        fp.sse.xmm[1] = [0x11; 16];
        fp.sse.ymm_hi[1] = [0x22; 16];
        put(&machine.bus, DATA + 0x400, &[0x5a; 32]);
    };
    let (relaxed, tso) = Case::new("VEX VXORPS addr32 memory", 0x904, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.retired, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 0, "native template required");
        let fp = outcome.turbo.fp.as_ref().unwrap();
        assert_eq!(fp.sse.xmm[0], [0x4b; 16]);
        assert_eq!(fp.sse.ymm_hi[0], [0x78; 16]);
    }
}

#[test]
fn vex_wide_groups_addr32_match_general_step_in_both_memory_orders() {
    let cases: [(&str, &[u8], u64); 4] = [
        ("VexSse3Duplicate", &[0x67, 0xc4, 0xe1, 0x7e, 0x12, 0x02], 1),
        ("VexSsse3Int", &[0x67, 0xc4, 0xe2, 0x75, 0x00, 0x02], 1),
        ("VexSse41Binary", &[0x67, 0xc4, 0xe2, 0x75, 0x39, 0x02], 1),
        ("VexAvx2", &[0x67, 0xc4, 0xe2, 0x75, 0x40, 0x02], 0),
    ];
    for (name, code, expected_general_steps) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(0x905);
            machine.state.xcr0 = Some(0b110);
            machine.state.gpr[RDX as usize] = 0xdead_beef_0002_0500;
            put(&machine.bus, DATA + 0x500, &[0x5a; 32]);
            if name == "VexAvx2" {
                let fp = &mut machine.fp.as_mut().unwrap().sse;
                for (lane, value) in [1u32, 2, 3, 4].into_iter().enumerate() {
                    fp.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
                for (lane, value) in [9u32, 10, 11, 12].into_iter().enumerate() {
                    fp.ymm_hi[1][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        };
        let (relaxed, tso) = Case::new(name, 0x905, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.retired, 1, "{name}: {:?}", outcome.stats);
            assert_eq!(
                outcome.stats.general_steps, expected_general_steps,
                "{name}: expected {expected_general_steps} general steps; {:?}",
                outcome.stats
            );
            if name == "VexAvx2" {
                let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
                let expected = |values: [u32; 4]| {
                    let mut bytes = [0; 16];
                    for (lane, value) in values.into_iter().enumerate() {
                        bytes[lane * 4..lane * 4 + 4]
                            .copy_from_slice(&value.wrapping_mul(0x5a5a_5a5a).to_le_bytes());
                    }
                    bytes
                };
                assert_eq!(fp.xmm[0], expected([1, 2, 3, 4]));
                assert_eq!(fp.ymm_hi[0], expected([9, 10, 11, 12]));
            }
        }
    }
}

#[test]
fn vex_addr32_sse2_int_and_shift_match_general_step_in_both_orders() {
    let cases: [(&str, &[u8], u8, u8); 3] = [
        ("VPADDD xmm m128", &[0x67, 0xc5, 0xf1, 0xfe, 0x02], 0x05, 0),
        (
            "VPADDD ymm m256",
            &[0x67, 0xc5, 0xf5, 0xfe, 0x02],
            0x05,
            0x05,
        ),
        // VPSLLW ymm0, ymm2, xmmword ptr [edx]; the variable count operand is exactly m128.
        (
            "VPSLLW ymm m128 count",
            &[0x67, 0xc5, 0xed, 0xf1, 0x02],
            0x10,
            0x10,
        ),
    ];
    for (name, code, expected_byte, expected_high_byte) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(0x906);
            machine.state.xcr0 = Some(0b110);
            machine.state.gpr[RDX as usize] = 0xdead_beef_0002_0600;
            let fp = machine.fp.as_mut().unwrap();
            if name.starts_with("VPADDD") {
                fp.sse.xmm[1] = [1; 16];
                fp.sse.ymm_hi[1] = [1; 16];
                put(&machine.bus, DATA + 0x600, &[0x04; 32]);
            } else {
                fp.sse.xmm[2] = [1; 16];
                fp.sse.ymm_hi[2] = [1; 16];
                let mut count = [0; 16];
                count[0] = 4;
                put(&machine.bus, DATA + 0x600, &count);
            }
        };
        let (relaxed, tso) = Case::new(name, 0x906, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.retired, 1, "{name}: {:?}", outcome.stats);
            assert_eq!(
                outcome.stats.general_steps, 0,
                "{name}: expected direct Turbo step"
            );
            let fp = outcome.turbo.fp.as_ref().unwrap();
            assert_eq!(fp.sse.xmm[0], [expected_byte; 16], "{name}");
            assert_eq!(fp.sse.ymm_hi[0], [expected_high_byte; 16], "{name}");
        }
    }
}

#[test]
fn fma4_forms_match_the_general_step() {
    check_templates(&["fma4"], 32);
}

#[test]
fn addr32_vex_fp_and_fma_memory_match_in_relaxed_and_tso_orders() {
    let cases: [(&str, &[u8]); 4] = [
        ("VADDPS ymm m256", &[0x67, 0xc5, 0xf4, 0x58, 0x02]),
        (
            "VDPPS ymm m256",
            &[0x67, 0xc4, 0xe3, 0x7d, 0x40, 0x02, 0xff],
        ),
        ("FMA3 ymm m256", &[0x67, 0xc4, 0xe2, 0x75, 0x98, 0x02]),
        ("FMA4 xmm m128", &[0x67, 0xc4, 0xe3, 0x69, 0x68, 0x0a, 0x40]),
    ];
    for (name, code) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(0x90a);
            machine.state.xcr0 = Some(0b110);
            machine.state.gpr[RDX as usize] = 0xdead_beef_0002_0800;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[0] = [0x11; 16];
            fp.sse.ymm_hi[0] = [0x22; 16];
            fp.sse.xmm[1] = [0x33; 16];
            fp.sse.ymm_hi[1] = [0x44; 16];
            fp.sse.xmm[2] = [0x55; 16];
            fp.sse.ymm_hi[2] = [0x66; 16];
            fp.sse.xmm[4] = [0x77; 16];
            put(&machine.bus, DATA + 0x800, &[0x88; 32]);
        };
        let (relaxed, tso) = Case::new(name, 0x90a, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.retired, 1, "{name}: {:?}", outcome.stats);
        }
    }
}

#[test]
fn sha_forms_match_the_general_step() {
    check_templates(&["sha"], 12);
}

#[test]
fn f16c_forms_match_the_general_step() {
    check_templates(&["f16c"], 48);
    check_templates(&["f16c_store"], 8);
}

#[test]
fn vnni_forms_match_the_general_step() {
    check_templates(&["vnni"], 12);
    check_templates_at_order(&["vnni"], 6, &[], false, crate::turbo::MemoryOrder::Tso);
}

/// The measured forms stay direct while the register widening neighbors remain general.
#[test]
fn geekbench_avx2_vnni_kernel_forms_use_measured_subset_and_keep_neighbors_general() {
    let code = [
        0xc4, 0xe2, 0x7d, 0x21, 0xc2, // vpmovsxbd ymm0, xmm2
        0xc4, 0xe2, 0x7d, 0x25, 0x18, // vpmovsxdq ymm3, m128 [rax]
        0xc4, 0xe2, 0x7d, 0x25, 0xdb, // vpmovsxdq ymm3, xmm3 (outside admission)
        0xc4, 0xe2, 0x4d, 0x40, 0xe7, // vpmulld ymm4, ymm6, ymm7
        0xc4, 0xe2, 0x4d, 0x28, 0xc2, // vpmuldq ymm0, ymm6, ymm2
        0xc4, 0xe2, 0x4d, 0x47, 0xc2, // vpsllvd ymm0, ymm6, ymm2
        0xc4, 0x62, 0x7d, 0x58, 0xe0, // vpbroadcastd ymm12, xmm0
        0xc4, 0xe3, 0x75, 0x46, 0xca, 0x21, // vperm2i128 ymm1, ymm1, ymm2, 0x21
        0xc4, 0xe3, 0x5d, 0x38, 0xdd, 0x01, // vinserti128 ymm3, ymm4, xmm5, 1
        0xc4, 0xe2, 0x75, 0x51, 0xc2, // vpdpbusds ymm0, ymm1, ymm2
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x861);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = DATA + 0x1000;
        put(&machine.bus, DATA + 0x1000, &[0xff; 16]);
    };
    let (relaxed, tso) = Case::new("Geekbench AVX2/VNNI kernel fallback", 0x861, &prepare)
        .program(&code)
        .budget(10)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 8, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 2, "{:?}", outcome.stats);
    }
}

#[test]
fn measured_vex256_avx2_forms_execute_without_general_step() {
    let mut cases = Vec::new();
    for immediate in 0u8..=u8::MAX {
        cases.push((
            format!("VPERM2I128 imm={immediate:#04x}"),
            vec![0xc4, 0xe3, 0x75, 0x46, 0xca, immediate],
        ));
    }
    cases.extend([
        (
            "VINSERTI128 low".to_string(),
            vec![0xc4, 0xe3, 0x5d, 0x38, 0xdd, 0x00],
        ),
        (
            "VINSERTI128 high".to_string(),
            vec![0xc4, 0xe3, 0x5d, 0x38, 0xdd, 0x01],
        ),
        (
            "VPMULDQ signed even dwords".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x28, 0xc2],
        ),
        (
            "VPSLLVD full unsigned counts".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x47, 0xc2],
        ),
        (
            "VPMOVSXDQ unaligned m128".to_string(),
            vec![0xc4, 0xe2, 0x7d, 0x25, 0x18],
        ),
        (
            "VPMULDQ destination aliases src1".to_string(),
            vec![0xc4, 0xe2, 0x0d, 0x28, 0xf2],
        ),
        (
            "VPMULDQ destination aliases src2".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x28, 0xd2],
        ),
        (
            "VINSERTI128 destination aliases src1".to_string(),
            vec![0xc4, 0xe3, 0x25, 0x38, 0xdd, 1],
        ),
        (
            "VINSERTI128 destination aliases src2".to_string(),
            vec![0xc4, 0xe3, 0x5d, 0x38, 0xed, 1],
        ),
        (
            "VPERM2I128 destination aliases src2".to_string(),
            vec![0xc4, 0xe3, 0x75, 0x46, 0xd2, 0x21],
        ),
        (
            "VPSLLVD destination aliases src1".to_string(),
            vec![0xc4, 0xe2, 0x0d, 0x47, 0xf2],
        ),
        (
            "VPSLLVD destination aliases src2".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x47, 0xd2],
        ),
        (
            "VPMULLD wide modulo".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x40, 0xc2],
        ),
        (
            "VPMULLD destination aliases src1".to_string(),
            vec![0xc4, 0xe2, 0x7d, 0x40, 0xc2],
        ),
        (
            "VPMULLD destination aliases src2".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x40, 0xc0],
        ),
        (
            "VPMULLD exact unaligned m256".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x40, 0x00],
        ),
        (
            "VPMULLD m256 destination aliases src1".to_string(),
            vec![0xc4, 0xe2, 0x4d, 0x40, 0x30],
        ),
        (
            "VPMULLD address override m256".to_string(),
            vec![0x67, 0xc4, 0xe2, 0x4d, 0x40, 0x00],
        ),
        (
            "VPMOVSXBD exact unaligned m64".to_string(),
            vec![0xc4, 0xe2, 0x7d, 0x21, 0x00],
        ),
        (
            "VPBROADCASTD register".to_string(),
            vec![0xc4, 0x62, 0x7d, 0x58, 0xe0],
        ),
        (
            "VPBROADCASTD destination aliases source".to_string(),
            vec![0xc4, 0xe2, 0x7d, 0x58, 0xc0],
        ),
    ]);
    for (index, (name, code)) in cases.into_iter().enumerate() {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(0xa730 + index as u64);
            machine.state.xcr0 = Some(0b110);
            machine.state.gpr[Register::Rax as usize] = DATA + 0x1003;
            let fp = &mut machine.fp.as_mut().unwrap().sse;
            for reg in 0..16 {
                for lane in 0..4 {
                    let value = ((reg as u32) << 24) | ((lane as u32) << 16) | 0x807f_0102;
                    fp.xmm[reg][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
                    let high = value.rotate_left(11);
                    fp.ymm_hi[reg][lane * 4..lane * 4 + 4].copy_from_slice(&high.to_le_bytes());
                }
            }
            // VPMULDQ observes signed even dwords from both source operands.
            for (reg, low, high) in [(6, i32::MIN, -3), (2, -2, i32::MAX)] {
                fp.xmm[reg][..4].copy_from_slice(&low.to_le_bytes());
                fp.xmm[reg][8..12].copy_from_slice(&high.to_le_bytes());
                fp.ymm_hi[reg][..4].copy_from_slice(&high.to_le_bytes());
                fp.ymm_hi[reg][8..12].copy_from_slice(&low.to_le_bytes());
            }
            // Shift counts exercise 0, 31 and unsigned values with bit 31 set.
            for (lane, count) in [32u32, 33, 0x100, 0x8000_0000].into_iter().enumerate() {
                fp.xmm[2][lane * 4..lane * 4 + 4].copy_from_slice(&count.to_le_bytes());
            }
            for (lane, count) in [0u32, 31, 0xffff_ffff, 0].into_iter().enumerate() {
                fp.ymm_hi[2][lane * 4..lane * 4 + 4].copy_from_slice(&count.to_le_bytes());
            }
            if name.contains("VPMULDQ") {
                fp.xmm[2][..4].copy_from_slice(&(-2i32).to_le_bytes());
                fp.xmm[2][8..12].copy_from_slice(&i32::MAX.to_le_bytes());
                fp.ymm_hi[2][..4].copy_from_slice(&i32::MIN.to_le_bytes());
                fp.ymm_hi[2][8..12].copy_from_slice(&3i32.to_le_bytes());
            }
            put(
                &machine.bus,
                DATA + 0x1003,
                &[
                    0x80, 0xff, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x7f, 0, 0, 0, 3, 4, 5, 6, 7, 8, 9,
                    10, 11, 12, 13, 14, 15, 16, 17, 18,
                ],
            );
        };
        let (relaxed, tso) = Case::new(name.clone(), 0xa730 + index as u64, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.stats.retired, 1, "{}: {:?}", name, outcome.stats);
            assert_eq!(
                outcome.stats.general_steps, 0,
                "{}: {:?}",
                name, outcome.stats
            );
        }
    }
}

#[test]
fn measured_vex256_avx2_forms_keep_xcr0_before_ts_gate() {
    let forms: [(&str, &[u8]); 9] = [
        ("VPERM2I128", &[0xc4, 0xe3, 0x75, 0x46, 0xca, 0x21]),
        ("VINSERTI128", &[0xc4, 0xe3, 0x5d, 0x38, 0xdd, 1]),
        ("VPMULDQ", &[0xc4, 0xe2, 0x4d, 0x28, 0xc2]),
        ("VPSLLVD", &[0xc4, 0xe2, 0x4d, 0x47, 0xc2]),
        ("VPMOVSXDQ m128", &[0xc4, 0xe2, 0x7d, 0x25, 0x18]),
        ("VPMULLD register", &[0xc4, 0xe2, 0x4d, 0x40, 0xc2]),
        ("VPMULLD m256", &[0xc4, 0xe2, 0x4d, 0x40, 0x00]),
        ("VPMOVSXBD m64", &[0xc4, 0xe2, 0x7d, 0x21, 0x00]),
        ("VPBROADCASTD register", &[0xc4, 0x62, 0x7d, 0x58, 0xe0]),
    ];
    for (form_index, (name, bytes)) in forms.into_iter().enumerate() {
        for (xcr0, vector) in [(1, 6), (6, 7)] {
            let code = bytes.to_vec();
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(0xa740 + form_index as u64);
                machine.idt();
                machine.state.xcr0 = Some(xcr0);
                machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | (1 << 3));
                machine.state.gpr[Register::Rax as usize] = DATA + 0x1000;
                let handler = CODE + 0x200;
                let mut gate = [0u8; 16];
                gate[..2].copy_from_slice(&(handler as u16).to_le_bytes());
                gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
                gate[5] = 0x8e;
                gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
                gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
                put(&machine.bus, IDT + vector * 16, &gate);
                put(&machine.bus, handler, &[0xf4]);
            };
            let (relaxed, tso) = Case::new(name, 0xa740 + form_index as u64, &prepare)
                .program(&code)
                .budget(8)
                .calls(1)
                .fresh()
                .check_both_orders();
            for outcome in [&relaxed, &tso] {
                assert_eq!(outcome.report.exit, "Run(Halted)", "{name} xcr0={xcr0}");
                assert_eq!(outcome.report.delivered.0, 1, "{name} xcr0={xcr0}");
                assert_eq!(outcome.reference_rip, CODE + 0x201, "{name} xcr0={xcr0}");
                assert_eq!(outcome.stats.retired, 0, "{name} xcr0={xcr0}");
            }
        }
    }
}

#[test]
fn measured_vex256_avx2_warm_block_rechecks_osxsave_and_xcr0() {
    let code = [0xc4, 0xe3, 0x75, 0x46, 0xca, 0x21]; // vperm2i128 ymm1, ymm1, ymm2, 0x21
    for (missing_osxsave, xcr0) in [(true, 6), (false, 1)] {
        for order in [
            crate::turbo::MemoryOrder::Relaxed,
            crate::turbo::MemoryOrder::Tso,
        ] {
            let mut machine = Machine::new(0xa748);
            machine.code(CODE, &code);
            machine.sse(0xa748);
            machine.state.xcr0 = Some(6);
            let mut engine = Engine::fresh(&machine, order);
            let warm = run_turbo(&mut machine, engine.get(), 1);
            assert_eq!(warm.instructions_executed, 1);
            assert_eq!(engine.get().stats.retired, 1);
            assert_eq!(engine.get().stats.general_steps, 0);
            assert!(engine.get().stats.compiled_blocks > 0);

            machine.state.rip = CODE;
            machine.state.xcr0 = Some(xcr0);
            machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | (1 << 3));
            if missing_osxsave {
                machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 & !(1 << 18));
            }
            machine.idt();
            let handler = CODE + 0x200;
            let mut gate = [0u8; 16];
            gate[..2].copy_from_slice(&(handler as u16).to_le_bytes());
            gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
            gate[5] = 0x8e;
            gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
            gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
            put(&machine.bus, IDT + 6 * 16, &gate);
            put(&machine.bus, handler, &[0xf4]);
            engine.get().stats = crate::turbo::TurboStats::default();
            let gated = run_turbo(&mut machine, engine.get(), 8);
            assert!(format!("{:?}", gated.exit).contains("Halted"));
            assert_eq!(gated.delivered_exceptions, 1);
            assert_eq!(machine.state.rip, handler + 1);
            assert_eq!(engine.get().stats.retired, 0);
            assert_eq!(
                engine.get().stats.compiled_blocks,
                0,
                "warm block should be reused"
            );
        }
    }
}

#[test]
fn measured_gemm_avx2_bytes_execute_directly_at_the_observed_kernel_sites() {
    // Exact instruction bytes from kernel-j.asm at 0x546c10..0x546c5c.
    let code = [
        0xc4, 0xe2, 0x7d, 0x25, 0x1c, 0x8a, // vpmovsxdq ymm3, [rdx+rcx*4]
        0xc4, 0xe2, 0x7d, 0x25, 0x64, 0x8a, 0x10, // vpmovsxdq ymm4, [rdx+rcx*4+0x10]
        0xc4, 0xc2, 0x7d, 0x25, 0x2c, 0x8f, // vpmovsxdq ymm5, [r15+rcx*4]
        0xc4, 0xe2, 0x55, 0x28, 0xdb, // vpmuldq ymm3, ymm5, ymm3
        0xc4, 0xc2, 0x7d, 0x25, 0x6c, 0x8f, 0x10, // vpmovsxdq ymm5, [r15+rcx*4+0x10]
        0xc4, 0xe2, 0x55, 0x28, 0xe4, // vpmuldq ymm4, ymm5, ymm4
        0xc4, 0xe3, 0x65, 0x46, 0xec, 0x31, // vperm2i128 ymm5, ymm3, ymm4, 0x31
        0xc4, 0xe3, 0x65, 0x38, 0xdc, 0x01, // vinserti128 ymm3, ymm3, xmm4, 1
        0xc4, 0xe2, 0x6d, 0x47, 0xe6, // vpsllvd ymm4, ymm2, ymm6
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa74a);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rdx as usize] = DATA + 0x1000;
        machine.state.gpr[Register::Rcx as usize] = 1;
        machine.state.gpr[Register::R15 as usize] = DATA + 0x1100;
        for address in [DATA + 0x1004, DATA + 0x1014, DATA + 0x1104, DATA + 0x1114] {
            put(
                &machine.bus,
                address,
                &[
                    0x80, 0xff, 0xff, 0x7f, 0, 0, 0, 0x80, 7, 0, 0, 0, 0xff, 0xff, 0xff, 0xff,
                ],
            );
        }
        let fp = &mut machine.fp.as_mut().unwrap().sse;
        fp.xmm[1] = [0x31; 16];
        fp.ymm_hi[1] = [0x32; 16];
        fp.xmm[2] = [0x42; 16];
        fp.ymm_hi[2] = [0x43; 16];
        for (lane, count) in [0u32, 31, 0x100, 0x8000_0000].into_iter().enumerate() {
            fp.xmm[6][lane * 4..lane * 4 + 4].copy_from_slice(&count.to_le_bytes());
            fp.ymm_hi[6][lane * 4..lane * 4 + 4].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        }
    };
    let (relaxed, tso) = Case::new("measured GEMM exact VEX bytes", 0xa74a, &prepare)
        .program(&code)
        .budget(9)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 9, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
    }
}

#[test]
fn selected_observed_avx2_sites_execute_exact_bytes_in_one_block() {
    // These four exact kernel sites are combined into one block; they were not
    // adjacent in the observed function.
    let code = [
        0xc4, 0x82, 0x7d, 0x21, 0x64, 0x1a, 0xe8, // vpmovsxbd ymm4, [r10+r11-0x18]
        0xc4, 0x62, 0x7d, 0x58, 0xe0, // vpbroadcastd ymm12, xmm0
        0xc4, 0xe2, 0x75, 0x40, 0xdb, // vpmulld ymm3, ymm1, ymm3
        0xc4, 0xe2, 0x1d, 0x40, 0x3c, 0x8b, // vpmulld ymm7, ymm12, [rbx+rcx*4]
    ];
    let movsx_address = DATA + 0x1009;
    let mul_address = DATA + 0x110c;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa757);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::R10 as usize] = DATA + 0x1000;
        machine.state.gpr[Register::R11 as usize] = 0x21;
        machine.state.gpr[Register::Rbx as usize] = DATA + 0x1100;
        machine.state.gpr[Register::Rcx as usize] = 3;
        put(
            &machine.bus,
            movsx_address,
            &[0x80, 0x7f, 0xff, 1, 0xfe, 2, 0, 0x40],
        );
        put(
            &machine.bus,
            mul_address,
            &[
                2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, 6, 0, 0, 0, 7, 0, 0, 0, 8, 0, 0, 0,
                9, 0, 0, 0,
            ],
        );
        let fp = &mut machine.fp.as_mut().unwrap().sse;
        fp.xmm[0][..4].copy_from_slice(&3u32.to_le_bytes());
        for (lane, value) in [2u32, 3, 4, 5].into_iter().enumerate() {
            fp.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (lane, value) in [6u32, 7, 8, 9].into_iter().enumerate() {
            fp.ymm_hi[1][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (lane, value) in [10u32, 11, 12, 13].into_iter().enumerate() {
            fp.xmm[3][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (lane, value) in [20u32, 21, 22, 23].into_iter().enumerate() {
            fp.ymm_hi[3][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    };
    let (relaxed, tso) = Case::new("selected observed AVX2 sites", 0xa757, &prepare)
        .program(&code)
        .budget(4)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.retired, 4, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        assert_eq!(outcome.reference_rip, CODE + 23);
        assert_eq!(outcome.state.rip, CODE + 23);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(
            fp.xmm[4],
            [
                0x80, 0xff, 0xff, 0xff, 0x7f, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0
            ]
        );
        assert_eq!(
            fp.ymm_hi[4],
            [
                0xfe, 0xff, 0xff, 0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0x40, 0, 0, 0
            ]
        );
        assert_eq!(
            fp.xmm[3],
            [20, 0, 0, 0, 33, 0, 0, 0, 48, 0, 0, 0, 65, 0, 0, 0]
        );
        assert_eq!(
            fp.ymm_hi[3],
            [120, 0, 0, 0, 147, 0, 0, 0, 176, 0, 0, 0, 207, 0, 0, 0]
        );
        assert_eq!(
            fp.xmm[7],
            [6, 0, 0, 0, 9, 0, 0, 0, 12, 0, 0, 0, 15, 0, 0, 0]
        );
        assert_eq!(
            fp.ymm_hi[7],
            [18, 0, 0, 0, 21, 0, 0, 0, 24, 0, 0, 0, 27, 0, 0, 0]
        );
    }
}

#[test]
fn vpmovsxdq_m128_cross_page_fault_preserves_ymm_destination() {
    let code = [0xc4, 0xe2, 0x7d, 0x25, 0x18]; // vpmovsxdq ymm3, [rax]
    let address = DATA + 0xff8;
    let missing_page = DATA + 0x1000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa73f);
        machine.idt();
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = address;
        machine.fp.as_mut().unwrap().sse.xmm[3] = [0x93; 16];
        machine.fp.as_mut().unwrap().sse.ymm_hi[3] = [0x94; 16];
        put_qword(&machine.bus, PT_A + (missing_page >> 12) * 8, 0);
        put(&machine.bus, address, &[0x5a; 8]);
    };
    let (relaxed, tso) = Case::new("VPMOVSXDQ m128 second page fault", 0xa73f, &prepare)
        .program(&code)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(delivered_page_fault(outcome), (0, CODE, Some(missing_page)));
        assert_eq!(outcome.stats.retired, 0, "{:?}", outcome.stats);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(fp.xmm[3], [0x93; 16]);
        assert_eq!(fp.ymm_hi[3], [0x94; 16]);
    }
}

#[test]
fn vpmovsxdq_m128_warm_single_page_tlb_checks_crossing_and_translation() {
    let code = [
        0xc4, 0xe3, 0x65, 0x46, 0xdb,
        0x00, // vperm2i128 ymm3, ymm3, ymm3, 0 (dirty destination)
        0x8b, 0x08, // mov ecx, [rax] (warm the first page in the TLB)
        0x48, 0x83, 0xc0, 0x08, // add rax, 8 -> DATA+0xff8
        0xc4, 0xe2, 0x7d, 0x25, 0x18, // vpmovsxdq ymm3, [rax]
    ];
    let first_address = DATA + 0xff0;
    let second_linear_page = DATA + 0x1000;
    let nonadjacent_physical_page = DATA + 0x6000;
    let fault_prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa750);
        machine.idt();
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = first_address;
        machine.fp.as_mut().unwrap().sse.xmm[3] = [0x91; 16];
        machine.fp.as_mut().unwrap().sse.ymm_hi[3] = [0x92; 16];
        put(
            &machine.bus,
            first_address + 8,
            &[0x80, 0xff, 0xff, 0x7f, 0xaa, 0xbb, 0xcc, 0xdd],
        );
        put_qword(&machine.bus, PT_A + (second_linear_page >> 12) * 8, 0);
    };
    let (relaxed, tso) = Case::new(
        "VPMOVSXDQ warm TLB missing second page",
        0xa750,
        &fault_prepare,
    )
    .program(&code)
    .budget(8)
    .calls(1)
    .fresh()
    .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(
            delivered_page_fault(outcome),
            (0, CODE + 12, Some(second_linear_page))
        );
        assert_eq!(outcome.state.gpr[Register::Rax as usize], DATA + 0xff8);
        assert_eq!(outcome.stats.retired, 3, "{:?}", outcome.stats);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(fp.xmm[3], [0x91; 16]);
        assert_eq!(fp.ymm_hi[3], [0x91; 16]);
    }

    let translated_prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa751);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = first_address;
        put(
            &machine.bus,
            first_address + 8,
            &[0x80, 0xff, 0xff, 0x7f, 1, 0, 0, 0],
        );
        put(
            &machine.bus,
            nonadjacent_physical_page,
            &[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0],
        );
        put_qword(
            &machine.bus,
            PT_A + (second_linear_page >> 12) * 8,
            nonadjacent_physical_page | 3,
        );
    };
    let (relaxed, tso) = Case::new(
        "VPMOVSXDQ warm TLB nonadjacent page",
        0xa751,
        &translated_prepare,
    )
    .program(&code)
    .budget(4)
    .calls(1)
    .fresh()
    .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 3, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.state.gpr[Register::Rax as usize], DATA + 0xff8);
        assert_eq!(outcome.reference_rip, CODE + code.len() as u64);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(
            fp.xmm[3],
            [
                0x80, 0xff, 0xff, 0x7f, 0, 0, 0, 0, // 0x000000007fffff80
                1, 0, 0, 0, 0, 0, 0, 0, // 1
            ]
        );
        assert_eq!(
            fp.ymm_hi[3],
            [
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, // -1
                0, 0, 0, 0, 0, 0, 0, 0, // 0
            ]
        );
    }
}

#[test]
fn vpmulld_m256_warm_tlb_crossing_and_nonadjacent_translation_stay_exact() {
    let code = [
        0x8b, 0x08, // mov ecx, [rax] (warm first page)
        0x48, 0x83, 0xc0, 0x08, // add rax, 8
        0xc4, 0xe2, 0x4d, 0x40, 0x00, // vpmulld ymm0, ymm6, [rax]
    ];
    let start = DATA + 0xff0;
    let second_linear_page = DATA + 0x1000;
    let nonadjacent_physical_page = DATA + 0x6000;
    let fault_prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa752);
        machine.idt();
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = start;
        machine.fp.as_mut().unwrap().sse.xmm[0] = [0x91; 16];
        machine.fp.as_mut().unwrap().sse.ymm_hi[0] = [0x92; 16];
        put(&machine.bus, start, &[0; 16]);
        put_qword(&machine.bus, PT_A + (second_linear_page >> 12) * 8, 0);
    };
    let (relaxed, tso) = Case::new(
        "VPMULLD warm TLB missing second page",
        0xa752,
        &fault_prepare,
    )
    .program(&code)
    .budget(8)
    .calls(1)
    .fresh()
    .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(
            delivered_page_fault(outcome),
            (0, CODE + 6, Some(second_linear_page))
        );
        assert_eq!(outcome.stats.retired, 2, "{:?}", outcome.stats);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(fp.xmm[0], [0x91; 16]);
        assert_eq!(fp.ymm_hi[0], [0x92; 16]);
    }

    let translated_prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa753);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = start;
        put(&machine.bus, start, &[1; 16]);
        put(&machine.bus, nonadjacent_physical_page, &[2; 24]);
        put_qword(
            &machine.bus,
            PT_A + (second_linear_page >> 12) * 8,
            nonadjacent_physical_page | 3,
        );
        let fp = &mut machine.fp.as_mut().unwrap().sse;
        fp.xmm[6] = [3; 16];
        fp.ymm_hi[6] = [4; 16];
    };
    let (relaxed, tso) = Case::new(
        "VPMULLD nonadjacent second page",
        0xa753,
        &translated_prepare,
    )
    .program(&code)
    .budget(3)
    .calls(1)
    .fresh()
    .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.reference_rip, CODE + 11);
        assert_eq!(outcome.state.rip, CODE + 11);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(&fp.xmm[0][..8], &[3, 6, 9, 12, 3, 6, 9, 12]);
        assert_eq!(&fp.xmm[0][8..], &[6, 12, 18, 24, 6, 12, 18, 24]);
        assert_eq!(
            fp.ymm_hi[0],
            [8, 16, 24, 32, 8, 16, 24, 32, 8, 16, 24, 32, 8, 16, 24, 32]
        );
    }
}

#[test]
fn vpmulld_memory_destination_aliases_dirty_src1() {
    let code = [
        0xc4, 0xe2, 0x4d, 0x40, 0xf7, // vpmulld ymm6, ymm6, ymm7
        0xc4, 0xe2, 0x4d, 0x40, 0x30, // vpmulld ymm6, ymm6, [rax]
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa755);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = DATA + 0x1003;
        put(&machine.bus, DATA + 0x1003, &[2; 32]);
        let fp = &mut machine.fp.as_mut().unwrap().sse;
        fp.xmm[6] = [3; 16];
        fp.ymm_hi[6] = [4; 16];
        fp.xmm[7] = [5; 16];
        fp.ymm_hi[7] = [6; 16];
    };
    let (relaxed, tso) = Case::new("VPMULLD memory dst aliases dirty src1", 0xa755, &prepare)
        .program(&code)
        .budget(2)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 2, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        assert_eq!(outcome.reference_rip, CODE + 10);
    }
}

#[test]
fn vpmovsxbd_m64_warm_tlb_crossing_fault_preserves_destination() {
    let code = [
        0x8b, 0x08, // mov ecx, [rax] (warm first page)
        0x48, 0x83, 0xc0, 0x0c, // add rax, 12 -> DATA+0xffc
        0xc4, 0xe2, 0x7d, 0x21, 0x00, // vpmovsxbd ymm0, [rax]
    ];
    let start = DATA + 0xff0;
    let second_linear_page = DATA + 0x1000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa754);
        machine.idt();
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = start;
        machine.fp.as_mut().unwrap().sse.xmm[0] = [0x91; 16];
        machine.fp.as_mut().unwrap().sse.ymm_hi[0] = [0x92; 16];
        put(&machine.bus, start, &[0; 16]);
        put_qword(&machine.bus, PT_A + (second_linear_page >> 12) * 8, 0);
    };
    let (relaxed, tso) = Case::new("VPMOVSXBD warm TLB second page fault", 0xa754, &prepare)
        .program(&code)
        .budget(8)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(
            delivered_page_fault(outcome),
            (0, CODE + 6, Some(second_linear_page))
        );
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(fp.xmm[0], [0x91; 16]);
        assert_eq!(fp.ymm_hi[0], [0x92; 16]);
    }
}

#[test]
fn vpmovsxbd_m64_warm_tlb_nonadjacent_page_executes_exact_bytes() {
    let code = [
        0x8b, 0x08, // mov ecx, [rax] (warm first page)
        0x48, 0x83, 0xc0, 0x0c, // add rax, 12 -> DATA+0xffc
        0xc4, 0xe2, 0x7d, 0x21, 0x00, // vpmovsxbd ymm0, [rax]
    ];
    let start = DATA + 0xff0;
    let second_linear_page = DATA + 0x1000;
    let nonadjacent_physical_page = DATA + 0x6000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xa756);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[Register::Rax as usize] = start;
        put(&machine.bus, start, &[0; 16]);
        put(&machine.bus, start + 12, &[0x80, 0x7f, 0xff, 1]);
        put(&machine.bus, nonadjacent_physical_page, &[2, 0xfe, 0x80, 0]);
        put_qword(
            &machine.bus,
            PT_A + (second_linear_page >> 12) * 8,
            nonadjacent_physical_page | 3,
        );
    };
    let (relaxed, tso) = Case::new("VPMOVSXBD m64 nonadjacent second page", 0xa756, &prepare)
        .program(&code)
        .budget(3)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 3, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        assert!(outcome.stats.cross_page_accesses > 0, "{:?}", outcome.stats);
        assert_eq!(outcome.reference_rip, CODE + 11);
        assert_eq!(outcome.state.rip, CODE + 11);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(
            fp.xmm[0],
            [
                0x80, 0xff, 0xff, 0xff, 0x7f, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0
            ]
        );
        assert_eq!(
            fp.ymm_hi[0],
            [
                2, 0, 0, 0, 0xfe, 0xff, 0xff, 0xff, 0x80, 0xff, 0xff, 0xff, 0, 0, 0, 0
            ]
        );
    }
}

#[test]
fn vpdpbusds_xmm_and_memory_ymm_keep_general_fallback() {
    for (name, code, memory_source) in [
        (
            "XMM register form",
            &[0xc4, 0xe2, 0x71, 0x51, 0xc2][..],
            false,
        ),
        ("YMM m256 form", &[0xc4, 0xe2, 0x75, 0x51, 0x00][..], true),
    ] {
        let bytes = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &bytes);
            machine.sse(0x51c0);
            machine.state.xcr0 = Some(0b110);
            if memory_source {
                machine.state.gpr[Register::Rax as usize] = DATA;
                put(&machine.bus, DATA, &[0x7fu8; 32]);
            }
        };
        let (relaxed, tso) = Case::new(name, 0x51c0, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.stats.retired, 0, "{name}: {:?}", outcome.stats);
            assert_eq!(
                outcome.stats.general_steps, 1,
                "{name}: {:?}",
                outcome.stats
            );
        }
    }
}

#[test]
fn vex256_vpdpbusds_register_prototype_saturates_and_matches_step() {
    fn put_dwords(machine: &mut Machine, reg: usize, values: [i32; 8]) {
        let fp = &mut machine.fp.as_mut().unwrap().sse;
        for (i, value) in values.into_iter().enumerate() {
            let lane = if i < 4 {
                &mut fp.xmm[reg]
            } else {
                &mut fp.ymm_hi[reg]
            };
            lane[(i % 4) * 4..(i % 4) * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    fn get_dwords(machine: &Machine, reg: usize) -> [i32; 8] {
        std::array::from_fn(|i| {
            let fp = &machine.fp.as_ref().unwrap().sse;
            let lane = if i < 4 { &fp.xmm[reg] } else { &fp.ymm_hi[reg] };
            i32::from_le_bytes(lane[(i % 4) * 4..(i % 4) * 4 + 4].try_into().unwrap())
        })
    }

    let cases: [(&[u8], usize, usize, usize, bool); 4] = [
        (&[0xc4, 0x42, 0x1d, 0x51, 0xce], 9, 12, 14, true),
        (&[0xc4, 0x42, 0x15, 0x51, 0xcf], 9, 13, 15, false),
        (&[0xc4, 0xe2, 0x7d, 0x51, 0xc2], 0, 0, 2, true), // dst aliases src1
        (&[0xc4, 0xe2, 0x75, 0x51, 0xc0], 0, 1, 0, false), // dst aliases src2
    ];
    for (index, (code, dst, src1, src2, positive)) in cases.into_iter().enumerate() {
        let bytes = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &bytes);
            machine.sse(0x51d0 + index as u64);
            machine.state.xcr0 = Some(0b110);
            let initial = if positive {
                i32::MAX - 100
            } else {
                i32::MIN + 100
            };
            put_dwords(machine, dst, [initial; 8]);
            machine.fp.as_mut().unwrap().sse.xmm[src1] = [0xff; 16];
            machine.fp.as_mut().unwrap().sse.ymm_hi[src1] = [0xff; 16];
            machine.fp.as_mut().unwrap().sse.xmm[src2] =
                if positive { [0x7f; 16] } else { [0x80; 16] };
            machine.fp.as_mut().unwrap().sse.ymm_hi[src2] =
                if positive { [0x7f; 16] } else { [0x80; 16] };
        };
        let (relaxed, tso) = Case::new(
            "VEX VPDPBUSDS register prototype",
            0x51d0 + index as u64,
            &prepare,
        )
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.stats.retired, 1, "{:?}", outcome.stats);
            assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
            if index < 2 {
                let expected = if positive { i32::MAX } else { i32::MIN };
                assert_eq!(get_dwords(&outcome.turbo, dst), [expected; 8]);
            }
        }
    }

    // Mixed lanes include an unsaturated result and a near-MAX compensated dot:
    // the first two positive products alone cross i32::MAX, but the full four-byte
    // sum is negative and must be added before the single final saturation.
    let code = [0xc4, 0x42, 0x1d, 0x51, 0xce];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x51d3);
        machine.state.xcr0 = Some(0b110);
        put_dwords(
            machine,
            9,
            [
                i32::MAX - 100,
                33,
                i32::MIN + 100,
                -44,
                77,
                -99,
                i32::MAX - 3,
                i32::MIN + 4,
            ],
        );
        machine.fp.as_mut().unwrap().sse.xmm[12] = [0xff; 16];
        machine.fp.as_mut().unwrap().sse.ymm_hi[12] = [0xff; 16];
        let signed = [
            127, 127, 0x80, 0x80, 1, 2, 3, 4, 0x80, 0x80, 0x80, 0x80, 0x7f, 0x7f, 0x7f, 0x7f, 0x80,
            0x80, 0x80, 0x80, 0x7f, 0x7f, 0x7f, 0x7f, 1, 2, 3, 4, 0x80, 0x80, 0x80, 0x80,
        ];
        machine.fp.as_mut().unwrap().sse.xmm[14].copy_from_slice(&signed[..16]);
        machine.fp.as_mut().unwrap().sse.ymm_hi[14].copy_from_slice(&signed[16..]);
    };
    let (relaxed, tso) = Case::new("VEX VPDPBUSDS mixed dot lanes", 0x51d3, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check_both_orders();
    let expected = [
        i32::MAX - 610,
        2_583,
        i32::MIN,
        129_496,
        77 - 130_560,
        -99 + 129_540,
        i32::MAX,
        i32::MIN,
    ];
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
        assert_eq!(get_dwords(&outcome.turbo, 9), expected);
    }

    // The same direct VEX shape must still raise #NM when CR0.TS is set.
    let code = [0xc4, 0x42, 0x1d, 0x51, 0xce, 0xf4];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x51d4);
        machine.idt();
        let handler = CODE + 0x300;
        let mut gate = [0u8; 16];
        gate[..2].copy_from_slice(&(handler as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
        gate[5] = 0x8e;
        gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
        gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
        put(&machine.bus, IDT + 7 * 16, &gate);
        put(&machine.bus, handler, &[0xf4]);
        machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | (1 << 3));
        machine.state.xcr0 = Some(0b110);
    };
    let (relaxed, tso) = Case::new("VEX VPDPBUSDS TS gate", 0x51d4, &prepare)
        .program(&code)
        .budget(2)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 0, "{:?}", outcome.stats);
        assert!(outcome.stats.general_steps >= 1, "{:?}", outcome.stats);
    }

    // XCR0 rejection precedes TS for VEX forms just as it does in step().
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x51d5);
        machine.idt();
        let handler = CODE + 0x200;
        let mut gate = [0u8; 16];
        gate[..2].copy_from_slice(&(handler as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
        gate[5] = 0x8e;
        gate[6..8].copy_from_slice(&((handler >> 16) as u16).to_le_bytes());
        gate[8..12].copy_from_slice(&((handler >> 32) as u32).to_le_bytes());
        put(&machine.bus, IDT + 6 * 16, &gate);
        put(&machine.bus, handler, &[0xf4]);
        machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | (1 << 3));
        machine.state.xcr0 = Some(1);
    };
    let (relaxed, tso) = Case::new("VEX VPDPBUSDS XCR0 before TS", 0x51d5, &prepare)
        .program(&code)
        .budget(2)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.stats.retired, 0, "{:?}", outcome.stats);
        assert!(outcome.stats.general_steps >= 1, "{:?}", outcome.stats);
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_vpdpbusds_saturation_budget_cold_and_warm() {
    let _restore = PackedHostFpRestore::capture();
    let code = [
        0x0f, 0x58, 0xe5, // ADDPS xmm4,xmm5 opens deferred FPSR
        0xc4, 0xe2, 0x75, 0x51, 0xc2, // VPDPBUSDS ymm0,ymm1,ymm2
        0x0f, 0x58, 0xe5, // ADDPS opens a fresh deferred slot
        0xf4,
    ];
    for order in [
        crate::turbo::MemoryOrder::Relaxed,
        crate::turbo::MemoryOrder::Tso,
    ] {
        for host_seed in [0u64, 1 << 27] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(0x51f0 + host_seed);
                machine.fp_sse_declared = true;
                machine.state.xcr0 = Some(0b110);
                let fp = &mut machine.fp.as_mut().unwrap().sse;
                fp.mxcsr = 0x1fa0; // guest PE is already sticky
                fp.xmm[4] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                fp.xmm[5] = 0x3440_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                fp.xmm[0] = (i32::MAX - 10).to_le_bytes().repeat(4).try_into().unwrap();
                fp.ymm_hi[0] = fp.xmm[0];
                for (reg, value) in [(1, [0xff; 16]), (2, [0x7f; 16])] {
                    fp.xmm[reg] = value;
                    fp.ymm_hi[reg] = value;
                }
            };
            let mut reference = Machine::new(0x51f0 + host_seed);
            let mut turbo = Machine::new(0x51f0 + host_seed);
            prepare(&mut reference);
            prepare(&mut turbo);
            let initial_state = turbo.state.clone();
            let initial_fp = turbo.fp.clone();
            let initial_defined = turbo.defined;
            let mut engine = Engine::fresh(&turbo, order);
            for phase in 0..2 {
                reference.state = initial_state.clone();
                reference.fp = initial_fp.clone();
                reference.defined = initial_defined;
                turbo.state = initial_state.clone();
                turbo.fp = initial_fp.clone();
                turbo.defined = initial_defined;
                engine.get().stats = crate::turbo::TurboStats::default();
                let left = run_reference(&mut reference, 3);
                packed_pair_host_state(host_seed, true);
                let right = run_turbo(&mut turbo, engine.get(), 3);
                packed_pair_host_state(host_seed | (1 << 27), false);
                assert_eq!(engine.get().ctx.deferred_fpsr, 0);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "{order:?} seed={host_seed:#x} phase={phase}"
                );
                assert_eq!(engine.get().stats.retired, 3);
                assert_eq!(engine.get().stats.general_steps, 0);
                assert_eq!(turbo.fp.as_ref().unwrap().sse.mxcsr & 0x20, 0x20);
                if phase == 0 {
                    assert!(engine.get().stats.compiled_blocks > 0);
                } else {
                    assert_eq!(engine.get().stats.compiled_blocks, 0);
                }
            }
        }
    }
}

#[test]
fn aes_forms_match_the_general_step() {
    check_templates(&["aes", "aesimc"], 12);
    check_templates_at_order(
        &["aes", "aesimc"],
        6,
        &[],
        false,
        crate::turbo::MemoryOrder::Tso,
    );
    check_templates(&["aes_slow"], 8);
}

#[test]
fn pclmul_forms_match_the_general_step() {
    check_templates(&["pclmul"], 12);
    check_templates_at_order(&["pclmul"], 6, &[], false, crate::turbo::MemoryOrder::Tso);
}

/// TURBO_NEON_DIRECT N2: FMA3 in generated code against the general step (the harness
/// randomizes MXCSR within the admitted mask most of the time; NaN lanes bail to the
/// general step in both engines by construction).
#[test]
fn fma_forms_match_the_general_step() {
    // A product of two random bit patterns overflows or underflows a lane on most seeds,
    // so these variants (deterministic seeds) never commit on random data — their lanes
    // still compare through the general step, and the directed cases pin the committing
    // paths. (Precedent: the SQRT-memory slow variants of `sse_fp2`.)
    let slow = [
        "fma 60", "fma 65", "fma 70", "fma 71", "fma 96", "fma 99", "fma 141", "fma 145",
        "fma 153", "fma 154", "fma 157", "fma 166",
    ];
    check_templates_except(&["fma"], 8, &slow);
    check_templates_at_order(&["fma"], 8, &slow, false, crate::turbo::MemoryOrder::Tso);
}

// ---- shifts -----------------------------------------------------------------------------------

/// The shifts of `shift_any`: memory forms of every kind, width and count (by CL with counts 0,
/// 1, the width - 1, the width, the width + 1, 31 and random; by 1; by an immediate), with the
/// operand sometimes across a page, and SHLD/SHRD by CL; the flags they define read after them.
/// In both memory orders.
#[test]
fn shifts_of_memory_and_double_shifts_by_cl_match_the_general_step() {
    let slow = shift_any_slow();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_except(&["shift_any"], 6, &slow);
    check_templates_at_order(
        &["shift_any"],
        3,
        &slow,
        false,
        crate::turbo::MemoryOrder::Tso,
    );
}

/// Shifts of memory the engine leaves to the general step, each against it: a count of 0 on a
/// read-only page (the general step writes the operand back: `#PF`), a store into the code page
/// of the program (a watched page), and a narrow SHL by CL of 16 (the general step's, at run
/// time); then a shift of a page table window (watched).
#[test]
fn shifts_of_memory_the_engine_refuses_match_the_general_step() {
    let cases: [(&str, u64, &[u8], u8); 5] = [
        ("shl dword [ro], cl=0", READ_ONLY + 0x10, &[0xD3, 0x27], 0),
        ("rol byte [ro], 1", READ_ONLY + 0x10, &[0xD0, 0x07], 0),
        ("shr qword [code], cl", CODE + 0x800, &[0x48, 0xD3, 0x2F], 3),
        (
            "shl word [data], cl=16",
            DATA + 0x10,
            &[0x66, 0xD3, 0x27],
            16,
        ),
        (
            "sar dword [pt], 3",
            PT_WINDOW + 0x10,
            &[0xC1, 0x3F, 0x03],
            0,
        ),
    ];
    for (name, address, form, count) in cases {
        for user in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, address);
            asm.mov_imm32(RCX, 0x1200 | u32::from(count));
            asm.raw(form);
            asm.raw(&[0x0F, 0x92, 0xC2]); // setb dl
            asm.hlt();
            let program = asm.bytes;
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x5748));
                machine.idt();
            };
            let case = Case::new(format!("{name}, user {user}"), 1, &prepare).program(&program);
            if user { case.user() } else { case }.check_both_orders();
        }
    }
}

/// A shift of memory by CL with every budget, the operand across a page boundary, then SHRD by CL
/// into a pinned register and a 16-bit ROL by 8 of a register: in generated code (with no general
/// step but the final HLT), both memory orders.
#[test]
fn shifts_of_memory_with_every_budget_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, DATA + 0x2000 - 2);
    asm.mov_imm32(RCX, 0xFF05);
    asm.raw(&[0xD3, 0x27]); // shl dword [rdi], cl
    asm.raw(&[0x48, 0xD3, 0x0F]); // ror qword [rdi], cl
    asm.raw(&[0x66, 0xD1, 0x3F]); // sar word [rdi], 1
    asm.raw(&[0x48, 0x0F, 0xAD, 0xC3]); // shrd rbx, rax, cl
    asm.raw(&[0x66, 0xC1, 0xC0, 0x08]); // rol ax, 8
    asm.raw(&[0x0F, 0x92, 0xC2]); // setb dl
    asm.raw(&[0x0F, 0x90, 0xC6]); // seto dh
    asm.hlt();
    let program = asm.bytes;
    let (relaxed, tso) = every_budget("shifts of memory", &program, &|_| {});
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        assert!(outcome.stats.cross_page_accesses > 0, "{:?}", outcome.stats);
    }
}

// ---- 8- and 16-bit ADC/SBB ---------------------------------------------------------------------

/// 8- and 16-bit ADC and SBB whose narrow result is 0 with a carry in of 0 and of 1 (the bits
/// below the operand in `arith_flags` are ones or zeros then, and ZF comes from the narrow result
/// alone), of registers (AH and CH too, the `1A`/`1C` forms) and memory; the flags of each read
/// by PUSHFQ into R8..R15. With every budget, both memory orders, in generated code.
#[test]
fn narrow_adc_and_sbb_with_a_zero_result_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, DATA + 0x100);
    asm.raw(&[0xC7, 0x07, 0xFF, 0x00, 0x00, 0x00]); // mov dword [rdi], 0xff
    asm.raw(&[0x66, 0xC7, 0x47, 0x08, 0x01, 0x00]); // mov word [rdi+8], 1
    let cases: [(&[u8], u32, u32, bool); 8] = [
        (&[0x10, 0xC8], 0x80, 0x80, false),           // adc al, cl
        (&[0x10, 0xC8], 0xFF, 0x00, true),            // adc al, cl
        (&[0x66, 0x11, 0xC8], 0x8000, 0x8000, false), // adc ax, cx
        (&[0x1A, 0xC1], 0x01, 0x00, true),            // sbb al, cl
        (&[0x66, 0x19, 0xC8], 0x0001, 0x0000, true),  // sbb ax, cx
        (&[0x18, 0xEC], 0x0500, 0x0400, true),        // sbb ah, ch
        (&[0x80, 0x17, 0x00], 0, 0, true),            // adc byte [rdi], 0
        (&[0x66, 0x19, 0x4F, 0x08], 0, 0, true),      // sbb word [rdi+8], cx
    ];
    for (index, (form, a, b, carry)) in cases.iter().enumerate() {
        asm.mov_imm32(RAX, *a);
        asm.mov_imm32(RCX, *b);
        // CF: XOR EDX, EDX clears it, CMP EDX, 1 then sets it (CLC/STC are the general step's).
        asm.raw(&[0x31, 0xD2]);
        if *carry {
            asm.raw(&[0x83, 0xFA, 0x01]);
        }
        asm.raw(form);
        asm.raw(&[0x9C, 0x41, 0x58 + index as u8]); // pushfq; pop r8 + index
    }
    asm.raw(&[0x1C, 0x00]); // sbb al, 0 (CF of the last: 0)
    asm.hlt();
    let program = asm.bytes;
    let (relaxed, tso) = every_budget("narrow adc and sbb", &program, &|_| {});
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        for index in 0..8 {
            assert_ne!(
                outcome.state.gpr[R8 as usize + index] & 0x40,
                0,
                "ZF of case {index}"
            );
        }
    }
}

// ---- CALL with a segment override --------------------------------------------------------------

/// `2E E8 cd` and the other lone segment overrides of CALL (`26`, `36`, `3E`), which the general
/// step takes as `E8 cd`, each to a RET, with every budget: in generated code. (The decoder does
/// not give an FS or GS form.)
#[test]
fn calls_with_a_segment_override_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSP, STACK + 0x800);
    for prefix in [0x2Eu8, 0x26, 0x36, 0x3E] {
        // call +2 (onto the RET); the callee returns to the short JMP, which skips the RET.
        asm.raw(&[prefix, 0xE8, 0x02, 0x00, 0x00, 0x00]);
        asm.raw(&[0xEB, 0x01]); // jmp over the ret
        asm.raw(&[0xC3]); // ret
    }
    asm.hlt();
    let program = asm.bytes;
    let (relaxed, tso) = every_budget("calls with a segment override", &program, &|_| {});
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.state.gpr[RSP as usize], STACK + 0x800);
    }
}

// ---- PUSH m64 ---------------------------------------------------------------------------------

/// PUSH m64 of a data qword, of the slot at RSP itself (`push qword [rsp]`: RSP before the push),
/// of one across a page and RIP-relative, then POPs, with every budget: in generated code. Then
/// pushes the engine leaves to the general step: from an unmapped page, onto a read-only stack.
#[test]
fn push_of_memory_matches_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSP, STACK + 0x800);
    asm.mov_imm(RSI, DATA + 0x2000 - 4);
    asm.raw(&[0xFF, 0x36]); // push qword [rsi] (across a page)
    asm.raw(&[0xFF, 0x34, 0x24]); // push qword [rsp]
    asm.raw(&[0x41, 0xFF, 0x74, 0x24, 0x08]); // push qword [r12+8]
    asm.raw(&[0xFF, 0x35, 0x00, 0x01, 0x00, 0x00]); // push qword [rip+0x100]
    asm.raw(&[0x58, 0x5A, 0x41, 0x58, 0x41, 0x59]); // pop rax; pop rdx; pop r8; pop r9
    asm.hlt();
    let program = asm.bytes;
    let (relaxed, tso) = every_budget("push of memory", &program, &|machine: &mut Machine| {
        machine.state.gpr[R12 as usize] = DATA + 0x400;
    });
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
    for (name, source, stack) in [
        ("from unmapped", UNMAPPED + 8, STACK + 0x800),
        ("onto read-only", DATA + 0x10, READ_ONLY + 0x800),
        ("onto unmapped edge", DATA + 0x10, UNMAPPED + 4),
    ] {
        for user in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RSP, stack);
            asm.mov_imm(RSI, source);
            asm.raw(&[0xFF, 0x36]);
            asm.hlt();
            let program = asm.bytes;
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x5749));
                machine.idt();
            };
            let case =
                Case::new(format!("push {name}, user {user}"), 1, &prepare).program(&program);
            if user { case.user() } else { case }.check_both_orders();
        }
    }
}

/// Navigation 132111: a self-contained RDI chain and a conditional rel32 -264.
#[test]
fn navigation_waiter_chain_matches_general_at_cutpoints_and_high_alias() {
    let mut program = vec![0x90; 224];
    program[0] = 0xf4; // target of the taken rel32 branch
    program.extend_from_slice(&[
        0x48, 0x8b, 0x87, 0xa8, 0, 0, 0, // mov rax,[rdi+0xa8]
        0x4c, 0x8b, 0x70, 0x40, // mov r14,[rax+0x40]
        0x48, 0x8b, 0x87, 0xa8, 0, 0, 0, // repeat the pointer loads
        0x4c, 0x8b, 0x70, 0x40, 0x4d, 0x85, 0xf6, // test r14,r14
        0x74, 0x0d, // jz to the fall-through hlt
        0x41, 0x0f, 0xb6, 0x46, 0x10, // movzx eax,byte [r14+0x10]
        0xa8, 0x01, // test al,1
        0x0f, 0x85, 0xf8, 0xfe, 0xff, 0xff, // jne -264 -> offset 0
        0xf4,
    ]);
    assert_eq!(program.len(), 265);
    for high in [false, true] {
        for flag in [Some(0u64), Some(1), None] {
            let prepare = |machine: &mut Machine| {
                machine.state.rip = CODE + 224;
                let alias = if high { HIGH } else { 0 };
                let slot = DATA;
                let object = DATA + 0x800;
                let task = DATA + 0x1000;
                put_qword(&machine.bus, slot + 0xa8, alias + object);
                put_qword(
                    &machine.bus,
                    object + 0x40,
                    if flag.is_some() { alias + task } else { 0 },
                );
                put_qword(
                    &machine.bus,
                    task + 0x10,
                    0xaabb_ccdd_eeff_1100 | flag.unwrap_or(0),
                );
                machine.state.gpr[RDI as usize] = alias + slot;
                machine.state.gpr[R14 as usize] = 0xdead_beef;
            };
            let (_, tso) = every_budget("navigation waiter chain", &program, &prepare);
            assert_eq!(tso.report.exit, "Run(Halted)");
            assert_eq!(
                tso.state.gpr[RAX as usize],
                flag.unwrap_or((if high { HIGH } else { 0 }) + DATA + 0x800)
            );
            assert_eq!(
                tso.state.gpr[R14 as usize],
                if flag.is_some() {
                    (if high { HIGH } else { 0 }) + DATA + 0x1000
                } else {
                    0
                }
            );
            assert_eq!(tso.stats.general_steps, 1, "{:?}", tso.stats);
        }
    }
}

#[test]
fn navigation_waiter_chain_fault_preserves_committed_pointer_registers() {
    let program = [
        0x48, 0x8b, 0x87, 0xa8, 0, 0, 0, 0x4c, 0x8b, 0x70, 0x40, 0x4d, 0x85, 0xf6, 0x41, 0x0f,
        0xb6, 0x46, 0x10, 0xf4,
    ];
    for fault in 0..3 {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.idt();
            machine.state.gpr[RDI as usize] = if fault == 0 { UNMAPPED } else { DATA };
            machine.state.gpr[RAX as usize] = 0x1234_5678_9abc_def0;
            machine.state.gpr[R14 as usize] = 0x9876_5432_10ab_cdef;
            put_qword(
                &machine.bus,
                DATA + 0xa8,
                if fault == 1 { UNMAPPED } else { DATA + 0x800 },
            );
            put_qword(&machine.bus, DATA + 0x840, UNMAPPED);
        };
        let (_, tso) = Case::new("navigation waiter fault", 1, &prepare)
            .program(&program)
            .calls(1)
            .check_both_orders();
        let (_, rip, cr2) = delivered_page_fault(&tso);
        let (expected_rip, expected_cr2, rax, r14) = match fault {
            0 => (
                CODE,
                UNMAPPED + 0xa8,
                0x1234_5678_9abc_def0,
                0x9876_5432_10ab_cdef,
            ),
            1 => (CODE + 7, UNMAPPED + 0x40, UNMAPPED, 0x9876_5432_10ab_cdef),
            _ => (CODE + 14, UNMAPPED + 0x10, DATA + 0x800, UNMAPPED),
        };
        assert_eq!((rip, cr2), (expected_rip, Some(expected_cr2)));
        assert_eq!(
            (tso.state.gpr[RAX as usize], tso.state.gpr[R14 as usize]),
            (rax, r14)
        );
    }
}

/// ISSUE-861: the exact straight-line forms of the TBB `local_wait_for_all` loop in
/// which the Debian Geekbench 4-vCPU run died on `movzbl 0x10(%r14),%eax`: the two pointer
/// loads feeding R14, `test r14,r14`, `movzx eax,[r14+0x10]` (REX.B base), `test al,1`,
/// `je`, `add r14,0x400` (REX.W+B), the `[r14+disp]` loads, the stack-slot load and the store
/// through RCX, plus `movzx ecx,[rax+0x10]` / `test cl,1`.
#[test]
fn tbb_wait_loop_forms_match_the_general_step() {
    let program: &[u8] = &[
        0x48, 0x8B, 0x83, 0xA8, 0x00, 0x00, 0x00, // mov rax,[rbx+0xa8]
        0x4C, 0x8B, 0x70, 0x40, // mov r14,[rax+0x40]
        0x4D, 0x85, 0xF6, // test r14,r14
        0x41, 0x0F, 0xB6, 0x46, 0x10, // movzx eax,[r14+0x10]
        0xA8, 0x01, // test al,1
        0x74, 0x26, // je done
        0x49, 0x81, 0xC6, 0x00, 0x04, 0x00, 0x00, // add r14,0x400
        0x49, 0x8B, 0x46, 0x10, // mov rax,[r14+0x10]
        0x49, 0x8B, 0x46, 0x20, // mov rax,[r14+0x20]
        0x48, 0x8B, 0x4C, 0x24, 0x10, // mov rcx,[rsp+0x10]
        0x48, 0x89, 0x41, 0x08, // mov [rcx+8],rax
        0x48, 0x8B, 0x83, 0xA8, 0x00, 0x00, 0x00, // mov rax,[rbx+0xa8]
        0x0F, 0xB6, 0x48, 0x10, // movzx ecx,[rax+0x10]
        0xF6, 0xC1, 0x01, // test cl,1
        0xF4, // done: hlt
    ];
    for flag in [0x01u64, 0x02, 0x80, 0xFF] {
        for user in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, program);
                randomize(machine, &mut Rng::new(0x861));
                let slot = DATA;
                let obj = DATA + 0x0800;
                let task = DATA + 0x1000;
                let rcx_obj = DATA + 0x1800;
                let stack = DATA + 0x7000;
                put_qword(&machine.bus, slot + 0xA8, obj);
                put_qword(&machine.bus, obj + 0x40, task);
                put_qword(&machine.bus, task + 0x10, 0xAABB_CCDD_EEFF_1100 | flag);
                put_qword(&machine.bus, task + 0x400 + 0x10, 0x1122_3344_5566_7788);
                put_qword(&machine.bus, task + 0x400 + 0x20, 0x99AA_BBCC_DDEE_FF00);
                put_qword(&machine.bus, stack + 0x10, rcx_obj);
                machine.state.gpr[RBX as usize] = slot;
                machine.state.gpr[RSP as usize] = stack;
                machine.state.gpr[R14 as usize] = 0xDEAD_0000;
            };
            let case = Case::new(
                format!("tbb wait loop flag {flag:#x} user {user}"),
                1,
                &prepare,
            )
            .program(program);
            let case = if user { case.user() } else { case };
            let (relaxed, tso) = case.check_both_orders();
            for outcome in [&relaxed, &tso] {
                assert_eq!(outcome.report.exit, "Run(Halted)", "{flag:#x} user {user}");
                if !user {
                    assert_eq!(
                        outcome.stats.general_steps, 1,
                        "{flag:#x}: {:?}",
                        outcome.stats
                    );
                }
            }
        }
    }
}

/// ISSUE-861: faulting forms at high unmapped bases — the delivered #PF linear address must
/// match the general step exactly (at CPL3 it is read back from CR2, the value the guest
/// handler sees), for the byte/word/qword load forms and the byte store around the faulting
/// `movzx eax,[r14+0x10]`.
#[test]
fn fault_linear_addresses_match_the_general_step() {
    let bases: Vec<(&str, u64)> = vec![
        ("lowcanon 7f1f", 0x0000_7F1F_6EB5_0000),
        ("lowcanon heap", 0x0000_5555_1234_5000),
        ("high alias unmapped", HIGH + UNMAPPED),
        ("low unmapped", UNMAPPED),
    ];
    let forms: Vec<(&str, Vec<u8>)> = vec![
        (
            "movzx eax,[r14+0x10]",
            vec![0x41, 0x0F, 0xB6, 0x46, 0x10, 0xF4],
        ),
        ("mov rax,[r14+0x10]", vec![0x49, 0x8B, 0x46, 0x10, 0xF4]),
        (
            "movzx ecx,word [r14+0x10]",
            vec![0x41, 0x0F, 0xB7, 0x4E, 0x10, 0xF4],
        ),
        ("mov [r14+0x10],al", vec![0x41, 0x88, 0x46, 0x10, 0xF4]),
        (
            "movsx eax,[r14+0x10]",
            vec![0x41, 0x0F, 0xBE, 0x46, 0x10, 0xF4],
        ),
    ];
    for (bname, base) in &bases {
        for (fname, program) in &forms {
            for user in [false, true] {
                let prog = program.clone();
                let prog_in = prog.clone();
                let base = *base;
                let prepare = move |machine: &mut Machine| {
                    machine.code(CODE, &prog_in);
                    randomize(machine, &mut Rng::new(0x866));
                    machine.state.gpr[R14 as usize] = base;
                    machine.state.gpr[RAX as usize] = 0x5A;
                    machine.state.gpr[RSP as usize] = STACK + 0x800;
                };
                let case = Case::new(format!("fault {fname} at {bname} user {user}"), 1, &prepare)
                    .program(&prog);
                let case = if user { case.user() } else { case };
                let (relaxed, _) = case.check_both_orders();
                if user {
                    assert_eq!(
                        relaxed.state.cr2,
                        Some(base + 0x10),
                        "fault {fname} at {bname} user {user} cr2"
                    );
                }
            }
        }
    }
}

/// ISSUE-861: the same memory forms at a high canonical base (the HIGH
/// alias of the DATA pages, `0xFFFF_FF80_0002_2000`): `movzx eax,[r14+0x10]` (byte, REX.B),
/// `mov rax,[r14+0x18]`, `movzx ecx,word [r14+0x20]`, `movsx eax,[r14+0x28]` (byte signed),
/// `mov [r14+0x30],al`, `mov byte [r14+0x38],0x7f`.
#[test]
fn high_canonical_address_forms_match_the_general_step() {
    let program: &[u8] = &[
        0x41, 0x0F, 0xB6, 0x46, 0x10, // movzx eax,[r14+0x10]
        0x49, 0x8B, 0x46, 0x18, // mov rax,[r14+0x18]
        0x41, 0x0F, 0xB7, 0x4E, 0x20, // movzx ecx,word [r14+0x20]
        0x41, 0x0F, 0xBE, 0x46, 0x28, // movsx eax,[r14+0x28]
        0x41, 0x88, 0x46, 0x30, // mov [r14+0x30],al
        0x41, 0xC6, 0x46, 0x38, 0x7F, // mov byte [r14+0x38],0x7f
        0xF4,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, program);
        randomize(machine, &mut Rng::new(0x864));
        let base = DATA + 0x2000;
        put_qword(&machine.bus, base + 0x10, 0xAABB_CCDD_EEFF_115A);
        put_qword(&machine.bus, base + 0x18, 0x1122_3344_5566_7788);
        put_qword(&machine.bus, base + 0x20, 0x0000_0000_0000_BEEF);
        put_qword(&machine.bus, base + 0x28, 0x0000_0000_0000_0080);
        machine.state.gpr[R14 as usize] = HIGH + base;
    };
    let (relaxed, tso) = every_budget("high-address forms", program, &prepare);
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)", "{:?}", outcome.stats);
        assert_eq!(outcome.state.gpr[RAX as usize] & 0xFF, 0x80);
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
    }
}

/// ISSUE-861: the forms immediately after the faulting `movzx eax,[r14+0x10]`
/// in the same TBB loop — the `add r14,0x400` block (`[r14+disp]` loads, `[rcx+disp]` stores,
/// `je rel32`, the `[rsp+0x18]` chain, `cmp ecx,[rsp+0x30]`, `movzx ecx,word [rsp+0x34]`,
/// `cmp [rax+4],cx`), the `movzx eax,[rdi+0xf]` / `cmp al,-1` block, and the post-call block
/// (`mov rcx,[r14]`, `movzx eax,al`, `movw [rdx+0x12],0xffff`, `movzx ecx,word [rcx+0x10]`,
/// `movw [rdx+0x10],cx`).
/// CPL0 at every budget; CPL3 (`user`) at budgets 1..=40.
#[test]
fn tbb_wait_loop_next_forms_match_the_general_step() {
    #[derive(Clone, Copy)]
    struct P {
        flag: u64,
        dword_eq: bool,
        word_eq: bool,
        byte_f: u64,
        rax_low: u64,
    }
    let poke = |machine: &mut Machine, p: P| {
        let slot = DATA;
        let obj = DATA + 0x0800;
        let task = DATA + 0x1000;
        let rcx_obj = DATA + 0x1800;
        let ctx = DATA + 0x2000;
        let ctx2 = DATA + 0x2800;
        let stack = DATA + 0x7000;
        put_qword(&machine.bus, slot + 0xA8, obj);
        put_qword(&machine.bus, obj + 0x40, task);
        put_qword(&machine.bus, task + 0x10, 0xAABB_CCDD_EEFF_1100 | p.flag);
        put_qword(&machine.bus, task + 0x400 + 0x10, 0x1122_3344_5566_7788);
        put_qword(&machine.bus, task + 0x400 + 0x20, 0x99AA_BBCC_DDEE_FF00);
        put_qword(&machine.bus, task, ctx);
        put_qword(&machine.bus, stack + 0x10, rcx_obj);
        put_qword(&machine.bus, stack + 0x18, ctx);
        put_qword(&machine.bus, stack + 0x30, 0x0000_037F_0000_1F80);
        put_qword(&machine.bus, rcx_obj, task);
        put_qword(&machine.bus, ctx, ctx2);
        let dword = if p.dword_eq { 0x1F80 } else { 0xBEEF };
        let word = if p.word_eq { 0x037F } else { 0x1234 };
        put_qword(&machine.bus, ctx2, dword | (word << 32));
        let byte_fixture = (p.byte_f << 56) | 0x0022_3344_5566_7788;
        put_qword(&machine.bus, ctx2 + 8, byte_fixture);
        assert_eq!(get_qword(&machine.bus, ctx2 + 8), byte_fixture);
        put_qword(&machine.bus, ctx2 + 0x10, task);
        machine.state.gpr[RBX as usize] = slot;
        machine.state.gpr[RSP as usize] = stack;
        machine.state.gpr[R14 as usize] = task;
        machine.state.gpr[RAX as usize] = 0xDEAD_0000_0000_0000 | p.rax_low;
        machine.state.gpr[RCX as usize] = 0x5555_0000;
        machine.state.gpr[RDI as usize] = ctx2;
    };
    // Segment A: cca0 block through the word compare, branches patched to the final HLT.
    let segment_a = |patch: bool| {
        let mut prog: Vec<u8> = Vec::new();
        let mut rel8_patches = Vec::new();
        let mut rel32_patch = 0usize;
        prog.extend_from_slice(&[0x49, 0x81, 0xC6, 0x00, 0x04, 0x00, 0x00]); // add r14,0x400
        prog.extend_from_slice(&[0x49, 0x8B, 0x46, 0x10]); // mov rax,[r14+0x10]
        prog.extend_from_slice(&[0x48, 0x8B, 0x4C, 0x24, 0x10]); // mov rcx,[rsp+0x10]
        prog.extend_from_slice(&[0x48, 0x89, 0x41, 0x08]); // mov [rcx+8],rax
        prog.extend_from_slice(&[0x49, 0x8B, 0x46, 0x20]); // mov rax,[r14+0x20]
        prog.extend_from_slice(&[0x48, 0x89, 0x41, 0x20]); // mov [rcx+0x20],rax
        prog.extend_from_slice(&[0x4D, 0x85, 0xF6]); // test r14,r14
        prog.extend_from_slice(&[0x0F, 0x84, 0, 0, 0, 0]); // je rel32 -> hlt
        rel32_patch = prog.len() - 4;
        prog.extend_from_slice(&[0x48, 0x8B, 0x44, 0x24, 0x18]); // mov rax,[rsp+0x18]
        prog.extend_from_slice(&[0x48, 0x8B, 0x00]); // mov rax,[rax]
        prog.extend_from_slice(&[0x48, 0x85, 0xC0]); // test rax,rax
        prog.extend_from_slice(&[0x74, 0]); // je -> hlt
        rel8_patches.push(prog.len() - 1);
        prog.extend_from_slice(&[0x8B, 0x08]); // mov ecx,[rax]
        prog.extend_from_slice(&[0x3B, 0x4C, 0x24, 0x30]); // cmp ecx,[rsp+0x30]
        prog.extend_from_slice(&[0x75, 0]); // jne -> hlt
        rel8_patches.push(prog.len() - 1);
        prog.extend_from_slice(&[0x0F, 0xB7, 0x4C, 0x24, 0x34]); // movzx ecx,word [rsp+0x34]
        prog.extend_from_slice(&[0x66, 0x39, 0x48, 0x04]); // cmp [rax+4],cx
        prog.extend_from_slice(&[0x75, 0]); // jne -> hlt
        rel8_patches.push(prog.len() - 1);
        let hlt_at = prog.len();
        prog.push(0xF4);
        if patch {
            let d32 = rel32_patch;
            let disp = (hlt_at - (d32 + 4)) as u32;
            prog[d32..d32 + 4].copy_from_slice(&disp.to_le_bytes());
            for at in rel8_patches {
                prog[at] = (hlt_at - (at + 1)) as u8;
            }
        }
        prog
    };
    // Segment B: movzx eax,[rdi+0xf]; cmp al,-1; jne; mov rdi,[rdi+0x10]; hlt
    let segment_b = {
        let mut prog: Vec<u8> = Vec::new();
        prog.extend_from_slice(&[0x48, 0x8B, 0x44, 0x24, 0x18]);
        prog.extend_from_slice(&[0x48, 0x8B, 0x38]);
        prog.extend_from_slice(&[0x0F, 0xB6, 0x47, 0x0F]);
        prog.extend_from_slice(&[0x3C, 0xFF]);
        prog.extend_from_slice(&[0x75, 0]);
        let patch_at = prog.len() - 1;
        prog.extend_from_slice(&[0x48, 0x8B, 0x7F, 0x10]);
        let hlt_at = prog.len();
        prog.push(0xF4);
        prog[patch_at] = (hlt_at - (patch_at + 1)) as u8;
        prog
    };
    // Segment C: post-call forms.
    let segment_c: &[u8] = &[
        0x49, 0x8B, 0x0E, // mov rcx,[r14]
        0x0F, 0xB6, 0xC0, // movzx eax,al
        0x4C, 0x89, 0xF7, // mov rdi,r14
        0x48, 0x8B, 0x74, 0x24, 0x18, // mov rsi,[rsp+0x18]
        0x48, 0x8B, 0x54, 0x24, 0x10, // mov rdx,[rsp+0x10]
        0x66, 0xC7, 0x42, 0x12, 0xFF, 0xFF, // movw [rdx+0x12],0xffff
        0x48, 0x8B, 0x0A, // mov rcx,[rdx]
        0x0F, 0xB7, 0x49, 0x10, // movzx ecx,word [rcx+0x10]
        0x66, 0x89, 0x4A, 0x10, // movw [rdx+0x10],cx
        0xF4,
    ];

    let cases: Vec<(String, Vec<u8>, P)> = vec![
        (
            "A eq/eq".into(),
            segment_a(true),
            P {
                flag: 1,
                dword_eq: true,
                word_eq: true,
                byte_f: 0xFF,
                rax_low: 1,
            },
        ),
        (
            "A ne-dword".into(),
            segment_a(true),
            P {
                flag: 1,
                dword_eq: false,
                word_eq: true,
                byte_f: 0xFF,
                rax_low: 1,
            },
        ),
        (
            "A ne-word".into(),
            segment_a(true),
            P {
                flag: 1,
                dword_eq: true,
                word_eq: false,
                byte_f: 0xFF,
                rax_low: 1,
            },
        ),
        (
            "B byte ff".into(),
            segment_b.clone(),
            P {
                flag: 0,
                dword_eq: true,
                word_eq: true,
                byte_f: 0xFF,
                rax_low: 0,
            },
        ),
        (
            "B byte 01".into(),
            segment_b.clone(),
            P {
                flag: 0,
                dword_eq: true,
                word_eq: true,
                byte_f: 0x01,
                rax_low: 0,
            },
        ),
        (
            "C post-call".into(),
            segment_c.to_vec(),
            P {
                flag: 0x55,
                dword_eq: true,
                word_eq: true,
                byte_f: 0,
                rax_low: 0x100 | 1,
            },
        ),
    ];
    for (name, program, p) in &cases {
        let prep_cpl0 = {
            let program = program.clone();
            let p = *p;
            move |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x862));
                poke(machine, p);
            }
        };
        let (relaxed, tso) = every_budget(&format!("next-forms {name}"), program, &prep_cpl0);
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
            assert_eq!(
                outcome.stats.general_steps, 1,
                "{name}: {:?}",
                outcome.stats
            );
            if name == "B byte ff" {
                assert_eq!(outcome.state.gpr[RDI as usize], DATA + 0x1000, "{name}");
            } else if name == "B byte 01" {
                assert_eq!(outcome.state.gpr[RDI as usize], DATA + 0x2800, "{name}");
            }
        }
        // CPL3 at every small budget.
        for budget in 1..=40u64 {
            let prep_user = {
                let program = program.clone();
                let p = *p;
                move |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    randomize(machine, &mut Rng::new(0x863));
                    poke(machine, p);
                }
            };
            let _outcome = Case::new(
                format!("next-forms {name} user budget {budget}"),
                1,
                &prep_user,
            )
            .program(program)
            .user()
            .budget(budget)
            .check_both_orders();
        }
    }
}
#[test]
fn vmovss_addr64_scaled_r8_store_matches_general_step_and_preserves_neighbors() {
    let vmovss_xmm4 = [0xc4, 0xa1, 0x7a, 0x11, 0x24, 0x83]; // [rbx+r8*4], xmm4
    let vmovss_xmm5 = [0xc4, 0xa1, 0x7a, 0x11, 0x2c, 0x83]; // [rbx+r8*4], xmm5
    let vmovss_xmm6 = [0xc4, 0xa1, 0x7a, 0x11, 0x34, 0x83]; // [rbx+r8*4], xmm6
    for initial_index in [0u32, 2] {
        let mut code = vec![0x41, 0x89, 0xf0]; // mov r8d, esi
        code.extend_from_slice(&vmovss_xmm4);
        code.extend_from_slice(&[0x41, 0x83, 0xc0, 0x01]); // add r8d, 1
        code.extend_from_slice(&vmovss_xmm5);
        code.extend_from_slice(&[0x41, 0x83, 0xc0, 0x01]); // add r8d, 1
        code.extend_from_slice(&vmovss_xmm6);
        code.push(0xf4);

        let base = DATA + 0x1000;
        let rax_base = DATA + 0x1800;
        let values = [0x3f80_0001u32, 0x4000_0002, 0x4040_0003];
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(0x90b);
            machine.state.xcr0 = Some(0b110);
            machine.state.gpr[Register::Rbx as usize] = base;
            machine.state.gpr[Register::Rax as usize] = rax_base;
            machine.state.gpr[Register::R8 as usize] = 0xfeed_beef_0000_0009;
            machine.state.gpr[Register::Rsi as usize] = initial_index as u64;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.xmm[4][..4].copy_from_slice(&values[0].to_le_bytes());
            fp.sse.xmm[5][..4].copy_from_slice(&values[1].to_le_bytes());
            fp.sse.xmm[6][..4].copy_from_slice(&values[2].to_le_bytes());
            fp.sse.ymm_hi[4] = [0x94; 16];
            fp.sse.ymm_hi[5] = [0x95; 16];
            fp.sse.ymm_hi[6] = [0x96; 16];
            put(&machine.bus, base, &[0xcc; 64]);
            put(&machine.bus, rax_base, &[0xa7; 64]);
        };
        let (relaxed, tso) = Case::new("VMOVSS [rbx+r8*4], xmm", 0x90b, &prepare)
            .program(&code)
            .budget(6)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(
                outcome.report.exit, "Run(InstructionBudgetExhausted)",
                "index={initial_index}"
            );
            assert_eq!(
                outcome.stats.retired, 6,
                "index={initial_index}: {:?}",
                outcome.stats
            );
            assert_eq!(
                outcome.stats.general_steps, 0,
                "VMOVSS native path required"
            );
            assert_eq!(outcome.state.gpr[Register::Rbx as usize], base);
            assert_eq!(outcome.state.gpr[Register::Rax as usize], rax_base);
            assert_eq!(
                outcome.state.gpr[Register::Rsi as usize],
                initial_index as u64
            );
            assert_eq!(
                outcome.state.gpr[Register::R8 as usize],
                (initial_index + 2) as u64
            );
            let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
            assert_eq!(&fp.xmm[4][..4], &values[0].to_le_bytes());
            assert_eq!(&fp.xmm[5][..4], &values[1].to_le_bytes());
            assert_eq!(&fp.xmm[6][..4], &values[2].to_le_bytes());
            assert_eq!(
                fp.ymm_hi[4], [0x94; 16],
                "store preserves source ymm4 high half"
            );
            assert_eq!(
                fp.ymm_hi[5], [0x95; 16],
                "store preserves source ymm5 high half"
            );
            assert_eq!(
                fp.ymm_hi[6], [0x96; 16],
                "store preserves source ymm6 high half"
            );
            assert_eq!(fp.mxcsr, 0x1f80, "store preserves MXCSR");

            let mut expected = [0xcc; 64];
            for (step, value) in values.into_iter().enumerate() {
                let offset = (initial_index as usize + step) * 4;
                expected[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            let mut stored = [0; 64];
            outcome
                .turbo
                .bus
                .physical_memory()
                .load_bytes(at(base), &mut stored)
                .unwrap();
            assert_eq!(stored, expected, "exact m32 writes and neighboring bytes");
            let mut rax_bytes = [0; 64];
            outcome
                .turbo
                .bus
                .physical_memory()
                .load_bytes(at(rax_base), &mut rax_bytes)
                .unwrap();
            assert_eq!(rax_bytes, [0xa7; 64], "RAX must not be used as the base");
        }
    }
}

#[test]
fn vmovss_addr64_scaled_r8_cross_page_store_fault_preserves_memory() {
    let code = [
        0x41, 0x89, 0xf0, // mov r8d, esi
        0xc4, 0xa1, 0x7a, 0x11, 0x24, 0x83, // vmovss [rbx+r8*4], xmm4
    ];
    let address = DATA + 0x2ffe;
    let second_page = DATA + 0x3000;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x90c);
        machine.idt();
        machine.state.xcr0 = Some(0b110);
        put_qword(&machine.bus, PT_A + (second_page >> 12) * 8, 0);
        machine.state.gpr[Register::Rbx as usize] = address;
        machine.state.gpr[Register::Rax as usize] = DATA + 0x1800;
        machine.state.gpr[Register::R8 as usize] = 0xfeed_beef_0000_0007;
        machine.state.gpr[Register::Rsi as usize] = 0;
        let fp = &mut machine.fp.as_mut().unwrap().sse;
        fp.xmm[4][..4].copy_from_slice(&0x4123_4567u32.to_le_bytes());
        fp.ymm_hi[4] = [0x97; 16];
        put(&machine.bus, address - 4, &[0xcc; 8]);
    };
    let (relaxed, tso) = Case::new("VMOVSS scaled R8 cross-page fault", 0x90c, &prepare)
        .program(&code)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let (error_code, rip, cr2) = delivered_page_fault(outcome);
        assert_eq!(error_code, 2, "supervisor write to a non-present page");
        assert_eq!(rip, CODE + 3, "VMOVSS faulting RIP");
        assert_eq!(
            cr2,
            Some(second_page),
            "CR2 must identify the first unmapped byte"
        );
        assert_eq!(outcome.stats.retired, 1, "only MOV R8D,ESI retires");
        assert_eq!(outcome.state.gpr[Register::R8 as usize], 0);
        assert_eq!(outcome.state.gpr[Register::Rbx as usize], address);
        assert_eq!(outcome.state.gpr[Register::Rax as usize], DATA + 0x1800);
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(&fp.xmm[4][..4], &0x4123_4567u32.to_le_bytes());
        assert_eq!(
            fp.ymm_hi[4], [0x97; 16],
            "fault preserves YMM high source state"
        );
        assert_eq!(fp.mxcsr, 0x1f80, "fault preserves MXCSR");
        let mut stored = [0; 8];
        outcome
            .turbo
            .bus
            .physical_memory()
            .load_bytes(at(address - 4), &mut stored)
            .unwrap();
        assert_eq!(
            stored, [0xcc; 8],
            "cross-page m32 store must not partially commit"
        );
    }
}

#[test]
fn vex_addr32_maskmov_matches_general_step_in_both_memory_orders() {
    let code = [0x67, 0xc4, 0xe2, 0x71, 0x8c, 0x00]; // VPMASKMOVD xmm0, [eax], xmm1
    let address = DATA + 0x700;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x907);
        machine.state.xcr0 = Some(0b110);
        machine.state.gpr[RAX as usize] = 0xdead_beef_0000_0000 | address;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.xmm[1][3] = 0x80;
        fp.sse.xmm[1][11] = 0x80;
        put(&machine.bus, address, &[0x21; 4]);
        put(&machine.bus, address + 8, &[0x43; 4]);
    };
    let (relaxed, tso) = Case::new("VEX VMASKMOVD addr32", 0x907, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.retired, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.general_steps, 1, "{:?}", outcome.stats);
        let fp = outcome.turbo.fp.as_ref().unwrap();
        assert_eq!(&fp.sse.xmm[0][..4], &[0x21; 4]);
        assert_eq!(&fp.sse.xmm[0][4..8], &[0; 4]);
        assert_eq!(&fp.sse.xmm[0][8..12], &[0x43; 4]);
        assert_eq!(&fp.sse.xmm[0][12..16], &[0; 4]);
    }
}

#[test]
fn vex_segmented_addr32_load_store_and_gpr_conversion_use_fs_gs_bases() {
    let code = [
        0x64, 0x67, 0xc5, 0xfc, 0x10, 0x02, // vmovups ymm0, fs:[edx]
        0x65, 0x67, 0xc5, 0xfc, 0x11, 0x02, // vmovups gs:[edx], ymm0
        0x64, 0x67, 0xc4, 0xe1, 0xf2, 0x2a, 0x02, // vcvtsi2ss xmm0,xmm1,fs:[edx]
        0xf4,
    ];
    let fs_base = DATA + 0x1000;
    let gs_base = DATA + 0x2000;
    let effective_offset = 0x100;
    let fs_address = fs_base + effective_offset;
    let gs_address = gs_base + effective_offset;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x908);
        machine.state.xcr0 = Some(0b110);
        machine.state.fs_base = fs_base;
        machine.state.gs_base = gs_base;
        // The upper 32 bits are discarded by 67 before FS/GS is added.
        machine.state.gpr[RDX as usize] = 0xdead_beef_0000_0100;
        machine.fp.as_mut().unwrap().sse.xmm[1] = [0x77; 16];
        let mut source = [0x5a; 32];
        source[..8].copy_from_slice(&2u64.to_le_bytes());
        put(&machine.bus, fs_address, &source);
        put(&machine.bus, gs_address, &[0xcc; 32]);
    };
    let (relaxed, tso) = Case::new("VEX FS/GS addr32 operands", 0x908, &prepare)
        .program(&code)
        .budget(8)
        .calls(1)
        .fresh()
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let mut stored = [0; 32];
        outcome
            .turbo
            .bus
            .physical_memory()
            .load_bytes(at(gs_address), &mut stored)
            .unwrap();
        assert_eq!(stored, {
            let mut expected = [0x5a; 32];
            expected[..8].copy_from_slice(&2u64.to_le_bytes());
            expected
        });
        let fp = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(&fp.xmm[0][..4], &2.0f32.to_le_bytes());
        assert_eq!(&fp.xmm[0][4..], &[0x77; 12]);
        assert_eq!(fp.ymm_hi[0], [0; 16]);
    }
}

#[test]
fn vex_and_legacy_sse_controls_follow_table_2_18_in_both_memory_orders() {
    const UD_HANDLER: u64 = CODE + 0x200;
    const NM_HANDLER: u64 = CODE + 0x300;
    const VEX_XORPS: &[u8] = &[0xc5, 0xf8, 0x57, 0xc0, 0xf4];
    const LEGACY_XORPS: &[u8] = &[0x0f, 0x57, 0xc0, 0xf4];

    fn handler(machine: &mut Machine, vector: u64, target: u64) {
        let mut gate = [0u8; 16];
        gate[..2].copy_from_slice(&(target as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
        gate[5] = 0x8e;
        gate[6..8].copy_from_slice(&((target >> 16) as u16).to_le_bytes());
        gate[8..12].copy_from_slice(&((target >> 32) as u32).to_le_bytes());
        put(&machine.bus, IDT + vector * 16, &gate);
        put(&machine.bus, target, &[0xf4]);
    }

    // (label, bytes, EM, TS, OSFXSR, OSXSAVE, XCR0, expected handler)
    let cases: [(&str, &[u8], bool, bool, bool, bool, u64, Option<u64>); 6] = [
        (
            "VEX ignores EM and OSFXSR",
            VEX_XORPS,
            true,
            false,
            false,
            true,
            7,
            None,
        ),
        (
            "legacy SSE rejects EM and missing OSFXSR",
            LEGACY_XORPS,
            true,
            false,
            false,
            true,
            7,
            Some(UD_HANDLER),
        ),
        (
            "VEX TS raises NM",
            VEX_XORPS,
            false,
            true,
            true,
            true,
            7,
            Some(NM_HANDLER),
        ),
        (
            "legacy SSE TS raises NM",
            LEGACY_XORPS,
            false,
            true,
            true,
            true,
            7,
            Some(NM_HANDLER),
        ),
        (
            "VEX OSXSAVE UD precedes TS",
            VEX_XORPS,
            false,
            true,
            true,
            false,
            7,
            Some(UD_HANDLER),
        ),
        (
            "VEX XCR0 UD precedes TS",
            VEX_XORPS,
            false,
            true,
            true,
            true,
            1,
            Some(UD_HANDLER),
        ),
    ];
    for (label, code, em, ts, osfxsr, osxsave, xcr0, expected_handler) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(0x2_180);
            machine.idt();
            machine.state.cr0 = machine.state.cr0.map(|cr0| {
                (cr0 & !((1 << 2) | (1 << 3))) | (u64::from(em) << 2) | (u64::from(ts) << 3)
            });
            machine.state.cr4 = machine.state.cr4.map(|cr4| {
                (cr4 & !(CR4_OSFXSR | (1 << 18)))
                    | (u64::from(osfxsr) * CR4_OSFXSR)
                    | (u64::from(osxsave) << 18)
            });
            machine.state.xcr0 = Some(xcr0);
            handler(machine, 6, UD_HANDLER);
            handler(machine, 7, NM_HANDLER);
        };
        let (relaxed, tso) = Case::new(label, 0x2_180, &prepare)
            .program(code)
            .budget(8)
            .calls(1)
            .fresh()
            .check_both_orders();
        for outcome in [&relaxed, &tso] {
            assert_eq!(outcome.report.exit, "Run(Halted)", "{label}");
            match expected_handler {
                None => {
                    assert_eq!(outcome.report.delivered.0, 0, "{label}");
                    assert_eq!(outcome.reference_rip, CODE + code.len() as u64, "{label}");
                }
                Some(target) => {
                    assert_eq!(outcome.report.delivered.0, 1, "{label}");
                    assert_eq!(outcome.reference_rip, target + 1, "{label}");
                }
            }
        }
    }
}

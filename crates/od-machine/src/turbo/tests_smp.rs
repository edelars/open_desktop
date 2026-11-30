//! Focused two-engine tests for M1a code and page-table watches.

use super::*;
use crate::ExecutionMode;

fn engine(machine: &Machine, index: usize) -> Box<TurboEngine> {
    let mut engine =
        TurboEngine::new_for_vcpu(index, super::super::test_arena().expect("test arena"))
            .expect("turbo engine");
    engine.reset(machine.bus.physical_memory());
    engine
}

fn mov_imm64(bytes: &mut Vec<u8>, opcode: u8, value: u64) {
    bytes.extend_from_slice(&[0x48, opcode]);
    bytes.extend_from_slice(&value.to_le_bytes());
}

#[test]
fn sibling_code_write_is_seen_by_the_translated_engine() {
    let mut machine = Machine::new(101);
    let original: u64 = 0x1111_2222_3333_4444;
    let replacement: u64 = 0x5555_6666_7777_8888;
    let mut code_a = vec![0x48, 0xB8];
    code_a.extend_from_slice(&original.to_le_bytes());
    code_a.push(0xF4);
    machine.code(CODE, &code_a);

    let mut engine_a = engine(&machine, 0);
    let mut engine_b = engine(&machine, 1);
    run_turbo(&mut machine, &mut engine_a, 1);
    let state_a = machine.state.clone();

    let mut code_b = Vec::new();
    mov_imm64(&mut code_b, 0xBF, CODE + 2); // mov rdi, CODE+2
    mov_imm64(&mut code_b, 0xB8, replacement); // mov rax, replacement
    code_b.extend_from_slice(&[0x48, 0x89, 0x07, 0xF4]); // mov [rdi], rax; hlt
    machine.code(CODE + 0x100, &code_b);
    machine.state.rip = CODE + 0x100;
    machine.state.gpr[Register::Rax as usize] = 0;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_b, 4);

    machine.state = state_a;
    machine.state.rip = CODE;
    machine.state.gpr[Register::Rax as usize] = 0;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_a, 2);
    assert_eq!(machine.state.gpr[Register::Rax as usize], replacement);
}

#[test]
fn sibling_pte_write_is_observed_at_the_owners_invlpg_boundary() {
    let mut machine = Machine::new(102);
    let linear = DATA_PTR;
    let old_value: u64 = 0x1234;
    let new_value: u64 = 0x5678;
    put_qword(&machine.bus, DATA_PTR, old_value);
    put_qword(&machine.bus, ALT + 0x2000, new_value);

    // Load once to populate engine A's TLB, then execute INVLPG and reload.
    let mut code_a = Vec::new();
    mov_imm64(&mut code_a, 0xBF, linear);
    code_a.extend_from_slice(&[0x48, 0x8B, 0x07]); // mov rax, [rdi]
    code_a.extend_from_slice(&[0x0F, 0x01, 0x3F]); // invlpg [rdi]
    code_a.extend_from_slice(&[0x48, 0x8B, 0x07, 0xF4]);
    machine.code(CODE, &code_a);
    let mut engine_a = engine(&machine, 0);
    let mut engine_b = engine(&machine, 1);
    run_turbo(&mut machine, &mut engine_a, 2);
    assert_eq!(machine.state.gpr[Register::Rax as usize], old_value);
    let state_a = machine.state.clone();

    let pte_address = PT_WINDOW + (linear >> 12) * 8;
    let new_pte = (ALT + 0x2000) | P | RW | NX;
    let mut code_b = Vec::new();
    mov_imm64(&mut code_b, 0xBF, pte_address);
    mov_imm64(&mut code_b, 0xB8, new_pte);
    code_b.extend_from_slice(&[0x48, 0x89, 0x07, 0xF4]);
    machine.code(CODE + 0x100, &code_b);
    machine.state.rip = CODE + 0x100;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_b, 4);

    machine.state = state_a;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_a, 8);
    assert_eq!(machine.state.gpr[Register::Rax as usize], new_value);

    // Also exercise a pending own-engine journal that becomes non-empty inside the same run as
    // INVLPG, so the generated post-retirement check is covered (a write completed before run()
    // would be drained at entry).
    let linear_during_run = DATA + 0x3000;
    let old_during_run: u64 = 0x9ABC;
    let new_during_run: u64 = 0xDEF0;
    put_qword(&machine.bus, linear_during_run, old_during_run);
    put_qword(&machine.bus, ALT + 0x3000, new_during_run);
    let mut code_during_run = Vec::new();
    mov_imm64(&mut code_during_run, 0xBF, linear_during_run);
    code_during_run.extend_from_slice(&[0x48, 0x8B, 0x07]); // prime A's old read translation
    mov_imm64(
        &mut code_during_run,
        0xBE,
        PT_WINDOW + (linear_during_run >> 12) * 8,
    );
    mov_imm64(&mut code_during_run, 0xBA, (ALT + 0x3000) | P | RW | NX);
    code_during_run.extend_from_slice(&[0x48, 0x89, 0x16]); // mov [rsi], rdx
    mov_imm64(&mut code_during_run, 0xBF, linear_during_run);
    code_during_run.extend_from_slice(&[0x0F, 0x01, 0x3F]); // invlpg [rdi]
    code_during_run.extend_from_slice(&[0x48, 0x8B, 0x07, 0xF4]);
    machine.code(CODE + 0x400, &code_during_run);
    machine.state.rip = CODE + 0x400;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_a, 20);
    assert_eq!(
        machine.state.gpr[Register::Rax as usize],
        new_during_run,
        "INVLPG must boundary-exit when its journal receives a write during this run"
    );

    // Call the engine directly: after its entry drain, the RDTSC quantum transition sets the
    // current journal pending before the following INVLPG. This exposes the generated boundary
    // RIP without the outer set loop immediately starting another run.
    let boundary_rip = CODE + 0x600 + 11;
    machine.code(
        CODE + 0x600,
        &[
            0x48, 0xFF, 0xC2, // inc rdx
            0x48, 0xFF, 0xC6, // inc rsi
            0x0F, 0x31, // rdtsc
            0x0F, 0x01, 0x3F, // invlpg [rdi]
            0x48, 0xB8, 9, 0, 0, 0, 0, 0, 0, 0, // mov rax, 9
            0xF4,
        ],
    );
    machine
        .bus
        .physical_memory()
        .set_code_watch_for(0, at(DATA_PTR), true);
    let memory = machine.bus.physical_memory();
    let pending = memory.watch_pending_cell(0);
    let mut state = machine.state.clone();
    state.rip = CODE + 0x600;
    state.gpr[Register::Rdi as usize] = DATA_PTR;
    state.activity = Some(CpuActivity::Running);
    let mut defined = machine.defined;
    let mut quantum_base = 0;
    let mut instruction_budget = 20;
    let mut tsc_source = || 0x1234_5678_9000u64;
    let source_ptr: *mut (dyn FnMut() -> u64 + 'static) = &mut tsc_source;
    let mut fast = move |end: super::super::FastQuantumEnd,
                         _: Option<&dyn crate::irq_source::BoardIrqSource>|
          -> Option<super::super::FastQuantumStart> {
        // SAFETY: this points to the live engine journal and the engine run owns the shared RAM.
        unsafe { (*pending).store(true, std::sync::atomic::Ordering::Release) };
        Some(super::super::FastQuantumStart {
            budget: 20 - end.retired,
            cut_by_deadline: false,
            fresh_source: false,
            tsc: 0,
        })
    };
    let fast_ptr: *mut (
        dyn FnMut(
                super::super::FastQuantumEnd,
                Option<&dyn crate::irq_source::BoardIrqSource>,
            ) -> Option<super::super::FastQuantumStart>
            + 'static
    ) = &mut fast;
    let paging = crate::Long64ProbeConfig::new(CR0, PML4_A, CR4, EFER).unwrap();
    let mut env = super::super::RunEnv {
        ram: memory,
        paging,
        context: context(),
        engine: std::ptr::null_mut(),
        rdtsc: Some(source_ptr),
        fast: Some(fast_ptr),
        irq: None,
        executed_at_start: 0,
        quantum_base: &mut quantum_base,
        instruction_budget: &mut instruction_budget,
        cpl: 0,
        mode: super::super::CodeMode::Supervisor,
        tick: None,
        tsc_next: None,
        fp: None,
        mmio: None,
        cr8: None,
    };
    let _outcome = engine_a.run(&mut env, &mut state, &mut defined, 20, false);
    assert_eq!(
        state.rip, boundary_rip,
        "INVLPG must exit at its retired RIP"
    );
}

#[test]
fn new_watch_revokes_a_sibling_write_tlb_before_its_next_store() {
    let mut machine = Machine::new(104);
    let mut code_b = Vec::new();
    mov_imm64(&mut code_b, 0xBF, DATA_PTR);
    mov_imm64(&mut code_b, 0xB8, 0xA55A);
    code_b.extend_from_slice(&[0x48, 0x89, 0x07, 0xF4]);
    machine.code(CODE + 0x100, &code_b);
    machine.code(CODE + 0x200, &[0x48, 0x89, 0x07, 0xF4]);

    let mut engine_b = engine(&machine, 1);
    machine.state.rip = CODE + 0x100;
    run_turbo(&mut machine, &mut engine_b, 3);
    let paging = crate::Long64ProbeConfig::new(CR0, PML4_A, CR4, EFER).unwrap();
    assert!(
        super::super::view_host(
            engine_b.tlbs(),
            &paging,
            PrivilegeLevel::Ring0,
            true,
            DATA_PTR,
            8,
        )
        .is_some()
    );

    machine
        .bus
        .physical_memory()
        .set_code_watch_for(0, at(DATA_PTR), true);
    assert!(machine.bus.physical_memory().watch_pending_for(1));
    engine_b.drain_code_watch(machine.bus.physical_memory());
    let walk = super::super::fast_translate(
        machine.bus.physical_memory(),
        &paging,
        DATA_PTR,
        super::super::WalkKind::Write,
        false,
    )
    .expect("write translation");
    engine_b.fill_fast(machine.bus.physical_memory(), DATA_PTR, &walk, true);
    assert!(
        super::super::view_host(
            engine_b.tlbs(),
            &paging,
            PrivilegeLevel::Ring0,
            true,
            DATA_PTR,
            8,
        )
        .is_none(),
        "fill_fast must honor a sibling's watch"
    );
    machine.state.rip = CODE + 0x200;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_b, 2);
    assert_eq!(
        machine
            .bus
            .physical_memory()
            .take_code_watch_hits_for(0)
            .unwrap(),
        (vec![(DATA_PTR, 8)], false)
    );
}

#[test]
fn watch_bits_and_overflow_are_owned_by_each_engine() {
    let mut machine = Machine::new(103);
    machine.bus.set_execution_mode(ExecutionMode::Parallel);
    let memory = machine.bus.physical_memory();
    memory.set_code_watch_for(0, at(CODE), true);
    memory.set_code_watch_for(1, at(CODE), true);
    memory.set_code_watch_for(0, at(CODE), false);
    assert!(!memory.code_watch_for(0, at(CODE)));
    assert!(memory.code_watch_for(1, at(CODE)));

    memory.set_code_watch_for(1, at(CODE), false);
    memory.set_code_watch_for(0, at(CODE), true);
    memory.set_code_watch_for(1, at(DATA), true);
    for _ in 0..=(1 << 16) {
        memory.store_bytes(at(CODE), &[0x90], |_| {}).unwrap();
    }
    memory.store_bytes(at(DATA), &[0x90], |_| {}).unwrap();

    let (hits_a, overflow_a) = memory.take_code_watch_hits_for(0).unwrap();
    assert!(hits_a.is_empty());
    assert!(overflow_a);
    let (hits_b, overflow_b) = memory.take_code_watch_hits_for(1).unwrap();
    assert_eq!(hits_b, vec![(DATA, 1)]);
    assert!(!overflow_b);
}

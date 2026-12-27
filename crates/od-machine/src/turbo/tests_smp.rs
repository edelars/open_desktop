//! Focused two-engine tests for M1a code and page-table watches.

use super::*;
use crate::ExecutionMode;

// M1c-9 runs the generated code itself: each worker owns an independent engine and register
// state, while both engines access the same physical RAM. The small 2 MiB identity map keeps the
// fixture independent of the larger differential-test machine below.
#[cfg(target_arch = "aarch64")]
mod turbo_litmus {
    use super::*;
    use crate::page_walk::Long64ProbeConfig;
    use crate::turbo::{CodeMode, MemoryOrder, RunEnv, TurboEngine};
    use crate::{
        GuestPhysicalAddress, GuestPhysicalRange, MachineMemoryMap, MemoryRegionKind,
        MemoryRegionSpec, PhysicalMemory, RamLimits,
    };
    use od_isa::memory::{AccessContext, AccessOrigin, InstructionMode, PrivilegeLevel};
    use od_isa::{ARITHMETIC_FLAGS, CpuActivity, LongModeState, Register};
    use std::collections::HashSet;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicU8;
    use std::time::Duration;

    use crate::firmware_board::vcpu_quantum::fixture as board_fixture;
    use crate::firmware_board::vcpu_quantum::{quantum_result, run_shared_set_quantum};
    use crate::parallel_run::{ParallelConfig, ParallelFinish, QuantumCall, run_threads};
    use crate::turbo::TurboHook;
    use od_isa::cpuid::CpuidProfile;
    use od_isa::execute::{ControlRegisterPolicy, Cpl0ProfileSet, MovCr3Long64V1};
    use od_isa::hlt::HaltProfile;

    const RAM_BYTES: u64 = 2 << 20;
    const PML4: u64 = 0x1000;
    const PDPT: u64 = 0x2000;
    const PD: u64 = 0x3000;
    const CODE_BASE: u64 = 0x10_000;
    const X: u64 = 0x20_000;
    const Y: u64 = X + 4;
    const XMC_DATA: u64 = 0x50_000;
    const STACK_A: u64 = RAM_BYTES - 0x1000;
    const STACK_B: u64 = RAM_BYTES - 0x2000;
    const CR0: u64 = (1 << 0) | (1 << 4) | (1 << 5) | (1 << 31);
    const CR4: u64 = 1 << 5;
    const EFER: u64 = (1 << 8) | (1 << 10) | (1 << 11);

    #[derive(Clone, Copy, Debug)]
    enum Litmus {
        MessagePassing,
        StoreBuffering,
        LoadBuffering,
        TwoPlusTwoWrites,
        StoreForwarding,
        StoreBufferingFence,
        StoreBufferingLock,
        StoreBufferingLockLocal,
        StoreBufferingLockXadd,
        StoreBufferingXchg,
        LockXadd,
        LockCmpxchgMutex,
        XchgMutex,
        UnlockedIncrement,
        IndependentReadsIndependentWrites,
    }

    impl Litmus {
        fn fixture(self) -> &'static str {
            match self {
                Self::MessagePassing => "mp",
                Self::StoreBuffering => "sb",
                Self::LoadBuffering => "lb",
                Self::TwoPlusTwoWrites => "2+2w",
                Self::StoreForwarding => "store-forwarding",
                Self::StoreBufferingFence => "sb-mfence",
                Self::StoreBufferingLock => "sb-lock",
                Self::StoreBufferingLockLocal => "sb-lock-local",
                Self::StoreBufferingLockXadd => "sb-lock-xadd",
                Self::StoreBufferingXchg => "sb-xchg",
                Self::LockXadd => "lock-xadd",
                Self::LockCmpxchgMutex => "lock-cmpxchg-mutex",
                Self::XchgMutex => "xchg-mutex",
                Self::UnlockedIncrement => "unlocked-inc",
                Self::IndependentReadsIndependentWrites => "iriw",
            }
        }

        fn cpu_count(self) -> usize {
            match self {
                Self::IndependentReadsIndependentWrites => 4,
                _ => 2,
            }
        }
    }

    fn address(value: u64) -> GuestPhysicalAddress {
        GuestPhysicalAddress::new(value)
    }

    fn memory() -> PhysicalMemory {
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(
                GuestPhysicalRange::new(address(0), RAM_BYTES).unwrap(),
                MemoryRegionKind::Ram,
            )],
        )
        .unwrap();
        let memory = PhysicalMemory::new(&map, RamLimits::new(RAM_BYTES)).unwrap();
        // PML4[0] -> PDPT[0] -> 2 MiB identity mapped page.
        memory.store_u64(address(PML4), PDPT | 3, |_| {}).unwrap();
        memory.store_u64(address(PDPT), PD | 3, |_| {}).unwrap();
        memory.store_u64(address(PD), 0x83, |_| {}).unwrap();
        memory
    }

    fn store_program(memory: &PhysicalMemory, address: u64, bytes: &[u8]) {
        memory
            .store_bytes(self::address(address), bytes, |_| {})
            .unwrap();
    }

    fn store(address: u64, value: u32) -> [u8; 11] {
        // mov dword ptr [disp32], imm32 (absolute SIB address form used by the fixtures).
        let mut bytes = [0u8; 11];
        bytes[..3].copy_from_slice(&[0xC7, 0x04, 0x25]);
        bytes[3..7].copy_from_slice(&(address as u32).to_le_bytes());
        bytes[7..].copy_from_slice(&value.to_le_bytes());
        bytes
    }

    fn load(register: u8, address: u64) -> [u8; 7] {
        // mov r32, dword ptr [disp32] (absolute SIB address form).
        let mut bytes = [0u8; 7];
        bytes[..3].copy_from_slice(&[0x8B, 0x04 | (register << 3), 0x25]);
        bytes[3..].copy_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn inc(address: u64) -> [u8; 7] {
        // inc dword ptr [disp32]
        let mut bytes = [0u8; 7];
        bytes[..3].copy_from_slice(&[0xFF, 0x04, 0x25]);
        bytes[3..].copy_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn lock_inc(address: u64) -> Vec<u8> {
        let mut bytes = vec![0xF0, 0xFF, 0x04, 0x25];
        bytes.extend_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn store_eax(address: u64) -> Vec<u8> {
        let mut bytes = vec![0x89, 0x04, 0x25];
        bytes.extend_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn lock_xadd(address: u64, register: u8) -> Vec<u8> {
        let mut bytes = vec![0xF0, 0x0F, 0xC1, 0x04 | (register << 3), 0x25];
        bytes.extend_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn lock_cmpxchg(address: u64, register: u8) -> Vec<u8> {
        let mut bytes = vec![0xF0, 0x0F, 0xB1, 0x04 | (register << 3), 0x25];
        bytes.extend_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn xchg(address: u64, register: u8) -> Vec<u8> {
        let mut bytes = vec![0x87, 0x04 | (register << 3), 0x25];
        bytes.extend_from_slice(&(address as u32).to_le_bytes());
        bytes
    }

    fn programs(litmus: Litmus) -> Vec<Vec<u8>> {
        let mut programs = vec![Vec::new(); litmus.cpu_count()];
        match litmus {
            Litmus::MessagePassing => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&store(Y, 1));
                programs[1].extend_from_slice(&load(0, Y));
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::StoreBuffering => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&load(0, Y));
                programs[1].extend_from_slice(&store(Y, 1));
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::LoadBuffering => {
                programs[0].extend_from_slice(&load(0, Y));
                programs[0].extend_from_slice(&store(X, 1));
                programs[1].extend_from_slice(&load(3, X));
                programs[1].extend_from_slice(&store(Y, 1));
            }
            Litmus::TwoPlusTwoWrites => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&store(Y, 1));
                programs[1].extend_from_slice(&store(Y, 2));
                programs[1].extend_from_slice(&store(X, 2));
            }
            Litmus::StoreForwarding => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&load(0, X));
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::StoreBufferingFence => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&[0x0F, 0xAE, 0xF0]); // mfence
                programs[0].extend_from_slice(&load(0, Y));
                programs[1].extend_from_slice(&store(Y, 1));
                programs[1].extend_from_slice(&[0x0F, 0xAE, 0xF0]); // mfence
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::StoreBufferingLock | Litmus::StoreBufferingLockLocal => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&lock_inc(X + 0x10));
                programs[0].extend_from_slice(&load(0, Y));
                programs[1].extend_from_slice(&store(Y, 1));
                if matches!(litmus, Litmus::StoreBufferingLock) {
                    programs[1].extend_from_slice(&lock_inc(X + 0x10));
                }
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::StoreBufferingLockXadd => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&lock_xadd(X + 0x10, 1));
                programs[0].extend_from_slice(&load(0, Y));
                programs[1].extend_from_slice(&store(Y, 1));
                programs[1].extend_from_slice(&lock_xadd(X + 0x10, 2));
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::StoreBufferingXchg => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[0].extend_from_slice(&xchg(X + 0x10, 0));
                programs[0].extend_from_slice(&load(0, Y));
                programs[1].extend_from_slice(&store(Y, 1));
                programs[1].extend_from_slice(&xchg(X + 0x10, 0));
                programs[1].extend_from_slice(&load(3, X));
            }
            Litmus::LockXadd => {
                programs[0].extend_from_slice(&lock_xadd(X, 0));
                programs[1].extend_from_slice(&lock_xadd(X, 3));
            }
            Litmus::LockCmpxchgMutex => {
                programs[0].extend_from_slice(&lock_cmpxchg(X, 3));
                programs[1].extend_from_slice(&lock_cmpxchg(X, 3));
            }
            Litmus::XchgMutex => {
                programs[0].extend_from_slice(&xchg(X, 3));
                programs[1].extend_from_slice(&xchg(X, 3));
            }
            Litmus::UnlockedIncrement => {
                programs[0].extend_from_slice(&inc(X));
                programs[1].extend_from_slice(&inc(X));
            }
            Litmus::IndependentReadsIndependentWrites => {
                programs[0].extend_from_slice(&store(X, 1));
                programs[1].extend_from_slice(&store(Y, 1));
                programs[2].extend_from_slice(&load(0, X));
                programs[2].extend_from_slice(&load(3, Y));
                programs[3].extend_from_slice(&load(1, Y));
                programs[3].extend_from_slice(&load(2, X));
            }
        }
        programs
    }

    fn instruction_count(litmus: Litmus, cpu: usize) -> u64 {
        match litmus {
            Litmus::MessagePassing
            | Litmus::StoreBuffering
            | Litmus::LoadBuffering
            | Litmus::TwoPlusTwoWrites => 2,
            Litmus::StoreBufferingLock
            | Litmus::StoreBufferingLockLocal
            | Litmus::StoreBufferingLockXadd
            | Litmus::StoreBufferingXchg => {
                if matches!(litmus, Litmus::StoreBufferingLockLocal) && cpu == 1 {
                    2
                } else {
                    3
                }
            }
            Litmus::LockXadd | Litmus::LockCmpxchgMutex | Litmus::XchgMutex => 1,
            Litmus::StoreForwarding => {
                if cpu == 0 {
                    2
                } else {
                    1
                }
            }
            Litmus::StoreBufferingFence => 3,
            Litmus::UnlockedIncrement => 1,
            Litmus::IndependentReadsIndependentWrites => {
                if cpu < 2 {
                    1
                } else {
                    2
                }
            }
        }
    }

    fn run_generated(
        engine: &mut TurboEngine,
        memory: &PhysicalMemory,
        state: &mut LongModeState,
        budget: u64,
        native_stop: Option<&AtomicU8>,
    ) -> crate::turbo::TurboOutcome {
        run_generated_with_boundary(engine, memory, state, budget, native_stop, None)
    }

    fn run_generated_with_boundary(
        engine: &mut TurboEngine,
        memory: &PhysicalMemory,
        state: &mut LongModeState,
        budget: u64,
        native_stop: Option<&AtomicU8>,
        boundary: Option<&mut dyn FnMut(&mut LongModeState) -> crate::turbo::TurboBoundary>,
    ) -> crate::turbo::TurboOutcome {
        let paging = Long64ProbeConfig::new(CR0, PML4, CR4, EFER).unwrap();
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        let mut defined = ARITHMETIC_FLAGS;
        let mut quantum_base = 0;
        let mut instruction_budget = budget;
        let mut env = RunEnv {
            ram: memory,
            paging,
            context,
            engine: std::ptr::null_mut(),
            rdtsc: None,
            parallel_rdtsc: None,
            fast: None,
            irq: None,
            executed_at_start: 0,
            quantum_base: &mut quantum_base,
            instruction_budget: &mut instruction_budget,
            cpl: 0,
            mode: CodeMode::Supervisor,
            tick: None,
            tsc_next: None,
            fp: None,
            fp_sse_declared: false,
            mmio: None,
            port: None,
            cr8: None,
            native_stop,
            kick_peer: None,
            privileged: None,
        };
        engine.run_with_boundary(&mut env, state, &mut defined, budget, false, boundary)
    }

    fn long_state(rip: u64) -> LongModeState {
        long_state_on_stack(rip, STACK_A)
    }

    fn long_state_on_stack(rip: u64, rsp: u64) -> LongModeState {
        let mut state = LongModeState {
            rip,
            rflags: 2,
            cr0: Some(CR0),
            cr3: Some(PML4),
            xcr0: None,
            cr4: Some(CR4),
            cs_selector: Some(0x08),
            ..LongModeState::default()
        };
        state.gpr[Register::Rsp as usize] = rsp;
        state.activity = Some(CpuActivity::Running);
        state
    }

    #[test]
    fn native_retired_count_is_a_guest_instruction_prefix_at_exits() {
        // Two native instructions followed by RDTSC: the translated block returns at the
        // RDTSC boundary, so exactly the two-instruction prefix has retired.
        let mut memory = memory();
        store_program(
            &memory,
            CODE_BASE,
            &[0x48, 0xff, 0xc3, 0x48, 0xff, 0xc3, 0x0f, 0x31],
        );
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        let mut state = long_state(CODE_BASE);
        let outcome = run_generated(&mut engine, &memory, &mut state, 20, None);
        assert_eq!(outcome.exit, crate::turbo::TurboExit::Slow, "{outcome:?}");
        assert_eq!(outcome.retired, 2, "{outcome:?}");
        assert_eq!(state.rip, CODE_BASE + 6);

        // A translated instruction prefix followed by a load from an unmapped page exits before
        // the load. The general path owns the #PF; Turbo reports only the earlier retired prefix.
        store_program(&memory, CODE_BASE, &[0x48, 0xff, 0xc3, 0x48, 0x8b, 0x03]);
        engine.reset(&memory);
        let mut state = long_state(CODE_BASE);
        state.gpr[Register::Rbx as usize] = RAM_BYTES + 0x1000;
        let outcome = run_generated(&mut engine, &memory, &mut state, 20, None);
        assert_eq!(outcome.exit, crate::turbo::TurboExit::Slow, "{outcome:?}");
        assert_eq!(outcome.retired, 1, "{outcome:?}");
        assert_eq!(state.rip, CODE_BASE + 3);
        assert_eq!(state.gpr[Register::Rbx as usize], RAM_BYTES + 0x1001);
    }

    #[test]
    fn opt_in_rip_hit_counts_only_retired_native_prefix_candidates() {
        let mut memory = memory();
        store_program(
            &memory,
            CODE_BASE,
            &[0x48, 0xff, 0xc3, 0x48, 0xff, 0xc3, 0x0f, 0x31],
        );
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        let spec = crate::GuestRipHitSpec {
            elf_sha256: "a5".repeat(32),
            load_bias: CODE_BASE,
            candidates: vec![
                crate::GuestRipHitCandidate {
                    elf_vaddr: 0,
                    expected_bytes: vec![0x48, 0xff, 0xc3],
                    form_tag: "INC.RBX".to_owned(),
                    symbol: None,
                },
                crate::GuestRipHitCandidate {
                    elf_vaddr: 3,
                    expected_bytes: vec![0x48, 0xff, 0xc3],
                    form_tag: "INC.RBX".to_owned(),
                    symbol: Some("second_inc".to_owned()),
                },
                crate::GuestRipHitCandidate {
                    elf_vaddr: 6,
                    expected_bytes: vec![0x0f, 0x31],
                    form_tag: "RDTSC".to_owned(),
                    symbol: None,
                },
            ],
        };
        assert!(engine.enable_guest_rip_hits(spec));
        let mut state = long_state(CODE_BASE);
        let outcome = run_generated(&mut engine, &memory, &mut state, 20, None);
        assert_eq!(outcome.exit, crate::turbo::TurboExit::Slow, "{outcome:?}");
        assert_eq!(outcome.retired, 2, "{outcome:?}");
        let counts = engine.guest_rip_hit_counts().expect("diagnostic enabled");
        assert_eq!(counts.len(), 3);
        assert_eq!(
            (counts[0].native_retired, counts[0].slow_step_retired),
            (1, 0)
        );
        assert_eq!(
            (counts[1].native_retired, counts[1].slow_step_retired),
            (1, 0)
        );
        assert_eq!(
            (counts[2].native_retired, counts[2].slow_step_retired),
            (0, 0)
        );
        assert_eq!(counts[0].capture_status, "captured");
        assert_eq!(counts[2].capture_status, "validated_not_retired");
    }

    #[test]
    fn tso_movups_zero_then_pointer_handoff_is_visible_before_reuse() {
        use od_isa::execute::GuestFpState;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Instant;
        const OBJECT: u64 = 0x40_000;
        const POINTER: u64 = 0x48_000;
        const ACK: u64 = POINTER + 16;
        const ROUNDS: usize = 64;
        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        // Producer: zero, publish, wait for guest ACK, then write DONE before reuse.
        store_program(
            &memory,
            CODE_BASE,
            &[
                0x0f, 0x57, 0xc0, 0x0f, 0x11, 0x47, 0x38, 0x48, 0x89, 0x3e, 0x83, 0x3a, 0x01, 0x75,
                0xfb, 0xc7, 0x42, 0x04, 1, 0, 0, 0, 0xeb, 0xfe,
            ],
        );
        // Consumer: acquire pointer, retry if zero, load dependent qword, acknowledge, loop.
        store_program(
            &memory,
            CODE_BASE + 0x1000,
            &[
                0x48, 0x8b, 0x06, 0x48, 0x85, 0xc0, 0x74, 0xf8, 0x48, 0x8b, 0x58, 0x40, 0xc7, 0x02,
                1, 0, 0, 0, 0xeb, 0xfe,
            ],
        );
        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        let start = Barrier::new(3);
        let finished = Barrier::new(3);
        let observed = AtomicU64::new(u64::MAX);
        let observed_pointer = AtomicU64::new(u64::MAX);
        let failed = AtomicU64::new(0);
        let stats: [[AtomicU64; 4]; 2] =
            std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0)));
        let warm_stats: [[AtomicU64; 4]; 2] =
            std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0)));
        std::thread::scope(|scope| {
            for (cpu, arena) in arenas.into_iter().enumerate() {
                let (
                    start,
                    finished,
                    observed,
                    observed_pointer,
                    failed,
                    stats,
                    warm_stats,
                    memory,
                ) = (
                    &start,
                    &finished,
                    &observed,
                    &observed_pointer,
                    &failed,
                    &stats,
                    &warm_stats,
                    &memory,
                );
                scope.spawn(move || {
                    let mut engine =
                        TurboEngine::new_for_vcpu_order(cpu, MemoryOrder::Tso, arena).unwrap();
                    engine.reset(memory);
                    let mut state = long_state(CODE_BASE + cpu as u64 * 0x1000);
                    // Arm both code watches before the first start barrier, while
                    // neither engine has run. A late consumer registration would
                    // revoke the producer's warm write translation for OBJECT.
                    memory.set_code_watch_for(cpu, address(state.rip), true);
                    state.cr4 = Some(CR4 | (1 << 9));
                    state.gpr[Register::Rdi as usize] = OBJECT;
                    state.gpr[Register::Rsi as usize] = POINTER;
                    state.gpr[Register::Rdx as usize] = ACK;
                    let mut fp = GuestFpState::initial();
                    let paging = Long64ProbeConfig::new(CR0, PML4, CR4 | (1 << 9), EFER).unwrap();
                    let context = AccessContext {
                        mode: InstructionMode::Long64,
                        privilege: PrivilegeLevel::Ring0,
                        origin: AccessOrigin::Explicit,
                    };
                    let mut defined = ARITHMETIC_FLAGS;
                    let mut quantum_base = 0;
                    let mut instruction_budget = 64;
                    for round in 0..ROUNDS {
                        start.wait();
                        if failed.load(Ordering::SeqCst) != 0 {
                            finished.wait();
                            continue;
                        }
                        state.rip = CODE_BASE + cpu as u64 * 0x1000;
                        state.gpr[Register::Rax as usize] = 0;
                        state.gpr[Register::Rbx as usize] = u64::MAX;
                        let mut env = RunEnv {
                            ram: memory,
                            paging,
                            context,
                            engine: std::ptr::null_mut(),
                            rdtsc: None,
                            parallel_rdtsc: None,
                            fast: None,
                            irq: None,
                            executed_at_start: 0,
                            quantum_base: &mut quantum_base,
                            instruction_budget: &mut instruction_budget,
                            cpl: 0,
                            mode: CodeMode::Supervisor,
                            tick: None,
                            tsc_next: None,
                            fp: Some(&mut fp),
                            fp_sse_declared: true,
                            mmio: None,
                            port: None,
                            cr8: None,
                            native_stop: None,
                            kick_peer: None,
                            privileged: None,
                        };
                        let deadline = Instant::now() + Duration::from_secs(5);
                        let completion = if cpu == 0 { ACK + 4 } else { ACK };
                        while memory.load_u32(address(completion)).unwrap() == 0 {
                            let out = engine.run(&mut env, &mut state, &mut defined, 64, false);
                            if out.retired == 0 || Instant::now() >= deadline {
                                failed.fetch_or(1 << cpu, Ordering::SeqCst);
                                break;
                            }
                        }
                        if cpu == 1 {
                            observed.store(state.gpr[Register::Rbx as usize], Ordering::SeqCst);
                            observed_pointer
                                .store(state.gpr[Register::Rax as usize], Ordering::SeqCst);
                        }
                        if round == 0 {
                            for (i, value) in [
                                engine.stats.retired,
                                engine.stats.helper_reads,
                                engine.stats.helper_writes,
                                engine.stats.slow_exits,
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                warm_stats[cpu][i].store(value, Ordering::SeqCst);
                            }
                        }
                        finished.wait();
                    }
                    for (i, value) in [
                        engine.stats.retired,
                        engine.stats.helper_reads,
                        engine.stats.helper_writes,
                        engine.stats.slow_exits,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        stats[cpu][i].store(value, Ordering::SeqCst);
                    }
                });
            }
            for round in 0..ROUNDS {
                memory
                    .store_bytes(address(OBJECT + 0x38), &[0xa5; 16], |_| {})
                    .unwrap();
                memory.store_u64(address(POINTER), 0, |_| {}).unwrap();
                memory.store_u32(address(ACK), 0, |_| {}).unwrap();
                memory.store_u32(address(ACK + 4), 0, |_| {}).unwrap();
                observed.store(u64::MAX, Ordering::SeqCst);
                observed_pointer.store(u64::MAX, Ordering::SeqCst);
                start.wait();
                finished.wait();
                let mut bytes = [0; 16];
                memory
                    .load_bytes(address(OBJECT + 0x38), &mut bytes)
                    .unwrap();
                if memory.load_u32(address(ACK)).unwrap() != 1
                    || memory.load_u32(address(ACK + 4)).unwrap() != 1
                    || observed.load(Ordering::SeqCst) != 0
                    || observed_pointer.load(Ordering::SeqCst) != OBJECT
                    || memory.load_u64(address(POINTER)).unwrap() != OBJECT
                    || bytes != [0; 16]
                {
                    failed.fetch_or(4, Ordering::SeqCst);
                    eprintln!("TSO handoff failed at round {round}");
                }
            }
        });
        let counts: Vec<Vec<u64>> = stats
            .iter()
            .map(|row| row.iter().map(|v| v.load(Ordering::SeqCst)).collect())
            .collect();
        let warm: Vec<Vec<u64>> = warm_stats
            .iter()
            .map(|row| row.iter().map(|v| v.load(Ordering::SeqCst)).collect())
            .collect();
        assert_eq!(
            failed.load(Ordering::SeqCst),
            0,
            "handoff failed or timed out"
        );
        assert!(counts[0][0] >= 5 * ROUNDS as u64);
        assert_eq!(
            (counts[0][3], counts[1][3]),
            (0, 0),
            "no instruction may fall back to general execution"
        );
        for cpu in 0..2 {
            assert_eq!(
                &counts[cpu][1..3],
                &warm[cpu][1..3],
                "vCPU {cpu}: later rounds must not use memory helpers"
            );
        }
        eprintln!(
            "TSO handoff [retired,helper_reads,helper_writes,slow_exits]: total={counts:?}, first_round={warm:?}"
        );
    }

    #[test]
    fn exact_boundary_batch_polls_each_single_entry_and_skips_the_final_poll() {
        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        let mut code = Vec::new();
        for _ in 0..16 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]); // inc rbx
        }
        code.push(0xf4);
        store_program(&memory, CODE_BASE, &code);
        let Some(arena) = crate::turbo::test_arena_parts(1)
            .and_then(|mut arenas| (!arenas.is_empty()).then(|| arenas.remove(0)))
        else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT arena required on target host"
            );
            return;
        };
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("TSO turbo engine");
        engine.reset(&memory);
        // A segment of one instruction: the callback after every instruction.
        engine.poll_segment = 1;
        let mut warm = long_state(CODE_BASE);
        assert_eq!(
            run_generated(&mut engine, &memory, &mut warm, 1, None).retired,
            1
        );

        struct UnstableSource {
            polls: std::sync::Arc<std::sync::atomic::AtomicU64>,
        }
        impl crate::irq_source::BoardIrqSource for UnstableSource {
            fn pending_vector(&self) -> Option<u8> {
                let poll = self
                    .polls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                (poll == 5).then_some(0x51)
            }

            fn acknowledge(&mut self, _: u8) {}

            fn next_deadline_ns(&self) -> Option<u64> {
                None
            }
        }
        let polls = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut source = UnstableSource {
            polls: polls.clone(),
        };
        let mut irq_counters = crate::irq_source::IrqCounters::default();
        let mut irq_hook = crate::irq_source::IrqBoundaryHook {
            source: &mut source,
            counters: &mut irq_counters,
            delivered_mirror: None,
            boundary_flags: 0,
            device_accesses: None,
            polled: None,
            observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
            cr8: None,
        };
        let mut poll = |state: &mut LongModeState| {
            crate::paged_memory_adapter::poll_pending_irq(&mut irq_hook, state).map_or(
                crate::turbo::TurboBoundary::Continue,
                crate::turbo::TurboBoundary::Irq,
            )
        };
        let runs_before = engine.stats.runs;
        let retired_before = engine.stats.retired;
        let mut state = long_state(CODE_BASE);
        state.rflags |= 1 << 9;
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        let outcome = run_generated_with_boundary(
            &mut engine,
            &memory,
            &mut state,
            20,
            None,
            Some(&mut poll),
        );
        assert_eq!(
            outcome.exit,
            crate::turbo::TurboExit::Budget,
            "{outcome:?}, polls={}",
            polls.load(std::sync::atomic::Ordering::Relaxed)
        );
        assert_eq!(
            outcome.boundary,
            Some(crate::turbo::TurboBoundary::Irq(0x51)),
            "{outcome:?}, polls={}",
            polls.load(std::sync::atomic::Ordering::Relaxed)
        );
        assert_eq!(outcome.retired, 5);
        assert_eq!(state.rip, CODE_BASE + 15);
        assert_eq!(state.gpr[Register::Rbx as usize], 5);
        assert_eq!(polls.load(std::sync::atomic::Ordering::Relaxed), 5);
        assert_eq!(engine.stats.runs - runs_before, 1);
        assert_eq!(engine.stats.retired - retired_before, 5);

        // A caller-budget-ending instruction has no following boundary poll.
        let mut final_polls = 0;
        let mut poll_final = |_: &mut LongModeState| {
            final_polls += 1;
            crate::turbo::TurboBoundary::Continue
        };
        let mut final_state = long_state(CODE_BASE);
        let completed = run_generated_with_boundary(
            &mut engine,
            &memory,
            &mut final_state,
            4,
            None,
            Some(&mut poll_final),
        );
        assert_eq!(completed.exit, crate::turbo::TurboExit::Budget);
        assert_eq!(completed.boundary, None);
        assert_eq!(completed.retired, 4);
        assert_eq!(final_polls, 3);
    }

    // ---- the segments of `run_with_boundary`, the short quantum and the reused single ----------

    /// The instructions of the block of [`segment_loop`].
    const LOOP_BLOCK: u64 = 8;
    /// The iterations [`segment_loop`] starts with (far more than any budget below).
    const LOOP_COUNT: u64 = 1 << 20;

    /// `loop: inc rbx (six times); dec ecx; jnz loop; hlt` at `CODE_BASE`: one block of
    /// [`LOOP_BLOCK`] instructions that links to itself.
    fn segment_loop(memory: &PhysicalMemory) {
        let mut code = Vec::new();
        for _ in 0..6 {
            code.extend_from_slice(&[0x48, 0xff, 0xc3]); // inc rbx
        }
        code.extend_from_slice(&[0xff, 0xc9]); // dec ecx
        code.extend_from_slice(&[0x75, (-(code.len() as i8) - 2) as u8]); // jnz loop
        code.push(0xf4);
        store_program(memory, CODE_BASE, &code);
    }

    fn segment_loop_state() -> LongModeState {
        let mut state = long_state(CODE_BASE);
        state.gpr[Register::Rcx as usize] = LOOP_COUNT;
        state
    }

    /// The instructions [`segment_loop`] retired from [`segment_loop_state`] to `state`.
    fn loop_retired(state: &LongModeState) -> u64 {
        let decremented = LOOP_COUNT - (state.gpr[Register::Rcx as usize] & 0xffff_ffff);
        match state.rip - CODE_BASE {
            // At the JNZ: its DEC has retired.
            20 => (decremented - 1) * LOOP_BLOCK + 7,
            offset => decremented * LOOP_BLOCK + offset / 3,
        }
    }

    /// A TSO engine of a vCPU over `memory` (`None`: no executable arena on this host).
    fn tso_engine(memory: &PhysicalMemory) -> Option<Box<TurboEngine>> {
        let Some(arena) = crate::turbo::test_arena_parts(1)
            .and_then(|mut arenas| (!arenas.is_empty()).then(|| arenas.remove(0)))
        else {
            assert!(
                !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "MAP_JIT arena required on target host"
            );
            return None;
        };
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("TSO turbo engine");
        engine.reset(memory);
        Some(engine)
    }

    fn parallel_loop_memory() -> PhysicalMemory {
        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        segment_loop(&memory);
        memory
    }

    /// The instruction counts at which `run_with_boundary` polls over [`segment_loop`] with a
    /// segment of `segment` (1, or a block or more) and a budget of `budget`: a segment runs the
    /// blocks that fit in it and is polled at its end, early when the next block does not fit while
    /// the budget goes on; the last segment of the budget runs its rest one instruction at a time
    /// and is not polled (nor is the boundary after the last instruction).
    fn segment_polls(segment: u64, budget: u64) -> Vec<u64> {
        let mut polls = Vec::new();
        let mut retired = 0;
        while retired < budget {
            let length = segment.min(budget - retired);
            let blocks = length / LOOP_BLOCK * LOOP_BLOCK;
            retired += if blocks == 0 || retired + length == budget {
                length
            } else {
                blocks
            };
            if retired < budget {
                polls.push(retired);
            }
        }
        polls
    }

    #[test]
    fn segments_poll_where_they_end_and_retire_exactly_the_budget() {
        let memory = parallel_loop_memory();
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        for (segment, budget) in [
            (1, 1),
            (1, 20),
            (64, 1),
            (64, 64),
            (64, 65),
            (64, 192),
            (64, 197),
            (60, 1000),
            (100, 7),
            (4096, 3),
            (4096, 4096),
            (4096, 10_000),
        ] {
            engine.poll_segment = segment as i64;
            let mut polls = Vec::new();
            let mut poll = |state: &mut LongModeState| {
                if segment > 1 {
                    // A segment of a block or more ends between two blocks.
                    assert_eq!(state.rip, CODE_BASE, "segment {segment}, budget {budget}");
                }
                polls.push(loop_retired(state));
                crate::turbo::TurboBoundary::Continue
            };
            let retired_before = engine.stats.retired;
            let mut state = segment_loop_state();
            let outcome = run_generated_with_boundary(
                &mut engine,
                &memory,
                &mut state,
                budget,
                None,
                Some(&mut poll),
            );
            let case = format!("segment {segment}, budget {budget}: {outcome:?}");
            assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget, "{case}");
            assert_eq!(outcome.retired, budget, "{case}");
            assert_eq!(engine.stats.retired - retired_before, budget, "{case}");
            assert_eq!(loop_retired(&state), budget, "{case}");
            // The boundary after the last instruction is the caller's.
            assert_eq!(outcome.boundary, None, "{case}");
            assert_eq!(polls, segment_polls(segment, budget), "{case}");
            // The run without a callback ends in the same state.
            let mut reference = segment_loop_state();
            let plain = run_generated(&mut engine, &memory, &mut reference, budget, None);
            assert_eq!(plain.retired, budget, "{case}");
            assert_eq!(state.rip, reference.rip, "{case}");
            assert_eq!(state.gpr, reference.gpr, "{case}");
            assert_eq!(state.rflags, reference.rflags, "{case}");
        }
    }

    #[test]
    fn a_vector_polled_at_a_segment_end_stops_the_run_at_that_boundary() {
        let memory = parallel_loop_memory();
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        for (segment, at) in [(1, 5), (64, 192), (60, 168), (4096, 8192)] {
            engine.poll_segment = segment as i64;
            let mut polls = 0;
            let mut poll = |state: &mut LongModeState| {
                polls += 1;
                if loop_retired(state) == at {
                    crate::turbo::TurboBoundary::Irq(0x51)
                } else {
                    crate::turbo::TurboBoundary::Continue
                }
            };
            let mut state = segment_loop_state();
            let outcome = run_generated_with_boundary(
                &mut engine,
                &memory,
                &mut state,
                1 << 20,
                None,
                Some(&mut poll),
            );
            let case = format!("segment {segment}: {outcome:?}");
            assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget, "{case}");
            assert_eq!(
                outcome.boundary,
                Some(crate::turbo::TurboBoundary::Irq(0x51)),
                "{case}"
            );
            assert_eq!(outcome.retired, at, "{case}");
            assert_eq!(loop_retired(&state), at, "{case}");
            assert_eq!(
                polls,
                segment_polls(segment, 1 << 20)
                    .iter()
                    .take_while(|&&poll| poll <= at)
                    .count(),
                "{case}"
            );
        }
    }

    #[test]
    fn a_kick_seen_between_segments_ends_the_run_and_is_consumed() {
        let memory = parallel_loop_memory();
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        engine.poll_segment = 64;
        let stop = AtomicU8::new(0);
        let mut polls = 0;
        let mut poll = |_: &mut LongModeState| {
            polls += 1;
            if polls == 2 {
                stop.store(1, std::sync::atomic::Ordering::SeqCst);
            }
            crate::turbo::TurboBoundary::Continue
        };
        let mut state = segment_loop_state();
        let outcome = run_generated_with_boundary(
            &mut engine,
            &memory,
            &mut state,
            1 << 20,
            Some(&stop),
            Some(&mut poll),
        );
        assert_eq!(outcome.exit, crate::turbo::TurboExit::Kick, "{outcome:?}");
        assert_eq!(outcome.retired, 128);
        assert_eq!(loop_retired(&state), 128);
        assert_eq!(polls, 2);
        assert_eq!(stop.load(std::sync::atomic::Ordering::SeqCst), 0);
        // A kick before the run: nothing runs, also with the short quantum.
        engine.short_quantum = true;
        stop.store(1, std::sync::atomic::Ordering::SeqCst);
        let mut state = segment_loop_state();
        let outcome = run_generated(&mut engine, &memory, &mut state, 100, Some(&stop));
        assert_eq!(outcome.exit, crate::turbo::TurboExit::Kick, "{outcome:?}");
        assert_eq!(outcome.retired, 0);
        assert_eq!(stop.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// What generated code leaves for on its own ends the run inside a segment at once, without
    /// a poll: an STI (the loop owns the boundary after its shadow), an RDTSC, a form of the general
    /// step (POPF), HLT.
    #[test]
    fn generated_exits_end_a_long_segment_at_once() {
        let inc = [0x48, 0xff, 0xc3];
        let incs = |count: usize| inc.repeat(count);
        let cases: [(&str, Vec<u8>, u64, u64, crate::turbo::TurboExit); 4] = [
            (
                "sti",
                [incs(3), vec![0xfb], incs(3), vec![0xf4]].concat(),
                4,
                10,
                crate::turbo::TurboExit::Budget,
            ),
            (
                "rdtsc",
                [incs(3), vec![0x0f, 0x31], incs(3), vec![0xf4]].concat(),
                3,
                9,
                // No time source in this run: the RDTSC is the general step's.
                crate::turbo::TurboExit::Slow,
            ),
            (
                "popf",
                [incs(3), vec![0x9c, 0x9d], incs(3), vec![0xf4]].concat(),
                4,
                10,
                crate::turbo::TurboExit::Slow,
            ),
            (
                "hlt",
                [incs(3), vec![0xf4]].concat(),
                3,
                9,
                crate::turbo::TurboExit::Slow,
            ),
        ];
        for (name, code, retired, rip, exit) in cases {
            let mut memory = memory();
            memory.set_execution_mode(ExecutionMode::Parallel);
            store_program(&memory, CODE_BASE, &code);
            let Some(mut engine) = tso_engine(&memory) else {
                return;
            };
            assert_eq!(engine.poll_segment, 4096, "the default segment");
            let mut polls = 0;
            let mut poll = |_: &mut LongModeState| {
                polls += 1;
                crate::turbo::TurboBoundary::Continue
            };
            let mut state = long_state(CODE_BASE);
            state.sti_shadow = Some(od_isa::StiShadow::Clear);
            let outcome = run_generated_with_boundary(
                &mut engine,
                &memory,
                &mut state,
                1000,
                None,
                Some(&mut poll),
            );
            assert_eq!(outcome.exit, exit, "{name}: {outcome:?}");
            assert_eq!(outcome.retired, retired, "{name}: {outcome:?}");
            assert_eq!(state.rip, CODE_BASE + rip, "{name}");
            assert_eq!(state.gpr[Register::Rbx as usize], 3, "{name}");
            assert_eq!(polls, 0, "{name}");
        }
    }

    #[test]
    fn the_short_quantum_ends_at_a_block_that_does_not_fit_and_never_passes_the_budget() {
        let memory = parallel_loop_memory();
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        let stop = AtomicU8::new(0);
        for short in [false, true] {
            engine.short_quantum = short;
            for budget in (1..=40).chain([200, 1003]) {
                let mut state = segment_loop_state();
                let outcome = run_generated(&mut engine, &memory, &mut state, budget, Some(&stop));
                let case = format!("short {short}, budget {budget}: {outcome:?}");
                assert!(outcome.retired <= budget, "{case}");
                assert_eq!(loop_retired(&state), outcome.retired, "{case}");
                assert_eq!(stop.load(std::sync::atomic::Ordering::SeqCst), 0, "{case}");
                if short && budget > LOOP_BLOCK && budget % LOOP_BLOCK != 0 {
                    // The blocks that fit; the rest of the budget goes back to the machine.
                    assert_eq!(outcome.exit, crate::turbo::TurboExit::Kick, "{case}");
                    assert_eq!(outcome.retired, budget / LOOP_BLOCK * LOOP_BLOCK, "{case}");
                } else {
                    // Without the flag, a budget of whole blocks, or less than a block from the
                    // start (one instruction at a time to the end: a deadline is met exactly).
                    assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget, "{case}");
                    assert_eq!(outcome.retired, budget, "{case}");
                }
            }
        }
        // With segments: the last segment of the budget ends at the block that does not fit; a
        // segment shorter than the block (`poll_segment` 1) is not the end of the budget, and
        // neither is an earlier segment.
        for (segment, budget, retired, exit) in [
            (64, 133, 128, crate::turbo::TurboExit::Kick),
            (60, 1003, 1000, crate::turbo::TurboExit::Kick),
            (60, 1000, 1000, crate::turbo::TurboExit::Budget),
            (64, 128, 128, crate::turbo::TurboExit::Budget),
            (1, 20, 20, crate::turbo::TurboExit::Budget),
            (4096, 5, 5, crate::turbo::TurboExit::Budget),
        ] {
            engine.poll_segment = segment as i64;
            let mut polls = Vec::new();
            let mut poll = |state: &mut LongModeState| {
                polls.push(loop_retired(state));
                crate::turbo::TurboBoundary::Continue
            };
            let mut state = segment_loop_state();
            let outcome = run_generated_with_boundary(
                &mut engine,
                &memory,
                &mut state,
                budget,
                Some(&stop),
                Some(&mut poll),
            );
            let case = format!("segment {segment}, budget {budget}: {outcome:?}");
            assert_eq!(outcome.exit, exit, "{case}");
            assert_eq!(outcome.retired, retired, "{case}");
            assert_eq!(loop_retired(&state), retired, "{case}");
            assert_eq!(polls, segment_polls(segment, budget), "{case}");
        }
        // A segment of one instruction after a block of one instruction (the JNZ alone, from its
        // RIP): the next block does not fit in the segment, but the budget goes on.
        engine.poll_segment = 1;
        let mut polls = 0;
        let mut poll = |_: &mut LongModeState| {
            polls += 1;
            crate::turbo::TurboBoundary::Continue
        };
        let mut state = segment_loop_state();
        state.rip = CODE_BASE + 20;
        let outcome = run_generated_with_boundary(
            &mut engine,
            &memory,
            &mut state,
            20,
            Some(&stop),
            Some(&mut poll),
        );
        assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget, "{outcome:?}");
        assert_eq!(outcome.retired, 20, "{outcome:?}");
        assert_eq!(polls, 19);
        engine.short_quantum = false;
    }

    #[test]
    fn a_block_refused_by_the_budget_reuses_the_single_of_its_rip_until_the_page_changes() {
        let memory = parallel_loop_memory();
        let Some(mut engine) = tso_engine(&memory) else {
            return;
        };
        // Two blocks, then three instructions one at a time (the block at each RIP does not fit).
        let run = |engine: &mut TurboEngine| {
            let mut state = segment_loop_state();
            let outcome = run_generated(engine, &memory, &mut state, 2 * LOOP_BLOCK + 3, None);
            assert_eq!(outcome.retired, 2 * LOOP_BLOCK + 3, "{outcome:?}");
            state
        };
        let first = run(&mut engine);
        let (singles, reuses) = (engine.stats.singles, engine.stats.single_budget_reuses);
        let second = run(&mut engine);
        assert_eq!(second.gpr, first.gpr);
        assert_eq!(second.rip, first.rip);
        assert_eq!(engine.stats.singles - singles, 3);
        assert_eq!(
            engine.stats.single_budget_reuses - reuses,
            3,
            "{:?}",
            engine.stats
        );
        // The first instruction becomes `inc rdx`: the single of the old one is not run again.
        memory
            .store_bytes(address(CODE_BASE), &[0x48, 0xff, 0xc2], |_| {})
            .unwrap();
        let changed = run(&mut engine);
        assert_eq!(changed.gpr[Register::Rbx as usize], 2 * 5 + 2);
        assert_eq!(changed.gpr[Register::Rdx as usize], 2 + 1);
        // Reset drops the old image. The second Interleaved run reuses its own three singles.
        let mut interleaved = self::memory();
        interleaved.set_execution_mode(ExecutionMode::Interleaved);
        segment_loop(&interleaved);
        engine.reset(&interleaved);
        let reuses = engine.stats.single_budget_reuses;
        for expected_reuses in [0, 3] {
            let mut state = segment_loop_state();
            let outcome = run_generated(
                &mut engine,
                &interleaved,
                &mut state,
                2 * LOOP_BLOCK + 3,
                None,
            );
            assert_eq!(outcome.retired, 2 * LOOP_BLOCK + 3);
            assert_eq!(state.gpr, first.gpr);
            assert_eq!(state.rip, first.rip);
            assert_eq!(engine.stats.single_budget_reuses - reuses, expected_reuses);
        }
    }

    fn store_eax_abs(address: u64) -> Vec<u8> {
        let mut code = vec![0x89, 0x04, 0x25];
        code.extend_from_slice(&(address as u32).to_le_bytes());
        code
    }

    fn store_imm(address: u64, value: u32) -> Vec<u8> {
        let mut code = vec![0xC7, 0x04, 0x25];
        code.extend_from_slice(&(address as u32).to_le_bytes());
        code.extend_from_slice(&value.to_le_bytes());
        code
    }

    fn store_word_imm(address: u64, value: u16) -> Vec<u8> {
        let mut code = vec![0x66, 0xC7, 0x04, 0x25];
        code.extend_from_slice(&(address as u32).to_le_bytes());
        code.extend_from_slice(&value.to_le_bytes());
        code
    }

    fn load_eax_abs(address: u64) -> Vec<u8> {
        let mut code = vec![0x8B, 0x04, 0x25];
        code.extend_from_slice(&(address as u32).to_le_bytes());
        code
    }

    fn emit_jcc32(code: &mut Vec<u8>, condition: u8) -> usize {
        code.extend_from_slice(&[0x0F, 0x80 | condition]);
        let displacement = code.len();
        code.extend_from_slice(&[0; 4]);
        displacement
    }

    fn emit_jmp32(code: &mut Vec<u8>) -> usize {
        code.push(0xE9);
        let displacement = code.len();
        code.extend_from_slice(&[0; 4]);
        displacement
    }

    fn patch_rel32(code: &mut [u8], displacement: usize, target: usize) {
        let next = displacement + 4;
        let relative = (target as isize - next as isize) as i32;
        code[displacement..next].copy_from_slice(&relative.to_le_bytes());
    }

    fn patch_rip_rel32(code: &mut [u8], displacement: usize, rip: u64, target: u64) {
        let next = rip + displacement as u64 + 4;
        let relative = (target as i64 - next as i64) as i32;
        code[displacement..displacement + 4].copy_from_slice(&relative.to_le_bytes());
    }

    fn run_shared_turbo(
        call: QuantumCall<'_, '_>,
        cpuid: &CpuidProfile,
        halt: &HaltProfile,
    ) -> Result<
        crate::smp_scheduler::Executed,
        crate::smp_scheduler::RunFailure<crate::FirmwareBoardError>,
    > {
        let QuantumCall {
            env,
            vcpu,
            engine,
            cpu,
            lapic,
            source,
            gate,
            budget,
            consecutive_faults,
            stop,
            native_stop,
            kick_peer,
            machine_stop,
            fetch_cache,
            mut nvme_pending,
            ..
        } = call;
        let set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
            .with_cpu_owned_cr3(MovCr3Long64V1)
            .with_halt(halt)
            .with_cpuid(cpuid);
        let turbo = engine.map(|engine| TurboHook {
            engine,
            exact_irq_poll: false,
            short_quantum: false,
            native_stop,
            kick_peer,
            tick: None,
            fast_quantum: None,
        });
        run_shared_set_quantum(
            env,
            vcpu,
            cpu,
            lapic,
            source,
            Some(gate),
            budget,
            stop,
            None,
            &set,
            consecutive_faults,
            machine_stop,
            nvme_pending.as_deref_mut(),
            fetch_cache,
            None,
            None,
            turbo,
            None,
            None,
            false,
            None,
            |report, _irq, device_ns, _rdtsc_cpl, vcpu| {
                quantum_result(report, cpu, vcpu, device_ns)
            },
        )
    }

    fn shared_parallel_quantum(
        call: QuantumCall<'_, '_>,
    ) -> Result<
        crate::smp_scheduler::Executed,
        crate::smp_scheduler::RunFailure<crate::FirmwareBoardError>,
    > {
        const CPUID: CpuidProfile = CpuidProfile::X8664V1Stage4A;
        const HALT: HaltProfile = HaltProfile::Long64V1;
        run_shared_turbo(call, &CPUID, &HALT)
    }

    fn shared_kick_quantum(
        mut call: QuantumCall<'_, '_>,
    ) -> Result<
        crate::smp_scheduler::Executed,
        crate::smp_scheduler::RunFailure<crate::FirmwareBoardError>,
    > {
        // Let the guest writer poll in bounded turns so the peer gets scheduled. The peer's
        // generated backedge retains the unbounded quantum that makes the remote STOP necessary.
        if call.cpu == 0 {
            call.budget = call.budget.min(65_536);
        }
        shared_parallel_quantum(call)
    }

    fn finish_parallel_turbo(
        board: &mut crate::LoadedFirmwareBoard,
    ) -> crate::parallel_run::ParallelReport {
        let finished_in_time = std::sync::atomic::AtomicBool::new(false);
        let (report, ()) = run_threads(
            board,
            ParallelConfig {
                quantum: 65_536,
                budget: u64::MAX,
                ..ParallelConfig::default()
            },
            &shared_parallel_quantum,
            |control| {
                let finished = control.wait_finished(Duration::from_secs(60));
                finished_in_time.store(finished, std::sync::atomic::Ordering::SeqCst);
                if !finished {
                    let _ = control.stop_all(Duration::from_secs(5));
                    control.finish();
                }
            },
        )
        .expect("parallel turbo board run");
        assert!(
            finished_in_time.load(std::sync::atomic::Ordering::SeqCst),
            "parallel turbo guest exceeded the 60 second deadline: {report:?}"
        );
        report
    }

    fn xmc_writer(
        function: u64,
        ready: u64,
        flag: u64,
        ack: u64,
        clear_ack: u64,
        done: u64,
        rounds: u32,
    ) -> Vec<u8> {
        let mut code = Vec::new();
        let ready_loop = code.len();
        code.extend(load_eax_abs(ready));
        code.extend_from_slice(&[0x85, 0xC0]);
        let ready_branch = emit_jcc32(&mut code, 4);
        code.extend_from_slice(&[0x41, 0xB8, 1, 0, 0, 0]); // mov r8d, 1
        let loop_at = code.len();
        code.extend_from_slice(&[0x44, 0x89, 0xC0]); // mov eax, r8d
        code.extend(store_eax_abs(function + 1));
        code.extend(store_imm(flag, 1));
        let ack_wait = code.len();
        code.extend(load_eax_abs(ack));
        code.extend_from_slice(&[0x85, 0xC0]);
        let ack_branch = emit_jcc32(&mut code, 4);
        code.extend(store_imm(ack, 0));
        code.extend(store_imm(flag, 0));
        let clear_wait = code.len();
        code.extend(load_eax_abs(clear_ack));
        code.extend_from_slice(&[0x85, 0xC0]);
        let clear_branch = emit_jcc32(&mut code, 4);
        code.extend(store_imm(clear_ack, 0));
        code.extend_from_slice(&[0x41, 0xFF, 0xC0]); // inc r8d
        code.extend_from_slice(&[0x41, 0x81, 0xF8]); // cmp r8d, rounds + 1
        code.extend_from_slice(&rounds.saturating_add(1).to_le_bytes());
        let loop_branch = emit_jcc32(&mut code, 2); // jb loop
        code.extend(store_imm(done, 1));
        code.push(0xF4);
        let hlt_at = code.len() - 1;
        patch_rel32(&mut code, ready_branch, ready_loop);
        patch_rel32(&mut code, ack_branch, ack_wait);
        patch_rel32(&mut code, clear_branch, clear_wait);
        patch_rel32(&mut code, loop_branch, loop_at);
        let _ = hlt_at;
        code
    }

    #[test]
    fn remote_code_write_kicks_a_peer_out_of_a_generated_self_loop() {
        const READY: u64 = XMC_DATA + 0x80;
        const RESULT: u64 = XMC_DATA + 0x84;
        const ITERATIONS: u64 = XMC_DATA + 0x88;
        const PEER_CODE: u64 = CODE_BASE + 0x1000;
        let mut board = board_fixture::board(2);
        board_fixture::system(&mut board, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        // Keep both table sets away from code at 0x10000 and 0x11000.
        let cr3_0 = board_fixture::tables(&mut board, 0x80_000, 0x60_0000, 0);
        let cr3_1 = board_fixture::tables(&mut board, 0x88_000, 0x60_0000, 0);

        let mut writer = Vec::new();
        let wait_ready = writer.len();
        writer.extend(load_eax_abs(READY));
        writer.extend_from_slice(&[0x85, 0xC0]);
        let ready_branch = emit_jcc32(&mut writer, 4);
        let wait_iterations = writer.len();
        writer.extend(load_eax_abs(ITERATIONS));
        writer.extend_from_slice(&[0x3D, 2, 0, 0, 0]); // cmp eax, 2
        let iteration_branch = emit_jcc32(&mut writer, 2); // jb wait
        writer.extend(store_word_imm(PEER_CODE + 19, 0x9090));
        writer.push(0xF4);
        patch_rel32(&mut writer, ready_branch, wait_ready);
        patch_rel32(&mut writer, iteration_branch, wait_iterations);

        let mut peer = store_imm(READY, 1);
        let loop_at = peer.len();
        peer.extend_from_slice(&[0xF0, 0xFF, 0x04, 0x25]); // lock inc dword ptr [iterations]
        peer.extend_from_slice(&(ITERATIONS as u32).to_le_bytes());
        peer.extend_from_slice(&[0xEB, 0xF6]); // backedge to inc; patch only after >=2 iterations
        peer.extend(store_imm(RESULT, 1));
        peer.push(0xF4);
        assert_eq!(loop_at, 11);
        assert_eq!(&peer[19..21], &[0xEB, 0xF6]);
        board_fixture::patch(&mut board, CODE_BASE, &writer);
        board_fixture::patch(&mut board, PEER_CODE, &peer);
        board_fixture::install(
            &mut board,
            0,
            board_fixture::long_state(CODE_BASE, 0x70_000, cr3_0, false),
            EFER,
        );
        board_fixture::install(
            &mut board,
            1,
            board_fixture::long_state(PEER_CODE, 0x71_000, cr3_1, false),
            EFER,
        );
        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        assert!(board.enable_turbo_parts_with_order(arenas, MemoryOrder::Tso));

        let finished_in_time = std::sync::atomic::AtomicBool::new(false);
        let (report, ()) = run_threads(
            &mut board,
            ParallelConfig {
                // Reserve only half the global credit at once: the peer can retain an
                // effectively unbounded native quantum while the guest writer still has credits.
                quantum: u64::MAX / 2,
                budget: u64::MAX,
                ..ParallelConfig::default()
            },
            &shared_kick_quantum,
            |control| {
                let completed = control.wait_finished(Duration::from_secs(5));
                finished_in_time.store(completed, std::sync::atomic::Ordering::SeqCst);
                if !completed {
                    // Cleanup itself kicks native execution so a broken test cannot strand a
                    // scoped worker in the guest's infinite loop.
                    let _ = control.stop_all(Duration::from_secs(2));
                    control.finish();
                }
            },
        )
        .expect("parallel turbo board run");
        let completed = finished_in_time.load(std::sync::atomic::Ordering::SeqCst);
        let ready_value = board
            .bus()
            .physical_memory()
            .load_u32(address(READY))
            .unwrap();
        let iteration_value = board
            .bus()
            .physical_memory()
            .load_u32(address(ITERATIONS))
            .unwrap();
        assert!(
            completed,
            "peer did not leave its generated self-loop (ready={ready_value}, iterations={iteration_value}): {report:?}"
        );
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(RESULT))
                .unwrap(),
            1,
            "peer must resume after remote code-write kick"
        );
        assert!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(ITERATIONS))
                .unwrap()
                >= 2,
            "the writer must wait until the peer has taken the generated backedge"
        );
        assert!(
            board.turbo_engine_for(1).unwrap().stats.code_invalidations >= 1,
            "peer's generated self-loop page must be invalidated"
        );
    }

    fn xmc_peer(
        function: u64,
        flag: u64,
        ack: u64,
        clear_ack: u64,
        ready: u64,
        done: u64,
        peer_rip: u64,
        cpuid: bool,
    ) -> Vec<u8> {
        let mut code = Vec::new();
        code.push(0xE8); // prime this engine's cache with the original function
        let initial_call = code.len();
        code.extend_from_slice(&[0; 4]);
        patch_rip_rel32(&mut code, initial_call, peer_rip, function);
        code.extend(store_imm(ready, 1));
        let wait = code.len();
        code.extend(load_eax_abs(flag));
        code.extend_from_slice(&[0x85, 0xC0]);
        let active_branch = emit_jcc32(&mut code, 5); // jnz active
        code.extend(load_eax_abs(done));
        code.extend_from_slice(&[0x85, 0xC0]);
        let done_branch = emit_jcc32(&mut code, 5); // jnz hlt
        let wait_branch = emit_jmp32(&mut code);
        let halt = code.len();
        code.push(0xF4);
        let active = code.len();
        if cpuid {
            code.extend_from_slice(&[0x0F, 0xA2]);
        }
        code.push(0xE8);
        let call_disp = code.len();
        code.extend_from_slice(&[0; 4]);
        patch_rip_rel32(&mut code, call_disp, peer_rip, function);
        code.extend_from_slice(&[0x01, 0x04, 0x25]); // add dword ptr [sum], eax
        code.extend_from_slice(&((XMC_DATA + 0x40) as u32).to_le_bytes());
        code.extend(store_imm(ack, 1));
        let wait_clear = code.len();
        code.extend(load_eax_abs(flag));
        code.extend_from_slice(&[0x85, 0xC0]);
        let clear_branch = emit_jcc32(&mut code, 5); // jnz wait_clear
        code.extend(store_imm(clear_ack, 1));
        let back_to_wait = emit_jmp32(&mut code);
        patch_rel32(&mut code, active_branch, active);
        patch_rel32(&mut code, done_branch, halt);
        patch_rel32(&mut code, wait_branch, wait);
        patch_rel32(&mut code, clear_branch, wait_clear);
        patch_rel32(&mut code, back_to_wait, wait);
        code
    }

    fn run_xmc_guest(cpuid: bool, rounds: u32) {
        const FUNCTION: u64 = 0x24_000;
        const WRITER_CODE: u64 = 0x20_000;
        const PEER_CODE: u64 = 0x21_000;
        const READY: u64 = XMC_DATA + 0x20;
        const FLAG: u64 = XMC_DATA + 0x24;
        const ACK: u64 = XMC_DATA + 0x28;
        const CLEAR_ACK: u64 = XMC_DATA + 0x2C;
        const DONE: u64 = XMC_DATA + 0x30;
        let rounds = u64::from(rounds);
        let mut board = board_fixture::board(2);
        board_fixture::system(&mut board, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        let cr3_0 = board_fixture::tables(&mut board, 0x1_0000, 0x60_0000, 0);
        let cr3_1 = board_fixture::tables(&mut board, 0x1_8000, 0x60_0000, 0);
        board_fixture::patch(&mut board, FUNCTION, &[0xB8, 0, 0, 0, 0, 0xC3]);
        let writer_code = xmc_writer(FUNCTION, READY, FLAG, ACK, CLEAR_ACK, DONE, rounds as u32);
        let peer_code = xmc_peer(
            FUNCTION, FLAG, ACK, CLEAR_ACK, READY, DONE, PEER_CODE, cpuid,
        );
        board_fixture::patch(&mut board, WRITER_CODE, &writer_code);
        board_fixture::patch(&mut board, PEER_CODE, &peer_code);
        let mut observed_writer = vec![0; writer_code.len()];
        let mut observed_peer = vec![0; peer_code.len()];
        board
            .bus()
            .physical_memory()
            .load_bytes(address(WRITER_CODE), &mut observed_writer)
            .unwrap();
        board
            .bus()
            .physical_memory()
            .load_bytes(address(PEER_CODE), &mut observed_peer)
            .unwrap();
        assert_eq!(
            observed_writer, writer_code,
            "writer code must not alias page tables"
        );
        assert_eq!(
            observed_peer, peer_code,
            "peer code must not alias page tables"
        );
        board_fixture::install(
            &mut board,
            0,
            board_fixture::long_state(WRITER_CODE, 0x70_000, cr3_0, false),
            EFER,
        );
        board_fixture::install(
            &mut board,
            1,
            board_fixture::long_state(PEER_CODE, 0x71_000, cr3_1, false),
            EFER,
        );
        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        assert!(board.enable_turbo_parts_with_order(arenas, MemoryOrder::Tso));
        let report = finish_parallel_turbo(&mut board);
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(report.cpus.len(), 2);
        assert!(
            board.turbo_engine_for(1).unwrap().stats.code_invalidations > 0,
            "the peer must record code invalidation; the exact accumulated generations below are the per-round oracle"
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(XMC_DATA + 0x40))
                .unwrap(),
            (rounds * (rounds + 1) / 2) as u32,
            "the peer must call every published code version"
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(DONE))
                .unwrap(),
            1
        );
    }

    #[test]
    fn xmc_guest_flag_cpuid_shared_step_and_call_observe_100k_publications() {
        run_xmc_guest(true, 100_000);
    }

    #[test]
    fn xmc_guest_flag_peer_kick_without_cpuid_observes_100k_publications() {
        run_xmc_guest(false, 100_000);
    }

    #[test]
    fn xmc_guest_cpuid_smoke_checks_the_shared_publication_path() {
        run_xmc_guest(true, 32);
    }

    #[test]
    fn remote_pte_publish_flag_and_guest_invlpg_load_the_new_frame() {
        const LINEAR: u64 = 0x40_0040;
        const OLD_FRAME: u64 = 0x10_0000;
        const NEW_FRAME: u64 = 0x30_0000;
        const PT: u64 = 0x1D000;
        const PTE: u64 = PT;
        const READY: u64 = X + 0x60;
        const FLAG: u64 = X + 0x64;
        const ACK: u64 = X + 0x68;
        const RESULT: u64 = X + 0x6C;
        const VALUE_OLD: u32 = 0x1234_5678;
        const VALUE_NEW: u32 = 0x8765_4321;

        let mut board = board_fixture::board(2);
        board_fixture::system(&mut board, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        let cr3_0 = board_fixture::tables(&mut board, 0x80_000, 0x60_0000, 0);
        let cr3_1 = board_fixture::tables(&mut board, 0x88_000, 0x60_0000, 0);
        // Replace vCPU 1's 2 MiB leaf for linear 4 MiB with one shared page table.
        board_fixture::patch(&mut board, cr3_1 + 0x2000 + 2 * 8, &(PT | 3).to_le_bytes());
        board_fixture::patch(&mut board, PTE, &(OLD_FRAME as u64 | 3).to_le_bytes());
        board_fixture::patch(
            &mut board,
            OLD_FRAME + (LINEAR & 0xFFF),
            &VALUE_OLD.to_le_bytes(),
        );
        board_fixture::patch(
            &mut board,
            NEW_FRAME + (LINEAR & 0xFFF),
            &VALUE_NEW.to_le_bytes(),
        );

        let mut writer = Vec::new();
        let ready_loop = writer.len();
        writer.extend(load_eax_abs(READY));
        writer.extend_from_slice(&[0x85, 0xC0]);
        let ready_branch = emit_jcc32(&mut writer, 4);
        writer.extend_from_slice(&[0xB8]);
        writer.extend_from_slice(&((NEW_FRAME as u32) | 3).to_le_bytes());
        writer.extend(store_eax_abs(PTE));
        writer.extend(store_imm(FLAG, 1));
        let ack_loop = writer.len();
        writer.extend(load_eax_abs(ACK));
        writer.extend_from_slice(&[0x85, 0xC0]);
        let ack_branch = emit_jcc32(&mut writer, 4);
        writer.push(0xF4);
        patch_rel32(&mut writer, ready_branch, ready_loop);
        patch_rel32(&mut writer, ack_branch, ack_loop);

        let mut reader = vec![0x48, 0xBF]; // mov rdi, LINEAR
        reader.extend_from_slice(&LINEAR.to_le_bytes());
        reader.extend_from_slice(&[0x8B, 0x07]); // prime vCPU 1's old read translation
        reader.extend(store_imm(READY, 1));
        let wait_flag = reader.len();
        reader.extend(load_eax_abs(FLAG));
        reader.extend_from_slice(&[0x85, 0xC0]);
        let flag_branch = emit_jcc32(&mut reader, 4);
        reader.extend_from_slice(&[0x0F, 0x01, 0x3F]); // INVLPG [RDI], handled by shared step
        reader.extend_from_slice(&[0x8B, 0x07]);
        reader.extend(store_eax_abs(RESULT));
        reader.extend(store_imm(ACK, 1));
        reader.push(0xF4);
        patch_rel32(&mut reader, flag_branch, wait_flag);

        board_fixture::patch(&mut board, CODE_BASE, &writer);
        board_fixture::patch(&mut board, CODE_BASE + 0x1000, &reader);
        board_fixture::install(
            &mut board,
            0,
            board_fixture::long_state(CODE_BASE, 0x70_000, cr3_0, false),
            EFER,
        );
        board_fixture::install(
            &mut board,
            1,
            board_fixture::long_state(CODE_BASE + 0x1000, 0x71_000, cr3_1, false),
            EFER,
        );
        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        assert!(board.enable_turbo_parts_with_order(arenas, MemoryOrder::Tso));
        let report = finish_parallel_turbo(&mut board);
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(RESULT))
                .unwrap(),
            VALUE_NEW,
            "the peer must retire INVLPG after seeing the new PTE"
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u64(address(PTE))
                .unwrap()
                & !0xFFF,
            NEW_FRAME
        );
        assert_ne!(VALUE_OLD, VALUE_NEW);
    }

    fn run_split_lock_counter(cpu_count: usize, operand_offset: u64, rounds: u32) {
        const DATA_PHYSICAL: u64 = 0x60_0000;
        const DATA_LINEAR: u64 = 0x40_0000;
        let operand = DATA_LINEAR + operand_offset;
        let mut board = board_fixture::board(cpu_count);
        board_fixture::system(&mut board, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        let mut roots = Vec::with_capacity(cpu_count);
        for cpu in 0..cpu_count {
            let root = 0x80_0000 + cpu as u64 * 0x8000;
            roots.push(board_fixture::tables(&mut board, root, DATA_PHYSICAL, 0));
        }
        for cpu in 0..cpu_count {
            let code_at = CODE_BASE + cpu as u64 * 0x1000;
            let mut code = vec![0xB9]; // mov ecx, rounds
            code.extend_from_slice(&rounds.to_le_bytes());
            let loop_at = code.len();
            code.extend(lock_inc(operand));
            code.extend_from_slice(&[0xFF, 0xC9]); // dec ecx
            let repeat = emit_jcc32(&mut code, 5); // jnz lock inc
            code.push(0xF4);
            patch_rel32(&mut code, repeat, loop_at);
            board_fixture::patch(&mut board, code_at, &code);
            board_fixture::install(
                &mut board,
                cpu,
                board_fixture::long_state(
                    code_at,
                    0x70_000 - cpu as u64 * 0x1000,
                    roots[cpu],
                    false,
                ),
                EFER,
            );
        }
        let arenas = crate::turbo::test_arena_parts(cpu_count).expect("AArch64 test arenas");
        assert!(board.enable_turbo_parts_with_order(arenas, MemoryOrder::Tso));
        let report = finish_parallel_turbo(&mut board);
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        let physical_operand = DATA_PHYSICAL + operand_offset;
        let mut final_bytes = [0; 4];
        board
            .bus()
            .physical_memory()
            .load_bytes(address(physical_operand), &mut final_bytes)
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(final_bytes),
            cpu_count as u32 * rounds,
            "{cpu_count} vCPUs x {rounds} split LOCKs at {operand:#x}"
        );
        assert!(
            report.cpus.iter().map(|cpu| cpu.split_locks).sum::<u64>()
                >= cpu_count as u64 * rounds as u64,
            "every split LOCK must pass through the shared gate: {report:?}"
        );
    }

    #[test]
    fn split_lock_across_sixteen_byte_and_page_boundaries_has_exact_sums() {
        for cpu_count in [2, 4] {
            run_split_lock_counter(cpu_count, 0x0F, 400);
            run_split_lock_counter(cpu_count, 0x0FFF, 400);
        }
    }

    #[test]
    fn code_watch_registration_racing_a_write_keeps_the_final_code_generation() {
        const WRITER: u64 = CODE_BASE;
        const COMPILER: u64 = CODE_BASE + 0x1000;
        const FUNCTION: u64 = CODE_BASE + 0x2000;
        const READY: u64 = XMC_DATA + 0xA0;
        const COMPILED: u64 = XMC_DATA + 0xA4;
        const DONE: u64 = XMC_DATA + 0xA8;
        const RESULT: u64 = XMC_DATA + 0xAC;
        const PROBE_DONE: u64 = XMC_DATA + 0xB0;
        let mut board = board_fixture::board(2);
        board_fixture::system(&mut board, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        let cr3_0 = board_fixture::tables(&mut board, 0x80_000, 0x60_0000, 0);
        let cr3_1 = board_fixture::tables(&mut board, 0x88_000, 0x60_0000, 0);
        board_fixture::patch(&mut board, FUNCTION, &[0xB8, 0, 0, 0, 0, 0xC3]);

        // The writer fills its own write TLB before the peer compiles FUNCTION. A test-only
        // quantum probe releases it only after the peer's first call and an actual memo hit.
        let mut writer = vec![0xB8];
        writer.extend_from_slice(&1u32.to_le_bytes());
        writer.extend(store_eax_abs(FUNCTION + 1));
        writer.extend(store_imm(READY, 1));
        let writer_wait = writer.len();
        writer.extend(load_eax_abs(PROBE_DONE));
        writer.extend_from_slice(&[0x85, 0xC0]);
        let compiled_branch = emit_jcc32(&mut writer, 5); // jne: update after the memo probe
        let wait_again = emit_jmp32(&mut writer);
        let writer_update = writer.len();
        writer.push(0xB8);
        writer.extend_from_slice(&0xCAFEu32.to_le_bytes());
        writer.extend(store_eax_abs(FUNCTION + 1));
        writer.extend(store_imm(DONE, 1));
        writer.push(0xF4);
        patch_rel32(&mut writer, compiled_branch, writer_update);
        patch_rel32(&mut writer, wait_again, writer_wait);

        let mut compiler = Vec::new();
        let ready_wait = compiler.len();
        compiler.extend(load_eax_abs(READY));
        compiler.extend_from_slice(&[0x85, 0xC0]);
        let ready_branch = emit_jcc32(&mut compiler, 4); // je back to poll until writer primes WTLB
        patch_rel32(&mut compiler, ready_branch, ready_wait);
        compiler.push(0xE8);
        let initial_call = compiler.len();
        compiler.extend_from_slice(&[0; 4]);
        patch_rip_rel32(&mut compiler, initial_call, COMPILER, FUNCTION);
        compiler.extend(store_imm(COMPILED, 1));
        let done_wait = compiler.len();
        compiler.extend(load_eax_abs(DONE));
        compiler.extend_from_slice(&[0x85, 0xC0]);
        let done_branch = emit_jcc32(&mut compiler, 5); // jne: call the new generation only after DONE
        let done_again = emit_jmp32(&mut compiler);
        let compiler_update = compiler.len();
        compiler.push(0xE8);
        let final_call = compiler.len();
        compiler.extend_from_slice(&[0; 4]);
        patch_rip_rel32(&mut compiler, final_call, COMPILER, FUNCTION);
        compiler.extend(store_eax_abs(RESULT));
        compiler.push(0xF4);
        patch_rel32(&mut compiler, done_branch, compiler_update);
        patch_rel32(&mut compiler, done_again, done_wait);

        board_fixture::patch(&mut board, WRITER, &writer);
        board_fixture::patch(&mut board, COMPILER, &compiler);
        board_fixture::install(
            &mut board,
            0,
            board_fixture::long_state(WRITER, 0x70_000, cr3_0, false),
            EFER,
        );
        board_fixture::install(
            &mut board,
            1,
            board_fixture::long_state(COMPILER, 0x71_000, cr3_1, false),
            EFER,
        );
        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        assert!(board.enable_turbo_parts_with_order(arenas, MemoryOrder::Tso));
        let observed_hit = std::sync::atomic::AtomicBool::new(false);
        let finished_in_time = std::sync::atomic::AtomicBool::new(false);
        let (report, ()) = run_threads(
            &mut board,
            ParallelConfig {
                quantum: 65_536,
                budget: u64::MAX,
                ..ParallelConfig::default()
            },
            &|call: QuantumCall<'_, '_>| {
                let ram = call.env.bus.physical_memory();
                // The guest writer cannot update FUNCTION until this probe observes the hit.
                if call.cpu == 1
                    && ram.load_u32(address(COMPILED)).unwrap() == 1
                    && !observed_hit.load(std::sync::atomic::Ordering::Acquire)
                {
                    assert!(call.engine.as_ref().unwrap().table_watch_memo.hits > 0);
                    observed_hit.store(true, std::sync::atomic::Ordering::Release);
                    ram.store_u32(address(PROBE_DONE), 1, |_| {}).unwrap();
                }
                shared_parallel_quantum(call)
            },
            |control| {
                let finished = control.wait_finished(Duration::from_secs(60));
                finished_in_time.store(finished, std::sync::atomic::Ordering::SeqCst);
                if !finished {
                    let _ = control.stop_all(Duration::from_secs(5));
                    control.finish();
                }
            },
        )
        .expect("parallel turbo board run");
        assert!(finished_in_time.load(std::sync::atomic::Ordering::SeqCst));
        assert!(observed_hit.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(READY))
                .unwrap(),
            1
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(COMPILED))
                .unwrap(),
            1,
            "the writer must wait until the compiler has called the original function"
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(DONE))
                .unwrap(),
            1
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(FUNCTION + 1))
                .unwrap(),
            0xCAFE
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(RESULT))
                .unwrap(),
            0xCAFE,
            "the compiler engine must observe the writer's later code generation"
        );
        assert!(
            board.turbo_engine_for(1).unwrap().table_watch_memo.hits > 0,
            "the compiler must reuse a table-watch memo entry while executing guest code"
        );
        assert!(
            board.turbo_engine_for(1).unwrap().stats.code_invalidations > 0,
            "the remote generated store must invalidate the compiler's function block"
        );
    }

    #[test]
    fn ad_bits_guest_walk_races_peer_clear_and_dirty_set() {
        const LINEAR: u64 = 0x40_0040;
        const DATA_PHYSICAL: u64 = 0x60_0000;
        const PT: u64 = 0x90_000;
        const PTE: u64 = PT;
        const READY: u64 = XMC_DATA + 0xB0;
        const START: u64 = XMC_DATA + 0xB4;
        const DONE: u64 = XMC_DATA + 0xB8;
        const RESULT: u64 = XMC_DATA + 0xBC;
        const RESULT_DIRTY: u64 = XMC_DATA + 0xC4;
        const WRITER_DONE: u64 = XMC_DATA + 0xC0;
        const ROUNDS: u32 = 4096;

        let mut board = board_fixture::board(2);
        board_fixture::system(&mut board, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        let cr3 = board_fixture::tables(&mut board, 0x80_000, DATA_PHYSICAL, 0);
        // Give the accessed mapping a 4 KiB leaf so peer updates target the exact A/D word.
        board_fixture::patch(&mut board, cr3 + 0x2000 + 2 * 8, &(PT | 3).to_le_bytes());
        board_fixture::patch(&mut board, PTE, &(DATA_PHYSICAL | 3).to_le_bytes());
        board_fixture::patch(
            &mut board,
            DATA_PHYSICAL + (LINEAR & 0xFFF),
            &0x1234_5678u32.to_le_bytes(),
        );

        // CPU A invalidates and reloads the same linear address so each iteration performs a
        // turbo page walk whose A-bit CAS overlaps CPU B's updates to the same leaf entry.
        let mut reader = vec![0x48, 0xBF]; // mov rdi, LINEAR
        reader.extend_from_slice(&LINEAR.to_le_bytes());
        reader.extend(store_imm(READY, 1));
        let wait_start = reader.len();
        reader.extend(load_eax_abs(START));
        reader.extend_from_slice(&[0x85, 0xC0]);
        let start_branch = emit_jcc32(&mut reader, 4);
        patch_rel32(&mut reader, start_branch, wait_start);
        reader.push(0xB9); // mov ecx, ROUNDS
        reader.extend_from_slice(&ROUNDS.to_le_bytes());
        let read_loop = reader.len();
        reader.extend_from_slice(&[0x0F, 0x01, 0x3F]); // INVLPG [RDI]
        reader.extend_from_slice(&[0x8B, 0x07]); // mov eax, [rdi]
        reader.extend_from_slice(&[0xFF, 0xC9]); // dec ecx
        let read_branch = emit_jcc32(&mut reader, 5);
        patch_rel32(&mut reader, read_branch, read_loop);
        let wait_writer_done = reader.len();
        reader.extend(load_eax_abs(WRITER_DONE));
        reader.extend_from_slice(&[0x85, 0xC0]);
        let writer_done_branch = emit_jcc32(&mut reader, 4);
        patch_rel32(&mut reader, writer_done_branch, wait_writer_done);
        reader.extend_from_slice(&[0x0F, 0x01, 0x3F]);
        reader.extend_from_slice(&[0x8B, 0x07]); // final A-bit walk after peer A/D clears stop
        reader.extend(store_eax_abs(RESULT));
        reader.extend(load_eax_abs(PTE));
        reader.extend_from_slice(&[0x25, 0x40, 0, 0, 0]); // and eax, PTE_DIRTY
        reader.extend(store_eax_abs(RESULT_DIRTY));
        reader.extend(store_imm(DONE, 1));
        reader.push(0xF4);

        // CPU B repeatedly clears A/D and sets D with locked guest operations. It keeps the PTE
        // present and stable otherwise, so CPU A can retry the same translation throughout.
        let mut writer = Vec::new();
        let wait_ready = writer.len();
        writer.extend(load_eax_abs(READY));
        writer.extend_from_slice(&[0x85, 0xC0]);
        let ready_branch = emit_jcc32(&mut writer, 4);
        patch_rel32(&mut writer, ready_branch, wait_ready);
        writer.push(0xB9); // mov ecx, ROUNDS
        writer.extend_from_slice(&ROUNDS.to_le_bytes());
        writer.extend(store_imm(START, 1));
        let write_loop = writer.len();
        writer.extend_from_slice(&[0xF0, 0x48, 0x81, 0x24, 0x25]); // lock and qword [PTE], imm32
        writer.extend_from_slice(&(PTE as u32).to_le_bytes());
        writer.extend_from_slice(&(!(0x60u32)).to_le_bytes()); // clear A and D only
        writer.extend_from_slice(&[0xF0, 0x48, 0x83, 0x0C, 0x25]); // lock or qword [PTE], 0x40
        writer.extend_from_slice(&(PTE as u32).to_le_bytes());
        writer.push(0x40);
        writer.extend_from_slice(&[0xFF, 0xC9]);
        let write_branch = emit_jcc32(&mut writer, 5);
        patch_rel32(&mut writer, write_branch, write_loop);
        writer.extend(store_imm(WRITER_DONE, 1));
        let wait_done = writer.len();
        writer.extend(load_eax_abs(DONE));
        writer.extend_from_slice(&[0x85, 0xC0]);
        let done_branch = emit_jcc32(&mut writer, 5); // jne: halt only after CPU A is done
        let done_again = emit_jmp32(&mut writer);
        let writer_halt = writer.len();
        writer.push(0xF4);
        patch_rel32(&mut writer, done_branch, writer_halt);
        patch_rel32(&mut writer, done_again, wait_done);

        board_fixture::patch(&mut board, CODE_BASE, &reader);
        board_fixture::patch(&mut board, CODE_BASE + 0x1000, &writer);
        for cpu in 0..2 {
            board_fixture::install(
                &mut board,
                cpu,
                board_fixture::long_state(
                    CODE_BASE + cpu as u64 * 0x1000,
                    0x70_000 - cpu as u64 * 0x1000,
                    cr3,
                    false,
                ),
                EFER,
            );
        }
        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        assert!(board.enable_turbo_parts_with_order(arenas, MemoryOrder::Tso));
        let report = finish_parallel_turbo(&mut board);
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(RESULT))
                .unwrap(),
            0x1234_5678
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(DONE))
                .unwrap(),
            1
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(WRITER_DONE))
                .unwrap(),
            1
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u32(address(RESULT_DIRTY))
                .unwrap(),
            0x40,
            "CPU A's final turbo A-bit walk must preserve the peer's D bit"
        );
        assert_eq!(
            board
                .bus()
                .physical_memory()
                .load_u64(address(PTE))
                .unwrap()
                & 0x60,
            0x60,
            "the concurrent turbo A-bit update and guest D-bit set must both survive"
        );
    }

    #[test]
    fn ad_helper_rejects_a_stale_pte_and_preserves_peer_dirty() {
        use crate::turbo::{WalkKind, apply_ad, fast_translate};

        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        let paging = Long64ProbeConfig::new(CR0, PML4, CR4, EFER).unwrap();
        let clear_barrier = Barrier::new(2);
        let cleared = Barrier::new(2);
        let stale = fast_translate(&memory, &paging, CODE_BASE, WalkKind::Write, false)
            .expect("large-page walk");
        std::thread::scope(|scope| {
            let clear_barrier_b = &clear_barrier;
            let cleared_b = &cleared;
            scope.spawn(|| {
                clear_barrier_b.wait();
                memory.store_u64(address(PD), 0, |_| {}).unwrap();
                cleared_b.wait();
            });
            clear_barrier.wait();
            cleared.wait();
        });
        assert!(
            !apply_ad(&stale, true),
            "the stale translation must be retried"
        );
        assert_eq!(memory.load_u64(address(PD)).unwrap(), 0);

        memory.store_u64(address(PD), 0x83, |_| {}).unwrap();
        let dirty_walk = fast_translate(&memory, &paging, CODE_BASE, WalkKind::Write, false)
            .expect("restored large-page walk");
        let set_dirty = Barrier::new(2);
        let dirty_set = Barrier::new(2);
        std::thread::scope(|scope| {
            let set_dirty_b = &set_dirty;
            let dirty_set_b = &dirty_set;
            scope.spawn(|| {
                set_dirty_b.wait();
                memory
                    .store_u64(address(PD), 0x83 | (1 << 6), |_| {})
                    .unwrap();
                dirty_set_b.wait();
            });
            set_dirty.wait();
            dirty_set.wait();
        });
        assert!(apply_ad(&dirty_walk, false));
        assert_eq!(memory.load_u64(address(PD)).unwrap() & 0x60, 0x60);
    }

    fn iriw_outcome(registers: &[[u32; 4]; 4], x: u32, y: u32) -> [u32; 6] {
        // The register slots are ordered RAX, RBX, RCX, RDX.
        [
            registers[2][0],
            registers[2][1],
            registers[3][2],
            registers[3][3],
            x,
            y,
        ]
    }

    fn collect_rounds(litmus: Litmus, rounds: usize) -> (usize, Option<Vec<u32>>, [u64; 5]) {
        let mut memory = memory();
        let programs = programs(litmus);
        for (cpu, program) in programs.iter().enumerate() {
            store_program(&memory, CODE_BASE + cpu as u64 * 0x1000, program);
        }
        memory.set_execution_mode(ExecutionMode::Parallel);
        let fixture = match litmus.fixture() {
            "mp" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/mp.json"
            )),
            "sb" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/sb.json"
            )),
            "lb" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/lb.json"
            )),
            "2+2w" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/2+2w.json"
            )),
            "store-forwarding" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/store-forwarding.json"
            )),
            "sb-mfence" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/sb-mfence.json"
            )),
            "sb-lock" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/sb-lock.json"
            )),
            "sb-lock-local" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/sb-lock-local.json"
            )),
            "sb-lock-xadd" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/sb-lock-xadd.json"
            )),
            "sb-xchg" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/sb-xchg.json"
            )),
            "lock-xadd" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/lock-xadd.json"
            )),
            "lock-cmpxchg-mutex" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/lock-cmpxchg-mutex.json"
            )),
            "xchg-mutex" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/xchg-mutex.json"
            )),
            "unlocked-inc" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/unlocked-inc.json"
            )),
            "iriw" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/guest/stage6/litmus/iriw.json"
            )),
            _ => unreachable!(),
        };
        let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
        let allowed: HashSet<Vec<u32>> = fixture["outcomes"]["x86_tso"]["values"]
            .as_array()
            .expect("fixture x86_tso outcomes")
            .iter()
            .map(|row| {
                let values = row
                    .as_array()
                    .expect("fixture outcome row")
                    .iter()
                    .map(|value| value.as_u64().expect("fixture outcome value") as u32)
                    .collect::<Vec<_>>();
                values
            })
            .collect();
        let arenas =
            crate::turbo::test_arena_parts(litmus.cpu_count()).expect("AArch64 test arenas");
        let paging = Long64ProbeConfig::new(CR0, PML4, CR4, EFER).unwrap();
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        let start = Barrier::new(litmus.cpu_count() + 1);
        let finished = Barrier::new(litmus.cpu_count() + 1);
        let observed: Vec<[std::sync::atomic::AtomicU32; 4]> = (0..litmus.cpu_count())
            .map(|_| std::array::from_fn(|_| std::sync::atomic::AtomicU32::new(0)))
            .collect();
        let retired: Vec<std::sync::atomic::AtomicU64> = (0..litmus.cpu_count())
            .map(|_| std::sync::atomic::AtomicU64::new(0))
            .collect();
        let hot_stats: Vec<[std::sync::atomic::AtomicU64; 5]> = (0..litmus.cpu_count())
            .map(|_| std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)))
            .collect();
        let expected_retired: Vec<u64> = (0..litmus.cpu_count())
            .map(|cpu| instruction_count(litmus, cpu))
            .collect();
        let mut first_bad_outcome = None;
        let mut forbidden_outcomes = 0usize;
        let mut first_bad_retired = None;

        std::thread::scope(|scope| {
            for (index, arena) in arenas.into_iter().enumerate() {
                let start = &start;
                let finished = &finished;
                let observed = &observed;
                let retired = &retired;
                let hot_stats = &hot_stats;
                let memory = &memory;
                scope.spawn(move || {
                    let mut engine =
                        TurboEngine::new_for_vcpu_order(index, MemoryOrder::Tso, arena)
                            .expect("turbo engine on AArch64");
                    engine.reset(memory);
                    let code = CODE_BASE + index as u64 * 0x1000;
                    let mut state = LongModeState {
                        rip: code,
                        rflags: 2,
                        cr0: Some(CR0),
                        cr3: Some(PML4),
                        xcr0: None,
                        cr4: Some(CR4),
                        cs_selector: Some(0x08),
                        ..LongModeState::default()
                    };
                    state.activity = Some(CpuActivity::Running);
                    let mut defined = ARITHMETIC_FLAGS;
                    let mut quantum_base = 0;
                    let mut instruction_budget = 2;
                    let mut warm_stats = [0; 4];
                    for round in 0..rounds {
                        start.wait();
                        state.rip = code;
                        state.gpr[Register::Rax as usize] = 0;
                        state.gpr[Register::Rbx as usize] = 0;
                        state.gpr[Register::Rcx as usize] = 0;
                        state.gpr[Register::Rdx as usize] = 0;
                        match litmus {
                            Litmus::LockXadd => {
                                state.gpr
                                    [[Register::Rax as usize, Register::Rbx as usize][index]] = 1;
                            }
                            Litmus::LockCmpxchgMutex => {
                                state.gpr[Register::Rax as usize] = 0;
                                state.gpr[Register::Rbx as usize] = (index + 1) as u64;
                            }
                            Litmus::XchgMutex => {
                                state.gpr[Register::Rbx as usize] = (index + 1) as u64;
                            }
                            _ => {}
                        }
                        let mut env = RunEnv {
                            ram: memory,
                            paging,
                            context,
                            engine: std::ptr::null_mut(),
                            rdtsc: None,
                            parallel_rdtsc: None,
                            fast: None,
                            irq: None,
                            executed_at_start: 0,
                            quantum_base: &mut quantum_base,
                            instruction_budget: &mut instruction_budget,
                            cpl: 0,
                            mode: CodeMode::Supervisor,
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
                        let instruction_count = instruction_count(litmus, index);
                        let outcome = engine.run(
                            &mut env,
                            &mut state,
                            &mut defined,
                            instruction_count,
                            false,
                        );
                        retired[index].store(outcome.retired, std::sync::atomic::Ordering::Relaxed);
                        for (slot, register) in
                            [Register::Rax, Register::Rbx, Register::Rcx, Register::Rdx]
                                .into_iter()
                                .enumerate()
                        {
                            observed[index][slot].store(
                                state.gpr[register as usize] as u32,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                        }
                        if round == 0 {
                            warm_stats = [
                                engine.stats.helper_reads,
                                engine.stats.helper_writes,
                                engine.stats.slow_exits,
                                engine.stats.tlb_fallbacks,
                            ];
                            if cfg!(feature = "turbo-weak-order")
                                && matches!(litmus, Litmus::MessagePassing)
                            {
                                let write = index == 0;
                                for address in [X, Y] {
                                    assert!(
                                        crate::turbo::view_host(
                                            engine.tlbs(),
                                            &paging,
                                            PrivilegeLevel::Ring0,
                                            write,
                                            address,
                                            4,
                                        )
                                        .is_some(),
                                        "MP warmup must fill the {read_write} TLB at {address:#x}",
                                        read_write = if write { "write" } else { "read" }
                                    );
                                }
                            }
                        }
                        finished.wait();
                    }
                    for (slot, value) in [
                        engine.stats.helper_reads.saturating_sub(warm_stats[0]),
                        engine.stats.helper_writes.saturating_sub(warm_stats[1]),
                        engine.stats.slow_exits.saturating_sub(warm_stats[2]),
                        engine.stats.tlb_fallbacks.saturating_sub(warm_stats[3]),
                        engine.stats.tlb_fills,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        hot_stats[index][slot].store(value, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            }

            for _ in 0..rounds {
                memory.store_u32(address(X), 0, |_| {}).unwrap();
                memory.store_u32(address(Y), 0, |_| {}).unwrap();
                memory.store_u32(address(X + 0x10), 0, |_| {}).unwrap();
                for cpu in &observed {
                    for register in cpu {
                        register.store(0, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                start.wait();
                finished.wait();
                let x = memory.load_u32(address(X)).unwrap();
                let y = memory.load_u32(address(Y)).unwrap();
                let reg = |cpu: usize, register: usize| {
                    observed[cpu][register].load(std::sync::atomic::Ordering::Relaxed)
                };
                let outcome = match litmus {
                    Litmus::MessagePassing => vec![reg(1, 0), reg(1, 1), x, y],
                    Litmus::StoreBuffering => vec![reg(0, 0), reg(1, 1), x, y],
                    Litmus::LoadBuffering => vec![reg(0, 0), reg(1, 1), x, y],
                    Litmus::TwoPlusTwoWrites => vec![x, y],
                    Litmus::StoreForwarding => vec![reg(0, 0), reg(1, 1), x],
                    Litmus::StoreBufferingFence => vec![reg(0, 0), reg(1, 1), x, y],
                    Litmus::StoreBufferingLock
                    | Litmus::StoreBufferingLockLocal
                    | Litmus::StoreBufferingLockXadd
                    | Litmus::StoreBufferingXchg => vec![
                        reg(0, 0),
                        reg(1, 1),
                        x,
                        y,
                        memory.load_u32(address(X + 0x10)).unwrap(),
                    ],
                    Litmus::LockXadd => vec![x, reg(0, 0), reg(1, 1)],
                    Litmus::LockCmpxchgMutex => vec![x, reg(0, 0), reg(1, 0)],
                    Litmus::XchgMutex => vec![x, reg(0, 1), reg(1, 1)],
                    Litmus::UnlockedIncrement => vec![x],
                    Litmus::IndependentReadsIndependentWrites => {
                        let registers: [[u32; 4]; 4] =
                            std::array::from_fn(|cpu| std::array::from_fn(|slot| reg(cpu, slot)));
                        iriw_outcome(&registers, x, y).to_vec()
                    }
                };
                if !allowed.contains(&outcome) {
                    forbidden_outcomes += 1;
                    if first_bad_outcome.is_none() {
                        first_bad_outcome = Some(outcome);
                    }
                }
                let retired_counts: Vec<u64> = retired
                    .iter()
                    .map(|r| r.load(std::sync::atomic::Ordering::Relaxed))
                    .collect();
                if retired_counts != expected_retired && first_bad_retired.is_none() {
                    first_bad_retired = Some(retired_counts);
                }
            }
        });

        assert_eq!(
            first_bad_retired, None,
            "fixture must execute generated code for every round"
        );
        let hot_stats = std::array::from_fn(|slot| {
            hot_stats
                .iter()
                .map(|cpu| cpu[slot].load(std::sync::atomic::Ordering::Relaxed))
                .sum()
        });
        (forbidden_outcomes, first_bad_outcome, hot_stats)
    }

    fn run_rounds(litmus: Litmus, rounds: usize) {
        let (forbidden, first, _) = collect_rounds(litmus, rounds);
        assert_eq!(
            forbidden, 0,
            "{litmus:?} produced {forbidden} outcomes outside fixture x86-TSO set; first={first:?}"
        );
    }

    #[cfg(feature = "turbo-weak-order")]
    #[test]
    fn turbo_weak_order_sensitivity_reports_forbidden_outcomes_and_checks_barriers() {
        const MP_ROUNDS: usize = 100_000;
        const BARRIER_ROUNDS: usize = 10_000;

        let (mp_forbidden, mp_first, mp_hot_stats) =
            collect_rounds(Litmus::MessagePassing, MP_ROUNDS);
        eprintln!(
            "turbo-weak-order MP sensitivity: forbidden={mp_forbidden}/{MP_ROUNDS}, first={mp_first:?}, post-warm helper_reads/writes/slow_exits/tlb_fallbacks={:?}, total_tlb_fills={} (generated hit-path only; helper misses remain SeqCst)",
            &mp_hot_stats[..4],
            mp_hot_stats[4]
        );
        assert_eq!(
            &mp_hot_stats[..4],
            &[0, 0, 0, 0],
            "measured MP iterations must stay on the warmed generated TLB-hit path"
        );
        assert!(mp_hot_stats[4] > 0, "warmup must have filled guest TLBs");
        if mp_forbidden > 0 {
            assert!(
                mp_first.is_some(),
                "an outside-x86-TSO MP result must be recorded as the sensitivity witness"
            );
        }

        let (fenced_forbidden, fenced_first, _) =
            collect_rounds(Litmus::StoreBufferingFence, BARRIER_ROUNDS);
        assert_eq!(
            fenced_forbidden, 0,
            "MFENCE must remain effective under turbo-weak-order; first={fenced_first:?}"
        );
        let (locked_forbidden, locked_first, _) =
            collect_rounds(Litmus::StoreBufferingLock, BARRIER_ROUNDS);
        assert_eq!(
            locked_forbidden, 0,
            "LOCK must remain effective under turbo-weak-order; first={locked_first:?}"
        );
    }

    #[test]
    fn generated_tso_message_passing_and_store_buffering_litmus() {
        run_rounds(Litmus::MessagePassing, 10_000);
        run_rounds(Litmus::StoreBuffering, 10_000);
        run_rounds(Litmus::LoadBuffering, 10_000);
        run_rounds(Litmus::TwoPlusTwoWrites, 10_000);
        run_rounds(Litmus::StoreForwarding, 10_000);
        run_rounds(Litmus::StoreBufferingFence, 10_000);
        run_rounds(Litmus::StoreBufferingLock, 10_000);
        run_rounds(Litmus::StoreBufferingLockLocal, 10_000);
        run_rounds(Litmus::StoreBufferingLockXadd, 10_000);
        run_rounds(Litmus::StoreBufferingXchg, 10_000);
        run_rounds(Litmus::LockXadd, 10_000);
        run_rounds(Litmus::LockCmpxchgMutex, 10_000);
        run_rounds(Litmus::XchgMutex, 10_000);
        run_rounds(Litmus::UnlockedIncrement, 10_000);
        run_rounds(Litmus::IndependentReadsIndependentWrites, 10_000);
    }

    #[test]
    #[ignore = "long M1c-9 stress: run in release mode for one million rounds per fixture"]
    fn generated_tso_litmus_long_stress() {
        for litmus in [
            Litmus::MessagePassing,
            Litmus::StoreBuffering,
            Litmus::LoadBuffering,
            Litmus::TwoPlusTwoWrites,
            Litmus::StoreForwarding,
            Litmus::StoreBufferingFence,
            Litmus::StoreBufferingLock,
            Litmus::StoreBufferingLockLocal,
            Litmus::StoreBufferingLockXadd,
            Litmus::StoreBufferingXchg,
            Litmus::LockXadd,
            Litmus::LockCmpxchgMutex,
            Litmus::XchgMutex,
            Litmus::UnlockedIncrement,
            Litmus::IndependentReadsIndependentWrites,
        ] {
            run_rounds(litmus, 1_000_000);
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum CounterOp {
        Add,
        Inc,
        Xadd,
        Cmpxchg,
        Xchg,
        Bts,
        Btr,
        Cmpxchg16b,
    }

    impl CounterOp {
        fn code(self) -> Vec<u8> {
            match self {
                Self::Add => {
                    let mut code = vec![0xF0, 0x83, 0x04, 0x25];
                    code.extend_from_slice(&(X as u32).to_le_bytes());
                    code.push(1);
                    code
                }
                Self::Inc => lock_inc(X),
                Self::Xadd => lock_xadd(X, 0),
                Self::Cmpxchg => lock_cmpxchg(X, 3),
                Self::Xchg => {
                    // A generated XCHG spinlock protects an ordinary INC. Each successful
                    // acquisition contributes one exact counter increment.
                    let mut code = vec![0xB8, 1, 0, 0, 0];
                    code.extend_from_slice(&xchg(X + 4, 0));
                    code.extend_from_slice(&[0x85, 0xC0, 0x75, 0xF5]); // test eax; retry XCHG
                    code.extend_from_slice(&inc(X));
                    code.extend_from_slice(&[0xB8, 0, 0, 0, 0]);
                    code.extend_from_slice(&xchg(X + 4, 0)); // release
                    code.push(0xF4); // expected slow boundary after the generated critical section
                    code
                }
                Self::Bts => {
                    let mut code = vec![0xF0, 0x0F, 0xAB, 0x04, 0x25];
                    code.extend_from_slice(&(X as u32).to_le_bytes());
                    code
                }
                Self::Btr => {
                    let mut code = vec![0xF0, 0x0F, 0xB3, 0x04, 0x25];
                    code.extend_from_slice(&(X as u32).to_le_bytes());
                    code
                }
                Self::Cmpxchg16b => {
                    // R8D counts successful increments. On CAS failure CMPXCHG16B refreshes
                    // RDX:RAX, so retry recomputes the incremented replacement pair.
                    let mut code = vec![0x41, 0xB8]; // mov r8d, K (patched by caller)
                    code.extend_from_slice(&0u32.to_le_bytes());
                    code.extend_from_slice(&[0x48, 0x89, 0xC3]); // mov rbx, rax
                    code.extend_from_slice(&[0x48, 0x83, 0xC3, 0x01]); // add rbx, 1
                    code.extend_from_slice(&[0x48, 0x89, 0xD1]); // mov rcx, rdx
                    code.extend_from_slice(&[0x48, 0x83, 0xD1, 0x00]); // adc rcx, 0
                    code.extend_from_slice(&[0xF0, 0x48, 0x0F, 0xC7, 0x0C, 0x25]);
                    code.extend_from_slice(&(X as u32).to_le_bytes());
                    code.extend_from_slice(&[0x75, 0xE6]); // jnz retry at offset 6
                    code.extend_from_slice(&[0x48, 0x89, 0xD8]); // mov rax, rbx
                    code.extend_from_slice(&[0x48, 0x89, 0xCA]); // mov rdx, rcx
                    code.extend_from_slice(&[0x41, 0xFF, 0xC8]); // dec r8d
                    code.extend_from_slice(&[0x75, 0xDB]); // jnz retry at offset 6
                    code.push(0xF4); // expected slow boundary after the generated loop
                    code
                }
            }
        }
    }

    /// Re-entries a counter worker allows for one operation after a run that left without
    /// retiring it at its LOCK instruction (ISSUE-800). The atomic helper fills the write and then
    /// the read translation of the pair; when a peer's code-watch revocation arrives between the
    /// two fills, the read fill drains it, the drain flushes the whole write TLB, and the helper
    /// refuses the access (`mem_helper` status 1: nothing happened besides accessed/dirty bits).
    /// The run leaves `Slow` at the instruction and the product's loop runs it on the general path;
    /// the test enters generated code again instead. The exact sums below still prove that no
    /// update is lost or applied twice.
    const COUNTER_REFUSAL_REENTRIES: u32 = 1_000;
    /// The budget of one XCHG spinlock run and how many times the spin may go on after it ended
    /// the run inside the acquire loop (ISSUE-800: the owner may be preempted on the host).
    const XCHG_SPIN_BUDGET: u64 = 100_000;
    const XCHG_SPIN_REENTRIES: u32 = 10_000;
    /// Offsets in the `CounterOp::Xchg` program: the acquire XCHG, the end of its spin loop
    /// (`test eax; jnz`) and the release XCHG.
    const XCHG_ACQUIRE_OFFSET: u64 = 5;
    const XCHG_SPIN_END: u64 = 16;
    const XCHG_RELEASE_OFFSET: u64 = 28;
    /// Offset of `LOCK CMPXCHG16B` in the `CounterOp::Cmpxchg16b` program.
    const CMPXCHG16B_OFFSET: u64 = 20;

    fn counter_env<'a>(
        memory: &'a PhysicalMemory,
        paging: Long64ProbeConfig,
        context: AccessContext,
        quantum_base: &'a mut u64,
        instruction_budget: &'a mut u64,
    ) -> RunEnv<'a> {
        RunEnv {
            ram: memory,
            paging,
            context,
            engine: std::ptr::null_mut(),
            rdtsc: None,
            parallel_rdtsc: None,
            fast: None,
            irq: None,
            executed_at_start: 0,
            quantum_base,
            instruction_budget,
            cpl: 0,
            mode: CodeMode::Supervisor,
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
        }
    }

    /// One single-instruction run of the LOCK operation at `state.rip`, entered again while it
    /// leaves `Slow` without retiring (see [`COUNTER_REFUSAL_REENTRIES`]); such a run must leave
    /// the guest state as it found it.
    fn counter_single(
        engine: &mut TurboEngine,
        mut env: RunEnv<'_>,
        state: &mut LongModeState,
        defined: &mut u64,
        op: CounterOp,
    ) -> crate::turbo::TurboOutcome {
        let before = state.clone();
        let defined_before = *defined;
        let mut refusals = 0;
        loop {
            let outcome = engine.run(&mut env, state, defined, 1, false);
            if outcome.retired != 0 || outcome.exit != crate::turbo::TurboExit::Slow {
                return outcome;
            }
            assert_eq!(
                *state, before,
                "{op:?}: a refused LOCK access must leave the guest state untouched"
            );
            assert_eq!(*defined, defined_before);
            refusals += 1;
            assert!(
                refusals <= COUNTER_REFUSAL_REENTRIES,
                "{op:?} refused its access {refusals} times"
            );
        }
    }

    fn run_counter(
        op: CounterOp,
        cpu_count: usize,
        operations_per_cpu: u32,
        require_exact: bool,
    ) -> u32 {
        assert!(cpu_count == 2 || cpu_count == 4);
        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        let mut code = op.code();
        if matches!(op, CounterOp::Cmpxchg16b) {
            code[2..6].copy_from_slice(&operations_per_cpu.to_le_bytes());
        }
        for cpu in 0..cpu_count {
            store_program(&memory, CODE_BASE + cpu as u64 * 0x1000, &code);
        }

        let bit_count = cpu_count as u32 * operations_per_cpu;
        if matches!(op, CounterOp::Bts | CounterOp::Btr) {
            // With interleaved ownership, each iteration's workers share bitmap words; a
            // load/modify/store implementation can therefore lose another CPU's bit update.
            let first_iteration_words: HashSet<u32> =
                (0..cpu_count).map(|cpu| cpu as u32 / 32).collect();
            assert!(cpu_count >= 2);
            assert_eq!(first_iteration_words.len(), 1);
        }
        if matches!(op, CounterOp::Btr) {
            let words = bit_count.div_ceil(32);
            for index in 0..words {
                memory
                    .store_u32(address(X + (index * 4) as u64), u32::MAX, |_| {})
                    .unwrap();
            }
        }

        let arenas = crate::turbo::test_arena_parts(cpu_count).expect("AArch64 test arenas");
        let paging = Long64ProbeConfig::new(CR0, PML4, CR4, EFER).unwrap();
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        let start = Barrier::new(cpu_count + 1);
        let outcomes: Vec<std::sync::atomic::AtomicU64> = (0..cpu_count)
            .map(|_| std::sync::atomic::AtomicU64::new(0))
            .collect();

        std::thread::scope(|scope| {
            for (index, arena) in arenas.into_iter().enumerate() {
                let start = &start;
                let outcomes = &outcomes;
                let memory = &memory;
                scope.spawn(move || {
                    let mut engine =
                        TurboEngine::new_for_vcpu_order(index, MemoryOrder::Tso, arena)
                            .expect("turbo engine on AArch64");
                    engine.reset(memory);
                    let code_address = CODE_BASE + index as u64 * 0x1000;
                    let mut state = LongModeState {
                        rip: code_address,
                        rflags: 2,
                        cr0: Some(CR0),
                        cr3: Some(PML4),
                        xcr0: None,
                        cr4: Some(CR4),
                        cs_selector: Some(0x08),
                        ..LongModeState::default()
                    };
                    state.activity = Some(CpuActivity::Running);
                    let mut defined = ARITHMETIC_FLAGS;
                    let mut quantum_base = 0;
                    let mut instruction_budget = 1_000_000;
                    let start_once = &start;
                    start_once.wait();

                    match op {
                        CounterOp::Cmpxchg16b => {
                            state.gpr[Register::Rax as usize] = 0;
                            state.gpr[Register::Rdx as usize] = 0;
                            let mut retired = 0;
                            let mut refusals = 0;
                            let outcome = loop {
                                let mut env = counter_env(
                                    memory,
                                    paging,
                                    context,
                                    &mut quantum_base,
                                    &mut instruction_budget,
                                );
                                let outcome = engine.run(
                                    &mut env,
                                    &mut state,
                                    &mut defined,
                                    1_000_000 - retired,
                                    false,
                                );
                                retired += outcome.retired;
                                if outcome.exit == crate::turbo::TurboExit::Slow
                                    && state.rip == code_address + CMPXCHG16B_OFFSET
                                {
                                    // ISSUE-800: the CAS itself refused (`counter_reenter`).
                                    refusals += 1;
                                    assert!(
                                        refusals <= COUNTER_REFUSAL_REENTRIES,
                                        "CMPXCHG16B refused its access {refusals} times"
                                    );
                                    continue;
                                }
                                break outcome;
                            };
                            assert_eq!(
                                outcome.exit,
                                crate::turbo::TurboExit::Slow,
                                "CMPXCHG16B loop must reach its HLT boundary"
                            );
                            assert_eq!(
                                state.rip,
                                code_address + 43,
                                "CMPXCHG16B must remain generated through all retries"
                            );
                            assert!(retired >= 1 + 10 * operations_per_cpu as u64);
                            outcomes[index].store(retired, std::sync::atomic::Ordering::Relaxed);
                        }
                        CounterOp::Xchg => {
                            for _ in 0..operations_per_cpu {
                                state.rip = code_address;
                                state.gpr[Register::Rax as usize] = 0;
                                let mut retired = 0;
                                let mut refusals = 0;
                                let mut spins = 0;
                                let outcome = loop {
                                    let mut env = counter_env(
                                        memory,
                                        paging,
                                        context,
                                        &mut quantum_base,
                                        &mut instruction_budget,
                                    );
                                    let outcome = engine.run(
                                        &mut env,
                                        &mut state,
                                        &mut defined,
                                        XCHG_SPIN_BUDGET,
                                        false,
                                    );
                                    retired += outcome.retired;
                                    let at_xchg = state.rip == code_address + XCHG_ACQUIRE_OFFSET
                                        || state.rip == code_address + XCHG_RELEASE_OFFSET;
                                    if outcome.exit == crate::turbo::TurboExit::Slow && at_xchg {
                                        // ISSUE-800: an XCHG refused its access
                                        // (`counter_reenter`).
                                        refusals += 1;
                                        assert!(
                                            refusals <= COUNTER_REFUSAL_REENTRIES,
                                            "XCHG refused its access {refusals} times"
                                        );
                                        continue;
                                    }
                                    if outcome.exit == crate::turbo::TurboExit::Budget
                                        && (code_address + XCHG_ACQUIRE_OFFSET
                                            ..code_address + XCHG_SPIN_END)
                                            .contains(&state.rip)
                                    {
                                        // ISSUE-800: the owner of the lock is preempted on the
                                        // host; the spin goes on from where the budget ended it.
                                        spins += 1;
                                        assert!(
                                            spins <= XCHG_SPIN_REENTRIES,
                                            "XCHG spin did not acquire the lock within {} instructions",
                                            XCHG_SPIN_REENTRIES as u64 * XCHG_SPIN_BUDGET
                                        );
                                        continue;
                                    }
                                    break outcome;
                                };
                                assert_eq!(
                                    outcome.exit,
                                    crate::turbo::TurboExit::Slow,
                                    "XCHG lock body must reach its HLT boundary"
                                );
                                assert_eq!(
                                    state.rip,
                                    code_address + 35,
                                    "XCHG and the critical section must stay generated"
                                );
                                assert!(
                                    retired >= 7,
                                    "each XCHG critical section must retire its full body"
                                );
                                outcomes[index]
                                    .fetch_add(retired, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                        _ => {
                            for iteration in 0..operations_per_cpu {
                                state.rip = code_address;
                                state.gpr[Register::Rax as usize] = 0;
                                state.gpr[Register::Rbx as usize] = 0;
                                match op {
                                    CounterOp::Xadd => state.gpr[Register::Rax as usize] = 1,
                                    CounterOp::Cmpxchg => {
                                        let mut attempts = 0;
                                        loop {
                                            let expected = memory.load_u32(address(X)).unwrap();
                                            state.gpr[Register::Rax as usize] = expected as u64;
                                            state.gpr[Register::Rbx as usize] =
                                                expected.wrapping_add(1) as u64;
                                            state.rip = code_address;
                                            let outcome = counter_single(
                                                &mut engine,
                                                counter_env(
                                                    memory,
                                                    paging,
                                                    context,
                                                    &mut quantum_base,
                                                    &mut instruction_budget,
                                                ),
                                                &mut state,
                                                &mut defined,
                                                op,
                                            );
                                            assert_eq!(
                                                outcome.retired, 1,
                                                "CMPXCHG attempt must retire generated code: exit={:?} rip={:#x}",
                                                outcome.exit, state.rip
                                            );
                                            assert_eq!(
                                                outcome.exit,
                                                crate::turbo::TurboExit::Budget
                                            );
                                            attempts += 1;
                                            assert!(
                                                attempts <= 10_000,
                                                "CMPXCHG counter retry limit exceeded"
                                            );
                                            if state.gpr[Register::Rax as usize] == expected as u64
                                            {
                                                break;
                                            }
                                        }
                                        outcomes[index].fetch_add(
                                            attempts,
                                            std::sync::atomic::Ordering::Relaxed,
                                        );
                                        continue;
                                    }
                                    CounterOp::Bts | CounterOp::Btr => {
                                        state.gpr[Register::Rax as usize] =
                                            (iteration * cpu_count as u32 + index as u32) as u64;
                                    }
                                    _ => {}
                                }
                                let outcome = counter_single(
                                    &mut engine,
                                    counter_env(
                                        memory,
                                        paging,
                                        context,
                                        &mut quantum_base,
                                        &mut instruction_budget,
                                    ),
                                    &mut state,
                                    &mut defined,
                                    op,
                                );
                                assert_eq!(
                                    outcome.retired, 1,
                                    "{op:?} must retire one generated instruction: exit={:?} rip={:#x}",
                                    outcome.exit, state.rip
                                );
                                assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget);
                                outcomes[index].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                });
            }
            start.wait();
        });

        match op {
            CounterOp::Bts => {
                for bit in 0..bit_count {
                    let word = memory.load_u32(address(X + (bit / 32 * 4) as u64)).unwrap();
                    assert_ne!(word & (1 << (bit % 32)), 0, "BTS lost bit {bit}");
                }
            }
            CounterOp::Btr => {
                for bit in 0..bit_count {
                    let word = memory.load_u32(address(X + (bit / 32 * 4) as u64)).unwrap();
                    assert_eq!(word & (1 << (bit % 32)), 0, "BTR retained bit {bit}");
                }
                for bit in bit_count..bit_count.div_ceil(32) * 32 {
                    let word = memory.load_u32(address(X + (bit / 32 * 4) as u64)).unwrap();
                    assert_ne!(
                        word & (1 << (bit % 32)),
                        0,
                        "BTR touched an unrelated bit {bit}"
                    );
                }
            }
            CounterOp::Cmpxchg16b => {
                if require_exact {
                    assert_eq!(memory.load_u64(address(X)).unwrap(), bit_count as u64);
                    assert_eq!(memory.load_u64(address(X + 8)).unwrap(), 0);
                }
            }
            _ => {
                if require_exact && !matches!(op, CounterOp::Bts | CounterOp::Btr) {
                    assert_eq!(memory.load_u32(address(X)).unwrap(), bit_count);
                }
            }
        }
        assert!(
            outcomes
                .iter()
                .all(|count| count.load(std::sync::atomic::Ordering::Relaxed) > 0)
        );
        memory.load_u32(address(X)).unwrap()
    }

    #[test]
    fn generated_tso_locked_counters_have_exact_sums_on_two_and_four_threads() {
        for cpu_count in [2, 4] {
            for op in [
                CounterOp::Add,
                CounterOp::Inc,
                CounterOp::Xadd,
                CounterOp::Cmpxchg,
            ] {
                run_counter(op, cpu_count, 1_000, true);
            }
            for op in [
                CounterOp::Xchg,
                CounterOp::Bts,
                CounterOp::Btr,
                CounterOp::Cmpxchg16b,
            ] {
                run_counter(op, cpu_count, 128, true);
            }
        }
    }

    #[cfg(feature = "turbo-nonatomic-lock")]
    #[test]
    fn turbo_nonatomic_lock_sensitivity_reports_lost_counter_updates() {
        const OPERATIONS_PER_CPU: u32 = 20_000;
        for cpu_count in [2, 4] {
            let expected = cpu_count as u32 * OPERATIONS_PER_CPU;
            let actual = run_counter(CounterOp::Inc, cpu_count, OPERATIONS_PER_CPU, false);
            eprintln!(
                "turbo-nonatomic-lock sensitivity: cpus={cpu_count}, expected={expected}, actual={actual}, lost={}",
                expected.saturating_sub(actual)
            );
            assert!(
                actual < expected,
                "non-atomic generated LOCK INC should lose updates with {cpu_count} vCPUs: expected {expected}, actual {actual}"
            );
        }
    }

    #[test]
    fn iriw_mapping_rejects_the_forbidden_fixture_outcome() {
        let mut registers = [[0; 4]; 4];
        registers[2][0] = 1; // cpu2.eax reads x = 1
        registers[2][1] = 0; // cpu2.ebx reads y = 0
        registers[3][2] = 1; // cpu3.ecx reads y = 1
        registers[3][3] = 0; // cpu3.edx reads x = 0
        let outcome = iriw_outcome(&registers, 1, 1);
        assert_eq!(outcome, [1, 0, 1, 0, 1, 1]);

        let fixture: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest/stage6/litmus/iriw.json"
        )))
        .unwrap();
        let allowed = fixture["outcomes"]["x86_tso"]["values"].as_array().unwrap();
        assert!(!allowed.iter().any(|row| row == &serde_json::json!(outcome)));
    }

    #[test]
    fn generated_rep_movs_message_passing_obeys_tso() {
        const SOURCE: u64 = XMC_DATA + 0x100;
        const DATA: u64 = XMC_DATA + 0x200;
        // Keep the independently published flag on another page/cache line. Otherwise host cache
        // coalescing can hide the weak store-store edge even when the injected REP element is relaxed.
        const FLAG: u64 = XMC_DATA + 0x2000;
        const READY: u64 = XMC_DATA + 0x3000;
        const RESULT: u64 = DATA + 8;
        const PAYLOAD: u32 = 0x1234_abcd;
        const NOT_RUN: u32 = u32::MAX;
        let rounds = if cfg!(feature = "turbo-no-rep-fence") {
            100_000
        } else {
            10_000
        };

        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        memory.store_u32(address(SOURCE), 1, |_| {}).unwrap();

        // The generated scalar store publishes DATA before one REP MOVSD publishes FLAG from
        // SOURCE. This is store-store message passing under x86 TSO. Keeping the flag store inside
        // REP ensures the diagnostic mutation's relaxed REP element has no release/acquire pair
        // to mask removal of the helper's pre-REP fence.
        let mut writer = Vec::new();
        let wait_for_reader = writer.len();
        writer.extend(load_eax_abs(READY));
        writer.extend_from_slice(&[0x85, 0xC0]); // test eax, eax
        let writer_retry = emit_jcc32(&mut writer, 4); // jz until the reader is polling FLAG
        writer.extend(store_imm(DATA, PAYLOAD));
        writer.extend_from_slice(&[0xF3, 0xA5, 0xF4]); // rep movsd; hlt
        patch_rel32(&mut writer, writer_retry, wait_for_reader);
        let writer_hlt = CODE_BASE + writer.len() as u64 - 1;
        store_program(&memory, CODE_BASE, &writer);
        let reader_code = CODE_BASE + 0x1000;
        let mut reader = store_imm(READY, 1);
        let wait_for_flag = reader.len();
        reader.extend(load_eax_abs(FLAG));
        reader.extend_from_slice(&[0x85, 0xC0]); // test eax, eax
        let retry = emit_jcc32(&mut reader, 4); // jz wait_for_flag
        reader.extend(load_eax_abs(DATA));
        reader.extend(store_eax_abs(RESULT));
        reader.push(0xF4); // hlt
        patch_rel32(&mut reader, retry, wait_for_flag);
        let reader_hlt = reader_code + reader.len() as u64 - 1;
        store_program(&memory, reader_code, &reader);

        let arenas = crate::turbo::test_arena_parts(2).expect("AArch64 test arenas");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let mut start_txs = Vec::with_capacity(2);
        let mut start_rxs = Vec::with_capacity(2);
        for _ in 0..2 {
            let (tx, rx) = std::sync::mpsc::channel();
            start_txs.push(tx);
            start_rxs.push(rx);
        }
        let stops = [
            std::sync::Arc::new(AtomicU8::new(0)),
            std::sync::Arc::new(AtomicU8::new(0)),
        ];

        let (forbidden, first_forbidden, warmup_result, rep_calls) = std::thread::scope(|scope| {
            // Disconnect workers waiting for another pass if the coordinator unwinds.
            let start_txs = start_txs;
            // Any coordinator panic must release a peer still polling guest memory before the
            // scope joins its workers.
            struct CancelOnDrop<'a>(&'a [std::sync::Arc<AtomicU8>; 2]);
            impl Drop for CancelOnDrop<'_> {
                fn drop(&mut self) {
                    for stop in self.0 {
                        stop.store(1, std::sync::atomic::Ordering::Release);
                    }
                }
            }
            let _cancel = CancelOnDrop(&stops);
            let mut workers = Vec::with_capacity(2);
            for (cpu, (arena, start_rx)) in arenas.into_iter().zip(start_rxs).enumerate() {
                let memory = &memory;
                let done_tx = done_tx.clone();
                let stop = stops[cpu].clone();
                workers.push(scope.spawn(move || {
                    let mut engine = TurboEngine::new_for_vcpu_order(cpu, MemoryOrder::Tso, arena)
                        .expect("turbo engine on AArch64");
                    engine.reset(memory);
                    let code = if cpu == 0 { CODE_BASE } else { reader_code };
                    let mut state = long_state(code);
                    if cpu == 0 {
                        state.gpr[Register::Rsi as usize] = SOURCE;
                        state.gpr[Register::Rdi as usize] = FLAG;
                        state.gpr[Register::Rcx as usize] = 1;
                    }
                    while let Ok((round, budget)) = start_rx.recv() {
                        state.rip = code;
                        state.activity = Some(CpuActivity::Running);
                        if cpu == 0 {
                            state.gpr[Register::Rsi as usize] = SOURCE;
                            state.gpr[Register::Rdi as usize] = FLAG;
                            state.gpr[Register::Rcx as usize] = 1;
                        }
                        let outcome =
                            run_generated(&mut engine, memory, &mut state, budget, Some(&stop));
                        done_tx
                            .send((cpu, round, outcome, state.rip, engine.stats.compiled_blocks))
                            .expect("MP test coordinator remains connected");
                    }
                    (
                        cpu,
                        engine.stats.rep_calls,
                        engine.stats.rep_pages,
                        engine.stats.compiled_blocks,
                    )
                }));
            }

            let mut forbidden = 0usize;
            let mut first_forbidden = None;
            let mut warmup_result = None;
            let mut prewarmed_blocks = [0; 2];
            // Compile both polling backedges and both completed paths one vCPU at a time.
            // Neither peer is executing guest code during the other's cold code registration.
            for cpu in 0..2 {
                memory.store_u32(address(READY), 0, |_| {}).unwrap();
                memory.store_u32(address(FLAG), 0, |_| {}).unwrap();
                start_txs[cpu].send((usize::MAX, 1_000)).unwrap();
                let (completed_cpu, round, outcome, _, _) = done_rx
                    .recv_timeout(Duration::from_secs(30))
                    .expect("REP polling prewarm timed out");
                assert_eq!((completed_cpu, round), (cpu, usize::MAX));
                assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget);
                assert_eq!(outcome.retired, 1_000);

                memory.store_u32(address(READY), 1, |_| {}).unwrap();
                memory.store_u32(address(FLAG), 1, |_| {}).unwrap();
                memory.store_u32(address(DATA), PAYLOAD, |_| {}).unwrap();
                start_txs[cpu].send((usize::MAX - 1, u64::MAX)).unwrap();
                let (completed_cpu, round, outcome, rip, compiled_blocks) = done_rx
                    .recv_timeout(Duration::from_secs(30))
                    .expect("REP completion prewarm timed out");
                assert_eq!((completed_cpu, round), (cpu, usize::MAX - 1));
                assert_eq!(outcome.exit, crate::turbo::TurboExit::Slow);
                assert_eq!(rip, if cpu == 0 { writer_hlt } else { reader_hlt });
                prewarmed_blocks[cpu] = compiled_blocks;
            }
            for pass in 0..=rounds {
                // These harness resets happen before either start message. No host synchronization
                // occurs between guest REP stores, the reader's flag/data loads, or its result
                // store, so the harness cannot impose the outcome being tested.
                memory.store_u32(address(DATA), 0, |_| {}).unwrap();
                memory.store_u32(address(FLAG), 0, |_| {}).unwrap();
                memory.store_u32(address(READY), 0, |_| {}).unwrap();
                memory.store_u32(address(RESULT), NOT_RUN, |_| {}).unwrap();
                for tx in &start_txs {
                    tx.send((pass, u64::MAX))
                        .expect("REP worker remains connected");
                }
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                let mut seen = [false; 2];
                for _ in 0..2 {
                    let (cpu, completed_pass, outcome, rip, _) = match done_rx
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    {
                        Ok(done) => done,
                        Err(error) => {
                            panic!("generated REP MP run timed out at pass {pass}: {error}");
                        }
                    };
                    assert!(!seen[cpu], "worker {cpu} reported pass {pass} twice");
                    assert_eq!(completed_pass, pass);
                    assert!(
                        outcome.retired > 0,
                        "worker {cpu} made no generated progress: {outcome:?}"
                    );
                    assert_eq!(
                        outcome.exit,
                        crate::turbo::TurboExit::Slow,
                        "worker {cpu} failed to reach HLT in pass {pass}: {outcome:?}"
                    );
                    assert_eq!(
                        rip,
                        if cpu == 0 { writer_hlt } else { reader_hlt },
                        "worker {cpu} stopped before HLT in pass {pass}"
                    );
                    seen[cpu] = true;
                }

                let result = memory.load_u32(address(RESULT)).unwrap();
                assert_ne!(result, NOT_RUN, "reader did not observe the published flag");
                if pass == 0 {
                    // This concurrent first pass is diagnostic only and excluded from the
                    // measured rounds below.
                    warmup_result = Some(result);
                } else if result == 0 {
                    forbidden += 1;
                    first_forbidden.get_or_insert(pass - 1);
                } else {
                    assert_eq!(result, PAYLOAD, "unexpected REP message-passing value");
                }
            }
            drop(start_txs);
            let stats: Vec<_> = workers
                .into_iter()
                .map(|worker| worker.join().expect("REP worker did not panic"))
                .collect();
            let writer_stats = stats.iter().find(|(cpu, _, _, _)| *cpu == 0).unwrap();
            let reader_stats = stats.iter().find(|(cpu, _, _, _)| *cpu == 1).unwrap();
            assert_eq!(
                writer_stats.1,
                (rounds + 2) as u64,
                "REP must use generated helper on every pass and once in prewarm"
            );
            assert_eq!(
                writer_stats.2,
                2 * (rounds + 2) as u64,
                "REP helper must prevalidate its source and destination walks on every pass and once in prewarm"
            );
            assert!(writer_stats.3 > 0, "writer generated path must be compiled");
            assert!(reader_stats.3 > 0, "reader generated path must be compiled");
            assert_eq!(
                writer_stats.3, prewarmed_blocks[0],
                "writer compiled after prewarm"
            );
            assert_eq!(
                reader_stats.3, prewarmed_blocks[1],
                "reader compiled after prewarm"
            );
            (forbidden, first_forbidden, warmup_result, writer_stats.1)
        });

        eprintln!(
            "generated REP MOVSD MP{}: forbidden={forbidden}/{rounds}, first={first_forbidden:?}, warmup={warmup_result:?}, rep_helper_calls={rep_calls}; reader was guest-ready before publication, and no host synchronization occurred between publication and data observation",
            if cfg!(feature = "turbo-no-rep-fence") {
                " turbo-no-rep-fence sensitivity"
            } else {
                ""
            }
        );
        if cfg!(feature = "turbo-no-rep-fence") {
            if forbidden == 0 {
                eprintln!("sensitivity fallback: no forbidden outcome observed in {rounds} rounds");
            }
        } else {
            assert_eq!(
                forbidden, 0,
                "REP message passing produced forbidden flag=1/data=0 at pass {first_forbidden:?}"
            );
        }
    }

    #[test]
    fn generated_rep_message_poll_loop_observes_native_stop() {
        const READY: u64 = XMC_DATA + 0x3000;
        const ENTERED: u64 = XMC_DATA + 0x4000;
        const BUDGET: u64 = 1_000_000_000;
        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        let mut code = store_imm(ENTERED, 1);
        let spin = code.len();
        code.extend(load_eax_abs(READY));
        code.extend_from_slice(&[0x85, 0xC0]);
        let retry = emit_jcc32(&mut code, 4);
        patch_rel32(&mut code, retry, spin);
        code.push(0xF4);
        store_program(&memory, CODE_BASE, &code);
        let arena = crate::turbo::test_arena_parts(1).unwrap().pop().unwrap();
        let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena)
            .expect("turbo engine on AArch64");
        engine.reset(&memory);
        let mut warm_state = long_state(CODE_BASE);
        let warm = run_generated(&mut engine, &memory, &mut warm_state, 1_000, None);
        assert_eq!(warm.exit, crate::turbo::TurboExit::Budget);
        assert!(
            engine.stats.compiled_blocks >= 2,
            "poll target must be compiled"
        );
        memory.store_u32(address(ENTERED), 0, |_| {}).unwrap();
        let stop = AtomicU8::new(0);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let mut state = long_state(CODE_BASE);
                run_generated(&mut engine, &memory, &mut state, BUDGET, Some(&stop))
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while memory.load_u32(address(ENTERED)).unwrap() == 0
                && std::time::Instant::now() < deadline
            {
                std::thread::yield_now();
            }
            let entered = memory.load_u32(address(ENTERED)).unwrap() != 0;
            if entered {
                std::thread::sleep(Duration::from_millis(1));
            }
            stop.store(1, std::sync::atomic::Ordering::Release);
            let outcome = worker.join().expect("poll worker did not panic");
            assert!(entered, "poll worker did not enter generated code");
            assert_eq!(outcome.exit, crate::turbo::TurboExit::Kick, "{outcome:?}");
            assert!(
                outcome.retired > 1,
                "poll loop made no progress: {outcome:?}"
            );
        });
    }

    #[test]
    fn generated_native_stop_kick_is_bounded_and_budget_control_is_finite() {
        const READY: u64 = XMC_DATA + 0x180;
        const ITERATIONS: u64 = XMC_DATA + 0x184;
        const LOOP_RIP: u64 = CODE_BASE + 0x100;
        const KICK_LIMIT_NS: u64 = 1_000_000;
        const CONTROL_BUDGET: u64 = 64;
        const CALIBRATION_BUDGET_CEILING: u64 = 64_000_000;
        const CALIBRATION_MIN: Duration = Duration::from_millis(20);

        let mut memory = memory();
        memory.set_execution_mode(ExecutionMode::Parallel);
        let mut entry_code = store_imm(READY, 1);
        let branch_to_loop = emit_jmp32(&mut entry_code);
        patch_rel32(
            &mut entry_code,
            branch_to_loop,
            (LOOP_RIP - CODE_BASE) as usize,
        );
        store_program(&memory, CODE_BASE, &entry_code);
        let mut loop_code = inc(ITERATIONS).to_vec();
        let backedge = emit_jmp32(&mut loop_code);
        patch_rel32(&mut loop_code, backedge, 0);
        store_program(&memory, LOOP_RIP, &loop_code);

        let arena = crate::turbo::test_arena_parts(1)
            .expect("AArch64 test arena")
            .pop()
            .unwrap();
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("turbo engine");
        engine.reset(&memory);
        let stop = std::sync::Arc::new(AtomicU8::new(0));
        let exit_ns = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let clock = std::time::Instant::now();

        // A three-instruction warm run compiles the branch target as well as the READY/JMP entry
        // block. The loop counter confirms that the timed kick begins after generated progress in
        // the warmed target block.
        memory.store_u32(address(READY), 0, |_| {}).unwrap();
        memory.store_u32(address(ITERATIONS), 0, |_| {}).unwrap();
        let mut warm_state = long_state(CODE_BASE);
        let warm = run_generated(&mut engine, &memory, &mut warm_state, 3, None);
        assert_eq!(warm.exit, crate::turbo::TurboExit::Budget);
        assert_eq!(warm.retired, 3);
        assert!(
            engine.stats.compiled_blocks >= 2,
            "entry and loop target must be compiled"
        );

        // Calibrate a finite no-stop run to last at least 20 ms. If STOP is missed, this budget
        // still guarantees that the scoped worker exits instead of holding the test indefinitely.
        let mut calibration_budget = 100_000;
        let calibration_elapsed = loop {
            let mut state = long_state(CODE_BASE);
            let started = std::time::Instant::now();
            let outcome = run_generated(&mut engine, &memory, &mut state, calibration_budget, None);
            let elapsed = started.elapsed();
            assert_eq!(outcome.exit, crate::turbo::TurboExit::Budget);
            assert_eq!(outcome.retired, calibration_budget);
            if elapsed >= CALIBRATION_MIN {
                break elapsed;
            }
            calibration_budget = calibration_budget
                .checked_mul(2)
                .filter(|next| *next <= CALIBRATION_BUDGET_CEILING)
                .expect("generated loop calibration must exceed 20 ms below its finite cap");
        };
        let compiled_before_kick = engine.stats.compiled_blocks;
        assert_eq!(
            compiled_before_kick, 2,
            "calibration must reuse warmed blocks"
        );
        memory.store_u32(address(READY), 0, |_| {}).unwrap();
        memory.store_u32(address(ITERATIONS), 0, |_| {}).unwrap();
        memory.store_u32(address(READY), 0, |_| {}).unwrap();

        let (control, kicked) = std::thread::scope(|scope| {
            let memory_ref = &memory;
            let worker_stop = stop.clone();
            let worker_exit_ns = exit_ns.clone();
            let worker_finished = finished.clone();
            let worker = scope.spawn(move || {
                let mut state = long_state(CODE_BASE);
                let kicked = run_generated(
                    &mut engine,
                    memory_ref,
                    &mut state,
                    calibration_budget,
                    Some(&worker_stop),
                );
                let exit_timestamp_ns = clock.elapsed().as_nanos() as u64;
                let iterations_at_kick_exit = memory_ref.load_u32(address(ITERATIONS)).unwrap();
                worker_exit_ns.store(exit_timestamp_ns, std::sync::atomic::Ordering::Relaxed);
                worker_finished.store(true, std::sync::atomic::Ordering::Release);

                // A finite-budget run with no native-stop pointer is the control: it must exit by
                // budget even though the separate kick byte remains set.
                state.rip = CODE_BASE;
                state.activity = Some(CpuActivity::Running);
                let control =
                    run_generated(&mut engine, memory_ref, &mut state, CONTROL_BUDGET, None);
                (
                    control,
                    kicked,
                    engine.stats.compiled_blocks,
                    iterations_at_kick_exit,
                )
            });

            let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
            while memory.load_u32(address(READY)).unwrap() == 0 {
                assert!(
                    std::time::Instant::now() < ready_deadline,
                    "generated peer did not enter its prewarmed loop"
                );
                std::hint::spin_loop();
            }
            let progress_deadline = std::time::Instant::now() + Duration::from_secs(5);
            while memory.load_u32(address(ITERATIONS)).unwrap() < 100 {
                assert!(
                    !finished.load(std::sync::atomic::Ordering::Acquire)
                        && std::time::Instant::now() < progress_deadline,
                    "finite generated run stopped before reaching target-loop progress"
                );
                std::hint::spin_loop();
            }
            assert!(
                !finished.load(std::sync::atomic::Ordering::Acquire),
                "finite generated run exhausted before STOP was requested"
            );

            let measured_start_ns = clock.elapsed().as_nanos() as u64;
            stop.store(1, std::sync::atomic::Ordering::Release);
            while !finished.load(std::sync::atomic::Ordering::Acquire) {
                assert!(
                    clock
                        .elapsed()
                        .as_nanos()
                        .saturating_sub(u128::from(measured_start_ns))
                        < Duration::from_secs(2).as_nanos(),
                    "generated self-loop did not observe the remote STOP byte"
                );
                std::hint::spin_loop();
            }
            let elapsed_ns = exit_ns
                .load(std::sync::atomic::Ordering::Relaxed)
                .saturating_sub(measured_start_ns);
            let (control, kicked, compiled_blocks, iterations_at_kick_exit) =
                worker.join().expect("kick worker did not panic");
            assert_eq!(
                compiled_blocks, compiled_before_kick,
                "kick and no-byte control must not compile cold blocks"
            );
            assert_eq!(kicked.exit, crate::turbo::TurboExit::Kick);
            assert!(
                kicked.retired > 2,
                "kick must interrupt after target-loop progress"
            );
            assert_eq!(control.exit, crate::turbo::TurboExit::Budget);
            assert_eq!(control.retired, CONTROL_BUDGET);
            assert!(
                elapsed_ns <= KICK_LIMIT_NS,
                "generated remote kick took {elapsed_ns} ns, over the {KICK_LIMIT_NS} ns gate"
            );
            eprintln!(
                "generated native STOP kick: {elapsed_ns} ns after {} loop increments; finite no-byte calibration={} budget/{} ns, control retired {}",
                iterations_at_kick_exit,
                calibration_budget,
                calibration_elapsed.as_nanos(),
                control.retired,
            );
            (control, kicked)
        });
        assert_eq!(control.exit, crate::turbo::TurboExit::Budget);
        assert_eq!(kicked.exit, crate::turbo::TurboExit::Kick);
    }
}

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
fn inactive_pending_peer_is_not_kicked_and_drains_on_next_run() {
    let mut machine = Machine::new(106);
    machine.bus.set_execution_mode(ExecutionMode::Parallel);
    let original = 0x1111_2222_3333_4444u64;
    let replacement = 0x5555_6666_7777_8888u64;
    let mut code = vec![0x48, 0xB8];
    code.extend_from_slice(&original.to_le_bytes());
    code.push(0xF4);
    machine.code(CODE, &code);
    let engine_a = engine(&machine, 0);
    let mut engine_b = engine(&machine, 1);
    run_turbo(&mut machine, &mut engine_b, 1);
    assert_eq!(machine.state.gpr[Register::Rax as usize], original);

    let memory = machine.bus.physical_memory();
    let sequence = memory.set_code_watch_for(0, at(DATA_PTR), true);
    assert_eq!(memory.code_watch_revocation_snapshot(1), Some(sequence));
    memory
        .store_bytes(at(CODE + 2), &replacement.to_le_bytes(), |_| {})
        .unwrap();
    assert!(memory.watch_pending_for(1));
    let kicks = std::sync::Mutex::new(Vec::new());
    let kick = |peer| kicks.lock().unwrap().push(peer);
    engine_a.kick_pending_peers(memory, Some(&kick));
    assert!(
        kicks.lock().unwrap().is_empty(),
        "inactive peers are not kicked"
    );
    assert!(
        memory.watch_pending_for(1),
        "skipping a kick must not drain"
    );
    assert_eq!(memory.code_watch_revocation_snapshot(1), Some(sequence));
    assert!(memory.code_watch_revocation_satisfied(1, sequence));

    {
        let _quantum = memory.begin_code_watch_quantum(1);
        assert!(!memory.code_watch_revocation_satisfied(1, sequence));
        engine_a.kick_pending_peers(memory, Some(&kick));
        assert_eq!(
            *kicks.lock().unwrap(),
            vec![1],
            "active pending peer is kicked"
        );
        assert!(
            memory.watch_pending_for(1),
            "a kick is not an acknowledgement"
        );
        assert_eq!(memory.code_watch_revocation_snapshot(1), Some(sequence));
    }
    assert!(memory.watch_pending_for(1));
    let drained = engine_b.stats.revocations_drained;
    machine.state.rip = CODE;
    machine.state.gpr[Register::Rax as usize] = 0;
    machine.state.activity = Some(CpuActivity::Running);
    run_turbo(&mut machine, &mut engine_b, 1);
    assert_eq!(
        machine.state.gpr[Register::Rax as usize],
        replacement,
        "the next real run must drain the code journal before execution"
    );
    let memory = machine.bus.physical_memory();
    assert_eq!(memory.code_watch_revocation_snapshot(1), None);
    assert!(!memory.watch_pending_for(1));
    assert_eq!(engine_b.stats.revocations_drained, drained + 1);
    engine_b.drain_code_watch(memory);
    assert_eq!(
        engine_b.stats.revocations_drained,
        drained + 1,
        "a second drain must not acknowledge the same revocation again"
    );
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
        parallel_rdtsc: None,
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
        fp_sse_declared: false,
        mmio: None,
        port: None,
        cr8: None,
        native_stop: None,
        kick_peer: None,
        privileged: None,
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
    let mut quantum_base = 0;
    let mut instruction_budget = 1;
    let mut fill_env = super::super::RunEnv {
        ram: machine.bus.physical_memory(),
        paging,
        context: context(),
        engine: std::ptr::null_mut(),
        rdtsc: None,
        parallel_rdtsc: None,
        fast: None,
        irq: None,
        executed_at_start: 0,
        quantum_base: &mut quantum_base,
        instruction_budget: &mut instruction_budget,
        cpl: 0,
        mode: super::super::CodeMode::Supervisor,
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
    engine_b.fill_fast(&mut fill_env, DATA_PTR, &walk, true);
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

/// A peer clears the accessed and dirty bits of a leaf entry (a logged write to a watched table
/// frame) after this engine's walk set them and before the fill of that walk. The fill drains the
/// log, so nothing would later drop an entry published from it: the entry would serve every
/// further access with the bits clear, also after the INVLPG a guest executes following such a
/// write (the generated INVLPG leaves only when the log has something). Nothing is published; the
/// next access walks, sets the bits and fills.
#[test]
fn a_fill_publishes_nothing_after_a_logged_write_cleared_the_bits_of_its_walk() {
    const ACCESSED: u64 = 1 << 5;
    const DIRTY: u64 = 1 << 6;
    let mut machine = Machine::new(105);
    machine.bus.set_execution_mode(ExecutionMode::Parallel);
    let mut engine_b = engine(&machine, 1);
    let memory = machine.bus.physical_memory();
    let paging = crate::Long64ProbeConfig::new(CR0, PML4_A, CR4, EFER).unwrap();
    let mut quantum_base = 0;
    let mut instruction_budget = 1;
    let mut env = super::super::RunEnv {
        ram: memory,
        paging,
        context: context(),
        engine: std::ptr::null_mut(),
        rdtsc: None,
        parallel_rdtsc: None,
        fast: None,
        irq: None,
        executed_at_start: 0,
        quantum_base: &mut quantum_base,
        instruction_budget: &mut instruction_budget,
        cpl: 0,
        mode: super::super::CodeMode::Supervisor,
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
    for write in [false, true] {
        let kind = if write {
            super::super::WalkKind::Write
        } else {
            super::super::WalkKind::Read
        };
        let wanted = if write { ACCESSED | DIRTY } else { ACCESSED };
        // The entry of the page in the TLB the access uses (the engine has not run: the TLBs of
        // the engine are those of this context).
        let cached = |engine: &TurboEngine| {
            let page = DATA_PTR >> 12;
            let index = (page as usize) & (super::super::TLB_SIZE - 1);
            let tlb = if write { &engine.wtlb } else { &engine.rtlb };
            tlb[index].tag == page
        };

        let walk = engine_b
            .stabilize_walk(&mut env, DATA_PTR, kind)
            .expect("translation");
        assert!(super::super::apply_ad(&walk, write));
        let leaf = walk.count - 1;
        let entry = at(walk.tables[leaf].expect("leaf table").get()
            + ((DATA_PTR >> (39 - 9 * leaf)) & 0x1ff) * 8);
        let value = memory.load_u64(entry).unwrap();
        assert_eq!(value & wanted, wanted, "write={write}");

        // The peer: the table frame is watched, so the write is logged for this engine.
        memory
            .store_u64(entry, value & !(ACCESSED | DIRTY), |_| {})
            .unwrap();
        assert!(memory.watch_pending_for(1));
        assert!(
            engine_b.fill_fast(&mut env, DATA_PTR, &walk, write),
            "write={write}: the fill must refuse the walk whose bits the peer cleared"
        );
        assert!(!memory.watch_pending_for(1), "the fill drained the log");
        assert!(!cached(&engine_b), "write={write}");
        assert_eq!(memory.load_u64(entry).unwrap() & (ACCESSED | DIRTY), 0);

        // The next access: a walk that sets the bits again, then the entry.
        let walk = engine_b
            .stabilize_walk(&mut env, DATA_PTR, kind)
            .expect("translation");
        assert!(super::super::apply_ad(&walk, write));
        assert!(!engine_b.fill_fast(&mut env, DATA_PTR, &walk, write));
        assert!(cached(&engine_b), "write={write}");
        assert_eq!(memory.load_u64(entry).unwrap() & wanted, wanted);
    }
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

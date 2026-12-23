use super::*;

fn mapped_memory() -> (PhysicalMemory, Long64ProbeConfig) {
    let range = crate::GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x1_0000).unwrap();
    let map = crate::MachineMemoryMap::new(
        36,
        vec![crate::MemoryRegionSpec::new(
            range,
            crate::MemoryRegionKind::Ram,
        )],
    )
    .unwrap();
    let mut memory = PhysicalMemory::new(&map, crate::RamLimits::new(0x1_0000)).unwrap();
    memory.set_execution_mode(crate::ExecutionMode::Parallel);
    for (address, value) in [
        (0x1000, 0x2007),
        (0x2000, 0x3007),
        (0x3000, 0x4007),
        (0x4028, 0x8007),
    ] {
        memory
            .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
            .unwrap();
    }
    let paging = mapped_paging();
    (memory, paging)
}

fn mapped_paging() -> Long64ProbeConfig {
    Long64ProbeConfig::new(
        0x8000_0033,
        0x1000,
        1 << 5,
        (1 << 8) | (1 << 10) | (1 << 11),
    )
    .unwrap()
}

fn read_trace(memory: &PhysicalMemory, paging: &Long64ProbeConfig) -> crate::page_walk::WalkTrace {
    let report = crate::page_walk::access_long64_2m_ram(
        memory,
        paging,
        TrackedAccessRequest {
            instruction_rip: 0x5000,
            address: GuestLinearAddress::new(0x5000),
            context: AccessContext {
                mode: od_isa::memory::InstructionMode::Long64,
                privilege: PrivilegeLevel::Ring0,
                origin: od_isa::memory::AccessOrigin::Explicit,
            },
            operation: RamAccessOperation::Read {
                width: crate::AccessWidth::Byte,
            },
        },
        |_| {},
    );
    report.outcome.unwrap();
    report.trace
}

fn run_env(memory: &PhysicalMemory, paging: Long64ProbeConfig) -> RunEnv<'_> {
    RunEnv {
        ram: memory,
        paging,
        context: AccessContext {
            mode: od_isa::memory::InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: od_isa::memory::AccessOrigin::Explicit,
        },
        engine: std::ptr::null_mut(),
        rdtsc: None,
        parallel_rdtsc: None,
        fast: None,
        irq: None,
        executed_at_start: 0,
        quantum_base: std::ptr::null_mut(),
        instruction_budget: std::ptr::null_mut(),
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

#[test]
fn new_table_watch_never_caches_its_pre_registration_walk() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).unwrap();
    let index = ((0x5000 >> 12) as usize) & (TLB_SIZE - 1);

    // Keep the original PTE trace, then let `fill` publish the first watches. It must refuse to
    // install that pre-publication translation even after peers reach their safe point.
    let stale_trace = read_trace(&memory, &paging);
    assert!(!engine.fill_atomic_pair(&memory, 0x5000, &stale_trace));
    assert_ne!(engine.wtlb[index].tag, 0x5000 >> 12);
    assert_ne!(engine.rtlb[index].tag, 0x5000 >> 12);

    // Change the PTE after the refused fill. Once the watch exists, a new walk sees and caches
    // the new frame; the old trace can never resurrect its former mapping.
    memory
        .store_u64(GuestPhysicalAddress::new(0x4028), 0x9007, |_| {})
        .unwrap();
    engine.drain_code_watch(&memory);
    let remap_trace = read_trace(&memory, &paging);
    assert!(engine.fill(&memory, 0x5000, &remap_trace, true));
    let fresh_trace = read_trace(&memory, &paging);
    assert!(!engine.fill(&memory, 0x5000, &fresh_trace, true));
    assert_eq!(engine.wtlb[index].tag, 0x5000 >> 12);
    assert!(engine.wtlb_bitmap.contains(index));
    let host = engine.wtlb[index].addend.wrapping_add(0x5000);
    assert_eq!(
        host,
        memory
            .ram_page_host_ptr(GuestPhysicalAddress::new(0x9000))
            .unwrap() as u64
    );
}

#[test]
fn fast_fill_marks_both_bitmaps_and_flushes_the_entries() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    // All accessed/dirty bits are set before watches are installed.
    for (address, value) in [
        (0x1000, 0x2067),
        (0x2000, 0x3067),
        (0x3000, 0x4067),
        (0x4028, 0x8067),
    ] {
        memory
            .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
            .unwrap();
    }
    let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).unwrap();
    let mut env = run_env(&memory, paging);
    let walk = engine
        .stabilize_walk(&mut env, 0x5000, WalkKind::Write)
        .expect("stable write walk");
    assert!(!walk.needs_ad(true));
    let index = 5usize & (TLB_SIZE - 1);
    assert!(!engine.fill_fast(&mut env, 0x5000, &walk, false));
    assert!(!engine.fill_fast(&mut env, 0x5000, &walk, true));
    assert_eq!(engine.rtlb[index].tag, 5);
    assert_eq!(engine.wtlb[index].tag, 5);
    assert!(engine.rtlb_bitmap.contains(index));
    assert!(engine.wtlb_bitmap.contains(index));
    engine.flush_write_tlb(WtlbFlush::Code);
    assert_eq!(engine.wtlb[index].tag, u64::MAX);
    assert_eq!(engine.rtlb[index].tag, 5);
    engine.flush_translations(&memory);
    assert_eq!(engine.rtlb[index].tag, u64::MAX);
    assert_eq!(engine.rtlb_bitmap, TlbBitmap::EMPTY);
    assert_eq!(engine.wtlb_bitmap, TlbBitmap::EMPTY);
}

#[test]
fn local_code_watch_evicts_write_aliases_in_active_and_saved_contexts() {
    for aliases in [2, WritePages::INLINE + 1] {
        let Some(arena) = test_arena() else {
            return;
        };
        let (memory, paging) = mapped_memory();
        // Two contexts share page tables. Linear pages 5.. map frame 8,
        // the next page maps an unrelated writable frame.
        let other = 5 + aliases;
        for page in 5..=other {
            let pte = GuestPhysicalAddress::new(0x4000 + page as u64 * 8);
            let value = if page == other { 0x9067 } else { 0x8067 };
            memory.store_u64(pte, value, |_| {}).unwrap();
        }
        let mut env = run_env(&memory, paging);
        let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).unwrap();
        let mut state = LongModeState::default();
        for ac in [0, 1 << 18] {
            state.rflags = ac;
            engine.check_paging(&state, &paging, CodeMode::Supervisor);
            for page in 5..=other {
                let address = (page as u64) << 12;
                let walk = engine
                    .stabilize_walk(&mut env, address, WalkKind::Write)
                    .unwrap();
                assert!(apply_ad(&walk, true));
                engine.fill_fast(&mut env, address, &walk, false);
                engine.fill_fast(&mut env, address, &walk, true);
                assert_eq!(engine.wtlb[page].tag, page as u64);
            }
        }
        assert!(engine.register_code_page(&mut env, GuestPhysicalAddress::new(0x8010)));
        for ac in [1 << 18, 0] {
            state.rflags = ac;
            engine.check_paging(&state, &paging, CodeMode::Supervisor);
            for page in 5..other {
                assert_eq!(engine.wtlb[page].tag, u64::MAX);
                assert_eq!(engine.rtlb[page].tag, page as u64);
            }
            assert_eq!(engine.wtlb[other].tag, other as u64);
            let walk = engine
                .stabilize_walk(&mut env, 0x5000, WalkKind::Write)
                .unwrap();
            engine.fill_fast(&mut env, 0x5000, &walk, true);
            assert_eq!(engine.wtlb[5].tag, u64::MAX, "watched frame refilled");
        }
    }
}

#[test]
fn budget_one_translation_accepts_a_nonzero_physical_page_offset() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    memory
        .store_u8(GuestPhysicalAddress::new(0x8008), 0x90, |_| {})
        .unwrap();
    let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).unwrap();
    let mut env = run_env(&memory, paging);

    assert!(engine.single_for(&mut env, 0x5008).is_some());
    assert!(engine.singles.contains_key(&engine.code_key(
        0x5008,
        GuestPhysicalAddress::new(0x8000).get() >> 12,
        CodeMode::Supervisor,
    )));
}

#[test]
fn own_code_hit_during_the_wait_reasserts_the_registration() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).unwrap();
    let physical = GuestPhysicalAddress::new(0x8000);
    engine.mark_code(8, &[(0, 1)]);
    engine.code_pages.entry(8).or_default();
    memory.set_code_watch_for(0, physical, true);
    memory.store_u8(physical, 0x90, |_| {}).unwrap();
    // Force the registration path while retaining the local hit. Its drain clears the old
    // watch as it invalidates the code; registration must then publish and retain a fresh watch.
    memory.set_code_watch_for(0, physical, false);

    let mut env = run_env(&memory, paging);

    assert!(engine.register_code_page(&mut env, physical));
    assert!(memory.code_watch_for(0, physical));
}

#[test]
fn stalled_peer_times_out_with_diagnostics_and_the_owner_epoch_closes() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    let mut engine = TurboEngine::new_for_vcpu_order(1, MemoryOrder::Tso, arena).unwrap();
    let peer_epoch = memory.begin_code_watch_quantum(0);
    let owner_epoch = memory.begin_code_watch_quantum(1);
    let sequence = memory.set_code_watch_for(1, GuestPhysicalAddress::new(0x9000), true);
    let env = run_env(&memory, paging);

    assert!(!engine.wait_for_revocation(&memory, sequence, env.kick_peer));
    let diagnostics = engine
        .revocation_wait_error
        .as_deref()
        .expect("timed-out waits preserve peer diagnostics");
    assert!(diagnostics.contains("engine 1 waiting for sequence"));
    assert!(diagnostics.contains("(0, 0, 1)"), "{diagnostics}");

    drop(owner_epoch);
    assert_eq!(memory.code_watch_revocation_peer_state(1).1 & 1, 0);
    drop(peer_epoch);
}

#[test]
fn code_snapshot_is_taken_after_peer_revocation_acknowledgement() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    let physical = GuestPhysicalAddress::new(0x8000);
    // mov eax, 1; hlt. The kick callback changes the immediate to 2 while the code-page
    // registration is waiting for the peer's acknowledgement.
    for (offset, byte) in [0xb8, 1, 0, 0, 0, 0xf4].into_iter().enumerate() {
        memory
            .store_u8(
                GuestPhysicalAddress::new(physical.get() + offset as u64),
                byte,
                |_| {},
            )
            .unwrap();
    }

    let peer_epoch = memory.begin_code_watch_quantum(0);
    let mutated = std::sync::atomic::AtomicBool::new(false);
    let code_watch_acknowledged_while_odd = std::sync::atomic::AtomicBool::new(false);
    let kick_peer = |peer: usize| {
        if peer != 0 {
            return;
        }

        let code_page_is_watched = memory.code_watch_for(1, physical);
        if code_page_is_watched && !mutated.swap(true, std::sync::atomic::Ordering::AcqRel) {
            memory
                .store_u8(GuestPhysicalAddress::new(physical.get() + 1), 2, |_| {})
                .unwrap();
        }

        if memory.take_code_watch_revocations(0) {
            let sequence = memory
                .code_watch_revocation_snapshot(0)
                .expect("a pending peer signal has a revocation sequence");
            let (_, epoch) = memory.code_watch_revocation_peer_state(0);
            assert_eq!(epoch & 1, 1, "peer stays in its quantum until ack");
            // Peer 0 owns no engine or write-TLB entries in this fixture, so its test callback
            // can acknowledge the drained snapshot directly while preserving the odd epoch.
            memory.acknowledge_code_watch_revocation(0, sequence);
            let (ack, after_epoch) = memory.code_watch_revocation_peer_state(0);
            assert!(ack >= sequence);
            assert_eq!(after_epoch & 1, 1);
            if code_page_is_watched {
                code_watch_acknowledged_while_odd.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    };

    let mut engine = TurboEngine::new_for_vcpu_order(1, MemoryOrder::Tso, arena).unwrap();
    let mut env = run_env(&memory, paging);
    env.kick_peer = Some(&kick_peer);
    let mut state = od_isa::LongModeState {
        rip: 0x5000,
        rflags: 2,
        activity: Some(od_isa::CpuActivity::Running),
        ..od_isa::LongModeState::default()
    };
    let mut defined = od_isa::ARITHMETIC_FLAGS;
    let mut quantum_base = 0;
    let mut instruction_budget = 16;
    env.quantum_base = &mut quantum_base;
    env.instruction_budget = &mut instruction_budget;

    let outcome = engine.run(&mut env, &mut state, &mut defined, 16, false);

    assert!(mutated.load(std::sync::atomic::Ordering::Acquire));
    assert!(code_watch_acknowledged_while_odd.load(std::sync::atomic::Ordering::Acquire));
    assert!(
        engine.stats.compiled_blocks > 0,
        "code must be compiled natively"
    );
    assert!(outcome.retired > 0, "the compiled code must retire");
    assert_eq!(state.gpr[od_isa::Register::Rax as usize], 2);
    drop(peer_epoch);
}

use std::sync::{Arc, Condvar, Mutex};

// Unlike Barrier, this rendezvous can release a peer when a worker fails or the
// outer deadline expires. A completed generation still succeeds after cancellation.
#[derive(Default)]
struct Rendezvous {
    state: Mutex<(u64, bool, bool)>, // generation, first arrival, cancelled
    changed: Condvar,
}
impl Rendezvous {
    fn wait(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.2 {
            return false;
        }
        let generation = state.0;
        if state.1 {
            state.0 += 1;
            state.1 = false;
            self.changed.notify_all();
            return true;
        }
        state.1 = true;
        while state.0 == generation && !state.2 {
            state = self.changed.wait(state).unwrap();
        }
        state.0 != generation
    }
    fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        state.2 = true;
        self.changed.notify_all();
    }
}
struct CancelOnDrop(Arc<Rendezvous>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[test]
fn mutual_revocation_rendezvous_cancel_releases_waiter() {
    use std::sync::mpsc;
    use std::time::Duration;

    let rendezvous = Arc::new(Rendezvous::default());
    let peer = Arc::clone(&rendezvous);
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(peer.wait()).unwrap();
    });
    // Wait until the peer entered the rendezvous, then simulate a failed worker.
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    let entered = loop {
        if rendezvous.state.lock().unwrap().1 {
            break true;
        }
        if std::time::Instant::now() >= deadline {
            break false;
        }
        std::thread::yield_now();
    };
    drop(CancelOnDrop(Arc::clone(&rendezvous)));
    assert!(!rx.recv_timeout(Duration::from_secs(1)).unwrap());
    worker.join().unwrap();
    assert!(entered, "worker did not reach rendezvous");
    assert!(!rendezvous.wait());
}

#[test]
fn active_engines_service_mutual_revocations_while_both_wait() {
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    };
    use std::time::{Duration, Instant};

    const ROUNDS: u64 = 10_000;
    if test_arena().is_none() {
        return;
    }
    let (memory, _) = mapped_memory();
    let memory = Arc::new(memory);
    let failed = Arc::new(AtomicBool::new(false));
    let rendezvous = Arc::new(Rendezvous::default());
    let progress = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let published = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let (done_tx, done_rx) = mpsc::channel();
    let mut workers = Vec::new();

    for engine_index in 0..2 {
        let memory = Arc::clone(&memory);
        let failed = Arc::clone(&failed);
        let rendezvous = Arc::clone(&rendezvous);
        let done_tx = done_tx.clone();
        let progress = Arc::clone(&progress);
        let published = Arc::clone(&published);
        workers.push(std::thread::spawn(move || {
            let _cancel_on_exit = CancelOnDrop(Arc::clone(&rendezvous));
            let Some(arena) = test_arena() else {
                let _ = done_tx.send((engine_index, 0, false, "no test arena".to_owned()));
                return;
            };
            let Some(engine) =
                TurboEngine::new_for_vcpu_order(engine_index, MemoryOrder::Tso, arena)
            else {
                let _ = done_tx.send((engine_index, 0, false, "engine creation failed".to_owned()));
                return;
            };
            let mut engine = *engine;
            let code_page = GuestPhysicalAddress::new(0x8000 + engine_index as u64 * 0x1000);
            let table_page = GuestPhysicalAddress::new(0xa000 + engine_index as u64 * 0x1000);
            let paging = mapped_paging();
            let env = run_env(&memory, paging);
            let mut completed = 0;
            let mut diagnostic = String::new();

            for round in 0..ROUNDS {
                progress[engine_index].store(round * 8 + 1, Ordering::Relaxed);
                let _quantum = memory.begin_code_watch_quantum(engine_index);
                if !rendezvous.wait() {
                    break;
                } // Both engines have odd epochs before publication.
                progress[engine_index].store(round * 8 + 2, Ordering::Relaxed);
                let _code_sequence = memory.set_code_watch_for(engine_index, code_page, true);
                let sequence = memory.set_table_watch_for(engine_index, table_page, true);
                published[engine_index].store(sequence, Ordering::Relaxed);
                if !rendezvous.wait() {
                    break;
                } // Both published; service the incoming inbox.
                progress[engine_index].store(round * 8 + 3, Ordering::Relaxed);

                let satisfied = engine.wait_for_revocation(&memory, sequence, env.kick_peer);
                if !satisfied {
                    failed.store(true, Ordering::Release);
                    diagnostic = engine.revocation_wait_error.clone().unwrap_or_default();
                }
                progress[engine_index].store(round * 8 + 4, Ordering::Relaxed);
                if !rendezvous.wait() {
                    break;
                }
                memory.set_code_watch_for(engine_index, code_page, false);
                memory.set_table_watch_for(engine_index, table_page, false);
                progress[engine_index].store(round * 8 + 5, Ordering::Relaxed);
                if !rendezvous.wait() {
                    break;
                }
                if !satisfied || failed.load(Ordering::Acquire) {
                    break;
                }

                progress[engine_index].store(round * 8 + 6, Ordering::Relaxed);
                let peer = 1 - engine_index;
                let (ack, _) = memory.code_watch_revocation_peer_state(peer);
                if ack < sequence {
                    failed.store(true, Ordering::Release);
                    diagnostic = format!("peer {peer} did not flush: ack={ack}, S={sequence}");
                    break;
                }
                completed += 1;
            }
            let _ = done_tx.send((
                engine_index,
                completed,
                !failed.load(Ordering::Acquire),
                diagnostic,
            ));
        }));
    }
    drop(done_tx);

    let started = Instant::now();
    let deadline = started + Duration::from_secs(60);
    let mut outcomes = Vec::new();
    let mut timeout = None;
    for _ in 0..2 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match done_rx.recv_timeout(remaining) {
            Ok(outcome) => outcomes.push(outcome),
            Err(error) => {
                let positions: Vec<_> = progress
                    .iter()
                    .map(|p| {
                        let value = p.load(Ordering::Relaxed);
                        (value / 8, value % 8)
                    })
                    .collect();
                let sequences: Vec<_> = published
                    .iter()
                    .map(|sequence| sequence.load(Ordering::Relaxed))
                    .collect();
                let peer_states: Vec<_> = (0..2)
                    .map(|engine| memory.code_watch_revocation_peer_state(engine))
                    .collect();
                timeout = Some(format!(
                    "{error}; elapsed: {:?}; (round, stage) per engine: {positions:?}; published sequence per engine: {sequences:?}; (ack, epoch) per engine: {peer_states:?}; stages: 1=epoch/barrier, 2=publication/barrier, 3=revocation wait, 4=post-wait barrier, 5=cleanup barrier, 6=ack check",
                    started.elapsed()
                ));
                rendezvous.cancel();
                break;
            }
        }
    }
    if timeout.is_some() {
        // wait_for_revocation has its own five-second deadline. Give both workers a
        // bounded opportunity to observe cancellation and release their epochs.
        let cleanup_deadline = Instant::now() + Duration::from_secs(6);
        while outcomes.len() < 2 {
            match done_rx.recv_timeout(cleanup_deadline.saturating_duration_since(Instant::now())) {
                Ok(outcome) => outcomes.push(outcome),
                Err(_) => break,
            }
        }
    }
    if outcomes.len() == 2 {
        for worker in workers {
            worker.join().unwrap();
        }
    }
    assert!(
        timeout.is_none(),
        "mutual revocation deadline: {}; worker outcomes: {outcomes:?}",
        timeout.unwrap_or_default()
    );
    for (engine, completed, success, diagnostic) in outcomes {
        assert!(success, "engine {engine}: {diagnostic}");
        assert_eq!(completed, ROUNDS, "engine {engine}");
    }
}

#[test]
fn registering_second_crossing_page_rechecks_the_first_page_watch() {
    let Some(arena) = test_arena() else {
        return;
    };
    let (memory, paging) = mapped_memory();
    let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).unwrap();
    let first = GuestPhysicalAddress::new(0x8000);
    let second = GuestPhysicalAddress::new(0x9000);
    engine.mark_code(8, &[(0, 1)]);
    engine.code_pages.entry(8).or_default();
    memory.set_code_watch_for(0, first, true);
    let mut env = run_env(&memory, paging);

    assert!(engine.register_code_page(&mut env, first));
    memory.store_u8(first, 0x90, |_| {}).unwrap();
    assert!(engine.register_code_page(&mut env, second));
    assert!(
        !memory.code_watch_for(0, first),
        "servicing the local code-write journal invalidates the first page"
    );

    assert!(engine.register_code_pages(&mut env, &[first, second]));
    assert!(memory.code_watch_for(0, first));
    assert!(memory.code_watch_for(0, second));
}

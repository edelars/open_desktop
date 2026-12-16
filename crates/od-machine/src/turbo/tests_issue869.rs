//! Deterministic fill128 revocation and journal cases for ISSUE-869.
use super::*;
use crate::page_walk::Long64ProbeConfig;
use crate::{
    ExecutionMode, GuestPhysicalRange, MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec,
    RamLimits,
};
use od_isa::memory::{AccessContext, AccessOrigin, InstructionMode, PrivilegeLevel};
use std::sync::atomic::Ordering;

const DEST: u64 = 0x40038;
const PEER_CODE: u64 = 0x60000;
const LOCAL_CODE: u64 = 0x61000;
const PTE: u64 = 0x4200;
const PTE_VALUE: u64 = 0x40063;
const SENTINEL: [u8; 16] = [0xa5; 16];

fn address(value: u64) -> GuestPhysicalAddress {
    GuestPhysicalAddress::new(value)
}

fn with_env<R>(ram: &PhysicalMemory, action: impl FnOnce(&mut RunEnv<'_>) -> R) -> R {
    let paging = Long64ProbeConfig::new(
        0x8000_0033,
        0x1000,
        1 << 5,
        (1 << 8) | (1 << 10) | (1 << 11),
    )
    .unwrap();
    let context = AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::Explicit,
    };
    let mut quantum_base = 0;
    let mut instruction_budget = 64;
    let mut env = RunEnv {
        ram,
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
    action(&mut env)
}

fn fixture() -> (PhysicalMemory, Box<TurboEngine>) {
    let range = GuestPhysicalRange::new(address(0), 0x90000).unwrap();
    let map = MachineMemoryMap::new(
        36,
        vec![MemoryRegionSpec::new(range, MemoryRegionKind::Ram)],
    )
    .unwrap();
    let mut ram = PhysicalMemory::new(&map, RamLimits::new(0x90000)).unwrap();
    ram.set_execution_mode(ExecutionMode::Parallel);
    for (addr, value) in [
        (0x1000, 0x2023),
        (0x2000, 0x3023),
        (0x3000, 0x4023),
        (0x4038, 0x50063), // linear page 7 -> ordinary RAM
        (0x4058, 0x51063), // linear page 11 -> ordinary RAM
        (PTE, PTE_VALUE),
    ] {
        ram.store_u64(address(addr), value, |_| {}).unwrap();
    }
    ram.store_bytes(address(DEST), &SENTINEL, |_| {}).unwrap();
    let mut engine =
        TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, test_arena().expect("test arena"))
            .unwrap();
    engine.reset(&ram);
    with_env(&ram, |env| {
        let walk = engine
            .stabilize_walk(env, DEST, WalkKind::Write)
            .expect("stable mapping");
        assert_eq!(walk.physical, DEST);
        assert!(apply_ad(&walk, true));
        let (new, _, sequence) = engine.watch_tables(&ram, &walk.tables);
        assert!(
            !new && sequence == 0,
            "all translation tables are already watched"
        );
    });
    assert!(!ram.watch_pending_for(0));
    assert!(!journal_pending(&ram));
    (ram, engine)
}

fn journal_pending(ram: &PhysicalMemory) -> bool {
    // SAFETY: this cell belongs to the live PhysicalMemory for the duration of the load.
    unsafe { (*ram.watch_pending_cell(0)).load(Ordering::Acquire) }
}

fn seed_write_tlbs(ram: &PhysicalMemory, engine: &mut TurboEngine) {
    with_env(ram, |env| {
        let mut state = od_isa::LongModeState::default();
        engine.check_paging(&state, &env.paging, CodeMode::Supervisor);
        let inactive_walk = engine
            .stabilize_walk(env, 0xb000, WalkKind::Write)
            .expect("stable inactive mapping");
        assert!(apply_ad(&inactive_walk, true));
        assert!(!engine.fill_fast(env, 0xb000, &inactive_walk, true));
        assert_eq!(engine.wtlb[11].tag, 11);

        // A different key moves the real entry into an inactive slot.
        state.rflags |= 1 << 18;
        engine.check_paging(&state, &env.paging, CodeMode::Supervisor);
        assert!(engine.slots.iter().any(|slot| slot.wtlb[11].tag == 11));
        let active_walk = engine
            .stabilize_walk(env, 0x7000, WalkKind::Write)
            .expect("stable active mapping");
        assert!(apply_ad(&active_walk, true));
        assert!(!engine.fill_fast(env, 0x7000, &active_walk, true));
        assert_eq!(engine.wtlb[7].tag, 7);
        assert!(!ram.watch_pending_for(0));
    });
}

fn peer_watch(ram: &PhysicalMemory, page: u64) -> u64 {
    let seq = ram.set_code_watch_for(1, address(page), true);
    assert!(seq > 0);
    assert_eq!(ram.code_watch_revocation_snapshot(0), Some(seq));
    assert!(ram.watch_pending_for(0));
    seq
}

fn unchanged(ram: &PhysicalMemory) {
    let mut actual = [0; 16];
    ram.load_bytes(address(DEST), &mut actual).unwrap();
    assert_eq!(actual, SENTINEL, "fill128 never performs the guest write");
}

#[test]
fn issue869_write_fill128_services_clean_revocation_and_publishes_after_full_flush() {
    let (ram, mut engine) = fixture();
    seed_write_tlbs(&ram, &mut engine);
    let seq = peer_watch(&ram, PEER_CODE);
    assert!(!journal_pending(&ram), "revocation has no journal hit");
    let before = engine.stats.tlb_fallbacks;
    let result = with_env(&ram, |env| fill128(&mut engine, env, DEST, true, 0x10003));
    unchanged(&ram);
    assert!(!ram.watch_pending_for(0));
    assert!(ram.code_watch_revocation_peer_state(0).0 >= seq);
    assert_eq!(engine.wtlb[7].tag, u64::MAX, "active write TLB flushed");
    assert!(
        engine
            .slots
            .iter()
            .all(|slot| slot.wtlb[11].tag == u64::MAX),
        "inactive write TLB flushed"
    );
    assert_eq!(
        result.status, 0,
        "a revocation alone permits a stable write fill"
    );
    assert_eq!(engine.stats.tlb_fallbacks, before);
    assert_eq!(
        engine.wtlb[(DEST as usize >> 12) & (TLB_SIZE - 1)].tag,
        DEST >> 12
    );
}

#[test]
fn issue869_write_fill128_still_refuses_peer_watched_destination() {
    let (ram, mut engine) = fixture();
    peer_watch(&ram, DEST & !0xfff);
    assert!(!journal_pending(&ram));
    let before = engine.stats.tlb_fallbacks;
    let result = with_env(&ram, |env| fill128(&mut engine, env, DEST, true, 0x10003));
    unchanged(&ram);
    assert_eq!(result.status, 1);
    assert_eq!(engine.stats.tlb_fallbacks, before + 1);
    assert_ne!(
        engine.wtlb[(DEST as usize >> 12) & (TLB_SIZE - 1)].tag,
        DEST >> 12
    );
}

#[test]
fn issue869_read_fill128_keeps_existing_revocation_refusal() {
    let (ram, mut engine) = fixture();
    peer_watch(&ram, PEER_CODE);
    assert!(!journal_pending(&ram));
    let before = engine.stats.tlb_fallbacks;
    let result = with_env(&ram, |env| fill128(&mut engine, env, DEST, false, 0x10003));
    unchanged(&ram);
    assert_eq!(result.status, 1);
    assert_eq!(engine.stats.tlb_fallbacks, before + 1);
    assert_ne!(
        engine.rtlb[(DEST as usize >> 12) & (TLB_SIZE - 1)].tag,
        DEST >> 12
    );
}

#[test]
fn issue869_write_fill128_refuses_real_code_and_table_journals_with_revocation() {
    for table_hit in [false, true] {
        let (ram, mut engine) = fixture();
        if table_hit {
            // A real write to the watched leaf clears A/D; the subsequent walk may set them,
            // but the existing journal must prevent the stale walk from publishing a WTLB entry.
            ram.store_u64(address(PTE), 0x40003, |_| {}).unwrap();
        } else {
            ram.set_code_watch_for(0, address(LOCAL_CODE), true);
            ram.store_u64(address(LOCAL_CODE), 1, |_| {}).unwrap();
        }
        assert!(journal_pending(&ram));
        peer_watch(&ram, PEER_CODE);
        let before = engine.stats.tlb_fallbacks;
        let result = with_env(&ram, |env| fill128(&mut engine, env, DEST, true, 0x10003));
        unchanged(&ram);
        assert_eq!(
            result.status, 1,
            "journal hit must never be treated as pure revocation"
        );
        assert_eq!(engine.stats.tlb_fallbacks, before + 1);
        assert_ne!(
            engine.wtlb[(DEST as usize >> 12) & (TLB_SIZE - 1)].tag,
            DEST >> 12
        );
        if table_hit {
            assert_eq!(
                ram.load_u64(address(PTE)).unwrap() & 0x60,
                0x60,
                "A/D updated by walk"
            );
        }
    }
}

#[test]
fn issue869_write_fill128_refuses_overflowed_journal_with_revocation() {
    let (ram, mut engine) = fixture();
    ram.set_code_watch_for(0, address(LOCAL_CODE), true);
    // WATCH_LOG_LIMIT is 1 << 16; one more actual watched write forces overflow.
    for value in 0..=65_536u64 {
        ram.store_u64(address(LOCAL_CODE), value, |_| {}).unwrap();
    }
    assert!(journal_pending(&ram));
    peer_watch(&ram, PEER_CODE);
    let overflow_before = engine.stats.flushes_overflow;
    let fallback_before = engine.stats.tlb_fallbacks;
    let result = with_env(&ram, |env| fill128(&mut engine, env, DEST, true, 0x10003));
    unchanged(&ram);
    assert_eq!(
        result.status, 1,
        "overflow must not publish through an unknown journal"
    );
    assert_eq!(engine.stats.tlb_fallbacks, fallback_before + 1);
    assert_ne!(
        engine.wtlb[(DEST as usize >> 12) & (TLB_SIZE - 1)].tag,
        DEST >> 12
    );
    engine.drain_code_watch(&ram);
    assert_eq!(engine.stats.flushes_overflow, overflow_before + 1);
}

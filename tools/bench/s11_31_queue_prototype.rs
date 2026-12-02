//! Isolated S11-31 queue prototypes; no product code uses these types.
//!
//! Candidate A is a fixed-capacity SPSC ring using atomic byte slots and acquire/release cursors.
//! Candidate B uses std::sync::mpsc::sync_channel::try_send/try_recv with producer-side capacity
//! reservation and a receiver-owned pending frame. Neither endpoint method waits on a mutex or
//! channel capacity. `FrameQueue` is measured only as a same-thread context baseline.

use std::ffi::c_int;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Read-only libc process queries for the benchmark self-check; no pointers or buffers cross FFI.
unsafe extern "C" {
    fn getuid() -> u32;
    fn getpriority(which: c_int, who: u32) -> c_int;
}

const CAP: usize = 256;
const MAX_FRAME: usize = 1514;
const RUNS: usize = 5;
const ITERATIONS: usize = 100_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PushResult {
    Accepted,
    Full,
    Stale,
}

#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    accepted: u64,
    full: u64,
    stale: u64,
    delivered: u64,
    short: u64,
    stale_drained: u64,
}

#[derive(Default)]
struct Shared {
    generation: AtomicU64,
    accepted: AtomicU64,
    full: AtomicU64,
    stale: AtomicU64,
    delivered: AtomicU64,
    short: AtomicU64,
    stale_drained: AtomicU64,
}

impl Shared {
    fn counts(&self) -> Counts {
        Counts {
            accepted: self.accepted.load(Ordering::Relaxed),
            full: self.full.load(Ordering::Relaxed),
            stale: self.stale.load(Ordering::Relaxed),
            delivered: self.delivered.load(Ordering::Relaxed),
            short: self.short.load(Ordering::Relaxed),
            stale_drained: self.stale_drained.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone)]
struct ResetHandle(Arc<Shared>);

impl ResetHandle {
    fn reset(&self) -> u64 {
        self.0.generation.fetch_add(1, Ordering::AcqRel) + 1
    }
    fn current(&self) -> u64 {
        self.0.generation.load(Ordering::Acquire)
    }
}

trait Producer: Send {
    fn try_push(&self, source_generation: u64, bytes: &[u8]) -> PushResult;
}

trait Consumer: Send {
    fn poll_into(&mut self, output: &mut [u8]) -> Option<usize>;
}

struct Pair {
    producer: Box<dyn Producer>,
    consumer: Box<dyn Consumer>,
    reset: ResetHandle,
    shared: Arc<Shared>,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    elapsed: Duration,
    attempts: u64,
    accepted: u64,
    full_drops: u64,
    stale_rejections: u64,
    stale_drained: u64,
    delivered: u64,
}

struct Frame {
    generation: u64,
    len: usize,
    bytes: [u8; MAX_FRAME],
}

impl Frame {
    fn copy_from(generation: u64, bytes: &[u8]) -> Self {
        let mut frame = Self {
            generation,
            len: bytes.len(),
            bytes: [0; MAX_FRAME],
        };
        frame.bytes[..bytes.len()].copy_from_slice(bytes);
        frame
    }
}

/// A slot is atomic byte storage, avoiding `UnsafeCell` and all blocking locks on either endpoint.
/// The cursors prove each slot has one active owner: producer writes before publishing tail;
/// consumer reads after acquiring tail, then publishes head before producer reuses the slot.
struct AtomicSlot {
    generation: AtomicU64,
    len: AtomicUsize,
    bytes: Box<[AtomicU8]>,
}

impl AtomicSlot {
    fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            len: AtomicUsize::new(0),
            bytes: (0..MAX_FRAME).map(|_| AtomicU8::new(0)).collect(),
        }
    }
}

struct RingStorage {
    slots: Box<[AtomicSlot]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

struct RingProducer {
    ring: Arc<RingStorage>,
    shared: Arc<Shared>,
}
struct RingConsumer {
    ring: Arc<RingStorage>,
    shared: Arc<Shared>,
}

impl Producer for RingProducer {
    fn try_push(&self, source_generation: u64, bytes: &[u8]) -> PushResult {
        assert!(bytes.len() <= MAX_FRAME);
        let generation = self.shared.generation.load(Ordering::Acquire);
        if source_generation != generation {
            self.shared.stale.fetch_add(1, Ordering::Relaxed);
            return PushResult::Stale;
        }
        let tail = self.ring.tail.load(Ordering::Relaxed);
        if tail.wrapping_sub(self.ring.head.load(Ordering::Acquire)) == CAP {
            self.shared.full.fetch_add(1, Ordering::Relaxed);
            return PushResult::Full;
        }
        let slot = &self.ring.slots[tail & (CAP - 1)];
        for (dst, src) in slot.bytes.iter().zip(bytes) {
            dst.store(*src, Ordering::Relaxed);
        }
        slot.len.store(bytes.len(), Ordering::Relaxed);
        slot.generation.store(source_generation, Ordering::Relaxed);
        if self.shared.generation.load(Ordering::Acquire) != source_generation {
            self.shared.stale.fetch_add(1, Ordering::Relaxed);
            return PushResult::Stale;
        }
        self.ring
            .tail
            .store(tail.wrapping_add(1), Ordering::Release);
        self.shared.accepted.fetch_add(1, Ordering::Relaxed);
        PushResult::Accepted
    }
}

impl Consumer for RingConsumer {
    fn poll_into(&mut self, output: &mut [u8]) -> Option<usize> {
        loop {
            let head = self.ring.head.load(Ordering::Relaxed);
            if head == self.ring.tail.load(Ordering::Acquire) {
                return None;
            }
            let slot = &self.ring.slots[head & (CAP - 1)];
            let generation = slot.generation.load(Ordering::Relaxed);
            if generation != self.shared.generation.load(Ordering::Acquire) {
                self.ring
                    .head
                    .store(head.wrapping_add(1), Ordering::Release);
                self.shared.stale_drained.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let len = slot.len.load(Ordering::Relaxed);
            if output.len() < MAX_FRAME {
                self.shared.short.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            for (dst, src) in output[..len].iter_mut().zip(slot.bytes.iter()) {
                *dst = src.load(Ordering::Relaxed);
            }
            if self.shared.generation.load(Ordering::Acquire) != generation {
                self.ring
                    .head
                    .store(head.wrapping_add(1), Ordering::Release);
                self.shared.stale_drained.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            self.ring
                .head
                .store(head.wrapping_add(1), Ordering::Release);
            self.shared.delivered.fetch_add(1, Ordering::Relaxed);
            return Some(len);
        }
    }
}

/// Standard-library channel candidate. The receiver and its `pending` frame belong to the single
/// consumer thread. `in_flight` counts messages in the channel plus `pending`, keeping the public
/// capacity at 256. Calls use only try_send/try_recv; no endpoint-side Mutex is shared.
struct ChannelProducer {
    tx: SyncSender<Frame>,
    in_flight: Arc<AtomicUsize>,
    shared: Arc<Shared>,
}
struct ChannelConsumer {
    rx: Receiver<Frame>,
    pending: Option<Frame>,
    in_flight: Arc<AtomicUsize>,
    shared: Arc<Shared>,
}

impl Producer for ChannelProducer {
    fn try_push(&self, source_generation: u64, bytes: &[u8]) -> PushResult {
        assert!(bytes.len() <= MAX_FRAME);
        if source_generation != self.shared.generation.load(Ordering::Acquire) {
            self.shared.stale.fetch_add(1, Ordering::Relaxed);
            return PushResult::Stale;
        }
        let mut n = self.in_flight.load(Ordering::Relaxed);
        loop {
            if n == CAP {
                self.shared.full.fetch_add(1, Ordering::Relaxed);
                return PushResult::Full;
            }
            match self.in_flight.compare_exchange_weak(
                n,
                n + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => n = actual,
            }
        }
        let frame = Frame::copy_from(source_generation, bytes);
        if self.shared.generation.load(Ordering::Acquire) != source_generation {
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            self.shared.stale.fetch_add(1, Ordering::Relaxed);
            return PushResult::Stale;
        }
        match self.tx.try_send(frame) {
            Ok(()) => {
                self.shared.accepted.fetch_add(1, Ordering::Relaxed);
                PushResult::Accepted
            }
            Err(TrySendError::Full(_)) => {
                self.in_flight.fetch_sub(1, Ordering::AcqRel);
                panic!("channel internal capacity exceeded outstanding reservation");
            }
            Err(TrySendError::Disconnected(_)) => panic!("channel receiver disconnected"),
        }
    }
}

impl Consumer for ChannelConsumer {
    fn poll_into(&mut self, output: &mut [u8]) -> Option<usize> {
        loop {
            if let Some(frame) = self.pending.as_ref() {
                if frame.generation != self.shared.generation.load(Ordering::Acquire) {
                    self.pending = None;
                    self.in_flight.fetch_sub(1, Ordering::AcqRel);
                    self.shared.stale_drained.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                if output.len() < MAX_FRAME {
                    self.shared.short.fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                let len = frame.len;
                output[..len].copy_from_slice(&frame.bytes[..len]);
                if self.shared.generation.load(Ordering::Acquire) != frame.generation {
                    self.pending = None;
                    self.in_flight.fetch_sub(1, Ordering::AcqRel);
                    self.shared.stale_drained.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                self.pending = None;
                self.in_flight.fetch_sub(1, Ordering::AcqRel);
                self.shared.delivered.fetch_add(1, Ordering::Relaxed);
                return Some(len);
            }
            match self.rx.try_recv() {
                Ok(frame) => self.pending = Some(frame),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

fn make_pair(name: &str) -> Pair {
    let shared = Arc::new(Shared::default());
    let reset = ResetHandle(shared.clone());
    if name == "safe_atomic_ring" {
        let ring = Arc::new(RingStorage {
            slots: (0..CAP).map(|_| AtomicSlot::new()).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        });
        Pair {
            producer: Box::new(RingProducer {
                ring: ring.clone(),
                shared: shared.clone(),
            }),
            consumer: Box::new(RingConsumer {
                ring,
                shared: shared.clone(),
            }),
            reset,
            shared,
        }
    } else {
        let (tx, rx) = sync_channel(CAP);
        let in_flight = Arc::new(AtomicUsize::new(0));
        Pair {
            producer: Box::new(ChannelProducer {
                tx,
                in_flight: in_flight.clone(),
                shared: shared.clone(),
            }),
            consumer: Box::new(ChannelConsumer {
                rx,
                pending: None,
                in_flight,
                shared: shared.clone(),
            }),
            reset,
            shared,
        }
    }
}

/// Existing product queue, reproduced only for serial context comparison.
struct DirectQueue {
    slots: Vec<u8>,
    lens: Vec<u16>,
    head: usize,
    len: usize,
}

impl DirectQueue {
    fn new() -> Self {
        Self {
            slots: vec![0; CAP * MAX_FRAME],
            lens: vec![0; CAP],
            head: 0,
            len: 0,
        }
    }
    fn push(&mut self, bytes: &[u8]) -> PushResult {
        if self.len == CAP {
            return PushResult::Full;
        }
        let ix = (self.head + self.len) & (CAP - 1);
        let base = ix * MAX_FRAME;
        self.slots[base..base + bytes.len()].copy_from_slice(bytes);
        self.lens[ix] = bytes.len() as u16;
        self.len += 1;
        PushResult::Accepted
    }
    fn pop(&mut self, out: &mut [u8]) -> Option<usize> {
        if self.len == 0 || out.len() < MAX_FRAME {
            return None;
        }
        let len = usize::from(self.lens[self.head]);
        let base = self.head * MAX_FRAME;
        out[..len].copy_from_slice(&self.slots[base..base + len]);
        self.head = (self.head + 1) & (CAP - 1);
        self.len -= 1;
        Some(len)
    }
}

fn frame(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| seed.wrapping_add(i as u8)).collect()
}

fn semantic_gate(name: &str) {
    let mut pair = make_pair(name);
    let mut out = [0u8; MAX_FRAME];
    let bytes = frame(60, 3);
    let generation = pair.reset.current();
    for _ in 0..CAP {
        assert_eq!(
            pair.producer.try_push(generation, &bytes),
            PushResult::Accepted,
            "{name}"
        );
    }
    assert_eq!(
        pair.producer.try_push(generation, &bytes),
        PushResult::Full,
        "{name}: 257th"
    );
    assert_eq!(
        pair.consumer.poll_into(&mut out[..59]),
        None,
        "{name}: short buffer"
    );
    assert_eq!(
        pair.consumer.poll_into(&mut out),
        Some(60),
        "{name}: peek retry"
    );
    assert_eq!(&out[..60], &bytes);
    pair.reset.reset();
    for _ in 0..(CAP - 1) {
        assert_eq!(
            pair.consumer.poll_into(&mut out),
            None,
            "{name}: stale after reset"
        );
    }
    assert_eq!(
        pair.producer.try_push(pair.reset.current(), &bytes),
        PushResult::Accepted,
        "{name}: reuse after reset"
    );
    assert_eq!(
        pair.consumer.poll_into(&mut out),
        Some(60),
        "{name}: new generation"
    );
    let c = pair.shared.counts();
    assert_eq!(c.accepted, 257);
    assert_eq!(c.full, 1);
    assert_eq!(c.stale, 0);
    assert_eq!(c.short, 1);
    assert_eq!(c.stale_drained, (CAP - 1) as u64);
}

/// Concurrent FIFO/integrity gate: frames are tagged with a serial value and verified after wrap.
fn contention_gate(name: &str) {
    const N: u32 = 40_000;
    let pair = make_pair(name);
    let generation = pair.reset.current();
    let producer = pair.producer;
    let mut consumer = pair.consumer;
    let done = Arc::new(AtomicBool::new(false));
    let prod_done = done.clone();
    let p = std::thread::spawn(move || {
        let mut accepted = 0u64;
        let mut dropped = 0u64;
        for seq in 0..N {
            let mut bytes = [0u8; 60];
            bytes[..4].copy_from_slice(&seq.to_le_bytes());
            for (i, b) in bytes[4..].iter_mut().enumerate() {
                *b = (seq as u8).wrapping_add(i as u8);
            }
            match producer.try_push(generation, &bytes) {
                PushResult::Accepted => accepted += 1,
                PushResult::Full => dropped += 1,
                PushResult::Stale => panic!("unexpected reset"),
            }
        }
        prod_done.store(true, Ordering::Release);
        (accepted, dropped)
    });
    let c = std::thread::spawn(move || {
        let mut out = [0u8; MAX_FRAME];
        let mut last = None;
        let mut received = 0u64;
        loop {
            if let Some(len) = consumer.poll_into(&mut out) {
                assert_eq!(len, 60);
                let seq = u32::from_le_bytes(out[..4].try_into().unwrap());
                if let Some(prev) = last {
                    assert!(seq > prev, "FIFO order: {seq} <= {prev}");
                }
                for (i, b) in out[4..60].iter().enumerate() {
                    assert_eq!(*b, (seq as u8).wrapping_add(i as u8));
                }
                last = Some(seq);
                received += 1;
            } else if done.load(Ordering::Acquire) {
                while let Some(len) = consumer.poll_into(&mut out) {
                    assert_eq!(len, 60);
                    let seq = u32::from_le_bytes(out[..4].try_into().unwrap());
                    if let Some(prev) = last {
                        assert!(seq > prev, "FIFO order: {seq} <= {prev}");
                    }
                    for (i, b) in out[4..60].iter().enumerate() {
                        assert_eq!(*b, (seq as u8).wrapping_add(i as u8));
                    }
                    last = Some(seq);
                    received += 1;
                }
                break;
            }
        }
        received
    });
    let (accepted, dropped) = p.join().unwrap();
    let received = c.join().unwrap();
    assert_eq!(
        accepted + dropped,
        N as u64,
        "every contention attempt has one outcome"
    );
    assert_eq!(
        received, accepted,
        "{name}: all accepted frames delivered exactly once"
    );
    let counts = pair.shared.counts();
    assert_eq!(counts.accepted, accepted);
    assert_eq!(counts.full, dropped);
    assert_eq!(counts.stale, 0);
    assert_eq!(counts.delivered, accepted);
}

/// Exercise producer, consumer, and reset concurrently, then prove delayed old work is rejected.
fn reset_race_gate(name: &str) {
    let pair = make_pair(name);
    let reset = pair.reset.clone();
    let old_generation = reset.current();
    let old = frame(60, 11);
    for _ in 0..128 {
        assert_eq!(
            pair.producer.try_push(old_generation, &old),
            PushResult::Accepted
        );
    }

    let producer = pair.producer;
    let consumer = pair.consumer;
    let shared = pair.shared.clone();
    let reset_done = Arc::new(AtomicBool::new(false));
    let producer_done = Arc::new(AtomicBool::new(false));
    let producer_started = Arc::new(AtomicBool::new(false));
    let consumer_started = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let old_accepted = Arc::new(AtomicU64::new(128));
    let old_delivered = Arc::new(AtomicU64::new(0));
    let new_delivered = Arc::new(AtomicU64::new(0));

    let p_done = producer_done.clone();
    let p_reset_done = reset_done.clone();
    let p_started = producer_started.clone();
    let p_barrier = barrier.clone();
    let p_old_accepted = old_accepted.clone();
    let p_reset = reset.clone();
    let producer_thread = std::thread::spawn(move || {
        p_barrier.wait();
        match producer.try_push(old_generation, &old) {
            PushResult::Accepted => {
                p_old_accepted.fetch_add(1, Ordering::Relaxed);
            }
            PushResult::Full | PushResult::Stale => {}
        }
        p_started.store(true, Ordering::Release);
        while !p_reset_done.load(Ordering::Acquire) {
            if producer.try_push(old_generation, &old) == PushResult::Accepted {
                p_old_accepted.fetch_add(1, Ordering::Relaxed);
            }
            std::hint::spin_loop();
        }
        assert_eq!(
            producer.try_push(old_generation, &old),
            PushResult::Stale,
            "delayed old work rejected"
        );
        let new_generation = p_reset.current();
        let new = frame(60, 22);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut new_accepted = 0;
        while new_accepted < 128 {
            match producer.try_push(new_generation, &new) {
                PushResult::Accepted => new_accepted += 1,
                PushResult::Full => {
                    assert!(
                        Instant::now() < deadline,
                        "new generation remained full while consumer was active"
                    );
                    std::thread::yield_now();
                }
                PushResult::Stale => panic!("new generation token was unexpectedly stale"),
            }
        }
        p_done.store(true, Ordering::Release);
        new_accepted
    });

    let c_done = producer_done.clone();
    let c_reset_done = reset_done.clone();
    let c_started = consumer_started.clone();
    let c_barrier = barrier.clone();
    let c_old_delivered = old_delivered.clone();
    let c_new_delivered = new_delivered.clone();
    let consumer_thread = std::thread::spawn(move || {
        c_barrier.wait();
        let mut consumer = consumer;
        let mut out = [0u8; MAX_FRAME];
        c_started.store(true, Ordering::Release);
        loop {
            let after_reset = c_reset_done.load(Ordering::Acquire);
            if let Some(len) = consumer.poll_into(&mut out) {
                assert_eq!(len, 60);
                black_box(out[0]);
                if after_reset {
                    assert_eq!(out[0], 22, "post-reset poll delivered an old frame");
                }
                match out[0] {
                    11 => {
                        c_old_delivered.fetch_add(1, Ordering::Relaxed);
                    }
                    22 => {
                        c_new_delivered.fetch_add(1, Ordering::Relaxed);
                    }
                    value => panic!("unexpected test payload {value}"),
                }
            } else if c_done.load(Ordering::Acquire) {
                while let Some(len) = consumer.poll_into(&mut out) {
                    assert_eq!(len, 60);
                    assert_eq!(out[0], 22, "post-reset drain delivered old frame");
                    black_box(out[0]);
                    c_new_delivered.fetch_add(1, Ordering::Relaxed);
                }
                break;
            }
        }
    });

    barrier.wait();
    while !producer_started.load(Ordering::Acquire) || !consumer_started.load(Ordering::Acquire) {
        std::hint::spin_loop();
    }
    reset.reset();
    reset_done.store(true, Ordering::Release);
    let new_accepted = producer_thread.join().unwrap();
    consumer_thread.join().unwrap();
    let counts = shared.counts();
    assert_eq!(new_accepted, 128);
    assert_eq!(new_delivered.load(Ordering::Relaxed), new_accepted as u64);
    assert_eq!(
        counts.delivered,
        old_delivered.load(Ordering::Relaxed) + new_accepted as u64
    );
    assert_eq!(
        counts.stale_drained,
        old_accepted.load(Ordering::Relaxed) - old_delivered.load(Ordering::Relaxed)
    );
    assert!(counts.stale >= 1, "delayed old token must be counted");
}

fn bench_idle(pair: &mut Pair, n: usize) -> Sample {
    let mut out = [0u8; MAX_FRAME];
    let start = Instant::now();
    for _ in 0..n {
        black_box(pair.consumer.poll_into(&mut out));
    }
    Sample {
        elapsed: start.elapsed(),
        attempts: n as u64,
        accepted: 0,
        full_drops: 0,
        stale_rejections: 0,
        stale_drained: 0,
        delivered: 0,
    }
}

fn bench_reset(pair: &mut Pair, bytes: &[u8]) -> Sample {
    let start = Instant::now();
    let generation = pair.reset.current();
    for _ in 0..CAP {
        assert_eq!(
            pair.producer.try_push(generation, bytes),
            PushResult::Accepted
        );
    }
    let new_generation = pair.reset.reset();
    let mut out = [0u8; MAX_FRAME];
    while pair.consumer.poll_into(&mut out).is_some() {}
    let stale_drained = pair.shared.counts().stale_drained;
    for _ in 0..CAP {
        assert_eq!(
            pair.producer.try_push(new_generation, bytes),
            PushResult::Accepted
        );
    }
    while let Some(len) = pair.consumer.poll_into(&mut out) {
        black_box(&out[..len]);
    }
    let counts = pair.shared.counts();
    Sample {
        elapsed: start.elapsed(),
        attempts: (CAP * 2) as u64,
        accepted: counts.accepted,
        full_drops: counts.full,
        stale_rejections: counts.stale,
        stale_drained,
        delivered: counts.delivered,
    }
}

fn bench_bursts(pair: &mut Pair, bytes: &[u8], n: usize, initial_stall: bool) -> Sample {
    let start = Instant::now();
    let mut out = [0u8; MAX_FRAME];
    let mut attempts = 0u64;
    let mut drops = 0u64;
    let generation = pair.reset.current();
    if initial_stall {
        for _ in 0..=CAP {
            attempts += 1;
            if pair.producer.try_push(generation, bytes) == PushResult::Full {
                drops += 1;
            }
        }
        while let Some(len) = pair.consumer.poll_into(&mut out) {
            black_box(&out[..len]);
        }
    }
    for base in (0..n).step_by(CAP) {
        for _ in base..(base + CAP).min(n) {
            attempts += 1;
            if pair.producer.try_push(generation, bytes) == PushResult::Full {
                drops += 1;
            }
        }
        while let Some(len) = pair.consumer.poll_into(&mut out) {
            black_box(&out[..len]);
        }
    }
    let counts = pair.shared.counts();
    assert_eq!(counts.accepted + counts.full + counts.stale, attempts);
    assert_eq!(counts.delivered, counts.accepted);
    Sample {
        elapsed: start.elapsed(),
        attempts,
        accepted: counts.accepted,
        full_drops: drops,
        stale_rejections: counts.stale,
        stale_drained: counts.stale_drained,
        delivered: counts.delivered,
    }
}

fn bench_mixed(pair: Pair, bytes: Vec<u8>, n: usize) -> Sample {
    let done = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let generation = pair.reset.current();
    let producer = pair.producer;
    let signal = done.clone();
    let producer_barrier = barrier.clone();
    let b = bytes.clone();
    let p = std::thread::spawn(move || {
        producer_barrier.wait();
        let mut drops = 0;
        for _ in 0..n {
            if producer.try_push(generation, &b) == PushResult::Full {
                drops += 1;
            }
        }
        signal.store(true, Ordering::Release);
        drops
    });
    let mut consumer = pair.consumer;
    let consumer_barrier = barrier.clone();
    let c = std::thread::spawn(move || {
        consumer_barrier.wait();
        let mut out = [0u8; MAX_FRAME];
        let mut delivered = 0;
        loop {
            if let Some(len) = consumer.poll_into(&mut out) {
                black_box(&out[..len]);
                delivered += 1;
            } else if done.load(Ordering::Acquire) {
                while let Some(len) = consumer.poll_into(&mut out) {
                    black_box(&out[..len]);
                    delivered += 1;
                }
                break;
            }
        }
        delivered
    });
    let start = Instant::now();
    barrier.wait();
    let drops = p.join().unwrap() as u64;
    let delivered = c.join().unwrap();
    let counts = pair.shared.counts();
    assert_eq!(
        drops + delivered,
        n as u64,
        "mixed attempts must balance into drops and deliveries"
    );
    assert_eq!(counts.accepted + counts.full + counts.stale, n as u64);
    assert_eq!(
        counts.delivered, counts.accepted,
        "mixed accepted frames must all be delivered"
    );
    assert_eq!(delivered, counts.accepted);
    Sample {
        elapsed: start.elapsed(),
        attempts: n as u64,
        accepted: counts.accepted,
        full_drops: drops,
        stale_rejections: counts.stale,
        stale_drained: counts.stale_drained,
        delivered,
    }
}

fn report(name: &str, len: usize, scenario: &str, samples: &[Sample]) {
    let mut ns = samples
        .iter()
        .map(|s| s.elapsed.as_nanos())
        .collect::<Vec<_>>();
    ns.sort_unstable();
    let delivered_per_sec = samples
        .iter()
        .map(|s| s.delivered as f64 / s.elapsed.as_secs_f64())
        .collect::<Vec<_>>();
    let attempts_per_sec = samples
        .iter()
        .map(|s| s.attempts as f64 / s.elapsed.as_secs_f64())
        .collect::<Vec<_>>();
    let drop_fractions = samples
        .iter()
        .map(|s| s.full_drops as f64 / s.attempts.max(1) as f64)
        .collect::<Vec<_>>();
    println!("RESULT candidate={name} frame_bytes={len} scenario={scenario} runs={} samples_ns={:?} min_ns={} median_ns={} max_ns={} attempts={:?} accepted={:?} full_drops={:?} stale_rejections={:?} stale_drained={:?} delivered={:?} attempts_per_sec={:?} delivered_per_sec={:?} full_drop_fraction={:?}",
        samples.len(), samples.iter().map(|s| s.elapsed.as_nanos()).collect::<Vec<_>>(), ns[0], ns[ns.len()/2], ns[ns.len()-1],
        samples.iter().map(|s| s.attempts).collect::<Vec<_>>(), samples.iter().map(|s| s.accepted).collect::<Vec<_>>(),
        samples.iter().map(|s| s.full_drops).collect::<Vec<_>>(), samples.iter().map(|s| s.stale_rejections).collect::<Vec<_>>(),
        samples.iter().map(|s| s.stale_drained).collect::<Vec<_>>(), samples.iter().map(|s| s.delivered).collect::<Vec<_>>(),
        attempts_per_sec, delivered_per_sec, drop_fractions);
}

/// Query this process's UID and nice value directly, without dependencies or a child process.
fn process_identity() -> Result<(u32, i32), String> {
    if !cfg!(target_os = "macos") {
        return Err("identity query is supported on macOS only".into());
    }
    // Darwin PRIO_PROCESS is 0; who=0 asks for the current process. A failed getpriority returns
    // -1, which cannot pass the required -5 timed-run check.
    let (uid, nice) = unsafe { (getuid(), getpriority(0, 0)) };
    Ok((uid, nice))
}

fn print_and_require_timed_identity(require_nice_minus_five: bool) {
    assert!(
        cfg!(target_os = "macos"),
        "timed benchmark identity check supports macOS only"
    );
    let (uid, nice) = process_identity().unwrap_or_else(|err| panic!("{err}"));
    println!(
        "BENCH_PROCESS pid={} uid={uid} nice={nice} required_uid=nonroot required_nice=-5",
        std::process::id()
    );
    assert_ne!(
        uid, 0,
        "timed benchmark must run under an ordinary UID, not root"
    );
    if require_nice_minus_five {
        assert_eq!(nice, -5, "timed benchmark process must have NI exactly -5");
    }
}

fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() > 1 && args[1] == "info" {
        println!(
            "rustc={} os={} arch={} logical_cpus={}",
            option_env!("RUSTC_VERSION").unwrap_or("unknown"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(0)
        );
        return;
    }
    if args.len() > 1 && args[1] == "identity" {
        print_and_require_timed_identity(false);
        return;
    }
    if args.len() <= 1 || args[1] != "gates" {
        print_and_require_timed_identity(true);
    }
    for name in ["safe_atomic_ring", "sync_channel"] {
        semantic_gate(name);
        contention_gate(name);
        reset_race_gate(name);
    }
    println!("GATES semantic=pass capacity=256/257 short_buffer_peek=pass reset_generation=pass threaded_fifo_integrity=pass reset_race=pass");
    if args.len() > 1 && args[1] == "gates" {
        return;
    }
    for len in [60usize, MAX_FRAME] {
        let input = frame(len, 7);
        for name in ["safe_atomic_ring", "sync_channel"] {
            let mut samples = vec![];
            for _ in 0..RUNS {
                samples.push(bench_idle(&mut make_pair(name), ITERATIONS));
            }
            report(name, len, "idle_empty_poll", &samples);
            let mut samples = vec![];
            for _ in 0..RUNS {
                samples.push(bench_reset(&mut make_pair(name), &input));
            }
            report(name, len, "reset_generation", &samples);
            for stalled in [false, true] {
                let mut samples = vec![];
                for _ in 0..RUNS {
                    samples.push(bench_bursts(
                        &mut make_pair(name),
                        &input,
                        ITERATIONS,
                        stalled,
                    ));
                }
                report(
                    name,
                    len,
                    if stalled { "stall" } else { "fill_drain" },
                    &samples,
                );
            }
            let mut samples = vec![];
            for _ in 0..RUNS {
                samples.push(bench_mixed(make_pair(name), input.clone(), ITERATIONS));
            }
            report(name, len, "mixed_spsc", &samples);
        }
        let mut samples = vec![];
        for _ in 0..RUNS {
            let mut q = DirectQueue::new();
            let mut out = [0u8; MAX_FRAME];
            let start = Instant::now();
            let mut accepted = 0;
            for _ in 0..ITERATIONS {
                if q.push(&input) == PushResult::Accepted {
                    accepted += 1;
                }
                while let Some(len) = q.pop(&mut out) {
                    black_box(&out[..len]);
                }
            }
            black_box(&out[..input.len()]);
            samples.push(Sample {
                elapsed: start.elapsed(),
                attempts: ITERATIONS as u64,
                accepted,
                full_drops: ITERATIONS as u64 - accepted,
                stale_rejections: 0,
                stale_drained: 0,
                delivered: accepted,
            });
        }
        report(
            "direct_baseline",
            len,
            "serial_mixed_context_only",
            &samples,
        );
    }
}

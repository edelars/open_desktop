//! Network backend interface of the machine (S11-31a, [NETWORK.md](../../../docs/specs/NETWORK.md) section 4).
//!
//! This is the whole boundary between a NIC model and a network backend: a trait that moves
//! complete Ethernet frames, two bounded frame queues and a flat counter structure. The module
//! holds no sockets, file descriptors, host threads, host clocks or `od-host` types; the
//! backend implementation (NAT in user space) lives in `od-host`.

use std::array;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};

/// Largest Ethernet frame without FCS and without a VLAN tag (L1: MTU 1500 plus the 14-byte header).
pub const NET_MAX_FRAME: usize = 1514;
/// Smallest Ethernet frame a backend accepts: one Ethernet header (L1).
pub const NET_MIN_FRAME: usize = 14;
/// L2: frames accepted by [`NetBackend::transmit`] but not yet processed.
pub const NET_TX_QUEUE_LIMIT: usize = 256;
/// L3: frames produced by the backend and not yet taken by the NIC.
pub const NET_RX_QUEUE_LIMIT: usize = 256;

/// Why [`NetBackend::transmit`] rejected a frame at once. The counter of the reason is increased.
///
/// For a guest this is still a successful transmission: a real network loses packets too, so the
/// NIC completes the TX descriptor as usual (NETWORK.md section 4, item 2 of the NIC duties).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dropped {
    /// Shorter than [`NET_MIN_FRAME`] (`drop_runt`).
    Runt,
    /// Longer than [`NET_MAX_FRAME`] (`drop_oversize`).
    Oversize,
    /// The L2 queue already holds [`NET_TX_QUEUE_LIMIT`] frames (`drop_tx_queue_full`).
    QueueFull,
}

/// Monotonic counters of a backend (NETWORK.md section 13). They survive `reset` and are
/// only ever increased. The names follow the document; one counter per drop reason.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetCounters {
    // Frames and bytes.
    pub tx_frames: u64,
    pub tx_bytes: u64,
    pub rx_frames: u64,
    pub rx_bytes: u64,
    pub resets: u64,
    pub rx_buf_too_small: u64,
    // Dropped frames: one counter per reason (NETWORK.md sections 5, 6, 12).
    pub drop_runt: u64,
    pub drop_oversize: u64,
    pub drop_bad_src_mac: u64,
    pub drop_bad_dst_mac: u64,
    pub drop_unsupported_ethertype: u64,
    pub drop_ip_malformed: u64,
    pub drop_ip_options: u64,
    pub drop_ip_fragment: u64,
    pub drop_bad_src_ip: u64,
    pub drop_policy_dst: u64,
    pub drop_multicast_broadcast: u64,
    pub drop_unsupported_proto: u64,
    pub drop_l4_malformed: u64,
    pub drop_arp_other: u64,
    pub drop_tx_queue_full: u64,
    pub drop_rx_queue_full: u64,
    pub drop_flow_limit_tcp: u64,
    pub drop_flow_limit_udp: u64,
    pub drop_flow_limit_icmp: u64,
    pub drop_host_resource: u64,
    pub drop_oversize_reply: u64,
    // ARP, DHCP, DNS.
    pub arp_replies: u64,
    pub arp_probe_ignored: u64,
    pub dhcp_offers: u64,
    pub dhcp_acks: u64,
    pub dhcp_naks: u64,
    pub dhcp_ignored: u64,
    pub dhcp_malformed: u64,
    pub dns_queries: u64,
    pub dns_malformed: u64,
    pub dns_nxdomain: u64,
    pub dns_servfail: u64,
    pub dns_formerr: u64,
    pub dns_dropped_busy: u64,
    /// A DNS answer that arrived after its query was handled found the L3 queue full. Not part of the
    /// one-counter-per-frame identity: no frame of the guest is being handled at that moment.
    pub dns_late_reply_dropped: u64,
    // Transport.
    pub tcp_segments: u64,
    pub tcp_opened: u64,
    pub tcp_refused: u64,
    pub tcp_unreachable: u64,
    pub tcp_connect_timeout: u64,
    pub tcp_connect_error: u64,
    pub tcp_idle_expired: u64,
    pub tcp_zero_window: u64,
    pub udp_idle_expired: u64,
    pub icmp_echo_timeout: u64,
    pub tcp_host_reset: u64,
    pub tcp_retransmits: u64,
    pub tcp_giveups: u64,
    pub tcp_orphan_rst: u64,
    pub tcp_out_of_order_dropped: u64,
    pub udp_flows_opened: u64,
    /// UDP datagrams of the guest that reached the UDP handler (S11-31c), including those for the
    /// unserved ports of the gateway and DNS address: one per frame, so it takes part in the frame
    /// accounting identity. The outcomes below (`udp_forwarded`, `udp_refused`, `udp_unreachable`,
    /// `gw_port_unreachable`) and `drop_flow_limit_udp` do not.
    pub udp_datagrams: u64,
    /// Datagrams of the guest handed to a host socket (S11-31c); an outcome, not part of the identity.
    pub udp_forwarded: u64,
    /// ICMP echo requests (type 8, code 0) of the guest that reached the echo handler (S11-31c): one
    /// per frame, part of the identity; other ICMP messages are `drop_unsupported_proto`. The outcomes
    /// `icmp_echo_synthetic`, `icmp_echo_forwarded` and `drop_flow_limit_icmp` are not part of it.
    pub icmp_echo_requests: u64,
    pub udp_refused: u64,
    pub udp_unreachable: u64,
    pub icmp_echo_synthetic: u64,
    pub icmp_echo_forwarded: u64,
    pub icmp_error_sent: u64,
    pub icmp_error_suppressed: u64,
    pub gw_port_unreachable: u64,
}

/// The interface a NIC model uses to reach a network backend (NETWORK.md section 4).
///
/// Neither method blocks: not on a socket, a resolver or a queue. No input, whatever its length
/// or bytes, may panic an implementation or touch memory outside the given slices.
pub trait NetBackend: Send {
    /// Takes one complete frame from the guest: from the destination MAC to the end of the data,
    /// without FCS, with valid IPv4/TCP/UDP/ICMP checksums (a NIC finishes any offload first).
    ///
    /// `Ok` means the frame was copied into the L2 queue; it does not mean delivery.
    /// `Err` means the frame was dropped at once and its counter increased.
    fn transmit(&mut self, frame: &[u8]) -> Result<(), Dropped>;

    /// Copies the next frame for the guest into `buf` and returns its length; `None` when there
    /// is none. A `buf` shorter than [`NET_MAX_FRAME`] gives `None`, takes no frame out of the
    /// queue and increases `rx_buf_too_small` (a caller error, not a panic).
    fn poll_receive(&mut self, buf: &mut [u8]) -> Option<usize>;

    /// A copy of the counters.
    fn counters(&self) -> NetCounters;

    /// Reset of the NIC or the machine: forget every flow, empty both queues, keep the counters,
    /// increase `resets`. The guest is not told anything.
    fn reset(&mut self);
}

/// A bounded FIFO of Ethernet frames over preallocated storage (L2 and L3 queues).
///
/// A frame of up to [`NET_MAX_FRAME`] bytes is copied in; there is no allocation after creation.
/// The queue itself never drops silently: a full queue refuses the frame and the owner counts it.
pub struct FrameQueue {
    slots: Box<[u8]>,
    lens: Box<[u16]>,
    head: usize,
    len: usize,
    limit: usize,
}

/// Why [`FrameQueue::push`] refused a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushError {
    Full,
    TooLong,
}

impl FrameQueue {
    /// A queue for `capacity` frames; `capacity` must not be zero.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "a frame queue needs a non-zero capacity");
        Self {
            slots: vec![0u8; capacity * NET_MAX_FRAME].into_boxed_slice(),
            lens: vec![0u16; capacity].into_boxed_slice(),
            head: 0,
            len: 0,
            limit: capacity,
        }
    }

    pub fn capacity(&self) -> usize {
        self.lens.len()
    }

    /// Set the admission limit without reallocating or discarding already queued frames.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.min(self.capacity());
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copies `frame` to the tail.
    pub fn push(&mut self, frame: &[u8]) -> Result<(), PushError> {
        if frame.len() > NET_MAX_FRAME {
            return Err(PushError::TooLong);
        }
        if self.len >= self.limit {
            return Err(PushError::Full);
        }
        let slot = (self.head + self.len) % self.capacity();
        let base = slot * NET_MAX_FRAME;
        self.slots[base..base + frame.len()].copy_from_slice(frame);
        // The length fits: it is at most NET_MAX_FRAME (1514).
        self.lens[slot] = frame.len() as u16;
        self.len += 1;
        Ok(())
    }

    /// Length of the head frame, if any.
    pub fn peek_len(&self) -> Option<usize> {
        (self.len > 0).then(|| usize::from(self.lens[self.head]))
    }

    /// Moves the head frame into `buf` and returns its length. `buf` shorter than the head
    /// frame leaves the queue unchanged and gives `None`.
    pub fn pop_into(&mut self, buf: &mut [u8]) -> Option<usize> {
        let frame_len = self.peek_len()?;
        if buf.len() < frame_len {
            return None;
        }
        let base = self.head * NET_MAX_FRAME;
        buf[..frame_len].copy_from_slice(&self.slots[base..base + frame_len]);
        self.head = (self.head + 1) % self.capacity();
        self.len -= 1;
        Some(frame_len)
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

/// Reset authority shared by the NIC's L2 and L3 SPSC rings.
///
/// Keep this handle on the single NIC/device owner. `reset` advances one logical endpoint
/// generation in constant time without locking or modifying either ring cursor; consumers drain
/// stale queued frames lazily. Capture `generation()` when a NIC frame enters L2 and retain the
/// token returned by dequeue while processing it, so results cannot be relabeled after reset.
pub struct SpscFrameEpoch {
    shared: Arc<SpscEpochInner>,
}

impl SpscFrameEpoch {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SpscEpochInner {
                generation: AtomicU64::new(0),
                resets: AtomicU64::new(0),
            }),
        }
    }

    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Invalidates work in both rings immediately; no endpoint cursor is touched or awaited.
    pub fn reset(&mut self) -> u64 {
        let generation = self
            .shared
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.shared.resets.fetch_add(1, Ordering::Relaxed);
        generation
    }

    /// Creates one SPSC ring sharing this NIC epoch. Call twice for the L2 and L3 directions.
    pub fn ring(&self) -> (SpscFrameProducer, SpscFrameConsumer) {
        let shared = Arc::new(SpscFrameRingInner::new(Arc::clone(&self.shared)));
        (
            SpscFrameProducer {
                wake: None,
                shared: Arc::clone(&shared),
            },
            SpscFrameConsumer { shared },
        )
    }
}

impl Default for SpscFrameEpoch {
    fn default() -> Self {
        Self::new()
    }
}

/// Metadata for a dequeued frame. Preserve `generation` through worker processing and pass it to
/// the opposite ring's `try_push` call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpscReceivedFrame {
    pub len: usize,
    pub generation: u64,
}

/// Result of attempting to enqueue a frame in [`SpscFrameProducer`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpscPushError {
    /// The frame is shorter than one Ethernet header.
    Runt,
    /// The frame exceeds [`NET_MAX_FRAME`].
    Oversize,
    /// The 256 slots are occupied.
    Full,
    /// The worker's captured generation is no longer current.
    StaleGeneration,
}

/// Monotonic ring counters. A stable snapshot satisfies
/// `accepted == delivered + stale_drained + queued`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SpscFrameCounters {
    pub accepted: u64,
    pub queued: u64,
    pub full: u64,
    pub stale_rejected: u64,
    pub delivered: u64,
    pub stale_drained: u64,
    pub short_buffer: u64,
    pub runts: u64,
    pub oversize: u64,
    pub resets: u64,
}

/// Sole producer endpoint, owned by the one producer thread for its ring.
pub struct SpscFrameProducer {
    shared: Arc<SpscFrameRingInner>,
    wake: Option<Arc<crate::HostWake>>,
}

impl SpscFrameProducer {
    /// Observational occupancy, for a sole producer that enforces an aggregate queue bound.
    pub fn queued(&self) -> usize {
        self.shared
            .tail
            .load(Ordering::Acquire)
            .wrapping_sub(self.shared.head.load(Ordering::Acquire))
            .min(NET_RX_QUEUE_LIMIT)
    }
    /// Frames actually delivered to the consumer, excluding stale frames drained after reset.
    pub fn delivered(&self) -> u64 {
        self.shared.delivered.load(Ordering::Acquire)
    }

    /// Current-generation queued frames. Stale slots still occupy physical space but must not
    /// make a new generation appear backpressured. Called only by the sole producer.
    pub fn current_queued(&self) -> usize {
        let generation = self.shared.epoch.generation.load(Ordering::Acquire);
        let head = self.shared.head.load(Ordering::Acquire);
        let tail = self.shared.tail.load(Ordering::Acquire);
        let count = tail.wrapping_sub(head).min(NET_RX_QUEUE_LIMIT);
        (0..count)
            .filter(|offset| {
                self.shared.slots[head.wrapping_add(*offset) % NET_RX_QUEUE_LIMIT]
                    .generation
                    .load(Ordering::Relaxed)
                    == generation
            })
            .count()
    }
    /// Wake `wake` after every frame published (a sleeping guest under
    /// [`crate::IdlePacing::Realtime`] has a frame to receive).
    pub fn with_host_wake(mut self, wake: Arc<crate::HostWake>) -> Self {
        self.wake = Some(wake);
        self
    }

    /// Copies one complete frame into the ring without allocating or waiting.
    pub fn try_push(&self, generation: u64, frame: &[u8]) -> Result<(), SpscPushError> {
        self.try_push_before_publish(generation, frame, || {})
    }

    fn try_push_before_publish<F>(
        &self,
        generation: u64,
        frame: &[u8],
        before_publish: F,
    ) -> Result<(), SpscPushError>
    where
        F: FnOnce(),
    {
        if frame.len() < NET_MIN_FRAME {
            self.shared.runts.fetch_add(1, Ordering::Relaxed);
            return Err(SpscPushError::Runt);
        }
        if frame.len() > NET_MAX_FRAME {
            self.shared.oversize.fetch_add(1, Ordering::Relaxed);
            return Err(SpscPushError::Oversize);
        }
        if self.shared.epoch.generation.load(Ordering::Acquire) != generation {
            self.shared.stale_rejected.fetch_add(1, Ordering::Relaxed);
            return Err(SpscPushError::StaleGeneration);
        }

        let tail = self.shared.tail.load(Ordering::Relaxed);
        let head = self.shared.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) == NET_RX_QUEUE_LIMIT {
            self.shared.full.fetch_add(1, Ordering::Relaxed);
            return Err(SpscPushError::Full);
        }

        let slot = &self.shared.slots[tail % NET_RX_QUEUE_LIMIT];
        for (dst, src) in slot.bytes.iter().zip(frame) {
            dst.store(*src, Ordering::Relaxed);
        }
        slot.len.store(frame.len(), Ordering::Relaxed);
        slot.generation.store(generation, Ordering::Relaxed);

        // Reset may happen during the copy. Do not publish a result whose generation became
        // stale; a reset after this check is still caught by the consumer before delivery.
        if self.shared.epoch.generation.load(Ordering::Acquire) != generation {
            self.shared.stale_rejected.fetch_add(1, Ordering::Relaxed);
            return Err(SpscPushError::StaleGeneration);
        }

        before_publish();
        self.shared
            .tail
            .store(tail.wrapping_add(1), Ordering::Release);
        self.shared.accepted.fetch_add(1, Ordering::Relaxed);
        if let Some(wake) = &self.wake {
            wake.notify();
        }
        Ok(())
    }
}

/// Sole consumer endpoint for a ring. Its `poll_into` calls must be serialized on its owner.
pub struct SpscFrameConsumer {
    shared: Arc<SpscFrameRingInner>,
}

impl SpscFrameConsumer {
    /// Current shared generation, including resets with no queued frames.
    pub fn generation(&self) -> u64 {
        self.shared.epoch.generation.load(Ordering::Acquire)
    }
    /// Copies the next current-generation frame. Buffers shorter than 1514 bytes leave it queued.
    /// Stale frames are drained even when the supplied buffer is short.
    pub fn poll_into(&mut self, output: &mut [u8]) -> Option<SpscReceivedFrame> {
        // Bound work to what was queued on entry. The producer may publish concurrently, but a
        // poll must not chase frames that arrive while it is draining stale generations.
        let initial_head = self.shared.head.load(Ordering::Relaxed);
        let initial_tail = self.shared.tail.load(Ordering::Acquire);
        let initial_count = initial_tail
            .wrapping_sub(initial_head)
            .min(NET_RX_QUEUE_LIMIT);
        for _ in 0..initial_count {
            let head = self.shared.head.load(Ordering::Relaxed);
            let slot = &self.shared.slots[head % NET_RX_QUEUE_LIMIT];
            let generation = slot.generation.load(Ordering::Relaxed);
            if generation != self.shared.epoch.generation.load(Ordering::Acquire) {
                self.advance_head(head);
                self.shared.stale_drained.fetch_add(1, Ordering::Relaxed);
                continue;
            }

            if output.len() < NET_MAX_FRAME {
                self.shared.short_buffer.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            let len = slot.len.load(Ordering::Relaxed);
            for (dst, src) in output[..len].iter_mut().zip(slot.bytes.iter()) {
                *dst = src.load(Ordering::Relaxed);
            }

            // A NIC reset may race the copy even though polling is serialized with other consumer
            // calls. Suppress a frame if the shared NIC epoch changed while copying it.
            if generation != self.shared.epoch.generation.load(Ordering::Acquire) {
                self.advance_head(head);
                self.shared.stale_drained.fetch_add(1, Ordering::Relaxed);
                continue;
            }

            self.advance_head(head);
            self.shared.delivered.fetch_add(1, Ordering::Release);
            return Some(SpscReceivedFrame { len, generation });
        }
        None
    }

    /// Stable only when endpoint operations are quiescent; while running this is an observational
    /// snapshot of independent monotonic counters.
    pub fn counters(&self) -> SpscFrameCounters {
        let s = &self.shared;
        SpscFrameCounters {
            accepted: s.accepted.load(Ordering::Relaxed),
            queued: s
                .tail
                .load(Ordering::Acquire)
                .wrapping_sub(s.head.load(Ordering::Acquire)) as u64,
            full: s.full.load(Ordering::Relaxed),
            stale_rejected: s.stale_rejected.load(Ordering::Relaxed),
            delivered: s.delivered.load(Ordering::Relaxed),
            stale_drained: s.stale_drained.load(Ordering::Relaxed),
            short_buffer: s.short_buffer.load(Ordering::Relaxed),
            runts: s.runts.load(Ordering::Relaxed),
            oversize: s.oversize.load(Ordering::Relaxed),
            resets: s.epoch.resets.load(Ordering::Relaxed),
        }
    }

    fn advance_head(&self, head: usize) {
        self.shared
            .head
            .store(head.wrapping_add(1), Ordering::Release);
    }
}

struct AtomicFrameSlot {
    generation: AtomicU64,
    len: AtomicUsize,
    bytes: [AtomicU8; NET_MAX_FRAME],
}

impl AtomicFrameSlot {
    fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            len: AtomicUsize::new(0),
            bytes: array::from_fn(|_| AtomicU8::new(0)),
        }
    }
}

struct SpscFrameRingInner {
    epoch: Arc<SpscEpochInner>,
    slots: Box<[AtomicFrameSlot]>,
    head: AtomicUsize,
    tail: AtomicUsize,
    accepted: AtomicU64,
    full: AtomicU64,
    stale_rejected: AtomicU64,
    delivered: AtomicU64,
    stale_drained: AtomicU64,
    short_buffer: AtomicU64,
    runts: AtomicU64,
    oversize: AtomicU64,
}

impl SpscFrameRingInner {
    fn new(epoch: Arc<SpscEpochInner>) -> Self {
        let mut slots = Vec::with_capacity(NET_RX_QUEUE_LIMIT);
        for _ in 0..NET_RX_QUEUE_LIMIT {
            slots.push(AtomicFrameSlot::new());
        }
        Self {
            epoch,
            slots: slots.into_boxed_slice(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            accepted: AtomicU64::new(0),
            full: AtomicU64::new(0),
            stale_rejected: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            stale_drained: AtomicU64::new(0),
            short_buffer: AtomicU64::new(0),
            runts: AtomicU64::new(0),
            oversize: AtomicU64::new(0),
        }
    }
}

struct SpscEpochInner {
    generation: AtomicU64,
    resets: AtomicU64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;

    /// A frame pushed by the producer thread wakes the real-time idle wait of a sleeping guest.
    #[test]
    fn a_published_frame_wakes_the_host_wait() {
        let epoch = SpscFrameEpoch::new();
        let (producer, _consumer) = epoch.ring();
        let wake = Arc::new(crate::HostWake::new());
        let producer = producer.with_host_wake(wake.clone());
        let seen = wake.epoch();
        producer.try_push(epoch.generation(), &[7; 60]).unwrap();
        assert!(wake.epoch() > seen);
        let seen = wake.epoch();
        assert_eq!(
            producer.try_push(epoch.generation(), &[7; 4]),
            Err(SpscPushError::Runt)
        );
        assert_eq!(wake.epoch(), seen, "a refused frame is no work");
    }

    #[test]
    fn counters_start_at_zero() {
        assert_eq!(NetCounters::default().tx_frames, 0);
        assert_eq!(NetCounters::default(), NetCounters::default());
    }

    #[test]
    fn queue_accepts_exactly_capacity_frames_and_refuses_the_next() {
        let mut queue = FrameQueue::new(NET_TX_QUEUE_LIMIT);
        for i in 0..NET_TX_QUEUE_LIMIT {
            assert_eq!(queue.push(&[i as u8; 20]), Ok(()), "frame {i}");
        }
        assert_eq!(queue.len(), NET_TX_QUEUE_LIMIT);
        assert_eq!(queue.push(&[0; 20]), Err(PushError::Full));
        assert_eq!(queue.len(), NET_TX_QUEUE_LIMIT);
    }

    #[test]
    fn queue_is_fifo_across_wrap_around() {
        let mut queue = FrameQueue::new(3);
        let mut buf = [0u8; NET_MAX_FRAME];
        for round in 0..10u8 {
            queue.push(&[round; 15]).unwrap();
            queue.push(&[round.wrapping_add(100); 16]).unwrap();
            assert_eq!(queue.pop_into(&mut buf), Some(15));
            assert_eq!(&buf[..15], &[round; 15]);
            assert_eq!(queue.pop_into(&mut buf), Some(16));
            assert_eq!(&buf[..16], &[round.wrapping_add(100); 16]);
            assert_eq!(queue.pop_into(&mut buf), None);
        }
    }

    #[test]
    fn queue_takes_frames_up_to_the_maximum_and_refuses_longer_ones() {
        let mut queue = FrameQueue::new(2);
        let max = [0xA5u8; NET_MAX_FRAME];
        assert_eq!(queue.push(&max), Ok(()));
        assert_eq!(
            queue.push(&[0u8; NET_MAX_FRAME + 1]),
            Err(PushError::TooLong)
        );
        let mut buf = [0u8; NET_MAX_FRAME];
        assert_eq!(queue.pop_into(&mut buf), Some(NET_MAX_FRAME));
        assert_eq!(buf, max);
    }

    #[test]
    fn short_buffer_leaves_the_frame_in_the_queue() {
        let mut queue = FrameQueue::new(2);
        queue.push(&[7u8; 100]).unwrap();
        let mut small = [0u8; 99];
        assert_eq!(queue.pop_into(&mut small), None);
        assert_eq!(queue.len(), 1);
        let mut exact = [0u8; 100];
        assert_eq!(queue.pop_into(&mut exact), Some(100));
        assert_eq!(exact, [7u8; 100]);
        assert!(queue.is_empty());
    }

    #[test]
    fn clear_empties_the_queue_and_it_stays_usable() {
        let mut queue = FrameQueue::new(2);
        queue.push(&[1; 20]).unwrap();
        queue.push(&[2; 20]).unwrap();
        queue.clear();
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.peek_len(), None);
        queue.push(&[3; 21]).unwrap();
        let mut buf = [0u8; NET_MAX_FRAME];
        assert_eq!(queue.pop_into(&mut buf), Some(21));
    }

    #[test]
    fn zero_length_frame_round_trips() {
        let mut queue = FrameQueue::new(1);
        queue.push(&[]).unwrap();
        let mut buf = [0u8; NET_MAX_FRAME];
        assert_eq!(queue.pop_into(&mut buf), Some(0));
    }

    #[test]
    fn producer_observes_delivery_and_excludes_stale_slots_from_current_generation() {
        let mut epoch = SpscFrameEpoch::new();
        let (producer, mut consumer) = epoch.ring();
        let frame = [7u8; NET_MIN_FRAME];
        let mut output = [0u8; NET_MAX_FRAME];
        producer.try_push(epoch.generation(), &frame).unwrap();
        assert!(consumer.poll_into(&mut output).is_some());
        assert_eq!(producer.delivered(), 1);
        producer.try_push(epoch.generation(), &frame).unwrap();
        epoch.reset();
        assert_eq!(producer.queued(), 1);
        assert_eq!(producer.current_queued(), 0);
        producer.try_push(epoch.generation(), &frame).unwrap();
        assert_eq!(producer.current_queued(), 1);
        assert!(consumer.poll_into(&mut output).is_some());
        assert_eq!(producer.delivered(), 2);
        assert_eq!(producer.current_queued(), 0);
    }

    #[test]
    fn spsc_ring_enforces_frame_and_exact_capacity_contract() {
        let epoch = SpscFrameEpoch::new();
        let (producer, mut consumer) = epoch.ring();
        let generation = epoch.generation();
        assert_eq!(NET_RX_QUEUE_LIMIT, 256);
        assert_eq!(
            producer.try_push(generation, &[0; NET_MIN_FRAME - 1]),
            Err(SpscPushError::Runt)
        );
        assert_eq!(
            producer.try_push(generation, &[0; NET_MAX_FRAME + 1]),
            Err(SpscPushError::Oversize)
        );
        for i in 0..NET_RX_QUEUE_LIMIT {
            assert_eq!(
                producer.try_push(generation, &[i as u8; NET_MIN_FRAME]),
                Ok(())
            );
        }
        assert_eq!(
            producer.try_push(generation, &[0; NET_MIN_FRAME]),
            Err(SpscPushError::Full)
        );
        let mut output = [0; NET_MAX_FRAME];
        for i in 0..NET_RX_QUEUE_LIMIT {
            assert_eq!(
                consumer.poll_into(&mut output),
                Some(SpscReceivedFrame {
                    len: NET_MIN_FRAME,
                    generation
                })
            );
            assert_eq!(&output[..NET_MIN_FRAME], &[i as u8; NET_MIN_FRAME]);
        }
        assert_eq!(consumer.poll_into(&mut output), None);
        let counts = consumer.counters();
        assert_eq!(counts.accepted, 256);
        assert_eq!(counts.delivered, 256);
        assert_eq!(counts.full, 1);
        assert_eq!(counts.runts, 1);
        assert_eq!(counts.oversize, 1);
        assert_eq!(
            counts.accepted,
            counts.delivered + counts.stale_drained + counts.queued
        );
    }

    #[test]
    fn spsc_ring_fifo_wraparound_and_short_buffer_do_not_consume() {
        let epoch = SpscFrameEpoch::new();
        let (producer, mut consumer) = epoch.ring();
        let generation = epoch.generation();
        let mut output = [0; NET_MAX_FRAME];
        for round in 0..600u16 {
            let mut frame = [0; 32];
            frame[..2].copy_from_slice(&round.to_le_bytes());
            producer.try_push(generation, &frame).unwrap();
            let mut short = [0; NET_MAX_FRAME - 1];
            assert_eq!(consumer.poll_into(&mut short), None);
            assert_eq!(consumer.counters().queued, 1);
            assert_eq!(
                consumer.poll_into(&mut output),
                Some(SpscReceivedFrame {
                    len: frame.len(),
                    generation
                })
            );
            assert_eq!(&output[..frame.len()], &frame);
        }
        assert_eq!(consumer.counters().short_buffer, 600);
    }

    #[test]
    fn shared_epoch_invalidates_both_directions_and_worker_keeps_tx_generation() {
        let mut epoch = SpscFrameEpoch::new();
        let (tx_producer, mut tx_consumer) = epoch.ring();
        let (rx_producer, mut rx_consumer) = epoch.ring();
        let old_generation = epoch.generation();

        tx_producer
            .try_push(old_generation, &[1; NET_MIN_FRAME])
            .unwrap();
        let mut output = [0; NET_MAX_FRAME];
        let source = tx_consumer.poll_into(&mut output).unwrap();
        assert_eq!(source.generation, old_generation);
        assert_eq!(source.len, NET_MIN_FRAME);

        assert_eq!(epoch.reset(), old_generation + 1);
        assert_eq!(
            rx_producer.try_push(source.generation, &[2; NET_MIN_FRAME]),
            Err(SpscPushError::StaleGeneration)
        );
        assert_eq!(tx_consumer.poll_into(&mut output), None);
        assert_eq!(rx_consumer.poll_into(&mut output), None);

        let current = epoch.generation();
        tx_producer.try_push(current, &[3; NET_MIN_FRAME]).unwrap();
        assert_eq!(
            tx_consumer.poll_into(&mut output),
            Some(SpscReceivedFrame {
                len: NET_MIN_FRAME,
                generation: current
            })
        );
        assert_eq!(tx_consumer.counters().resets, 1);
        assert_eq!(rx_consumer.counters().resets, 1);
    }

    #[test]
    fn spsc_ring_reset_between_final_check_and_publish_drains_stale_slot() {
        let mut epoch = SpscFrameEpoch::new();
        let (producer, mut consumer) = epoch.ring();
        let generation = epoch.generation();
        for _ in 0..NET_RX_QUEUE_LIMIT - 1 {
            producer.try_push(generation, &[6; NET_MIN_FRAME]).unwrap();
        }
        let before_publish = Arc::new(Barrier::new(2));
        let continue_publish = Arc::new(Barrier::new(2));
        let worker_before_publish = Arc::clone(&before_publish);
        let worker_continue = Arc::clone(&continue_publish);
        let worker = thread::spawn(move || {
            producer.try_push_before_publish(generation, &[7; NET_MIN_FRAME], || {
                worker_before_publish.wait();
                worker_continue.wait();
            })
        });

        before_publish.wait();
        assert_eq!(epoch.reset(), generation + 1);
        let mut output = [0; NET_MAX_FRAME];
        assert_eq!(consumer.poll_into(&mut output), None);
        let counts = consumer.counters();
        assert_eq!(counts.accepted, (NET_RX_QUEUE_LIMIT - 1) as u64);
        assert_eq!(counts.stale_drained, (NET_RX_QUEUE_LIMIT - 1) as u64);
        assert_eq!(counts.delivered, 0);
        assert_eq!(
            counts.accepted,
            counts.delivered + counts.stale_drained + counts.queued
        );

        continue_publish.wait();
        assert_eq!(worker.join().unwrap(), Ok(()));
        assert_eq!(consumer.poll_into(&mut output), None);
        let counts = consumer.counters();
        assert_eq!(counts.accepted, NET_RX_QUEUE_LIMIT as u64);
        assert_eq!(counts.stale_drained, NET_RX_QUEUE_LIMIT as u64);
        assert_eq!(
            counts.accepted,
            counts.delivered + counts.stale_drained + counts.queued
        );
    }

    #[test]
    fn spsc_ring_threaded_fifo_conserves_frames() {
        const FRAMES: u64 = 20_000;
        let epoch = SpscFrameEpoch::new();
        let (producer, mut consumer) = epoch.ring();
        let generation = epoch.generation();
        let producer_thread = thread::spawn(move || {
            for sequence in 0..FRAMES {
                let mut frame = [0; 24];
                frame[..8].copy_from_slice(&sequence.to_le_bytes());
                loop {
                    match producer.try_push(generation, &frame) {
                        Ok(()) => break,
                        Err(SpscPushError::Full) => thread::yield_now(),
                        result => panic!("unexpected producer result: {result:?}"),
                    }
                }
            }
        });
        let mut output = [0; NET_MAX_FRAME];
        for expected in 0..FRAMES {
            let received = loop {
                if let Some(received) = consumer.poll_into(&mut output) {
                    break received;
                }
                thread::yield_now();
            };
            assert_eq!(received.len, 24);
            assert_eq!(received.generation, generation);
            assert_eq!(
                u64::from_le_bytes(output[..8].try_into().unwrap()),
                expected
            );
        }
        producer_thread.join().unwrap();
        let counts = consumer.counters();
        assert_eq!(counts.accepted, FRAMES);
        assert_eq!(counts.delivered, FRAMES);
        assert_eq!(counts.queued, 0);
        assert_eq!(
            counts.accepted,
            counts.delivered + counts.stale_drained + counts.queued
        );
    }
}

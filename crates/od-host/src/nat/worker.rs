//! Nonblocking NIC endpoint and separately owned NAT I/O worker.
use super::{GuestMacError, NatBackend};
use od_machine::{
    Dropped, HostWake, NET_MAX_FRAME, NetBackend, NetCounters, SpscFrameConsumer, SpscFrameEpoch,
    SpscFrameProducer, SpscPushError,
};
use std::cell::Cell;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(10);
const EXTERNAL_RX_LIMIT: usize = od_machine::NET_RX_QUEUE_LIMIT;

/// Owned outside the NIC. Joining this value never occurs while a device lock is held.
pub struct NatWorker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

pub struct NatEndpoint {
    epoch: SpscFrameEpoch,
    tx: SpscFrameProducer,
    rx: SpscFrameConsumer,
    wake: Thread,
    counters: Cell<NetCounters>,
    worker_counters: Arc<Mutex<NetCounters>>,
    reset_delivered: Arc<AtomicU64>,
}

#[derive(Debug)]
pub enum StartError {
    InvalidMac(GuestMacError),
    Spawn(io::Error),
}

/// Start the worker; the endpoint is handed to the NIC, the worker stays with its host owner.
pub fn start(
    mac: [u8; 6],
    guest_wake: Arc<HostWake>,
) -> Result<(NatEndpoint, NatWorker), StartError> {
    let mut nat = NatBackend::with_external_queues(mac).map_err(StartError::InvalidMac)?;
    let epoch = SpscFrameEpoch::new();
    let (tx, mut worker_tx) = epoch.ring();
    let (worker_rx, rx) = epoch.ring();
    let worker_rx = worker_rx.with_host_wake(guest_wake);
    let reset_delivered = Arc::new(AtomicU64::new(0));
    let worker_baseline = reset_delivered.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = stop.clone();
    let counters = Arc::new(Mutex::new(NetCounters::default()));
    let worker_counters = counters.clone();
    let thread = thread::Builder::new()
        .name("od-nat".into())
        .spawn(move || {
            let mut generation = worker_tx.generation();
            let mut frame = [0; NET_MAX_FRAME];
            while !stop_worker.load(Ordering::Acquire) {
                let current = worker_tx.generation();
                if current != generation {
                    nat.reset();
                    nat.begin_external_epoch(worker_baseline.load(Ordering::Acquire));
                    generation = current;
                }
                // A bounded turn, even when a guest continuously transmits.
                for _ in 0..256 {
                    if worker_tx.generation() != generation {
                        break;
                    }
                    let Some(packet) = worker_tx.poll_into(&mut frame) else {
                        break;
                    };
                    if packet.generation != generation {
                        nat.reset();
                        nat.begin_external_epoch(worker_baseline.load(Ordering::Acquire));
                        generation = packet.generation;
                    }
                    if worker_tx.generation() != generation {
                        break;
                    }
                    nat.set_external_rx_occupancy(
                        worker_rx.queued(),
                        worker_rx.current_queued(),
                        worker_rx.delivered(),
                    );
                    let _ = nat.transmit(&frame[..packet.len]);
                    nat.run_at(Instant::now());
                    if worker_tx.generation() != generation {
                        break;
                    }
                    if worker_rx.queued() < EXTERNAL_RX_LIMIT {
                        while worker_rx.queued() < EXTERNAL_RX_LIMIT {
                            let Some(len) = nat.poll_external(&mut frame) else {
                                break;
                            };
                            let _ = worker_rx.try_push(generation, &frame[..len]);
                        }
                    }
                }
                if worker_tx.generation() == generation {
                    nat.set_external_rx_occupancy(
                        worker_rx.queued(),
                        worker_rx.current_queued(),
                        worker_rx.delivered(),
                    );
                    nat.run_at(Instant::now());
                    while worker_rx.queued() < EXTERNAL_RX_LIMIT {
                        let Some(len) = nat.poll_external(&mut frame) else {
                            break;
                        };
                        let _ = worker_rx.try_push(generation, &frame[..len]);
                    }
                }
                *worker_counters.lock().unwrap_or_else(|e| e.into_inner()) = nat.counters();
                thread::park_timeout(POLL);
            }
        })
        .map_err(StartError::Spawn)?;
    let wake = thread.thread().clone();
    Ok((
        NatEndpoint {
            epoch,
            tx,
            rx,
            wake,
            counters: Cell::new(NetCounters::default()),
            worker_counters: counters,
            reset_delivered,
        },
        NatWorker {
            stop,
            thread: Some(thread),
        },
    ))
}
impl NatWorker {
    pub fn stop(mut self) -> thread::Result<()> {
        self.shutdown()
    }
    fn shutdown(&mut self) -> thread::Result<()> {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            thread.join()
        } else {
            Ok(())
        }
    }
}
impl Drop for NatWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
impl NetBackend for NatEndpoint {
    fn transmit(&mut self, frame: &[u8]) -> Result<(), Dropped> {
        let result = self.tx.try_push(self.epoch.generation(), frame);
        let mut c = self.counters.get();
        let result = match result {
            Ok(()) => {
                c.tx_frames = c.tx_frames.saturating_add(1);
                c.tx_bytes = c.tx_bytes.saturating_add(frame.len() as u64);
                self.wake.unpark();
                Ok(())
            }
            Err(SpscPushError::Runt) => {
                c.drop_runt = c.drop_runt.saturating_add(1);
                Err(Dropped::Runt)
            }
            Err(SpscPushError::Oversize) => {
                c.drop_oversize = c.drop_oversize.saturating_add(1);
                Err(Dropped::Oversize)
            }
            Err(SpscPushError::Full | SpscPushError::StaleGeneration) => {
                c.drop_tx_queue_full = c.drop_tx_queue_full.saturating_add(1);
                Err(Dropped::QueueFull)
            }
        };
        self.counters.set(c);
        result
    }
    fn poll_receive(&mut self, buf: &mut [u8]) -> Option<usize> {
        if buf.len() < NET_MAX_FRAME {
            let mut c = self.counters.get();
            c.rx_buf_too_small = c.rx_buf_too_small.saturating_add(1);
            self.counters.set(c);
            return None;
        }
        let frame = self.rx.poll_into(buf)?;
        let mut c = self.counters.get();
        c.rx_frames = c.rx_frames.saturating_add(1);
        c.rx_bytes = c.rx_bytes.saturating_add(frame.len as u64);
        self.counters.set(c);
        self.wake.unpark();
        Some(frame.len)
    }
    fn counters(&self) -> NetCounters {
        let local = self.counters.get();
        let mut result = self.worker_counters.try_lock().map(|c| *c).unwrap_or(local);
        result.tx_frames = local.tx_frames;
        result.tx_bytes = local.tx_bytes;
        result.rx_frames = local.rx_frames;
        result.rx_bytes = local.rx_bytes;
        result.resets = local.resets;
        result.drop_runt = local.drop_runt;
        result.drop_oversize = local.drop_oversize;
        result.drop_tx_queue_full = local.drop_tx_queue_full;
        result.rx_buf_too_small = local.rx_buf_too_small;
        self.counters.set(result);
        result
    }
    fn reset(&mut self) {
        // NIC serializes polling and reset. Publish the completed deliveries before the epoch
        // change so the worker can distinguish old deliveries from new-generation progress.
        self.reset_delivered
            .store(self.rx.counters().delivered, Ordering::Release);
        self.epoch.reset();
        let mut c = self.counters.get();
        c.resets = c.resets.saturating_add(1);
        self.counters.set(c);
        self.wake.unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nat::test_frames::{
        DHCP_DISCOVER, DhcpMsg, GUEST_MAC, arp_request_for_gateway, dhcp_broadcast, dhcp_options,
        udp_reply,
    };

    fn receive(endpoint: &mut NatEndpoint) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut bytes = [0; NET_MAX_FRAME];
        loop {
            if let Some(len) = endpoint.poll_receive(&mut bytes) {
                return bytes[..len].to_vec();
            }
            assert!(Instant::now() < deadline, "worker did not produce a frame");
            thread::yield_now();
        }
    }

    #[test]
    fn worker_exchanges_arp_and_dhcp_and_stops() {
        let (mut endpoint, worker) = start(GUEST_MAC, Arc::new(HostWake::new())).unwrap();
        endpoint.transmit(&arp_request_for_gateway()).unwrap();
        let arp = receive(&mut endpoint);
        assert_eq!(&arp[0..6], &GUEST_MAC);
        assert_eq!(&arp[12..14], &[0x08, 0x06]);
        endpoint
            .transmit(&dhcp_broadcast(&DhcpMsg::new(DHCP_DISCOVER)))
            .unwrap();
        let dhcp = udp_reply(&receive(&mut endpoint));
        assert!(
            dhcp_options(&dhcp.data)
                .iter()
                .any(|(kind, value)| *kind == 53 && value.as_slice() == [2])
        );
        worker.stop().unwrap();
        assert_eq!(endpoint.counters().arp_replies, 1);
        assert_eq!(endpoint.counters().dhcp_offers, 1);
    }

    #[test]
    fn aggregate_rx_limit_allows_bursts_and_counts_full() {
        let mut nat = NatBackend::with_external_queues(GUEST_MAC).unwrap();
        let request = arp_request_for_gateway();
        nat.set_external_rx_occupancy(254, 254, 0);
        for _ in 0..3 {
            nat.transmit(&request).unwrap();
            nat.run_at(Instant::now());
        }
        assert_eq!(nat.rx_queue.len(), 2);
        assert_eq!(nat.counters().drop_rx_queue_full, 1);
        nat.set_external_rx_occupancy(0, 0, 0);
        nat.transmit(&request).unwrap();
        nat.run_at(Instant::now());
        assert_eq!(nat.rx_queue.len(), 3);
    }

    #[test]
    fn reset_discards_pending_reply_and_worker_recovers_without_new_tx() {
        let (mut endpoint, worker) = start(GUEST_MAC, Arc::new(HostWake::new())).unwrap();
        endpoint.transmit(&arp_request_for_gateway()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while endpoint.counters().arp_replies == 0 {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        endpoint.reset();
        let mut buf = [0; NET_MAX_FRAME];
        assert!(endpoint.poll_receive(&mut buf).is_none());
        // Reset must reach the worker without requiring a new frame.
        let deadline = Instant::now() + Duration::from_secs(2);
        while endpoint.worker_counters.lock().unwrap().resets == 0 {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        endpoint.transmit(&arp_request_for_gateway()).unwrap();
        assert_eq!(&receive(&mut endpoint)[0..6], &GUEST_MAC);
        worker.stop().unwrap();
        assert_eq!(endpoint.counters().resets, 1);
    }
}

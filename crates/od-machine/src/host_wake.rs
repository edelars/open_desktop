//! Pacing of an idle guest to real time, and the wake-up of the waiting thread by the host.
//!
//! When every vCPU sleeps, the run loops jump the virtual clock to the nearest deadline at once
//! ([`IdlePacing::Instant`], the default and the only mode of the tests and of the measurements:
//! no host time passes). An interactive run needs the guest to see its idle time as real time:
//! a key held for 100 ms of wall-clock time must be 100 ms of guest time, not seconds. With
//! [`IdlePacing::Realtime`] the idle thread waits in real time, in chunks of at most
//! [`DEFAULT_IDLE_POLL`] (the host polls its stop flag and input channel from the loop's hook
//! between chunks), is woken at once by [`HostWake::notify`] (host input, a stop request), and
//! advances the virtual clock by the real time that actually passed, never past the nearest
//! deadline. A guest that is busy is not touched: the clock never runs ahead of
//! `max(retired instructions, real idle time)`.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How the run loops spend the time of a guest whose vCPUs all sleep.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IdlePacing {
    /// The virtual clock jumps to the nearest deadline at once (no host time). The default.
    #[default]
    Instant,
    /// The loop waits in real time; the virtual clock advances by the real time that passed.
    Realtime,
}

/// The longest wait of one chunk of a [`IdlePacing::Realtime`] idle episode: the latency of the
/// host's polling of its stop flag and input channel from the loop's hook.
pub const DEFAULT_IDLE_POLL: Duration = Duration::from_millis(1);

/// The ceiling of the polling interval a product host may ask for (`set_idle_poll_interval` of
/// the board clamps to it): the chunk is also the latency of whatever is not announced by
/// [`HostWake::notify`] (a host thread that forgot to), so it stays short. The tests have a
/// separate path without the ceiling.
pub const MAX_IDLE_POLL: Duration = Duration::from_millis(100);

/// Where a real-time idle episode began: the real time, the virtual time and the retired count
/// (an episode ends when anything retires, or when anything else moves the clock). The clock is
/// moved to `now_ns + at.elapsed()` (never past the nearest deadline), so the time the loop
/// itself spends outside the wait (hook, serving, preemption) is counted, and the clock never
/// runs ahead of real time however many loops or chunks there were.
#[derive(Clone, Copy, Debug)]
pub(crate) struct IdleAnchor {
    at: Instant,
    now_ns: u64,
    retired: u64,
}

impl IdleAnchor {
    /// The anchor of the episode that continues `prior` when nothing ran and the clock stands
    /// where the episode left it, otherwise a new one starting now.
    pub(crate) fn continued(prior: Option<Self>, now_ns: u64, retired: u64) -> Self {
        match prior {
            Some(anchor) if anchor.retired == retired && anchor.now_ns <= now_ns => anchor,
            _ => Self {
                at: Instant::now(),
                now_ns,
                retired,
            },
        }
    }

    /// Virtual nanoseconds the clock (at `now_ns`) is behind real time since the anchor.
    pub(crate) fn owed(&self, now_ns: u64) -> u64 {
        let elapsed = u64::try_from(self.at.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.now_ns.saturating_add(elapsed).saturating_sub(now_ns)
    }
}

/// A wake-up for the thread that waits out an idle guest: host threads call [`Self::notify`]
/// (input queued, stop requested) and the waiter returns at once instead of at the end of its
/// chunk. Counting epochs, so that a notification between "look at the work" and "go to sleep"
/// is not lost: take [`Self::epoch`] before looking, wait with it afterwards.
#[derive(Debug, Default)]
pub struct HostWake {
    epoch: AtomicU64,
    waiters: AtomicUsize,
    lock: Mutex<()>,
    signal: Condvar,
}

impl HostWake {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wake the waiter. One atomic add, and the lock only when someone sleeps.
    pub fn notify(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if self.waiters.load(Ordering::SeqCst) > 0 {
            drop(self.lock.lock().unwrap_or_else(PoisonError::into_inner));
            self.signal.notify_all();
        }
    }

    /// The count of notifications so far.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Wait until a notification newer than `seen` or `timeout`. Returns whether one came (also
    /// when it came before the call).
    pub fn wait(&self, seen: u64, timeout: Duration) -> bool {
        if self.epoch() != seen {
            return true;
        }
        let deadline = Instant::now() + timeout;
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let woken = loop {
            if self.epoch() != seen {
                break true;
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break false;
            };
            guard = self
                .signal
                .wait_timeout(guard, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        };
        drop(guard);
        self.waiters.fetch_sub(1, Ordering::SeqCst);
        woken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_notification_before_the_wait_is_not_lost() {
        let wake = HostWake::new();
        let seen = wake.epoch();
        wake.notify();
        let started = Instant::now();
        assert!(wake.wait(seen, Duration::from_secs(30)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_timeout_without_a_notification_reports_it() {
        let wake = HostWake::new();
        assert!(!wake.wait(wake.epoch(), Duration::from_millis(2)));
    }

    #[test]
    fn a_notification_wakes_a_sleeping_waiter_long_before_its_timeout() {
        let wake = Arc::new(HostWake::new());
        let seen = wake.epoch();
        let notifier = {
            let wake = wake.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                wake.notify();
            })
        };
        // The timeout is far beyond any scheduling delay: returning means "woken".
        assert!(wake.wait(seen, Duration::from_secs(60)));
        notifier.join().unwrap();
    }
}

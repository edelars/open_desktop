//! Product session admission and owner-thread proxy.
use std::sync::{Arc, Mutex};

use od_machine::{
    FirmwareUnifiedQuantum, FirmwareUnifiedStop, MachineStopReason, PagedProbeExit,
    PagedProbeRejection,
};

use crate::product_session_worker::{CreateError, RunError, Worker};
use crate::tools_media_abi_v1::MediaTransfer;

#[derive(Debug)]
pub(crate) enum Error {
    InvalidArgument,
    InvalidHandle,
    Busy,
    Exhausted,
    Media(u32),
    Create(CreateError),
    Machine,
    InvalidState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    Budget,
    Stopped,
    Halted,
    Shutdown,
    Reset,
    GuestFailed,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Quantum {
    pub outcome: Outcome,
    pub retired: u64,
    pub virtual_ns: u64,
}

enum Execution {
    Idle,
    Busy,
    Terminal(Quantum),
    Failed,
}
enum Slot {
    Empty,
    Creating(u64),
    Running {
        id: u64,
        worker: Arc<Worker>,
        stop: FirmwareUnifiedStop,
        execution: Execution,
    },
    Destroying {
        id: u64,
        stop: FirmwareUnifiedStop,
    },
}
struct State {
    next: Option<u64>,
    slot: Slot,
}
pub(crate) struct Registry {
    state: Mutex<State>,
}
/// The process-wide product ABI admission slot.
pub(crate) static PRODUCT_SESSIONS: Registry = Registry::new();

impl Registry {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                next: Some(1),
                slot: Slot::Empty,
            }),
        }
    }

    // Firmware and configuration have already been validated and copied by the caller.
    #[cfg(test)]
    pub(crate) fn create(
        &self,
        firmware: Vec<u8>,
        ram: u64,
        rtc: u64,
        token: Option<u64>,
    ) -> Result<u64, Error> {
        self.create_published(firmware, ram, rtc, token, |_| {})
    }

    pub(crate) fn create_published(
        &self,
        firmware: Vec<u8>,
        ram: u64,
        rtc: u64,
        token: Option<u64>,
        publish: impl FnOnce(u64),
    ) -> Result<u64, Error> {
        let id = {
            let mut state = self.state.lock().expect("session registry poisoned");
            if !matches!(state.slot, Slot::Empty) {
                return Err(Error::Busy);
            }
            let id = state.next.ok_or(Error::Exhausted)?;
            state.next = id.checked_add(1);
            state.slot = Slot::Creating(id);
            id
        };
        let reservation = Creating { registry: self, id };
        let media = token
            .map(MediaTransfer::reserve)
            .transpose()
            .map_err(Error::Media)?;
        let mut worker = Worker::create(firmware, ram, rtc, media).map_err(Error::Create)?;
        let stop = worker.stop_handle();
        let media = worker.take_pending_media();
        let worker = Arc::new(worker);
        let mut state = self.state.lock().expect("session registry poisoned");
        assert!(matches!(state.slot, Slot::Creating(current) if current == id));
        let commit = || {
            state.slot = Slot::Running {
                id,
                worker,
                stop,
                execution: Execution::Idle,
            };
            publish(id);
        };
        if let Some(media) = media {
            media.commit(commit);
        } else {
            commit();
        }
        std::mem::forget(reservation);
        Ok(id)
    }

    /// The publisher writes the result before the quantum reservation is released.
    /// It must be infallible.
    pub(crate) fn run(
        &self,
        id: u64,
        budget: u64,
        publish: impl FnOnce(Quantum),
    ) -> Result<(), Error> {
        if !(1..=65_536).contains(&budget) {
            return Err(Error::InvalidArgument);
        }
        enum Work {
            Execute(Arc<Worker>),
            Replay(Quantum),
        }
        let work = {
            let mut state = self.state.lock().expect("session registry poisoned");
            match &mut state.slot {
                Slot::Running {
                    id: current,
                    worker,
                    execution,
                    ..
                } if *current == id => match execution {
                    Execution::Busy => return Err(Error::Busy),
                    Execution::Failed => return Err(Error::InvalidState),
                    Execution::Terminal(terminal) => {
                        let mut result = *terminal;
                        result.retired = 0;
                        *execution = Execution::Busy;
                        Work::Replay(result)
                    }
                    Execution::Idle => {
                        *execution = Execution::Busy;
                        Work::Execute(Arc::clone(worker))
                    }
                },
                Slot::Destroying { id: current, .. } if *current == id => return Err(Error::Busy),
                _ => return Err(Error::InvalidHandle),
            }
        };
        let result = match work {
            Work::Replay(result) => Ok(result),
            Work::Execute(worker) => {
                let result = match worker.run(budget) {
                    Ok(result) => result,
                    Err(RunError::WorkerUnavailable) => {
                        panic!("product worker unexpectedly unavailable")
                    }
                    Err(RunError::InvalidBudget) => unreachable!("validated budget"),
                };
                drop(worker);
                classify(result)
            }
        };
        if let Ok(result) = result {
            publish(result);
        }
        let mut state = self.state.lock().expect("session registry poisoned");
        let Slot::Running {
            id: current,
            execution,
            ..
        } = &mut state.slot
        else {
            panic!("quantum reservation lost")
        };
        assert!(*current == id && matches!(execution, Execution::Busy));
        match result {
            Ok(result) => {
                *execution = if result.outcome == Outcome::Budget {
                    Execution::Idle
                } else {
                    Execution::Terminal(result)
                };
                Ok(())
            }
            Err(()) => {
                *execution = Execution::Failed;
                Err(Error::Machine)
            }
        }
    }

    pub(crate) fn stop(&self, id: u64) -> Result<(), Error> {
        let state = self.state.lock().expect("session registry poisoned");
        match &state.slot {
            Slot::Running {
                id: current, stop, ..
            }
            | Slot::Destroying { id: current, stop }
                if *current == id =>
            {
                stop.request();
                Ok(())
            }
            _ => Err(Error::InvalidHandle),
        }
    }

    pub(crate) fn destroy(&self, id: u64) -> Result<(), Error> {
        let worker = {
            let mut state = self.state.lock().expect("session registry poisoned");
            match &state.slot {
                Slot::Running {
                    id: current,
                    execution: Execution::Busy,
                    ..
                } if *current == id => return Err(Error::Busy),
                Slot::Running { id: current, .. } if *current == id => {}
                Slot::Destroying { id: current, .. } if *current == id => return Err(Error::Busy),
                _ => return Err(Error::InvalidHandle),
            }
            let Slot::Running {
                id, worker, stop, ..
            } = std::mem::replace(&mut state.slot, Slot::Empty)
            else {
                unreachable!()
            };
            state.slot = Slot::Destroying { id, stop };
            worker
        };
        drop(worker); // closes the owner and joins without holding the registry lock
        let mut state = self.state.lock().expect("session registry poisoned");
        assert!(matches!(state.slot, Slot::Destroying { id: current, .. } if current == id));
        state.slot = Slot::Empty;
        Ok(())
    }
}

struct Creating<'a> {
    registry: &'a Registry,
    id: u64,
}
impl Drop for Creating<'_> {
    fn drop(&mut self) {
        let mut state = self
            .registry
            .state
            .lock()
            .expect("session registry poisoned");
        assert!(matches!(state.slot, Slot::Creating(id) if id == self.id));
        state.slot = Slot::Empty;
    }
}

fn classify(result: FirmwareUnifiedQuantum) -> Result<Quantum, ()> {
    match result {
        FirmwareUnifiedQuantum::HostStopped {
            retired,
            virtual_ns,
        } => Ok(Quantum {
            outcome: Outcome::Stopped,
            retired,
            virtual_ns,
        }),
        FirmwareUnifiedQuantum::Run(report) => {
            let outcome = match report.exit {
                PagedProbeExit::BudgetExhausted => Outcome::Budget,
                PagedProbeExit::Halted => Outcome::Halted,
                PagedProbeExit::Shutdown => Outcome::GuestFailed,
                PagedProbeExit::Stopped => match report.stop_reason {
                    Some(MachineStopReason::Shutdown) => Outcome::Shutdown,
                    Some(MachineStopReason::Reset) => Outcome::Reset,
                    None => return Err(()),
                },
                PagedProbeExit::Unsupported { .. }
                | PagedProbeExit::Fault(_)
                | PagedProbeExit::Rejected(PagedProbeRejection::Cpu(_)) => Outcome::GuestFailed,
                PagedProbeExit::Rejected(_)
                | PagedProbeExit::IntegrationError(_)
                | PagedProbeExit::Backend(_)
                | PagedProbeExit::PortIo(_) => return Err(()),
            };
            Ok(Quantum {
                outcome,
                retired: report.retired,
                virtual_ns: report.virtual_ns,
            })
        }
        FirmwareUnifiedQuantum::Failed { .. } => Err(()),
        FirmwareUnifiedQuantum::Terminal => panic!("uncached terminal from product worker"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_session_worker::tests::image;

    fn quantum(registry: &Registry, id: u64, budget: u64) -> Result<Quantum, Error> {
        let mut result = None;
        registry.run(id, budget, |value| result = Some(value))?;
        Ok(result.unwrap())
    }

    #[test]
    fn idle_stop_terminal_cache_and_never_reused_ids() {
        let registry = Registry::new();
        let id = registry
            .create(image(), 128 * 1024 * 1024, 0, None)
            .unwrap();
        assert!(matches!(
            registry.create(image(), 128 * 1024 * 1024, 0, None),
            Err(Error::Busy)
        ));
        registry.stop(id).unwrap();
        let first = quantum(&registry, id, 1).unwrap();
        assert_eq!(
            first,
            Quantum {
                outcome: Outcome::Stopped,
                retired: 0,
                virtual_ns: 0
            }
        );
        assert_eq!(quantum(&registry, id, 1).unwrap(), first);
        registry.destroy(id).unwrap();
        assert!(matches!(registry.stop(id), Err(Error::InvalidHandle)));
        assert!(matches!(registry.destroy(id), Err(Error::InvalidHandle)));
        let next = registry
            .create(image(), 128 * 1024 * 1024, 0, None)
            .unwrap();
        assert_ne!(id, next);
        assert!(matches!(
            quantum(&registry, id, 1),
            Err(Error::InvalidHandle)
        ));
        assert_eq!(
            quantum(&registry, next, 1).unwrap().outcome,
            Outcome::Budget
        );
        let halt = quantum(&registry, next, 1).unwrap();
        assert_eq!(halt.outcome, Outcome::Halted);
        registry.stop(next).unwrap();
        let cached = quantum(&registry, next, 1).unwrap();
        assert_eq!(cached, Quantum { retired: 0, ..halt });
        registry.destroy(next).unwrap();
    }

    #[test]
    fn failed_creation_burns_id_and_releases_slot() {
        let registry = Registry::new();
        assert!(matches!(
            registry.create(vec![0; 4 * 1024 * 1024], 128 * 1024 * 1024, 0, None),
            Err(Error::Create(_))
        ));
        let id = registry
            .create(image(), 128 * 1024 * 1024, 0, None)
            .unwrap();
        assert_eq!(id, 2);
        assert!(matches!(
            quantum(&registry, id, 0),
            Err(Error::InvalidArgument)
        ));
        registry.destroy(id).unwrap();
    }

    #[test]
    fn busy_reservation_refuses_competing_calls_but_accepts_stop() {
        let registry = Arc::new(Registry::new());
        let id = registry
            .create(image(), 128 * 1024 * 1024, 0, None)
            .unwrap();
        {
            let mut state = registry.state.lock().unwrap();
            let Slot::Running { execution, .. } = &mut state.slot else {
                panic!()
            };
            *execution = Execution::Busy;
        }
        let other = Arc::clone(&registry);
        std::thread::spawn(move || {
            assert!(matches!(quantum(&other, id, 1), Err(Error::Busy)));
            assert!(matches!(other.destroy(id), Err(Error::Busy)));
            other.stop(id).unwrap();
        })
        .join()
        .unwrap();
        {
            let mut state = registry.state.lock().unwrap();
            let Slot::Running { execution, .. } = &mut state.slot else {
                panic!()
            };
            *execution = Execution::Idle;
        }
        assert_eq!(quantum(&registry, id, 1).unwrap().outcome, Outcome::Stopped);
        registry.destroy(id).unwrap();
    }

    #[test]
    fn publication_keeps_busy_without_blocking_stop_or_competing_calls() {
        use std::sync::mpsc;
        use std::time::Duration;
        // Exercise both a newly executed result and the cached terminal replay.
        for replay in [false, true] {
            let registry = Arc::new(Registry::new());
            let id = registry
                .create(image(), 128 * 1024 * 1024, 0, None)
                .unwrap();
            if replay {
                assert_eq!(quantum(&registry, id, 1).unwrap().outcome, Outcome::Budget);
                assert_eq!(quantum(&registry, id, 1).unwrap().outcome, Outcome::Halted);
            }
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let runner = Arc::clone(&registry);
            let thread = std::thread::spawn(move || {
                runner.run(id, 1, |_| {
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                })
            });
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let concurrent = Arc::clone(&registry);
            let (done_tx, done_rx) = mpsc::channel();
            let other = std::thread::spawn(move || {
                let busy_run = matches!(quantum(&concurrent, id, 1), Err(Error::Busy));
                let busy_destroy = matches!(concurrent.destroy(id), Err(Error::Busy));
                let stopped = concurrent.stop(id).is_ok();
                done_tx.send((busy_run, busy_destroy, stopped)).unwrap();
            });
            let observation = done_rx.recv_timeout(Duration::from_secs(2));
            release_tx.send(()).unwrap();
            thread.join().unwrap().unwrap();
            other.join().unwrap();
            assert_eq!(observation.unwrap(), (true, true, true));
            registry.destroy(id).unwrap();
        }
    }
}

//! The parallel mode: one host thread per vCPU, over a shared machine (S6-34).
//!
//! [`run_threads`] splits a board into what the threads share (the bus: RAM without a lock, devices
//! behind their one lock, the Local APICs, the clock owner behind a lock, the COM1 log) and the
//! vCPUs (each thread owns exactly one, behind a mutex that the thread holds only while the vCPU is
//! running). Every thread runs the loop below for its vCPU; the caller's thread is the controller
//! ([`ParallelControl`]): it can stop every vCPU, look at the stopped machine, resume it, and end
//! the run. Nothing here is an asynchronous runtime, and no thread is ever stopped from outside in
//! the middle of an instruction: every stop is requested through an atomic that the interpreter
//! polls between instructions.
//!
//! **One pass of a vCPU thread.** (1) The barrier: end of run, stop-all request, or another vCPU's
//! split `LOCK` make the thread stand still (a stop is acknowledged here); (2) the thread takes
//! its vCPU, applies the INIT and SIPI waiting in its own Local APIC, then its NMI (the boundary of
//! SMP_CONTRACT.md 3, as the interleaved scheduler does for every vCPU); (3) `Running`: one call of
//! the interpreter loop for at most the quantum (cut by the nearest timer deadline and by the
//! shared budget), then the retired instructions and device time are charged to the clock owner;
//! `Halted`: woken when IF = 1 and a vector is acceptable, else the thread sleeps; `WaitForSipi` and
//! `Shutdown`: the thread sleeps.
//!
//! **Kick and sleep.** A thread that has nothing to run spins for a bounded host duration, then parks (`thread::park`).
//! Whatever gives its vCPU work posts it in the vCPU's Local APIC, and the APIC calls the wake
//! sink ([`crate::apic_pair::WakeSink`]) under its lock: the sink sets the vCPU's `kick` flag and
//! unparks its thread. The thread clears the flag BEFORE it looks at its APIC and sleeps only if
//! the flag is still clear: an event posted after the look sets the flag after the clear, so the
//! sleep ends at once; an event posted before the look is seen by it. A wake-up between the check
//! and the park is the park token of `unpark`: it is not lost. `park` may return without a kick;
//! the loop checks the flag again.
//!
//! **Stop.** [`ParallelControl::stop_all`] sets the request, kicks the vCPUs that have not yet
//! acknowledged, and waits (with a deadline) for the acknowledgement of each. A thread
//! acknowledges at the barrier (a completed instruction, or the restart point of a partly executed
//! `REP`: the interpreter returns from the call on the poll between instructions) or when it goes to
//! sleep: a vCPU asleep in `HLT` or waiting for SIPI acknowledges at once and stays asleep, with no
//! guest instruction. The acknowledgement waits for no lock held by a stopped or sleeping vCPU:
//! no thread holds a device lock, the APIC lock or the clock owner's lock across `HLT`, the wait for
//! SIPI, a sleep or a barrier (MACHINE_CONTRACT.md, lock order, rule 3). A sleeper that is kicked
//! (an IPI arrived) and a thread that comes out of the sleep look at the stop request first, so a
//! stopped machine does not start a vCPU whatever arrives: the request stays in the Local APIC.
//!
//! **Order.** The acknowledgement is `Release` (`SeqCst`) after every write the thread made to its
//! vCPU (the mutex of the vCPU is released first), to RAM and to the devices; the controller reads
//! it with `Acquire` (`SeqCst`) and takes the vCPU's mutex: it sees all of them. The resume is the
//! same in the other direction (the controller's writes, then the request cleared with `Release`;
//! the thread reads the request with `Acquire`). The handshake that decides who stands still
//! (a thread clears its `safe` and `quiet` flags and only then reads the requests; a requester sets
//! its request and only then reads the flags) is `SeqCst` on both sides: Dekker's pattern needs the
//! single total order.
//!
//! **Time.** Virtual time stands while a stop is in force: a thread charges the clock only inside
//! its pass, before its acknowledgement, and the idle jump takes the clock owner's lock and reads
//! the stop request under it; the controller takes that lock once after the acknowledgements.
//! In motion the clock is moved only by the clock owner (D7, S6-15/S6-21), which is one object
//! behind a lock: a thread calls `account_retired`/`account_device_ns` after its call, and the idle
//! jump (`idle_step`, one jump per decision) is taken by the thread that goes to sleep last, when no
//! other thread is awake (S6-34 decision, SMP_CONTRACT.md 8).
//!
//! **Split `LOCK`** (step 8): see [`SharedState::split_acquire`].

// The module is exercised by the tests and by the probe session of S6-34; no other production
// caller yet.
#![cfg_attr(not(test), allow(dead_code))]

use crate::bus::SplitLockGate;
use crate::clock_owner::{ClockOwner, IdleOutcome};
use crate::firmware_board::vcpu_quantum::ThreadQuantumEnv;
use crate::firmware_board::{
    FirmwareBoardError, LoadedFirmwareBoard, ThreadParts, deliver_pending_nmi_of,
};
use crate::idle_arbiter::{SchedActivity, WakeView};
use crate::irq_source::{BoardIrqSource, NoIrqSource};
use crate::smp_scheduler::{Executed, RunFailure, StopAck};
use crate::vcpu::{BOOT_VCPU_INDEX, NmiBoundary, Vcpu};
use crate::{
    ExecutionMode, LocalApicHandle, MachineStopReason, PhysicalMemory, VirtualClockHandle,
};
use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

const SEQ: Ordering = Ordering::SeqCst;
/// `split_owner` while no vCPU holds the split-lock gate.
const NO_OWNER: usize = usize::MAX;

struct ActiveDescriptorRequest<'a>(&'a AtomicUsize);

impl<'a> ActiveDescriptorRequest<'a> {
    fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, SEQ);
        Self(counter)
    }
}

impl Drop for ActiveDescriptorRequest<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SEQ);
    }
}

/// Experimental Windows vCPU scheduling for the M1d-7 A/B comparison.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VcpuQos {
    Default,
    UserInteractive,
}

fn parse_vcpu_qos(value: Option<&std::ffi::OsStr>) -> Result<VcpuQos, FirmwareBoardError> {
    match value {
        None => Ok(VcpuQos::Default),
        Some(v) if v == "default" => Ok(VcpuQos::Default),
        Some(v) if v == "user-interactive" && cfg!(target_os = "macos") => {
            Ok(VcpuQos::UserInteractive)
        }
        _ => Err(FirmwareBoardError::Config(
            "invalid or unsupported OD_WINDOWS_VCPU_QOS",
        )),
    }
}

#[cfg(target_os = "macos")]
fn set_vcpu_qos() -> i32 {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    // SAFETY: the function changes only the calling thread's QoS. The class and priority
    // are valid values from the macOS SDK <sys/qos.h> and <pthread/qos.h>.
    unsafe { pthread_set_qos_class_self_np(0x21, 0) }
}

#[cfg(not(target_os = "macos"))]
fn set_vcpu_qos() -> i32 {
    unreachable!("user-interactive QoS is rejected on this platform")
}

/// The inputs of a parallel run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ParallelConfig {
    /// Steps of one call of the interpreter loop of a thread (at least 1), before the cut by the
    /// nearest timer deadline and by the budget.
    pub(crate) quantum: u64,
    /// Retired instructions of all vCPUs together after which the run ends.
    pub(crate) budget: u64,
    /// How long a vCPU waits for the other vCPUs to stand still around a split `LOCK` before the
    /// instruction fails (no effect).
    pub(crate) split_timeout: Duration,
    /// Maximum host time to spin on a kick before parking; provisional pending M1d-9.
    pub(crate) spin_duration: Duration,
    /// End the run when nothing can run and nothing can wake (the interleaved scheduler's
    /// `Finished::AllIdle`). `false`: the threads sleep and the run goes on until the controller
    /// ends it or something from outside (an IPI posted by the controller, a device) wakes a
    /// vCPU. The default is `true`.
    pub(crate) end_when_idle: bool,
    /// Test injection: called by a thread at the very start of its sleep, after it has looked at
    /// its Local APIC and decided to sleep and before it parks, with the index of its vCPU. The
    /// tests hold the thread there and post an event, which is the window of the lost wake-up.
    #[cfg(test)]
    pub(crate) pre_sleep: Option<fn(usize)>,
    /// Test injection after spinning, immediately before the final check and park.
    #[cfg(test)]
    pub(crate) pre_park: Option<fn(usize)>,
    /// Test injection (S6-36, the window of the barrier of S6-34 review m2): called by a thread
    /// in the barrier right after it has lowered its `safe` and `quiet` flags and before it reads
    /// the requests and raises them again. A thread that finds `safe` up and the stop in force
    /// does not lower anything and never gets here (the point of the test).
    #[cfg(test)]
    pub(crate) barrier_window: Option<fn(usize)>,
    /// Test injection (S6-36 review, M-1): called by a thread in the barrier that has read
    /// "not standing" (`safe` and the stop not both up) and has not yet lowered its flags. The
    /// tests hold the thread there, let a stop-all be given its proof (the thread's `safe` is
    /// still up from before), and then release it: it lowers `safe` and raises it again, which
    /// is the residual window that `take_parallel` waits out.
    #[cfg(test)]
    pub(crate) standing_window: Option<fn(usize)>,
    /// Test hook after a cohort requester publishes quiet, before its first CAS.
    #[cfg(test)]
    pub(crate) cohort_quiet: Option<fn(usize)>,
    /// Test hook after a gathered requester loses the ownership CAS.
    #[cfg(test)]
    pub(crate) cohort_lost: Option<fn(usize)>,
    /// Inject a failed QoS system call before a worker starts its guest quantum.
    #[cfg(test)]
    pub(crate) qos_error: Option<i32>,
}

impl Default for ParallelConfig {
    fn default() -> Self {
        Self {
            quantum: crate::smp_scheduler::DEFAULT_QUANTUM,
            budget: u64::MAX,
            split_timeout: Duration::from_secs(30),
            spin_duration: Duration::from_micros(50),
            end_when_idle: true,
            #[cfg(test)]
            pre_sleep: None,
            #[cfg(test)]
            pre_park: None,
            #[cfg(test)]
            barrier_window: None,
            #[cfg(test)]
            standing_window: None,
            #[cfg(test)]
            cohort_quiet: None,
            #[cfg(test)]
            cohort_lost: None,
            #[cfg(test)]
            qos_error: None,
        }
    }
}

/// Why a parallel run ended.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum ParallelFinish {
    /// The controller asked for the end (or its closure returned).
    Stopped,
    BudgetExhausted,
    GuestStop(MachineStopReason),
    GuestExit {
        cpu: usize,
    },
    /// Every vCPU waits for SIPI, has shut down, or is halted with nothing that could wake it.
    AllIdle,
    /// A vCPU's host call, boundary or clock charge failed; every thread was stopped.
    Error {
        cpu: usize,
        error: FirmwareBoardError,
    },
    /// The thread of vCPU `cpu` panicked; every thread was stopped.
    Panicked {
        cpu: usize,
    },
}

impl ParallelFinish {
    fn priority(&self) -> u8 {
        match self {
            Self::Stopped | Self::BudgetExhausted | Self::AllIdle => 0,
            Self::GuestStop(_) | Self::GuestExit { .. } => 1,
            Self::Error { .. } | Self::Panicked { .. } => 2,
        }
    }
}

/// What one vCPU's thread did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ParallelCpuReport {
    pub(crate) retired: u64,
    pub(crate) steps: u64,
    pub(crate) halts: u64,
    pub(crate) first_sipi_ns: Option<u64>,
    pub(crate) first_sipi_vector: Option<u8>,
    pub(crate) first_sipi_retired: Option<u64>,
    pub(crate) first_long_mode_ns: Option<u64>,
    /// Calls of the interpreter loop (the quantum calls).
    pub(crate) calls: u64,
    pub(crate) wakes: u64,
    pub(crate) init_applied: u64,
    pub(crate) started: u64,
    pub(crate) nmi_delivered: u64,
    /// How many times the thread parked to sleep.
    pub(crate) sleeps: u64,
    /// How many times the vCPU held the split-lock gate (split `LOCK` operations executed).
    pub(crate) split_locks: u64,
    /// How many times the vCPU asked for the gate while another vCPU held it or won the exchange,
    /// stood still before any effect of its instruction and asked again (the loser of S6-34 step 8).
    pub(crate) split_losses: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ParallelReport {
    /// The quantum actually used by the parallel scheduler.
    pub(crate) quantum: u64,
    pub(crate) finished: ParallelFinish,
    pub(crate) cpus: Vec<ParallelCpuReport>,
    /// Virtual nanoseconds the idle jumps skipped, and the number of jumps.
    pub(crate) idle_ns: u64,
    pub(crate) idle_jumps: u64,
    /// Wake-up decisions for an eligible LAPIC vector with every worker idle and no kick pending.
    pub(crate) idle_heals: u64,
    /// Threads started and threads that ran to their end: both are the number of vCPUs when the
    /// run returns (every thread has been joined; none is left running).
    pub(crate) threads_started: usize,
    pub(crate) threads_exited: usize,
}

/// The proof of a stop of every vCPU (SMP_CONTRACT.md 9).
#[derive(Clone, Debug)]
pub(crate) struct StopProof {
    pub(crate) acks: Vec<StopAck>,
    /// The virtual time at which the machine stood still.
    pub(crate) now_ns: u64,
    stop_id: Arc<()>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum ParallelStopError {
    /// These vCPUs (index order) did not reach a safe point in time. The request was withdrawn and
    /// every vCPU went on with what it had: no state, pending event or deadline changed.
    Timeout { unacked: Vec<usize> },
    /// The run is already over.
    Finished,
}

/// One kick cell: the flag the sleeping thread watches and the thread to unpark.
#[repr(align(128))]
struct KickCell {
    irq_epoch: Arc<AtomicU64>,
    flag: AtomicBool,
    irq_wake: AtomicBool,
    native_stop: Option<Arc<AtomicU8>>,
    thread: OnceLock<Thread>,
}

/// The kicks of all vCPUs. `'static` (behind an `Arc`) because the wake sink of the Local APICs
/// holds it.
struct Kicks {
    cells: Vec<KickCell>,
    /// Wakes the idle arbiter that waits in real time ([`crate::IdlePacing::Realtime`]); `None`
    /// (nothing to do on a kick) in the default mode.
    wake: Option<Arc<crate::HostWake>>,
    /// What only the idle arbiter and the stop paths use. It lives here, behind the `Arc` and
    /// next to the wake-up, so that the hot fields of `SharedState` keep the offsets they had
    /// without it (`shared_state_layout_is_pinned`).
    idle: IdleHost,
}

impl Kicks {
    fn new(native_stops: Option<Vec<Arc<AtomicU8>>>, count: usize) -> Self {
        Self {
            cells: (0..count)
                .map(|cpu| KickCell {
                    irq_epoch: Arc::new(AtomicU64::new(0)),
                    flag: AtomicBool::new(false),
                    irq_wake: AtomicBool::new(false),
                    native_stop: native_stops.as_ref().map(|stops| Arc::clone(&stops[cpu])),
                    thread: OnceLock::new(),
                })
                .collect(),
            wake: None,
            idle: IdleHost {
                pacing: crate::IdlePacing::Instant,
                poll: crate::DEFAULT_IDLE_POLL,
                wake: Arc::new(crate::HostWake::new()),
                acpi_pm: None,
            },
        }
    }

    /// The idle arbiter's host side; the kicks wake its real-time wait only in `Realtime`.
    fn with_idle(mut self, idle: IdleHost) -> Self {
        self.wake = (idle.pacing == crate::IdlePacing::Realtime).then(|| Arc::clone(&idle.wake));
        self.idle = idle;
        self
    }

    /// Kick vCPU `cpu`: publish the event flag, then the native STOP byte, then unpark.
    /// Called under the APIC lock by the wake sink: takes no lock.
    fn kick(&self, cpu: usize) {
        let cell = &self.cells[cpu];
        cell.flag.store(true, SEQ);
        if let Some(byte) = &cell.native_stop {
            byte.store(1, SEQ);
        }
        if let Some(thread) = cell.thread.get() {
            thread.unpark();
        }
        if let Some(wake) = &self.wake {
            wake.notify();
        }
    }

    /// Kick a vCPU only to make it acknowledge the exclusive gate: the gate itself
    /// (`other_split`) is the stop, so the generic call-ending flag stays clear.
    fn kick_gate(&self, cpu: usize) {
        let cell = &self.cells[cpu];
        if let Some(byte) = &cell.native_stop {
            byte.store(1, SEQ);
        }
        if let Some(thread) = cell.thread.get() {
            thread.unpark();
        }
        if let Some(wake) = &self.wake {
            wake.notify();
        }
    }

    /// Called only after an APIC request is queued and before the wake.
    fn kick_irq(&self, cpu: usize) {
        self.cells[cpu].irq_wake.store(true, SEQ);
        self.cells[cpu]
            .irq_epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.kick(cpu);
    }

    fn kick_all(&self) {
        for cpu in 0..self.cells.len() {
            self.kick(cpu);
        }
    }

    /// Unpark without a kick (a thread waits for a condition other than its flag).
    fn unpark(&self, cpu: usize) {
        if let Some(thread) = self.cells[cpu].thread.get() {
            thread.unpark();
        }
    }

    fn flag(&self, cpu: usize) -> bool {
        self.cells[cpu].flag.load(SEQ)
    }
}

fn encode_activity(activity: SchedActivity) -> u8 {
    match activity {
        SchedActivity::Running => 0,
        SchedActivity::Halted => 1,
        SchedActivity::WaitForSipi => 2,
        SchedActivity::Shutdown => 3,
    }
}

fn decode_activity(code: u8) -> SchedActivity {
    match code {
        0 => SchedActivity::Running,
        1 => SchedActivity::Halted,
        2 => SchedActivity::WaitForSipi,
        _ => SchedActivity::Shutdown,
    }
}

/// What the other threads may know of a vCPU between its passes. Its state is initialized before
/// spawn and published by the worker or, during STOP, by the controller.
#[repr(align(128))]
struct Cell {
    /// The thread is doing something other than sleeping or standing still. The idle arbiter
    /// concludes "nobody runs" only when no thread is busy and no kick is pending.
    busy: AtomicBool,
    activity: AtomicU8,
    if_set: AtomicBool,
    /// The vCPU stands on the restart point of a `REP` (its last call ended inside one).
    rep_restart: AtomicBool,
    /// The thread has acknowledged a stop: the vCPU's state is quiescent and its mutex is free.
    safe: AtomicBool,
    /// The thread touches no RAM: it stands on a boundary, sleeps, or waits inside its own
    /// `split_acquire` before any effect of its instruction.
    quiet: AtomicBool,
    /// A call on an NVMe board may submit device work, or already owns an unfinished drain.
    nvme_work: AtomicBool,
    retired: AtomicU64,
    steps: AtomicU64,
    halts: AtomicU64,
    first_sipi_ns: Mutex<Option<u64>>,
    first_sipi_vector: Mutex<Option<u8>>,
    first_sipi_retired: Mutex<Option<u64>>,
    first_long_mode_ns: Mutex<Option<u64>>,
    calls: AtomicU64,
    wakes: AtomicU64,
    init_applied: AtomicU64,
    started: AtomicU64,
    nmi_delivered: AtomicU64,
    sleeps: AtomicU64,
    split_locks: AtomicU64,
    split_losses: AtomicU64,
}

impl Cell {
    fn new(vcpu: &Vcpu) -> Self {
        Self {
            busy: AtomicBool::new(true),
            activity: AtomicU8::new(encode_activity(SchedActivity::from(vcpu.activity()))),
            if_set: AtomicBool::new(vcpu.interrupts_enabled()),
            rep_restart: AtomicBool::new(vcpu.skip_first_boundary),
            safe: AtomicBool::new(false),
            quiet: AtomicBool::new(false),
            nvme_work: AtomicBool::new(false),
            retired: AtomicU64::new(0),
            steps: AtomicU64::new(0),
            halts: AtomicU64::new(0),
            first_sipi_ns: Mutex::new(None),
            first_sipi_vector: Mutex::new(None),
            first_sipi_retired: Mutex::new(None),
            first_long_mode_ns: Mutex::new(None),
            calls: AtomicU64::new(0),
            wakes: AtomicU64::new(0),
            init_applied: AtomicU64::new(0),
            started: AtomicU64::new(0),
            nmi_delivered: AtomicU64::new(0),
            sleeps: AtomicU64::new(0),
            split_locks: AtomicU64::new(0),
            split_losses: AtomicU64::new(0),
        }
    }

    fn report(&self) -> ParallelCpuReport {
        ParallelCpuReport {
            retired: self.retired.load(SEQ),
            steps: self.steps.load(SEQ),
            halts: self.halts.load(SEQ),
            first_sipi_ns: *lock(&self.first_sipi_ns),
            first_sipi_vector: *lock(&self.first_sipi_vector),
            first_sipi_retired: *lock(&self.first_sipi_retired),
            first_long_mode_ns: *lock(&self.first_long_mode_ns),
            calls: self.calls.load(SEQ),
            wakes: self.wakes.load(SEQ),
            init_applied: self.init_applied.load(SEQ),
            started: self.started.load(SEQ),
            nmi_delivered: self.nmi_delivered.load(SEQ),
            sleeps: self.sleeps.load(SEQ),
            split_locks: self.split_locks.load(SEQ),
            split_losses: self.split_losses.load(SEQ),
        }
    }
}

/// What a quantum function of the run is handed.
pub(crate) struct QuantumCall<'a, 'b> {
    pub(crate) env: &'a ThreadQuantumEnv<'b>,
    pub(crate) vcpu: &'a mut Vcpu,
    pub(crate) engine: Option<&'a mut crate::turbo::TurboEngine>,
    pub(crate) cpu: usize,
    pub(crate) lapic: &'a LocalApicHandle,
    /// The interrupt source of the board for the boot processor; an inert source for every other
    /// vCPU.
    pub(crate) source: &'a mut dyn BoardIrqSource,
    pub(crate) gate: &'a dyn SplitLockGate,
    pub(crate) budget: u64,
    pub(crate) deadline_cut: bool,
    pub(crate) consecutive_faults: &'a mut u64,
    pub(crate) stop: &'a mut dyn FnMut() -> bool,
    pub(crate) irq_epoch: Option<&'a Arc<AtomicU64>>,
    pub(crate) native_stop: Option<&'a AtomicU8>,
    pub(crate) kick_peer: Option<&'a (dyn Fn(usize) + Sync)>,
    /// A guest machine stop requested by the host quantum, published after its charge.
    pub(crate) machine_stop: &'a mut Option<MachineStopReason>,
    /// The host quantum reached a terminal guest outcome. Published after its charge.
    pub(crate) guest_exit: &'a mut bool,
    pub(crate) fetch_cache: Option<&'a crate::fetch_translation_cache::FetchTranslationCache>,
    /// Pending service for an NVMe-equipped run. A pending call services the device without
    /// executing guest instructions, even when the guest budget is zero.
    pub(crate) nvme_pending: Option<&'a mut bool>,
}

/// One quantum of a vCPU: the caller builds its CPL0 set and calls
/// [`run_vcpu_set_quantum_shared`] with the parts of the call (the set borrows local profile
/// values, so it cannot be built outside the call).
pub(crate) type QuantumFn<'f> =
    dyn Fn(QuantumCall<'_, '_>) -> Result<Executed, RunFailure<FirmwareBoardError>> + Sync + 'f;

/// What a vCPU thread runs on its own thread after its last quantum, before it is counted as
/// exited (the argument is the vCPU index): per-thread state that must be released by its owner
/// thread (and not by a `thread_local!` destructor, which `thread::scope` does not wait for).
pub(crate) type ThreadExitFn<'f> = dyn Fn(usize) + Sync + 'f;

/// The host quantum borrows the board source through this adapter. The source lock ends at
/// each method return, before the guest interrupt frame or an instruction can run.
struct ScopedBoardSource<'a, 'board>(&'a SpinMutex<&'board mut dyn BoardIrqSource>);

impl BoardIrqSource for ScopedBoardSource<'_, '_> {
    fn stable_between_device_accesses(&self) -> bool {
        self.0.lock().stable_between_device_accesses()
    }

    fn pending_vector(&self) -> Option<u8> {
        self.0.lock().pending_vector()
    }

    fn acknowledge(&mut self, vector: u8) {
        self.0.lock().acknowledge(vector);
    }

    fn next_deadline_ns(&self) -> Option<u64> {
        self.0.lock().next_deadline_ns()
    }

    fn pit_write_ends_quantum(&self) -> bool {
        self.0.lock().pit_write_ends_quantum()
    }

    fn irq0_edges(&self) -> u64 {
        self.0.lock().irq0_edges()
    }

    fn wake_ns(&self) -> Option<u64> {
        self.0.lock().wake_ns()
    }
}

/// State shared by the threads and the controller.
/// A periodic diagnostic frame callback for the parallel Windows scheduler.
/// The callback reads atomic framebuffer storage and can observe torn pixels.
pub struct ParallelFrameObserver<'a> {
    every_ns: u64,
    next_ns: AtomicU64,
    issued: AtomicU64,
    /// True after an idle frame until a real wake or guest progress ends that idle episode.
    idle_sampled: AtomicBool,
    completed: Mutex<u64>,
    ready: std::sync::Condvar,
    callback: &'a (dyn Fn(u64, u64, &crate::MachineBus, &crate::DisplayHandle) + Sync),
}
impl<'a> ParallelFrameObserver<'a> {
    pub fn new(
        every_ns: u64,
        callback: &'a (dyn Fn(u64, u64, &crate::MachineBus, &crate::DisplayHandle) + Sync),
    ) -> Option<Self> {
        (every_ns != 0).then(|| Self {
            every_ns,
            next_ns: AtomicU64::new(every_ns),
            issued: AtomicU64::new(0),
            idle_sampled: AtomicBool::new(false),
            completed: Mutex::new(0),
            ready: std::sync::Condvar::new(),
            callback,
        })
    }
    fn deadline(&self) -> Option<u64> {
        let next = self.next_ns.load(SEQ);
        (next != u64::MAX).then_some(next)
    }
    // Called only under the clock owner. Coalesce missed periods just as the sequential dumper.
    fn claim(&self, now: u64) -> Option<u64> {
        if self.deadline().is_none_or(|next| now < next) {
            return None;
        }
        let next = (now / self.every_ns)
            .saturating_add(1)
            .saturating_mul(self.every_ns);
        self.next_ns.store(next, SEQ);
        Some(self.issued.fetch_add(1, SEQ))
    }
    fn emit(
        &self,
        ticket: u64,
        now: u64,
        retired: u64,
        bus: &crate::MachineBus,
        display: &crate::DisplayHandle,
    ) {
        let mut completed = lock(&self.completed);
        while *completed != ticket {
            completed = self
                .ready
                .wait(completed)
                .unwrap_or_else(PoisonError::into_inner);
        }
        // Advance even if a callback panics, so the peer can observe termination.
        struct Done<'a>(&'a ParallelFrameObserver<'a>, MutexGuard<'a, u64>);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                *self.1 += 1;
                self.0.ready.notify_all();
            }
        }
        let _done = Done(self, completed);
        (self.callback)(now, retired, bus, display);
    }
}

/// The tries of [`retry_device_line_refresh`] in a row without leaving the processor.
const REFRESH_SPIN_TRIES: u32 = 256;

/// Try `refresh` (the refresh of the board's device lines under its source) until it succeeds
/// (`true`) or `must_end` asks the call to end (`false`, asked after every failed try). The boot
/// processor holds the source for the length of one poll: [`REFRESH_SPIN_TRIES`] tries in a row
/// without leaving the processor get past it, and only a longer holder is waited for asleep
/// (200 µs between rounds).
fn retry_device_line_refresh(
    mut refresh: impl FnMut() -> bool,
    mut must_end: impl FnMut() -> bool,
) -> bool {
    let mut tries = 0u32;
    loop {
        if refresh() {
            return true;
        }
        if must_end() {
            return false;
        }
        tries += 1;
        if tries < REFRESH_SPIN_TRIES {
            std::hint::spin_loop();
        } else {
            tries = 0;
            thread::yield_now();
        }
    }
}

struct SharedState<'a> {
    count: usize,
    config: ParallelConfig,
    /// A7 of S6-40: the boot processor locks the board interrupt source per operation during a
    /// host quantum. The ordinary interpreter quantum takes the lock across the call.
    source_free: bool,
    windows: bool,
    refresh_device_lines: bool,
    frame_observer: Option<&'a ParallelFrameObserver<'a>>,
    frame_retired: AtomicU64,
    frame_bus: &'a crate::MachineBus,
    frame_display: crate::DisplayHandle,
    /// The xHCI and its INTx line, served by the idle arbiter when every vCPU sleeps.
    xhci: Option<crate::xhci::irq_source::XhciIntxLine>,
    nic: Option<crate::nic_e1000::irq_source::NicIntxLine>,
    kicks: Arc<Kicks>,
    cells: Vec<Cell>,
    /// The controller asks every vCPU to stand still.
    stop_all: AtomicBool,
    /// The run is over: every thread ends at its next boundary.
    finish: AtomicBool,
    /// The first reason the run ended.
    reason: Mutex<Option<ParallelFinish>>,
    /// The vCPU that holds the split-lock gate, or [`NO_OWNER`].
    split_owner: AtomicUsize,
    /// Scheduling hint only: the last eligible descriptor requester.
    last_descriptor_request: AtomicUsize,
    /// Eligible descriptor requests currently in `acquire_exclusive`.
    active_descriptor_requests: AtomicUsize,
    controller: OnceLock<Thread>,
    /// The single clock owner (D7): the lock is above the APIC lock in the order (a charge takes
    /// the APIC lock under it); nothing takes it under the APIC lock.
    owner: SpinMutex<&'a mut ClockOwner>,
    /// The board clock when it is the clock of the owner: workers may advance it directly.
    direct_clock: Option<crate::VirtualClockHandle>,
    /// Shared lower bound of the next LAPIC timer deadline.
    timer_bound: Option<Arc<AtomicU64>>,
    /// Run-local retired count, updated and sampled only under `owner`.
    accounted_retired: AtomicU64,
    /// The interrupt source of the board, used by the boot processor's thread for its quantum, its
    /// deadline and its wake test, and by the idle arbiter only when every thread is idle.
    irq: SpinMutex<&'a mut dyn BoardIrqSource>,
    pit_ioapic_source: Option<crate::pit_ioapic_irq_source::PitIoapicIrqSource>,
    /// Retirements available to reserve for a new call. The per-vCPU counters hold spent credits.
    remaining: AtomicU64,
    idle_ns: AtomicU64,
    idle_jumps: AtomicU64,
    idle_heals: AtomicU64,
    started: AtomicUsize,
    exited: AtomicUsize,
    lapics: Vec<LocalApicHandle>,
    vcpus: Vec<Mutex<(&'a mut Vcpu, &'a mut Option<Box<crate::turbo::TurboEngine>>)>>,
}

/// How the idle arbiter spends the time of a guest whose vCPUs all sleep, the longest chunk of
/// one real-time wait, the wake-up of that wait (all from the board) and the ACPI PM whose stop
/// request the arbiter reads after a wait, where no quantum ends to read it.
struct IdleHost {
    pacing: crate::IdlePacing,
    poll: Duration,
    wake: Arc<crate::HostWake>,
    acpi_pm: Option<crate::AcpiPmHandle>,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct SpinMutex<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: the lock serializes all accesses to the value.
unsafe impl<T: Send> Sync for SpinMutex<T> {}

impl<T> SpinMutex<T> {
    fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    fn lock(&self) -> SpinMutexGuard<'_, T> {
        loop {
            if self
                .locked
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return SpinMutexGuard {
                    lock: self,
                    _not_sync: std::marker::PhantomData,
                };
            }
            while self.locked.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
        }
    }

    fn try_lock(&self) -> Option<SpinMutexGuard<'_, T>> {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| SpinMutexGuard {
                lock: self,
                _not_sync: std::marker::PhantomData,
            })
    }
}

struct SpinMutexGuard<'a, T> {
    lock: &'a SpinMutex<T>,
    _not_sync: std::marker::PhantomData<std::cell::Cell<()>>,
}

impl<T> Deref for SpinMutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard holds the lock.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SpinMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard holds the lock.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SpinMutexGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

fn select_deadline_reader(
    source: &dyn BoardIrqSource,
    source_free: bool,
    parallel_time: bool,
) -> Option<crate::irq_source::DeadlineReader> {
    if source_free && parallel_time {
        source.deadline_reader()
    } else {
        None
    }
}

fn board_deadline(
    irq: &SpinMutex<&mut dyn BoardIrqSource>,
    reader: Option<&crate::irq_source::DeadlineReader>,
) -> Option<u64> {
    match reader {
        Some(reader) => reader(),
        None => irq.lock().next_deadline_ns(),
    }
}

impl SharedState<'_> {
    fn frame_deadline(&self) -> Option<u64> {
        self.frame_observer
            .and_then(ParallelFrameObserver::deadline)
    }
    fn emit_frame(&self, now: u64, ticket: u64, retired: u64) {
        if let Some(observer) = self.frame_observer {
            observer.emit(ticket, now, retired, self.frame_bus, &self.frame_display);
        }
    }
    /// End an idle frame episode only after a worker consumes a real wake or startup.
    fn reset_idle_frame_after_progress(&self) {
        if let Some(observer) = self.frame_observer {
            let _owner = self.owner.lock();
            observer.idle_sampled.store(false, SEQ);
        }
    }

    fn other_split(&self, cpu: usize) -> bool {
        let owner = self.split_owner.load(SEQ);
        owner != NO_OWNER && owner != cpu
    }

    /// Poll the run's requests. For a host quantum, a kick also returns to the worker so it
    /// can inspect startup and NMI before the next call.
    fn call_must_end(&self, cpu: usize) -> bool {
        self.finish.load(SEQ)
            || self.stop_all.load(SEQ)
            || self.other_split(cpu)
            || (self.source_free && self.kicks.flag(cpu))
    }

    /// The interrupt source of the board is not in a Local APIC, so nothing posts to the boot
    /// processor when its line becomes deliverable as the clock moves: a thread that moved the
    /// clock looks, only if the boot processor sleeps in `HLT` with IF = 1, and kicks it.
    fn kick_boot_if_board_wakes(&self) {
        let boot = &self.cells[BOOT_VCPU_INDEX];
        if decode_activity(boot.activity.load(SEQ)) != SchedActivity::Halted
            || !boot.if_set.load(SEQ)
        {
            return;
        }
        let now = self.owner.lock().now_ns();
        match self.irq.try_lock() {
            Some(source) => {
                if source.wake_ns().is_some_and(|wake| wake <= now) {
                    self.kicks.kick(BOOT_VCPU_INDEX);
                }
            }
            // A thread holds the source and may be about to move its deadline: the look is lost,
            // so wake the boot processor anyway (a spurious wake-up is harmless; a lost one
            // leaves the line unserved while the others sleep).
            None => self.kicks.kick(BOOT_VCPU_INDEX),
        }
    }

    fn wake_controller(&self) {
        if let Some(thread) = self.controller.get() {
            thread.unpark();
        }
    }

    /// Withdraw a stop: sleepers get a normal kick (the flag wakes `sleep`), while busy
    /// workers are only unparked so they re-read the cleared stop without an extra stop.
    fn release_stop(&self) {
        for cpu in 0..self.count {
            if !self.cells[cpu].busy.load(SEQ) {
                self.kicks.kick(cpu);
            } else {
                self.kicks.unpark(cpu);
            }
        }
    }

    /// Worker failures take precedence over a guest stop, which takes precedence over ordinary
    /// completion. Retain the first reason of equal priority.
    fn finish_with(&self, reason: ParallelFinish) {
        let mut current = lock(&self.reason);
        if current
            .as_ref()
            .is_none_or(|prior| prior.priority() < reason.priority())
        {
            *current = Some(reason);
        }
        drop(current);
        self.finish.store(true, SEQ);
        self.kicks.kick_all();
        self.kicks.idle.wake.notify();
        self.wake_controller();
    }

    fn fail(&self, cpu: usize, error: FirmwareBoardError) {
        self.finish_with(ParallelFinish::Error { cpu, error });
    }

    fn reserve_budget(&self) -> u64 {
        let quantum = self.config.quantum;
        self.remaining
            .try_update(SEQ, SEQ, |remaining| {
                (remaining != 0).then(|| remaining.saturating_sub(quantum))
            })
            .map_or(0, |remaining| remaining.min(quantum))
    }

    fn finish_budget<const SERVICE_NVME: bool>(&self) -> bool {
        // Zero available credits can mean another call reserved them. Only the monotonic
        // retirement counters can show that every credit has actually been spent.
        let retired = self
            .cells
            .iter()
            .map(|cell| cell.retired.load(SEQ))
            .sum::<u64>();
        if retired != self.config.budget {
            return false;
        }
        if SERVICE_NVME && self.cells.iter().any(|cell| cell.nvme_work.load(SEQ)) {
            return false;
        }
        self.finish_with(ParallelFinish::BudgetExhausted);
        true
    }

    fn refresh_device_lines_until_stop(&self, cpu: usize) -> bool {
        retry_device_line_refresh(
            || match self.irq.try_lock() {
                Some(source) => source.try_refresh_device_lines(),
                None => false,
            },
            || self.call_must_end(cpu),
        )
    }

    fn publish(&self, cpu: usize, vcpu: &Vcpu) {
        let cell = &self.cells[cpu];
        cell.activity
            .store(encode_activity(SchedActivity::from(vcpu.activity())), SEQ);
        cell.if_set.store(vcpu.interrupts_enabled(), SEQ);
        cell.rep_restart.store(vcpu.skip_first_boundary, SEQ);
    }

    fn ack_of(&self, cpu: usize) -> StopAck {
        let cell = &self.cells[cpu];
        match decode_activity(cell.activity.load(SEQ)) {
            SchedActivity::Running if cell.rep_restart.load(SEQ) => StopAck::RepRestart,
            SchedActivity::Running => StopAck::Boundary,
            asleep => StopAck::Asleep(asleep),
        }
    }

    /// The barrier at the top of a pass: `true` when the run is over. The thread stands still while
    /// a stop-all is in force or another vCPU holds the split-lock gate, and says so (`safe` for a
    /// stop, `quiet` for both). Leaving it clears the flags FIRST and reads the requests AFTER
    /// (`SeqCst` both ways): a requester that read a stale `safe`/`quiet` has set its request
    /// before the thread's clear, so the thread's read sees the request.
    ///
    /// S6-36 (the window of S6-34 review m2, narrowed): a thread that comes to the barrier with
    /// `safe` already up (it went to sleep, or stood here before) and the stop still in force does
    /// not lower anything: it stands where it stood, with its flags as they were, so a controller
    /// that reads the vCPU of a stopped machine does not find `safe` down for the long moment of
    /// the old barrier. Nothing but this barrier lowers `safe`, and it lowers it only when it has
    /// not read both flags as up; otherwise the old order, clear first and read after, decides.
    ///
    /// A window remains (S6-36 review, M-1; the earlier claim "no thread lowers `safe` between the
    /// proof and `resume`" was false): a thread woken before the stop reads `standing = false`
    /// (the stop is not yet set), the controller then sets the stop and gets its proof (this
    /// thread's `safe` is still up from an earlier stop), and the thread goes on: it lowers `safe`,
    /// reads the stop (now set) and raises `safe` again. That is a few instructions; the thread
    /// holds no vCPU lock and changes nothing of the vCPU in them, so the state is not spoiled, but
    /// a reader that looks at `safe` in that moment finds it down. `VmSnapshot::take_parallel`
    /// waits for the flag within a bound (`READ_WAIT`) and fails with its own error after it
    /// (`SafeFlagTimeout`), not with a false `StaleSafePoint`.
    fn barrier(&self, cpu: usize) -> bool {
        let cell = &self.cells[cpu];
        loop {
            if self.finish.load(SEQ) {
                return true;
            }
            let standing = cell.safe.load(SEQ) && self.stop_all.load(SEQ);
            let (stopping, other_split) = if standing {
                (true, self.other_split(cpu))
            } else {
                #[cfg(test)]
                if let Some(hook) = self.config.standing_window {
                    hook(cpu);
                }
                cell.safe.store(false, SEQ);
                cell.quiet.store(false, SEQ);
                #[cfg(test)]
                if let Some(hook) = self.config.barrier_window {
                    hook(cpu);
                }
                (self.stop_all.load(SEQ), self.other_split(cpu))
            };
            if !stopping && !other_split {
                return false;
            }
            cell.quiet.store(true, SEQ);
            if stopping {
                cell.safe.store(true, SEQ);
                self.wake_controller();
            }
            let owner = self.split_owner.load(SEQ);
            if owner != NO_OWNER {
                self.kicks.unpark(owner);
            }
            let mut spins = 0u32;
            loop {
                if self.finish.load(SEQ) {
                    return true;
                }
                let stopping_now = self.stop_all.load(SEQ);
                // STOP can arrive while this worker is parked solely for an exclusive owner.
                // The worker is already at a boundary, so acknowledge without lowering quiet.
                if stopping_now && !cell.safe.load(SEQ) {
                    cell.safe.store(true, SEQ);
                    self.wake_controller();
                }
                if !stopping_now && !self.other_split(cpu) {
                    break;
                }
                if spins < 4096 {
                    spins += 1;
                    std::hint::spin_loop();
                    continue;
                }
                thread::park();
            }
        }
    }

    /// Whether every vCPU thread other than `cpu` is quiet (see [`Cell::quiet`]).
    /// Wait at a set-loop boundary while another vCPU owns the gate, acknowledging quiet.
    fn quiet_until_gate_released(&self, cpu: usize) -> bool {
        if self.finish.load(SEQ)
            || self.stop_all.load(SEQ)
            || self.kicks.flag(cpu)
            || !self.other_split(cpu)
        {
            return false;
        }
        let cell = &self.cells[cpu];
        cell.quiet.store(true, SEQ);
        let owner = self.split_owner.load(SEQ);
        if owner != NO_OWNER && owner != cpu {
            self.kicks.unpark(owner);
        }
        let mut spins = 0u32;
        loop {
            if self.finish.load(SEQ) || self.stop_all.load(SEQ) || self.kicks.flag(cpu) {
                cell.quiet.store(false, SEQ);
                return false;
            }
            if self.split_owner.load(SEQ) == NO_OWNER {
                cell.quiet.store(false, SEQ);
                if self.split_owner.load(SEQ) == NO_OWNER {
                    if let Some(byte) = &self.kicks.cells[cpu].native_stop {
                        byte.store(0, SEQ);
                    }
                    return true;
                }
                cell.quiet.store(true, SEQ);
            }
            spins = spins.wrapping_add(1);
            if spins & ((1 << 20) - 1) == 0 {
                thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
    }

    /// A vCPU whose call stopped because another vCPU owns the gate acknowledges quiet
    /// before its post-call work and waits for the release with a Dekker handshake.
    fn wait_quiet_for_gate(&self, cpu: usize) {
        if !self.other_split(cpu) {
            return;
        }
        let cell = &self.cells[cpu];
        cell.quiet.store(true, SEQ);
        let owner = self.split_owner.load(SEQ);
        if owner != NO_OWNER && owner != cpu {
            self.kicks.unpark(owner);
        }
        let mut spins = 0u32;
        loop {
            if self.finish.load(SEQ) || self.stop_all.load(SEQ) {
                return;
            }
            if self.split_owner.load(SEQ) == NO_OWNER {
                cell.quiet.store(false, SEQ);
                if self.split_owner.load(SEQ) == NO_OWNER {
                    return;
                }
                cell.quiet.store(true, SEQ);
            }
            spins = spins.wrapping_add(1);
            if spins & ((1 << 20) - 1) == 0 {
                thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
    }

    fn others_quiet(&self, cpu: usize) -> bool {
        (0..self.count)
            .filter(|&other| other != cpu)
            .all(|other| self.cells[other].quiet.load(SEQ))
    }

    /// Request an instruction boundary only from peers that have not published quiet.
    /// The owner CAS precedes these SeqCst reads. A peer leaving quiet clears it before
    /// reading the owner, so a peer omitted here must observe the owner before running.
    fn kick_nonquiet_peers(&self, owner: usize) {
        for cpu in 0..self.count {
            if cpu != owner && !self.cells[cpu].quiet.load(SEQ) {
                self.kicks.kick_gate(cpu);
            }
        }
    }

    /// Wake only busy boundary/gate waiters. Sleeping vCPUs need a real event instead.
    /// The SeqCst NO_OWNER store precedes these reads: a loser that publishes quiet
    /// after our scan must observe NO_OWNER before it can park. Existing kick flags and
    /// native stop bytes belong to other event sources and must not be changed here.
    fn unpark_exclusive_waiters(&self, owner: usize) {
        for cpu in 0..self.count {
            if cpu != owner && self.cells[cpu].busy.load(SEQ) && self.cells[cpu].quiet.load(SEQ) {
                self.kicks.unpark(cpu);
            }
        }
    }

    /// The gate of the split `LOCK` for vCPU `cpu` (S6-34 step 8, MEMORY_MODEL.md D8): called by
    /// the vCPU in the middle of its instruction BEFORE any visible effect of it.
    ///
    /// The vCPU asks to be the one owner (`split_owner`, compare-exchange). The owner then waits
    /// until every other vCPU is quiet: the others poll the owner in their interpreter loop and end
    /// their call on the next boundary, go to the barrier, and say `quiet`; sleeping vCPUs are
    /// quiet already. A vCPU that asks while another owns, or that loses the exchange, is the
    /// loser: it has had no effect, so it says `quiet` itself (it stands where the plan says "back
    /// at the start of its instruction": nothing of the instruction has happened), waits until the
    /// owner releases, and asks again. No vCPU waits for another to move while being itself
    /// needed to be quiet: an owner is not waited for, and a waiting vCPU is quiet.
    ///
    /// An owner that does not get every other vCPU quiet within the configured time gives the gate
    /// back and fails the instruction (no effect); every vCPU that waited goes on.
    fn acquire_exclusive(
        &self,
        cpu: usize,
        count_split_lock: bool,
        preserve_owner_kick: bool,
    ) -> Result<(), String> {
        let cell = &self.cells[cpu];
        let deadline = Instant::now() + self.config.split_timeout;
        let eligible = !count_split_lock && !preserve_owner_kick && self.source_free;
        let _active_request =
            eligible.then(|| ActiveDescriptorRequest::enter(&self.active_descriptor_requests));
        let previous = if eligible {
            self.last_descriptor_request.swap(cpu, Ordering::Relaxed)
        } else {
            NO_OWNER
        };
        let gathering = previous != NO_OWNER
            && previous != cpu
            && self.split_owner.load(SEQ) == NO_OWNER
            && self.active_descriptor_requests.load(SEQ) > 1
            && !self.others_quiet(cpu)
            && !self.stop_all.load(SEQ)
            && !self.finish.load(SEQ);
        if gathering {
            // No guest effects occur here: stay quiet until owning the gate or failing.
            // The previous-request hint is not part of the ownership/quiet protocol.
            cell.quiet.store(true, SEQ);
            #[cfg(test)]
            if let Some(hook) = self.config.cohort_quiet {
                hook(cpu);
            }
            let until = Instant::now() + Duration::from_micros(20);
            let mut gather_spins = 0u32;
            loop {
                let owner = self.split_owner.load(SEQ);
                if owner != NO_OWNER {
                    self.kicks.unpark(owner);
                    break;
                }
                if self.others_quiet(cpu) || self.stop_all.load(SEQ) || self.finish.load(SEQ) {
                    break;
                }
                gather_spins = gather_spins.wrapping_add(1);
                if gather_spins & 31 == 0 {
                    let now = Instant::now();
                    if now >= until || now >= deadline {
                        break;
                    }
                }
                std::hint::spin_loop();
            }
        }
        loop {
            if self.finish.load(SEQ) {
                if gathering {
                    cell.quiet.store(false, SEQ);
                }
                return Err("the run is ending".to_owned());
            }
            match self.split_owner.compare_exchange(NO_OWNER, cpu, SEQ, SEQ) {
                Ok(_) => {
                    if gathering {
                        cell.quiet.store(false, SEQ);
                    }
                    // The owner asks only peers not already quiet to reach a boundary.
                    self.kick_nonquiet_peers(cpu);
                    if preserve_owner_kick {
                        self.kicks.kick(cpu);
                    }
                    // One bounded owner-only poll before the first park. This does not change
                    // the deadline, the quiet proof, or the ordinary stop/timeout handling.
                    if eligible && !self.others_quiet(cpu) {
                        let spin_until = Instant::now() + Duration::from_micros(20);
                        let mut spins = 0u32;
                        while !self.others_quiet(cpu)
                            && !self.stop_all.load(SEQ)
                            && !self.finish.load(SEQ)
                        {
                            spins = spins.wrapping_add(1);
                            if spins & 31 == 0 {
                                let now = Instant::now();
                                if now >= deadline || now >= spin_until {
                                    break;
                                }
                            }
                            std::hint::spin_loop();
                        }
                    }
                    loop {
                        if self.others_quiet(cpu) {
                            if count_split_lock {
                                cell.split_locks.fetch_add(1, SEQ);
                            }
                            return Ok(());
                        }
                        if self.finish.load(SEQ) || Instant::now() >= deadline {
                            self.split_owner.store(NO_OWNER, SEQ);
                            self.kicks.kick_all();
                            return Err(if self.finish.load(SEQ) {
                                "the run is ending".to_owned()
                            } else {
                                "the other vCPUs did not stand still in time".to_owned()
                            });
                        }
                        thread::park_timeout(Duration::from_micros(200));
                    }
                }
                Err(owner) => {
                    // The loser: nothing of the instruction has happened. Stand still.
                    if count_split_lock {
                        cell.split_losses.fetch_add(1, SEQ);
                    }
                    cell.quiet.store(true, SEQ);
                    self.kicks.unpark(owner);
                    #[cfg(test)]
                    if gathering && let Some(hook) = self.config.cohort_lost {
                        hook(cpu);
                    }
                    let mut loser_spins = 0u32;
                    while self.split_owner.load(SEQ) != NO_OWNER {
                        if self.finish.load(SEQ) {
                            cell.quiet.store(false, SEQ);
                            return Err("the run is ending".to_owned());
                        }
                        if loser_spins & 15 == 0 && Instant::now() >= deadline {
                            cell.quiet.store(false, SEQ);
                            return Err("the exclusive vCPU did not release in time".to_owned());
                        }
                        if loser_spins < 256 {
                            loser_spins += 1;
                            std::hint::spin_loop();
                            continue;
                        }
                        thread::park_timeout(Duration::from_micros(200));
                    }
                    if !gathering {
                        cell.quiet.store(false, SEQ);
                    }
                }
            }
        }
    }

    fn split_release(&self, cpu: usize, preserve_owner_kick: bool) {
        debug_assert_eq!(self.split_owner.load(SEQ), cpu);
        self.split_owner.store(NO_OWNER, SEQ);
        if preserve_owner_kick {
            self.kicks.kick(cpu);
        }
        self.unpark_exclusive_waiters(cpu);
    }

    /// Go to sleep (`HLT`, the wait for SIPI, `Shutdown`): say `safe` and `quiet` (a sleeper
    /// acknowledges a stop and a split `LOCK` without a guest instruction), stop being `busy`, let
    /// the idle arbiter decide whether this was the last thread awake, and park until kicked.
    fn sleep(&self, cpu: usize) {
        #[cfg(test)]
        if let Some(hook) = self.config.pre_sleep {
            hook(cpu);
        }
        let cell = &self.cells[cpu];
        cell.sleeps.fetch_add(1, SEQ);
        cell.quiet.store(true, SEQ);
        cell.safe.store(true, SEQ);
        cell.busy.store(false, SEQ);
        self.wake_controller();
        let owner = self.split_owner.load(SEQ);
        if owner != NO_OWNER {
            self.kicks.unpark(owner);
        }
        self.idle_check();
        let start = Instant::now();
        while !self.kicks.flag(cpu)
            && !self.finish.load(SEQ)
            && start.elapsed() < self.config.spin_duration
        {
            std::hint::spin_loop();
        }
        #[cfg(test)]
        if let Some(hook) = self.config.pre_park {
            hook(cpu);
        }
        // Re-read after spinning. An unpark between this check and park supplies a token.
        while !self.kicks.flag(cpu) && !self.finish.load(SEQ) {
            thread::park();
        }
    }

    /// Serve the xHCI from the idle arbiter, where no vCPU runs a quantum that could: input the
    /// host queued (in the frame callback of an idle episode, or any time before), a doorbell
    /// left behind, a port reset that came due. The INTx level reaches the Local APIC of the vCPU
    /// the IOAPIC route names, whose wake sink kicks it: the caller then sees a kick pending and
    /// does not conclude "nobody can wake". `true` when the controller was served.
    fn serve_xhci_while_idle(&self) -> bool {
        let Some(line) = &self.xhci else {
            return false;
        };
        let xhci = line.xhci();
        if !xhci.service_due() {
            return false;
        }
        xhci.service_ram(self.frame_bus.physical_memory(), |_| {});
        line.publish_waiting();
        true
    }

    /// One decision of the idle arbiter when the last awake thread is going to sleep (S6-34;
    /// the interleaved scheduler's `idle_step`): nobody is busy, no kick is pending, no stop is in
    /// force -> `ClockOwner::idle_step` (at most one jump per decision, repeated while it only
    /// advanced). A wake-up makes the woken thread's own pass wake its vCPU (the kick is set by
    /// the dispatch itself, through the wake sink). "Nothing can wake" ends the run.
    fn idle_check(&self) {
        if !self.quiescent_for_idle() {
            return;
        }
        let mut owner = self.owner.lock();
        let realtime = self.kicks.idle.pacing == crate::IdlePacing::Realtime;
        let mut passes = 0u32;
        let mut anchor: Option<crate::host_wake::IdleAnchor> = None;
        // A real-time wait goes on until something wakes a vCPU, the run ends or the host stops
        // it; the default mode makes at most 64 jumps per call.
        while realtime || passes < 64 {
            passes = passes.saturating_add(1);
            // Taken before anything is looked at: a host notification after this point ends the
            // wait below at once.
            let wake_epoch = if realtime {
                self.kicks.idle.wake.epoch()
            } else {
                0
            };
            // Under the owner's lock: a stop-all that was requested meanwhile is not crossed (the
            // clock stands while stopped).
            if !self.quiescent_for_idle() {
                return;
            }
            let views: Vec<WakeView> = (0..self.count)
                .map(|cpu| WakeView {
                    activity: decode_activity(self.cells[cpu].activity.load(SEQ)),
                    if_set: self.cells[cpu].if_set.load(SEQ),
                    apic: self.lapics[cpu].clone(),
                })
                .collect();
            if let Some(line) = &self.nic {
                line.nic()
                    .service_ram(self.frame_bus.physical_memory(), |_| {});
                line.publish_waiting();
                if !self.quiescent_for_idle() {
                    return;
                }
            }
            if self.serve_xhci_while_idle() && !self.quiescent_for_idle() {
                return;
            }
            let now = owner.now_ns();
            let boot_halted = views[BOOT_VCPU_INDEX].activity == SchedActivity::Halted
                && views[BOOT_VCPU_INDEX].if_set;
            let source = match self.irq.try_lock() {
                Some(source) => source,
                // A thread has the source: it is not idle.
                None => return,
            };
            let bsp_deadline = if boot_halted { source.wake_ns() } else { None };
            drop(source);
            if bsp_deadline.is_some_and(|wake| wake <= now) {
                self.kicks.kick(BOOT_VCPU_INDEX);
                return;
            }
            let mut deadlines: Vec<u64> = bsp_deadline.into_iter().collect();
            // The end of a port reset owes the guest an event, whoever sleeps: jump to it, serve.
            deadlines.extend(
                self.xhci
                    .as_ref()
                    .and_then(|line| line.xhci().port_deadline_ns())
                    .filter(|due| *due > now),
            );
            if let Some(pit) = &self.pit_ioapic_source {
                for (cpu, view) in views.iter().enumerate().skip(1) {
                    if view.activity == SchedActivity::Halted
                        && view.if_set
                        && let Some(wake) = pit.wake_ns_for(cpu)
                    {
                        if wake <= now {
                            self.kicks.kick(cpu);
                            return;
                        }
                        deadlines.push(wake);
                    }
                }
            }
            if !self.quiescent_for_idle() {
                return;
            }
            // A frame is not a wake source. Include its deadline only when an actual
            // interrupt can advance idle time; otherwise a halted guest would never finish.
            if self
                .frame_observer
                .is_some_and(|observer| !observer.idle_sampled.load(SEQ))
                && let crate::idle_arbiter::IdleDecision::AdvanceTo(wake) =
                    crate::idle_arbiter::decide(now, false, &views, &deadlines)
                && let Some(frame) = self.frame_deadline()
                && frame < wake
            {
                deadlines.push(frame);
            }
            if realtime && let Some(want) = Self::idle_want(now, &views, &deadlines) {
                let retired = self.accounted_retired.load(SEQ);
                let episode = crate::host_wake::IdleAnchor::continued(anchor, now, retired);
                anchor = Some(episode);
                let chunk = self.kicks.idle.poll.min(Duration::from_nanos(want));
                // A clock a whole chunk behind real time (the loop was slow) catches up first.
                if u128::from(episode.owed(now)) < chunk.as_nanos() {
                    // The wait is without the owner's lock: whoever needs it meanwhile (a
                    // worker that is woken, the controller's stop-all, the BSP's budget) is not
                    // held up. The clock cannot run ahead of real time however many loops wait
                    // at once (the anchor), and what happened meanwhile is looked at again below.
                    drop(owner);
                    self.kicks.idle.wake.wait(wake_epoch, chunk);
                    owner = self.owner.lock();
                    if let Some(reason) = self.idle_machine_stop() {
                        drop(owner);
                        self.finish_with(ParallelFinish::GuestStop(reason));
                        return;
                    }
                    if !self.quiescent_for_idle() {
                        return;
                    }
                    if owner.now_ns() != now || self.accounted_retired.load(SEQ) != retired {
                        // A thread ran and charged the clock meanwhile: judge again.
                        anchor = None;
                        continue;
                    }
                }
                let advance = episode.owed(now).clamp(1, want);
                if advance < want {
                    deadlines.push(now + advance);
                }
            }
            let step = match owner.idle_step(false, &views, &deadlines) {
                Ok(step) => step,
                Err(error) => {
                    drop(owner);
                    self.fail(
                        BOOT_VCPU_INDEX,
                        FirmwareBoardError::Config(match error {
                            crate::clock_owner::ClockOwnerError::Clock(_) => {
                                "parallel idle: the clock refused the jump"
                            }
                            crate::clock_owner::ClockOwnerError::Dispatch { .. } => {
                                "parallel idle: a timer dispatch failed"
                            }
                        }),
                    );
                    return;
                }
            };
            let frame_now = (step.idle_ns > 0).then(|| owner.now_ns()).and_then(|now| {
                self.frame_observer
                    .and_then(|observer| observer.claim(now))
                    .map(|ticket| (now, ticket, self.frame_retired.load(SEQ)))
            });
            if let Some((now, ticket, retired)) = frame_now {
                // Publish before releasing the owner for the callback: another idle check
                // belongs to the same episode even while this callback is in flight.
                if let Some(observer) = self.frame_observer {
                    observer.idle_sampled.store(true, SEQ);
                }
                drop(owner);
                self.emit_frame(now, ticket, retired);
                // The frame callback of the host polls its stop flag and may have written S5 to
                // the ACPI PM; no quantum ends while every vCPU sleeps to read it.
                if let Some(reason) = self.idle_machine_stop() {
                    self.finish_with(ParallelFinish::GuestStop(reason));
                    return;
                }
                owner = self.owner.lock();
            }
            self.idle_ns.fetch_add(step.idle_ns, SEQ);
            self.idle_jumps.fetch_add(u64::from(step.idle_ns > 0), SEQ);
            // The frame callback of this episode may have queued input, and the jump may have
            // reached a port reset: serve before judging "nothing can wake".
            if let Some(line) = &self.nic {
                line.nic()
                    .service_ram(self.frame_bus.physical_memory(), |_| {});
                line.publish_waiting();
                if !self.quiescent_for_idle() {
                    return;
                }
            }
            if self.serve_xhci_while_idle() && !self.quiescent_for_idle() {
                return;
            }
            if step.idle_ns > 0 {
                if let Some(pit) = &self.pit_ioapic_source {
                    pit.next_deadline_ns(); // publish due IOAPIC edges before another idle decision
                }
                if bsp_deadline.is_some_and(|wake| wake <= owner.now_ns()) {
                    self.kicks.kick(BOOT_VCPU_INDEX);
                }
                if !self.quiescent_for_idle() {
                    return;
                }
            }
            match step.outcome {
                IdleOutcome::Stopped | IdleOutcome::Runnable(_) => return,
                IdleOutcome::Woken(_) => {
                    // A regular post can race this decision. It publishes its kick before the
                    // eligible vector becomes visible, so only count recovery while still idle.
                    if self.quiescent_for_idle() {
                        self.idle_heals.fetch_add(1, SEQ);
                    }
                    self.kicks.kick_all();
                    return;
                }
                IdleOutcome::Advanced(_) => {}
                IdleOutcome::AllIdle => {
                    drop(owner);
                    if self.config.end_when_idle {
                        self.finish_with(ParallelFinish::AllIdle);
                    }
                    return;
                }
                IdleOutcome::NoProgress => {
                    if step.idle_ns > 0 && !deadlines.is_empty() {
                        continue; // re-read the board sources after consuming the deadline
                    }
                    drop(owner);
                    self.fail(
                        BOOT_VCPU_INDEX,
                        FirmwareBoardError::Config("parallel idle: a due deadline nobody takes"),
                    );
                    return;
                }
            }
        }
    }

    /// The machine asked to stop (the guest or the host wrote S5 to the ACPI PM). Workers read it
    /// at the end of a quantum; the idle arbiter reads it after a wait and a frame callback.
    fn idle_machine_stop(&self) -> Option<MachineStopReason> {
        self.kicks
            .idle
            .acpi_pm
            .as_ref()
            .and_then(crate::AcpiPmHandle::stop_request)
    }

    /// [`crate::IdlePacing::Realtime`]: how far the clock may go in this idle jump (`u64::MAX`:
    /// no deadline), `None` when the decision is not an idle jump to wait out (something can run
    /// or a deadline is due) or nothing can ever wake the guest: `AllIdle` is a wait for the host
    /// only while some vCPU sleeps in `HLT` with IF = 1 (input can wake it); `cli; hlt` ends the
    /// run as in the default mode.
    fn idle_want(now: u64, views: &[WakeView], deadlines: &[u64]) -> Option<u64> {
        match crate::idle_arbiter::decide(now, false, views, deadlines) {
            crate::idle_arbiter::IdleDecision::AdvanceTo(to) => Some(to - now),
            crate::idle_arbiter::IdleDecision::AllIdle
                if views
                    .iter()
                    .any(|view| view.activity == SchedActivity::Halted && view.if_set) =>
            {
                Some(u64::MAX)
            }
            _ => None,
        }
    }

    /// No thread is busy, no kick is pending, no stop or split gate or end is in force.
    fn quiescent_for_idle(&self) -> bool {
        // A worker publishes busy before clearing its kick. Read the kick first so that
        // its transition from pending kick to active worker stays visible to this check.
        !self.finish.load(SEQ)
            && !self.stop_all.load(SEQ)
            && self.split_owner.load(SEQ) == NO_OWNER
            && (0..self.count).all(|cpu| !self.kicks.flag(cpu) && !self.cells[cpu].busy.load(SEQ))
    }
}

struct WorkerGate<'s, 'a> {
    shared: &'s SharedState<'a>,
    cpu: usize,
    preserve_owner_kick: bool,
}

impl SplitLockGate for WorkerGate<'_, '_> {
    fn allows_iretq_read_pair(&self) -> bool {
        !self.preserve_owner_kick
    }

    fn acquire(&self) -> Result<(), String> {
        self.shared
            .acquire_exclusive(self.cpu, true, self.preserve_owner_kick)
    }

    fn acquire_for_descriptor(&self) -> Result<(), String> {
        self.shared
            .acquire_exclusive(self.cpu, false, self.preserve_owner_kick)
    }

    fn quiet_until_gate_released(&self) -> bool {
        self.shared.quiet_until_gate_released(self.cpu)
    }

    fn resume_after_kick(&self) -> bool {
        let sh = self.shared;
        let cpu = self.cpu;
        if sh.finish.load(SEQ) || sh.stop_all.load(SEQ) {
            return false;
        }
        let apic = &sh.lapics[cpu];
        if apic.pending_nmi() {
            return false;
        }
        let startup = apic.pending_startup();
        if startup.init || startup.sipi.is_some() {
            return false;
        }
        if !sh.kicks.cells[cpu].irq_wake.swap(false, SEQ) {
            return false;
        }
        if sh.kicks.flag(cpu) {
            sh.kicks.cells[cpu].flag.store(false, SEQ);
        }
        true
    }

    fn release(&self) {
        self.shared
            .split_release(self.cpu, self.preserve_owner_kick);
    }
}

/// What a thread has besides the shared state.
struct Worker<'s, 'a, 'e, 'b> {
    shared: &'s SharedState<'a>,
    env: &'e ThreadQuantumEnv<'b>,
    deadline_reader: Option<&'s crate::irq_source::DeadlineReader>,
    run: &'e QuantumFn<'e>,
    /// The root an NMI is delivered through for a vCPU without a CR3 of its own: the board's
    /// (the interpreter paths), or the root named for this vCPU by a host run (S6-42c); `None`
    /// when none was named (the NMI is then an error, see `deliver_pending_nmi_of`).
    page_table_root: Option<u64>,
    /// A host quantum can supply EFER independently of the modelled vCPU MSR.
    nmi_efer: Option<u64>,
    compatibility32: bool,
    cpu: usize,
    fetch_cache: Option<crate::fetch_translation_cache::FetchTranslationCache>,
}

impl Worker<'_, '_, '_, '_> {
    fn memory(&self) -> &PhysicalMemory {
        self.env.bus.physical_memory()
    }

    /// The loop of the thread of one vCPU.
    fn run(&self) {
        if self.shared.source_free && !self.env.nvme.is_empty() {
            self.run_loop::<true>();
        } else {
            self.run_loop::<false>();
        }
    }

    fn run_loop<const SERVICE_NVME: bool>(&self) {
        let sh = self.shared;
        let cpu = self.cpu;
        let cell = &sh.cells[cpu];
        let apic = sh.lapics[cpu].clone();
        let mut consecutive_faults = 0;
        let mut nvme_pending = SERVICE_NVME && cell.nvme_work.load(SEQ);
        loop {
            cell.busy.store(true, SEQ);
            if sh.barrier(cpu) {
                break;
            }
            // Clear the kick BEFORE looking at the APIC (see the module documentation).
            if let Some(byte) = &sh.kicks.cells[cpu].native_stop {
                byte.store(0, SEQ);
            }
            sh.kicks.cells[cpu].flag.store(false, SEQ);
            sh.kicks.cells[cpu].irq_wake.store(false, SEQ);
            if SERVICE_NVME && !nvme_pending && sh.remaining.load(SEQ) == 0 {
                if !sh.finish_budget::<SERVICE_NVME>() {
                    // Stay busy for the idle arbiter, but hold no vCPU or device lock while
                    // waiting for a peer to return credits or finish its device work.
                    thread::park_timeout(Duration::from_micros(200));
                }
                continue;
            }
            let mut slot = lock(&sh.vcpus[cpu]);
            let (vcpu, engine) = &mut *slot;

            // A stopped NVMe drain belongs to this worker even if the guest retired HLT.
            // Finish it before another guest boundary or an idle transition.
            if SERVICE_NVME && nvme_pending {
                let result = self.call::<SERVICE_NVME>(
                    vcpu,
                    engine,
                    &apic,
                    &mut consecutive_faults,
                    &mut nvme_pending,
                    true,
                );
                sh.publish(cpu, vcpu);
                drop(slot);
                if let Err(error) = result {
                    sh.fail(cpu, error);
                    break;
                }
                continue;
            }

            // The boundary: INIT and SIPI, then NMI (SMP_CONTRACT.md 3, 5; the order of
            // `BoardSmpHost::boundary`).
            let pending = match apic.take_startup() {
                Ok(pending) => pending,
                Err(_) => {
                    drop(slot);
                    sh.fail(
                        cpu,
                        FirmwareBoardError::Config("apply_pending_startup: INIT reset failed"),
                    );
                    break;
                }
            };
            let applied = vcpu.apply_startup(pending);
            if applied.init {
                consecutive_faults = 0;
                if let Some(engine) = engine.as_deref_mut() {
                    engine.reset(self.memory());
                }
            }
            if applied.init || applied.started {
                sh.reset_idle_frame_after_progress();
            }
            cell.init_applied.fetch_add(u64::from(applied.init), SEQ);
            cell.started.fetch_add(u64::from(applied.started), SEQ);
            if applied.started {
                let owner = sh.owner.lock();
                lock(&cell.first_sipi_ns).get_or_insert(owner.now_ns());
                lock(&cell.first_sipi_vector)
                    .get_or_insert(pending.sipi.expect("started SIPI has a vector"));
                lock(&cell.first_sipi_retired).get_or_insert(sh.accounted_retired.load(SEQ));
            }
            let efer = self.nmi_efer.unwrap_or(vcpu.guest_efer);
            let gate = WorkerGate {
                shared: sh,
                cpu,
                preserve_owner_kick: true,
            };
            let held_nmi = match deliver_pending_nmi_of(
                &apic,
                vcpu,
                self.memory(),
                self.page_table_root,
                efer,
                Some(&gate),
                self.compatibility32,
            ) {
                Ok(nmi) => {
                    cell.nmi_delivered
                        .fetch_add(u64::from(nmi == NmiBoundary::Delivered), SEQ);
                    if nmi == NmiBoundary::Delivered {
                        sh.reset_idle_frame_after_progress();
                    }
                    nmi == NmiBoundary::Held
                }
                Err(error) => {
                    sh.publish(cpu, vcpu);
                    drop(slot);
                    sh.fail(cpu, error);
                    break;
                }
            };
            sh.publish(cpu, vcpu);

            match SchedActivity::from(vcpu.activity()) {
                SchedActivity::Running => {
                    let called = match self.call::<SERVICE_NVME>(
                        vcpu,
                        engine,
                        &apic,
                        &mut consecutive_faults,
                        &mut nvme_pending,
                        held_nmi,
                    ) {
                        Ok(called) => called,
                        Err(error) => {
                            sh.publish(cpu, vcpu);
                            drop(slot);
                            sh.fail(cpu, error);
                            break;
                        }
                    };
                    sh.publish(cpu, vcpu);
                    drop(slot);
                    if !called && !sh.finish.load(SEQ) {
                        thread::park_timeout(Duration::from_micros(200));
                    }
                }
                SchedActivity::Halted => {
                    let wake = vcpu.interrupts_enabled()
                        && (apic.eligible().is_some() || self.board_wakes());
                    if wake {
                        vcpu.state.activity = Some(od_isa::CpuActivity::Running);
                        sh.reset_idle_frame_after_progress();
                        cell.wakes.fetch_add(1, SEQ);
                        sh.publish(cpu, vcpu);
                        drop(slot);
                        continue;
                    }
                    sh.publish(cpu, vcpu);
                    drop(slot);
                    sh.sleep(cpu);
                }
                SchedActivity::WaitForSipi | SchedActivity::Shutdown => {
                    drop(slot);
                    sh.sleep(cpu);
                }
            }
        }
        // The thread is leaving: nobody waits for it.
        cell.safe.store(true, SEQ);
        cell.quiet.store(true, SEQ);
        cell.busy.store(false, SEQ);
        sh.wake_controller();
        let owner = sh.split_owner.load(SEQ);
        if owner != NO_OWNER {
            sh.kicks.unpark(owner);
        }
    }

    /// Whether the board's source has a vector for the halted boot processor now.
    fn board_wakes(&self) -> bool {
        let now = self.shared.owner.lock().now_ns();
        let wake = if self.cpu == BOOT_VCPU_INDEX {
            self.shared.irq.lock().wake_ns()
        } else {
            self.shared
                .pit_ioapic_source
                .as_ref()
                .and_then(|pit| pit.wake_ns_for(self.cpu))
        };
        wake.is_some_and(|wake| wake <= now)
    }

    fn publish_parallel_deadline(&self) {
        if let Some(domain) = &self.env.parallel_time {
            let board_deadline = board_deadline(&self.shared.irq, self.deadline_reader);
            let pit_deadline = self
                .shared
                .pit_ioapic_source
                .as_ref()
                .and_then(|pit| pit.next_deadline_hint());
            let deadline = board_deadline
                .into_iter()
                .chain(pit_deadline)
                .chain(self.shared.frame_deadline())
                .min();
            self.shared.lapics[0].publish_timer_deadline(domain, deadline);
        }
    }

    /// Run the quantum and charge the clock. Return false if there was no credit to admit it.
    fn call<const SERVICE_NVME: bool>(
        &self,
        vcpu: &mut Vcpu,
        engine: &mut Option<Box<crate::turbo::TurboEngine>>,
        apic: &LocalApicHandle,
        consecutive_faults: &mut u64,
        nvme_pending: &mut bool,
        preserve_owner_kick: bool,
    ) -> Result<bool, FirmwareBoardError> {
        let sh = self.shared;
        let cpu = self.cpu;
        let cell = &sh.cells[cpu];
        let was_legacy = vcpu.legacy.is_some();
        let was_running = vcpu.activity() == od_isa::CpuActivity::Running;
        let device_only = SERVICE_NVME && *nvme_pending;
        if SERVICE_NVME {
            // Publish possible device work before admitting the guest call.
            cell.nvme_work.store(true, SEQ);
        }
        let left = if device_only { 0 } else { sh.reserve_budget() };
        if left == 0 && !device_only {
            if SERVICE_NVME {
                cell.nvme_work.store(false, SEQ);
            }
            sh.finish_budget::<SERVICE_NVME>();
            return Ok(false);
        }
        self.publish_parallel_deadline();
        let device_access_counter = self.env.bus.device_access_counter_ref();
        let accesses_before = device_access_counter.load(Ordering::Relaxed);
        let nvme_service_possible = SERVICE_NVME
            && (*nvme_pending || self.env.nvme.iter().any(crate::NvmeHandle::pending_fast));
        let gate = WorkerGate {
            shared: sh,
            cpu,
            preserve_owner_kick,
        };
        let mut stop = || sh.call_must_end(cpu);
        let mut inert = NoIrqSource;
        let pending = SERVICE_NVME.then_some(&mut *nvme_pending);
        let dispatched = if device_only {
            self.dispatch(
                vcpu,
                engine,
                apic,
                &mut inert,
                &gate,
                0,
                false,
                consecutive_faults,
                &mut stop,
                pending,
            )
        } else if cpu == BOOT_VCPU_INDEX && sh.source_free {
            // The lock of the board's source and the clock owner's lock are held for the budget
            // only: the call itself runs under none of them.
            let budget = {
                let owner = sh.owner.lock();
                let now = owner.now_ns();
                let deadline = board_deadline(&sh.irq, self.deadline_reader)
                    .into_iter()
                    .chain(sh.frame_deadline())
                    .filter(|deadline| *deadline > now)
                    .min();
                owner.step_budget(left, deadline)
            };
            let mut source = ScopedBoardSource(&sh.irq);
            self.dispatch(
                vcpu,
                engine,
                apic,
                &mut source,
                &gate,
                budget,
                budget < left,
                consecutive_faults,
                &mut stop,
                pending,
            )
        } else if cpu == BOOT_VCPU_INDEX {
            let mut source = sh.irq.lock();
            let budget = {
                let owner = sh.owner.lock();
                let now = owner.now_ns();
                let deadline = source
                    .next_deadline_ns()
                    .into_iter()
                    .chain(sh.frame_deadline())
                    .filter(|deadline| *deadline > now)
                    .min();
                owner.step_budget(left, deadline)
            };
            self.dispatch(
                vcpu,
                engine,
                apic,
                &mut **source,
                &gate,
                budget,
                budget < left,
                consecutive_faults,
                &mut stop,
                pending,
            )
        } else {
            let deadline = sh
                .pit_ioapic_source
                .as_ref()
                .and_then(|pit| pit.next_deadline_hint());
            let budget = {
                let owner = sh.owner.lock();
                let deadline = deadline
                    .into_iter()
                    .chain(sh.frame_deadline())
                    .filter(|deadline| *deadline > owner.now_ns())
                    .min();
                owner.step_budget(left, deadline)
            };
            self.dispatch(
                vcpu,
                engine,
                apic,
                &mut inert,
                &gate,
                budget,
                budget < left,
                consecutive_faults,
                &mut stop,
                pending,
            )
        };
        sh.wait_quiet_for_gate(cpu);
        let (executed, machine_stop, guest_exit, failure) = match dispatched {
            Ok((executed, reason, guest_exit)) => (executed, reason, guest_exit, None),
            Err(failure) => {
                let (executed, error) = failure.into_parts();
                if executed == Executed::default() {
                    if left != 0 {
                        sh.remaining.fetch_add(left, SEQ);
                    }
                    return Err(error);
                }
                (executed, None, false, Some(error))
            }
        };
        if executed.retired > left {
            return Err(FirmwareBoardError::Config(
                "parallel: a quantum exceeded its reserved retirement budget",
            ));
        }
        // The charge: the clock owner is the only mover of time (D7).
        let charge = (|| {
            if let (Some(clock), Some(domain), Some(timer_bound)) = (
                sh.direct_clock.as_ref(),
                self.env.parallel_time.as_deref(),
                sh.timer_bound.as_ref(),
            ) && vcpu.pending_tsc_write.is_none()
                && !was_legacy
                && sh.frame_observer.is_none()
            {
                if executed.retired != 0 {
                    clock.charge_shared(executed.retired).map_err(|_| {
                        FirmwareBoardError::Config("parallel: the clock refused the retired charge")
                    })?;
                    sh.accounted_retired.fetch_add(executed.retired, SEQ);
                    let now = clock.snapshot().now_ns();
                    domain.publish_now(now);
                    if now >= timer_bound.load(Ordering::Acquire) {
                        let mut owner = sh.owner.lock();
                        owner.account_retired(0).map_err(|_| {
                            FirmwareBoardError::Config(
                                "parallel: the clock refused the retired charge",
                            )
                        })?;
                    }
                }
                if executed.device_ns != 0 {
                    clock.charge_shared(executed.device_ns).map_err(|_| {
                        FirmwareBoardError::Config("parallel: the clock refused the device charge")
                    })?;
                    let now = clock.snapshot().now_ns();
                    domain.publish_now(now);
                    if now >= timer_bound.load(Ordering::Acquire) {
                        let mut owner = sh.owner.lock();
                        owner.account_device_ns(0).map_err(|_| {
                            FirmwareBoardError::Config(
                                "parallel: the clock refused the device charge",
                            )
                        })?;
                    }
                }
                return Ok(None);
            }
            let mut owner = sh.owner.lock();
            if executed.retired != 0 {
                owner.account_retired(executed.retired).map_err(|_| {
                    FirmwareBoardError::Config("parallel: the clock refused the retired charge")
                })?;
                sh.accounted_retired.fetch_add(executed.retired, SEQ);
            }
            if executed.device_ns != 0 {
                owner.account_device_ns(executed.device_ns).map_err(|_| {
                    FirmwareBoardError::Config("parallel: the clock refused the device charge")
                })?;
            }
            if let Some(requested) = vcpu.pending_tsc_write {
                let clock = self.env.rdtsc_clock.ok_or(FirmwareBoardError::Config(
                    "parallel: a TSC write requires the board clock",
                ))?;
                let base = if let Some(domain) = &self.env.parallel_time {
                    domain
                        .base_tsc(owner.now_ns())
                        .map_err(FirmwareBoardError::Clock)?
                } else {
                    clock.snapshot().tsc()
                };
                vcpu.guest_tsc_offset = requested.wrapping_sub(base);
                vcpu.pending_tsc_write = None;
            }
            if was_legacy && vcpu.legacy.is_none() {
                lock(&cell.first_long_mode_ns).get_or_insert(owner.now_ns());
            }
            let now = owner.now_ns();
            if executed.retired != 0 || executed.partial_rep {
                if let Some(observer) = sh.frame_observer {
                    observer.idle_sampled.store(false, SEQ);
                }
            }
            let retired = if sh.frame_observer.is_some() {
                sh.frame_retired.fetch_add(executed.retired, SEQ) + executed.retired
            } else {
                0
            };
            Ok(sh
                .frame_observer
                .filter(|_| executed.retired != 0 || executed.device_ns != 0)
                .and_then(|observer| observer.claim(now))
                .map(|ticket| (now, ticket, retired)))
        })();
        if charge.is_ok() {
            // Guest timer programming ends this quantum. Publish its new deadline
            // immediately so a peer already in a run can observe it at RDTSC.
            self.publish_parallel_deadline();
            if let Some(pit) = &sh.pit_ioapic_source {
                pit.next_deadline_ns(); // catch up at the charged time
            }
            if cpu != BOOT_VCPU_INDEX {
                sh.kick_boot_if_board_wakes();
            }
        }
        // These instructions already changed guest state even if clock accounting failed.
        cell.calls.fetch_add(1, SEQ);
        cell.retired.fetch_add(executed.retired, SEQ);
        cell.steps
            .fetch_add(executed.retired + u64::from(executed.partial_rep), SEQ);
        if was_running && vcpu.activity() == od_isa::CpuActivity::Halted {
            cell.halts.fetch_add(1, SEQ);
        }
        if let Some((now, ticket, retired)) = charge? {
            sh.emit_frame(now, ticket, retired);
        }
        let unused = left - executed.retired;
        if unused != 0 {
            sh.remaining.fetch_add(unused, SEQ);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        // A completion may target an AP even with the BSP masked. Likewise, a CQ-head write
        // must publish the new level before the guest reaches EOI. Keep a deferred sample
        // with the same device-only continuation used by an interrupted drain.
        let device_activity = device_access_counter.load(Ordering::Relaxed) != accesses_before;
        if SERVICE_NVME
            && sh.refresh_device_lines
            && machine_stop.is_none()
            && !guest_exit
            && !*nvme_pending
            && (device_activity || nvme_service_possible || sh.xhci.is_some() || sh.nic.is_some())
        {
            *nvme_pending = !sh.refresh_device_lines_until_stop(cpu);
        }
        if SERVICE_NVME && !*nvme_pending {
            cell.nvme_work.store(false, SEQ);
        }
        if let Some(reason) = machine_stop {
            sh.finish_with(ParallelFinish::GuestStop(reason));
        } else if guest_exit {
            sh.finish_with(ParallelFinish::GuestExit { cpu });
        } else if sh.remaining.load(SEQ) == 0 {
            sh.finish_budget::<SERVICE_NVME>();
        }
        Ok(true)
    }

    /// The host call for a vCPU in a legacy model or in long mode (what `BoardSmpHost::run` does):
    /// the trampoline of an application processor runs on the RAM; when its 64-bit jump has
    /// retired the rest of the budget is the long-mode quantum in the same call.
    fn dispatch(
        &self,
        vcpu: &mut Vcpu,
        engine: &mut Option<Box<crate::turbo::TurboEngine>>,
        apic: &LocalApicHandle,
        source: &mut dyn BoardIrqSource,
        gate: &WorkerGate<'_, '_>,
        budget: u64,
        deadline_cut: bool,
        consecutive_faults: &mut u64,
        stop: &mut dyn FnMut() -> bool,
        mut nvme_pending: Option<&mut bool>,
    ) -> Result<(Executed, Option<MachineStopReason>, bool), RunFailure<FirmwareBoardError>> {
        let cpu = self.cpu;
        let kicks = &self.shared.kicks;
        let count = self.shared.count;
        let kick_peer = |peer| {
            if peer < count {
                kicks.kick(peer);
            }
        };
        let mut machine_stop = None;
        let mut guest_exit = false;
        let device_only = nvme_pending.as_deref().copied() == Some(true);
        let mut quantum = |vcpu: &mut Vcpu,
                           source: &mut dyn BoardIrqSource,
                           budget: u64,
                           consecutive_faults: &mut u64,
                           stop: &mut dyn FnMut() -> bool| {
            (self.run)(QuantumCall {
                env: self.env,
                vcpu,
                engine: engine.as_deref_mut(),
                cpu,
                lapic: apic,
                source,
                gate,
                budget,
                deadline_cut,
                consecutive_faults,
                stop,
                irq_epoch: Some(&self.shared.kicks.cells[cpu].irq_epoch),
                native_stop: self.shared.kicks.cells[cpu].native_stop.as_deref(),
                kick_peer: Some(&kick_peer),
                machine_stop: &mut machine_stop,
                guest_exit: &mut guest_exit,
                fetch_cache: self.fetch_cache.as_ref(),
                nvme_pending: nvme_pending.as_deref_mut(),
            })
        };
        if device_only || vcpu.legacy.is_none() {
            let executed = quantum(vcpu, source, budget, consecutive_faults, stop)?;
            return Ok((executed, machine_stop, guest_exit));
        }
        let legacy = crate::ap_legacy_exec::run_legacy_on(
            vcpu,
            self.memory(),
            cpu,
            budget,
            stop,
            Some(gate),
        )?;
        let mut executed = legacy.executed;
        if executed.retired != 0 {
            *consecutive_faults = 0;
        }
        let left = budget.saturating_sub(executed.retired);
        if legacy.entered_long_mode && left > 0 && !self.shared.windows {
            let rest = quantum(vcpu, source, left, consecutive_faults, stop)
                .map_err(|failure| failure.with_prefix(executed))?;
            executed = executed.followed_by(rest);
        }
        Ok((executed, machine_stop, guest_exit))
    }
}

/// The controller's side of a parallel run (the caller's thread).
pub(crate) struct ParallelControl<'s, 'a> {
    shared: &'s SharedState<'a>,
    bus: &'s crate::MachineBus,
    clock: &'s VirtualClockHandle,
    active_stop: Mutex<Option<Arc<()>>>,
}

impl ParallelControl<'_, '_> {
    /// The bus of the machine (RAM by shared reference, devices behind their lock).
    pub(crate) fn bus(&self) -> &crate::MachineBus {
        self.bus
    }

    /// Whether the run is over (every thread is leaving or has left).
    pub(crate) fn is_finished(&self) -> bool {
        self.shared.finish.load(SEQ)
    }

    /// The counters of vCPU `cpu` so far (atomics: a running vCPU's are a moment old).
    pub(crate) fn cpu_report(&self, cpu: usize) -> ParallelCpuReport {
        self.shared.cells[cpu].report()
    }

    /// Retired instructions of every vCPU so far.
    pub(crate) fn retired(&self) -> Vec<u64> {
        self.shared
            .cells
            .iter()
            .map(|c| c.retired.load(SEQ))
            .collect()
    }

    /// The Local APIC of vCPU `cpu` (S6-42c: the controller of a host run posts vectors to it).
    pub(crate) fn lapic(&self, cpu: usize) -> Option<LocalApicHandle> {
        self.shared.lapics.get(cpu).cloned()
    }

    /// The number of vCPU threads of the run.
    pub(crate) fn vcpu_count(&self) -> usize {
        self.shared.cells.len()
    }

    /// The virtual time (ns).
    pub(crate) fn now_ns(&self) -> u64 {
        self.shared.owner.lock().now_ns()
    }

    /// The board's virtual clock identity, including on boards without LAPIC timers.
    pub(crate) fn clock_handle(&self) -> &VirtualClockHandle {
        self.clock
    }

    /// End the run: every thread ends at its next boundary.
    pub(crate) fn finish(&self) {
        self.shared.finish_with(ParallelFinish::Stopped);
    }

    /// Wait until the run is over or `timeout` has passed. `true` when it is over.
    pub(crate) fn wait_finished(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.shared.finish.load(SEQ) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            thread::park_timeout((deadline - now).min(Duration::from_millis(5)));
        }
    }

    /// Wait until `condition` is true or `timeout` has passed or the run is over. `true` when the
    /// condition held.
    pub(crate) fn wait_until(
        &self,
        timeout: Duration,
        mut condition: impl FnMut() -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            if self.shared.finish.load(SEQ) {
                return condition();
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            thread::park_timeout((deadline - now).min(Duration::from_micros(500)));
        }
    }

    /// Stop every vCPU (SMP_CONTRACT.md 9): set the request, kick each vCPU that has not
    /// acknowledged, wait for the acknowledgement of each until `timeout`. On success the stop
    /// stays in force until [`Self::resume`]: no vCPU starts, an IPI that arrives stays pending in
    /// its Local APIC, the clock stands. On a timeout the request is withdrawn and nothing has
    /// changed.
    pub(crate) fn stop_all(&self, timeout: Duration) -> Result<StopProof, ParallelStopError> {
        let sh = self.shared;
        if sh.finish.load(SEQ) {
            return Err(ParallelStopError::Finished);
        }
        sh.stop_all.store(true, SEQ);
        if sh.source_free {
            sh.kicks.kick_all();
        } else {
            // Interpreted workers poll STOP in their loop. An exclusive-gate waiter is already
            // parked, so wake it without publishing a guest event or waking a sleeping guest.
            for cpu in 0..sh.count {
                sh.kicks.unpark(cpu);
            }
            // The idle arbiter's real-time wait is not a vCPU: end it so that the clock owner's
            // lock the acknowledgement needs is free at once.
            sh.kicks.idle.wake.notify();
        }
        self.wait_for_stop(timeout)
    }

    /// Wait for an already published STOP request to reach every live worker.
    fn wait_for_stop(&self, timeout: Duration) -> Result<StopProof, ParallelStopError> {
        let sh = self.shared;
        let deadline = Instant::now() + timeout;
        loop {
            let unacked: Vec<usize> = (0..sh.count)
                .filter(|&cpu| !sh.cells[cpu].safe.load(SEQ))
                .collect();
            let acknowledged = if unacked.is_empty() {
                // The idle jump that may have been in progress finishes under the owner's lock
                // and takes no further step while the request stands: read the time under it.
                let now_ns = sh.owner.lock().now_ns();
                let acks = (0..sh.count).map(|cpu| sh.ack_of(cpu)).collect();
                Some((acks, now_ns))
            } else {
                None
            };
            // Exiting workers also publish safe, after publishing finish. Only a live run
            // can acknowledge STOP, so check finish after reading the flags and proof state.
            if sh.finish.load(SEQ) {
                *lock(&self.active_stop) = None;
                sh.stop_all.store(false, SEQ);
                return Err(ParallelStopError::Finished);
            }
            if let Some((acks, now_ns)) = acknowledged {
                // Repeated requests while stopped refer to the same uninterrupted stop.
                let stop_id = lock(&self.active_stop)
                    .get_or_insert_with(|| Arc::new(()))
                    .clone();
                return Ok(StopProof {
                    acks,
                    now_ns,
                    stop_id,
                });
            }
            if Instant::now() >= deadline {
                *lock(&self.active_stop) = None;
                sh.stop_all.store(false, SEQ);
                sh.release_stop();
                return Err(ParallelStopError::Timeout { unacked });
            }
            for &cpu in &unacked {
                sh.kicks.kick(cpu);
            }
            thread::park_timeout(Duration::from_micros(200));
        }
    }

    /// The explicit command that lets the guest run again after [`Self::stop_all`].
    pub(crate) fn resume(&self) {
        let sh = self.shared;
        *lock(&self.active_stop) = None;
        sh.stop_all.store(false, Ordering::Release);
        sh.release_stop();
        // If every vCPU was asleep at the stop, nobody runs the idle arbiter: do it here.
        sh.idle_check();
    }

    /// Whether a stop is in force on a live run.
    pub(crate) fn stopped(&self) -> bool {
        self.shared.stop_all.load(SEQ) && !self.is_finished()
    }

    /// Compare the proof with this controller's acknowledged STOP. The caller checks `stopped`.
    pub(crate) fn accepts_stop_proof(&self, proof: &StopProof) -> bool {
        lock(&self.active_stop)
            .as_ref()
            .is_some_and(|stop_id| Arc::ptr_eq(stop_id, &proof.stop_id))
    }

    /// Access vCPU `cpu` while the machine is stopped and publish its state after the callback.
    /// `None` when no stop is in force or the vCPU has not acknowledged it.
    pub(crate) fn with_vcpu<R>(&self, cpu: usize, f: impl FnOnce(&mut Vcpu) -> R) -> Option<R> {
        let sh = self.shared;
        if !self.stopped() || !sh.cells[cpu].safe.load(SEQ) {
            return None;
        }
        let mut guard = lock(&sh.vcpus[cpu]);
        // Check after observing safe and acquiring the slot. A worker may have published
        // its terminal safe flag while the controller was entering this access.
        if !self.stopped() {
            return None;
        }
        let (vcpu, _) = &mut *guard;
        let result = f(vcpu);
        sh.publish(cpu, vcpu);
        Some(result)
    }

    /// The activity vCPU `cpu` last published.
    pub(crate) fn activity(&self, cpu: usize) -> SchedActivity {
        decode_activity(self.shared.cells[cpu].activity.load(SEQ))
    }
}

/// Run the vCPUs of `board` on one thread each (the parallel mode), with the caller's thread as the
/// controller: `controller` runs while the vCPUs run, and when it returns the run is ended (if it
/// is not over yet) and every thread is joined before this function returns. The board is put in
/// [`ExecutionMode::Parallel`] for the run (ordinary RAM accesses `SeqCst`, host fences for the
/// guest fences) and back to the mode it had when the run is over.
///
/// `run` is the quantum of a vCPU (the caller's CPL0 set); it is called by every thread. A vCPU
/// that is not `Running` is not run: the boot processor starts `Running` as the loader left it and
/// the others wait for SIPI. With NVMe, scope the board-source lock to individual operations so
/// a worker can service the controller without holding it.
pub(crate) fn run_threads<R>(
    board: &mut LoadedFirmwareBoard,
    config: ParallelConfig,
    run: &QuantumFn<'_>,
    controller: impl FnOnce(&ParallelControl<'_, '_>) -> R,
) -> Result<(ParallelReport, R), FirmwareBoardError> {
    let source_free = board.nvme().is_some();
    run_threads_with(board, config, source_free, run, None, controller)
}

/// [`run_threads`] with `source_free`: the host quantum receives a board source adapter that locks
/// each source operation for its duration (A7 of S6-40).
pub(crate) fn run_threads_with<R>(
    board: &mut LoadedFirmwareBoard,
    config: ParallelConfig,
    source_free: bool,
    run: &QuantumFn<'_>,
    on_thread_exit: Option<&ThreadExitFn<'_>>,
    controller: impl FnOnce(&ParallelControl<'_, '_>) -> R,
) -> Result<(ParallelReport, R), FirmwareBoardError> {
    run_threads_rooted(
        board,
        config,
        run,
        on_thread_exit,
        ThreadRunOptions {
            source_free,
            windows: false,
            nmi_paging: NmiPaging::Board,
            discard_startup_port_ticks: true,
            fetch_cache: false,
            frame_observer: None,
            #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
            nvme_scalar: false,
        },
        controller,
    )
}

/// NMI translation inputs for interpreter and host quanta. CR3 in the vCPU
/// state takes precedence over the fallback root.
pub(crate) enum NmiPaging<'a> {
    Board,
    Roots(&'a [Option<u64>]),
    Host(&'a [Option<HostNmiPaging>]),
}

pub(crate) struct ThreadRunOptions<'a> {
    pub(crate) source_free: bool,
    pub(crate) windows: bool,
    pub(crate) nmi_paging: NmiPaging<'a>,
    pub(crate) discard_startup_port_ticks: bool,
    pub(crate) fetch_cache: bool,
    pub(crate) frame_observer: Option<&'a ParallelFrameObserver<'a>>,
    #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
    pub(crate) nvme_scalar: bool,
}

/// Paging inputs shared by a host quantum and NMI delivery on its vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostNmiPaging {
    pub root: u64,
    pub efer: u64,
}

/// [`run_threads_with`] with explicit NMI translation inputs for host quanta.
pub(crate) fn run_threads_rooted<R>(
    board: &mut LoadedFirmwareBoard,
    config: ParallelConfig,
    run: &QuantumFn<'_>,
    on_thread_exit: Option<&ThreadExitFn<'_>>,
    options: ThreadRunOptions<'_>,
    controller: impl FnOnce(&ParallelControl<'_, '_>) -> R,
) -> Result<(ParallelReport, R), FirmwareBoardError> {
    if config.quantum == 0 {
        return Err(FirmwareBoardError::Config("parallel run: quantum 0"));
    }
    let previous_mode = board.execution_mode();
    board.set_execution_mode(ExecutionMode::Parallel);
    let outcome = run_threads_inner(board, config, run, on_thread_exit, options, controller);
    board.set_execution_mode(previous_mode);
    outcome
}

fn run_threads_inner<R>(
    board: &mut LoadedFirmwareBoard,
    config: ParallelConfig,
    run: &QuantumFn<'_>,
    on_thread_exit: Option<&ThreadExitFn<'_>>,
    options: ThreadRunOptions<'_>,
    controller: impl FnOnce(&ParallelControl<'_, '_>) -> R,
) -> Result<(ParallelReport, R), FirmwareBoardError> {
    let ThreadRunOptions {
        source_free,
        windows,
        nmi_paging,
        discard_startup_port_ticks,
        fetch_cache,
        frame_observer,
        #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
        nvme_scalar,
    } = options;
    let vcpu_qos = if windows {
        parse_vcpu_qos(std::env::var_os("OD_WINDOWS_VCPU_QOS").as_deref())?
    } else {
        VcpuQos::Default
    };
    let frame_display = board.display();
    let (idle_pacing, idle_poll, host_wake) = (
        board.idle_pacing(),
        board.idle_poll_interval(),
        board.host_wake(),
    );
    let parts = if windows {
        board.windows_thread_parts()?
    } else {
        board.thread_parts()?
    };
    let ThreadParts {
        bus,
        vcpus,
        turbo,
        lapic,
        uart,
        acpi_pm,
        pit,
        pit_ioapic_source,
        nvme,
        xhci,
        nic,
        uart_irq_source,
        uart_ioapic_source,
        irq_source,
        owner,
        clock,
        rdtsc_clock,
        rdrand_source,
        tpm,
        com1,
        page_table_root,
        cr0_journal: _,
    } = parts;
    let count = vcpus.len();
    let lapics: Vec<LocalApicHandle> = (0..count)
        .map(|cpu| {
            lapic.for_cpu(cpu).ok_or(FirmwareBoardError::Config(
                "parallel run: a vCPU without a Local APIC",
            ))
        })
        .collect::<Result<_, _>>()?;
    let native_stops = (source_free || turbo.iter().any(Option::is_some)).then(|| {
        (0..count)
            .map(|cpu| bus.physical_memory().code_watch_stop_cell(cpu))
            .collect()
    });
    let kicks = Arc::new(Kicks::new(native_stops, count).with_idle(IdleHost {
        pacing: idle_pacing,
        poll: idle_poll,
        wake: host_wake,
        acpi_pm: acpi_pm.clone(),
    }));
    let com1 = Mutex::new(com1);
    let parallel_time = (windows && count > 1).then(|| owner.enable_parallel_time());
    if let Some(tpm) = &tpm {
        tpm.set_parallel_time(parallel_time.clone());
    }
    if let Some(domain) = &parallel_time {
        domain.publish_deadline(
            owner.nearest_deadline(
                irq_source
                    .next_deadline_ns()
                    .into_iter()
                    .chain(frame_observer.and_then(ParallelFrameObserver::deadline))
                    .min(),
            ),
        );
    }
    // One independent reader is shared by the scoped workers; the board source remains owned.
    let deadline_reader = select_deadline_reader(irq_source, source_free, parallel_time.is_some());
    let env = ThreadQuantumEnv {
        bus,
        uart,
        acpi_pm,
        pit,
        pit_ioapic_source: pit_ioapic_source.clone(),
        stop_on_pit_write: pit_ioapic_source.is_some(),
        nvme,
        xhci,
        nic,
        #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
        nvme_scalar,
        uart_irq_source,
        uart_ioapic_source,
        rdtsc_clock,
        rdrand_source,
        parallel_time,
        com1: &com1,
        uart_pump_active: std::sync::atomic::AtomicBool::new(false),
    };
    let startup_stop = env.machine_stop_request();
    if discard_startup_port_ticks && startup_stop.is_none() {
        // The interpreter ignores prior port reads. Once workers are active a
        // pending tick may belong to any vCPU and must be accounted for.
        env.take_device_ticks();
    }
    let timer_bound = owner.timer_deadline_bound();
    let direct_clock = rdtsc_clock.filter(|clock_ref| *clock_ref == clock).cloned();
    let shared = SharedState {
        count,
        config,
        source_free,
        windows,
        refresh_device_lines: irq_source.needs_device_line_refresh(),
        frame_observer,
        frame_retired: AtomicU64::new(0),
        frame_bus: bus,
        frame_display,
        xhci: env.xhci.clone(),
        nic: env.nic.clone(),
        kicks: Arc::clone(&kicks),
        cells: vcpus.iter().map(Cell::new).collect(),
        stop_all: AtomicBool::new(false),
        finish: AtomicBool::new(false),
        reason: Mutex::new(None),
        split_owner: AtomicUsize::new(NO_OWNER),
        last_descriptor_request: AtomicUsize::new(NO_OWNER),
        active_descriptor_requests: AtomicUsize::new(0),
        controller: OnceLock::new(),
        owner: SpinMutex::new(owner),
        direct_clock,
        timer_bound,
        accounted_retired: AtomicU64::new(0),
        irq: SpinMutex::new(irq_source),
        pit_ioapic_source,
        remaining: AtomicU64::new(config.budget),
        idle_ns: AtomicU64::new(0),
        idle_jumps: AtomicU64::new(0),
        idle_heals: AtomicU64::new(0),
        started: AtomicUsize::new(0),
        exited: AtomicUsize::new(0),
        lapics: lapics.clone(),
        vcpus: vcpus
            .iter_mut()
            .zip(turbo.iter_mut())
            .map(|(vcpu, engine)| Mutex::new((vcpu, engine)))
            .collect(),
    };
    // A terminal request on the assembled board takes precedence over the initial scheduler
    // activity, budget, and work queued by the storage controller.
    if let Some(reason) = startup_stop {
        shared.finish_with(ParallelFinish::GuestStop(reason));
    } else if source_free
        && env
            .nvme
            .iter()
            .any(crate::NvmeHandle::doorbell_pending_or_contended)
    {
        // Reserve the carried-in doorbell for the BSP before any peer can finish the run.
        shared.cells[BOOT_VCPU_INDEX].nvme_work.store(true, SEQ);
    }
    {
        let sink_kicks = Arc::clone(&kicks);
        lapics[0].set_wake_sink(Some(Arc::new(move |cpu| sink_kicks.kick_irq(cpu))));
    }
    if let Some(domain) = &env.parallel_time {
        let domain = Arc::clone(domain);
        let sink_kicks = Arc::clone(&kicks);
        let quantum_ns = config.quantum;
        lapics[0].set_timer_deadline_sink(Some(Arc::new(move |deadline| {
            let lowered = domain.publish_earlier_deadline(deadline);
            let horizon = domain.now_ns().saturating_add(quantum_ns);
            if lowered && deadline <= horizon {
                sink_kicks.kick_all();
            }
        })));
    }
    let _ = shared.controller.set(thread::current());
    let result = thread::scope(|scope| {
        for cpu in 0..count {
            let (page_table_root, nmi_efer) = match nmi_paging {
                NmiPaging::Board => (Some(page_table_root), None),
                NmiPaging::Roots(roots) => (roots.get(cpu).copied().flatten(), None),
                NmiPaging::Host(configs) => configs
                    .get(cpu)
                    .copied()
                    .flatten()
                    .map_or((None, None), |paging| {
                        (Some(paging.root), Some(paging.efer))
                    }),
            };
            let shared = &shared;
            let env = &env;
            let deadline_reader = deadline_reader.as_ref();
            thread::Builder::new()
                .name(format!("od-vcpu-{cpu}"))
                .spawn_scoped(scope, move || {
                    let _ = shared.kicks.cells[cpu].thread.set(thread::current());
                    shared.started.fetch_add(1, SEQ);
                    #[cfg(test)]
                    let injected_qos_error = shared.config.qos_error;
                    #[cfg(not(test))]
                    let injected_qos_error: Option<i32> = None;
                    let qos_error = if let Some(error) = injected_qos_error {
                        error
                    } else if vcpu_qos == VcpuQos::UserInteractive {
                        let error = set_vcpu_qos();
                        eprintln!("od-vcpu-{cpu}: user-interactive QoS result={error}");
                        error
                    } else {
                        0
                    };
                    let failed = if qos_error != 0 {
                        shared.fail(cpu, FirmwareBoardError::Config("setting vCPU QoS failed"));
                        true
                    } else if catch_unwind(AssertUnwindSafe(|| {
                        use crate::fetch_translation_cache::{
                            FetchCacheInvalidation, FetchTranslationCache,
                        };
                        Worker {
                            shared,
                            env,
                            deadline_reader,
                            run,
                            page_table_root,
                            nmi_efer,
                            compatibility32: windows
                                && crate::UnifiedGuest::Windows.compatibility32(),
                            cpu,
                            fetch_cache: fetch_cache.then(|| {
                                FetchTranslationCache::persistent(
                                    FetchCacheInvalidation::WriteWatch,
                                )
                                .with_insert_generations()
                            }),
                        }
                        .run();
                    }))
                    .is_err()
                    {
                        shared.finish_with(ParallelFinish::Panicked { cpu });
                        true
                    } else {
                        false
                    };
                    if failed {
                        let cell = &shared.cells[cpu];
                        cell.safe.store(true, SEQ);
                        cell.quiet.store(true, SEQ);
                        cell.busy.store(false, SEQ);
                        shared.wake_controller();
                    }
                    // The thread's own state is released here, on the thread (M1 of S6-42b).
                    if let Some(on_exit) = on_thread_exit {
                        let _ = catch_unwind(AssertUnwindSafe(|| on_exit(cpu)));
                    }
                    shared.exited.fetch_add(1, SEQ);
                })
                .expect("a thread of the parallel run starts");
        }
        let control = ParallelControl {
            shared: &shared,
            bus,
            clock,
            active_stop: Mutex::new(None),
        };
        let value = catch_unwind(AssertUnwindSafe(|| controller(&control)));
        // The run ends when the controller is done (the first reason stays if there is one).
        shared.finish_with(ParallelFinish::Stopped);
        value
    });
    if let Some(tpm) = &tpm {
        tpm.set_parallel_time(None);
    }
    lapics[0].set_timer_deadline_sink(None);
    lapics[0].set_wake_sink(None);
    let finished = lock(&shared.reason)
        .take()
        .unwrap_or(ParallelFinish::Stopped);
    let report = ParallelReport {
        quantum: shared.config.quantum,
        finished,
        cpus: shared.cells.iter().map(Cell::report).collect(),
        idle_ns: shared.idle_ns.load(SEQ),
        idle_jumps: shared.idle_jumps.load(SEQ),
        idle_heals: shared.idle_heals.load(SEQ),
        threads_started: shared.started.load(SEQ),
        threads_exited: shared.exited.load(SEQ),
    };
    match result {
        Ok(value) => Ok((report, value)),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[cfg(any(test, feature = "s8-20-nvme-fixture"))]
pub(crate) mod s8_20_fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware_board::vcpu_quantum::{fixture::*, run_vcpu_set_quantum_shared};
    use crate::{GuestPhysicalAddress, LOCAL_APIC_MMIO_BASE};
    use od_isa::{CpuActivity, Register};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn owned_reader_bypasses_source_lock_and_tracks_real_pit() {
        use crate::nvme::irq_source::NvmeIoapicIrqSource;
        use crate::pit_ioapic_irq_source::PitIoapicIrqSource;
        use crate::uart_ioapic_irq_source::UartIoapicIrqSource;
        use crate::{
            AccessWidth, BusDevice, DeviceAccess, IoApic, IoSpace, LocalApic, NvmeConfig,
            NvmeDevice, Pit8254Devices, Uart16550PollingTx, VirtualClockHandle,
        };
        let clock = VirtualClockHandle::new(1_000_000_000).unwrap();
        let mut pit = Pit8254Devices::new(clock.clone());
        let lapic = LocalApic::new().handle();
        let io = IoApic::new(lapic.clone()).handle();
        let pit_source =
            PitIoapicIrqSource::new(pit.handle.clone(), io.clone(), lapic.clone(), clock);
        let (_, uart) = Uart16550PollingTx::new_with_handle();
        let tail = UartIoapicIrqSource::new(pit_source.clone(), uart, io.clone());
        let (_, nvme, _) = NvmeDevice::new_pci(NvmeConfig::default(), lapic).unwrap();
        let mut chain = NvmeIoapicIrqSource::new(Box::new(tail), nvme, io);
        let reader = select_deadline_reader(&chain, true, true).expect("certified chain");
        let source: &mut dyn BoardIrqSource = &mut chain;
        let locked = SpinMutex::new(source);
        let query = || {
            std::thread::scope(|scope| {
                let guard = locked.lock();
                let (tx, rx) = std::sync::mpsc::channel();
                let irq = &locked;
                let reader = &reader;
                let worker = scope.spawn(move || {
                    let _ = tx.send(board_deadline(irq, Some(reader)));
                });
                let result = rx.recv_timeout(Duration::from_secs(5));
                drop(guard);
                let joined = worker.join();
                let result = result.expect("owned reader waited for the source mutex");
                joined.unwrap();
                result
            })
        };
        assert_eq!(query(), None);
        let pio = |offset| DeviceAccess {
            space: IoSpace::Pio,
            offset,
            width: AccessWidth::Byte,
        };
        pit.pit.write(pio(3), 0x34).unwrap();
        pit.pit.write(pio(0), 10).unwrap();
        pit.pit.write(pio(0), 0).unwrap();
        let deadline = (10u64 * 1_000_000_000).div_ceil(1_193_182);
        assert_eq!(query(), Some(deadline));
        assert_eq!(pit_source.next_deadline_ns(), Some(deadline));
        assert_eq!(board_deadline(&locked, None), Some(deadline));
    }

    #[test]
    fn deadline_reader_selection_and_fallback_do_not_confuse_none() {
        struct Source {
            offered: Arc<AtomicUsize>,
            locked_calls: Arc<AtomicUsize>,
            reader_calls: Arc<AtomicUsize>,
            opted: bool,
        }
        impl BoardIrqSource for Source {
            fn pending_vector(&self) -> Option<u8> {
                None
            }
            fn acknowledge(&mut self, _: u8) {}
            fn next_deadline_ns(&self) -> Option<u64> {
                self.locked_calls.fetch_add(1, Ordering::Relaxed);
                Some(17)
            }
            fn deadline_reader(&self) -> Option<crate::irq_source::DeadlineReader> {
                self.offered.fetch_add(1, Ordering::Relaxed);
                if !self.opted {
                    return None;
                }
                let calls = self.reader_calls.clone();
                Some(Box::new(move || {
                    calls.fetch_add(1, Ordering::Relaxed);
                    None
                }))
            }
        }
        let offered = Arc::new(AtomicUsize::new(0));
        let locked_calls = Arc::new(AtomicUsize::new(0));
        let reader_calls = Arc::new(AtomicUsize::new(0));
        let mut source = Source {
            offered: offered.clone(),
            locked_calls: locked_calls.clone(),
            reader_calls: reader_calls.clone(),
            opted: true,
        };
        assert!(select_deadline_reader(&source, false, false).is_none());
        assert!(select_deadline_reader(&source, true, false).is_none());
        assert!(select_deadline_reader(&source, false, true).is_none());
        assert_eq!(offered.load(Ordering::Relaxed), 0);
        let reader = select_deadline_reader(&source, true, true).unwrap();
        assert_eq!(offered.load(Ordering::Relaxed), 1);
        let locked = SpinMutex::new(&mut source as &mut dyn BoardIrqSource);
        // A broken implementation can wait for the held lock; release it before asserting.
        std::thread::scope(|scope| {
            let guard = locked.lock();
            let (send, recv) = std::sync::mpsc::sync_channel(1);
            let irq = &locked;
            let reader = &reader;
            scope.spawn(move || {
                let _ = send.send(board_deadline(irq, Some(reader)));
            });
            let result = recv.recv_timeout(Duration::from_secs(2));
            drop(guard);
            assert_eq!(result.unwrap(), None);
        });
        assert_eq!(reader_calls.load(Ordering::Relaxed), 1);
        assert_eq!(locked_calls.load(Ordering::Relaxed), 0);
        assert_eq!(board_deadline(&locked, None), Some(17));
        assert_eq!(locked_calls.load(Ordering::Relaxed), 1);
        let none = NoIrqSource;
        assert!(select_deadline_reader(&none, true, true).is_none());
    }

    /// The quantum of the fixture guests on a vCPU thread: the CPL0 set of the S6-16d tests.
    fn fixture_quantum(
        call: QuantumCall<'_, '_>,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        with_set(|set| fixture_quantum_with_set(call, set))
    }

    fn fixture_quantum_with_set(
        call: QuantumCall<'_, '_>,
        set: &od_isa::execute::Cpl0ProfileSet<'_>,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        run_vcpu_set_quantum_shared(
            call.env,
            call.vcpu,
            call.cpu,
            call.lapic,
            call.source,
            Some(call.gate),
            call.budget,
            call.stop,
            set,
            call.consecutive_faults,
            call.machine_stop,
            call.nvme_pending,
        )
    }

    const NVME_IDENTIFY_CQ: u64 = 0x30_1000;
    const NVME_IDENTIFY_BUFFER: u64 = 0x30_2000;
    const NVME_IDENTIFY_CID: u32 = 0x51;

    #[test]
    fn test_only_two_nvme_board_supplies_both_controllers_to_threads() {
        let first = crate::NvmeConfig::default();
        let mut second = first.clone();
        second.serial[0] = b'X';
        second.subsystem_uuid[0] ^= 1;
        second.namespace_uuid[0] ^= 1;
        let mut board = crate::firmware_board::test_parallel_two_nvme_board([first, second])
            .expect("test board assembles");
        board.set_execution_mode(ExecutionMode::Parallel);
        let parts = board.thread_parts().expect("test board splits");
        assert_eq!(parts.vcpus.len(), 2);
        assert_eq!(parts.nvme.len(), 2);
    }

    #[test]
    fn parallel_two_board_controllers_complete_independent_io_before_guest_loads() {
        parallel_two_board_controllers_io(false);
        parallel_two_board_controllers_io(true);
    }

    fn two_nvme_memory_trial(scalar: bool, commands: u32) -> std::time::Duration {
        let backends = std::array::from_fn(|i| {
            let data: Vec<u8> = (0..commands as usize * 4096)
                .map(|n| {
                    let offset = n % 4096;
                    if offset < 4 {
                        (((n / 4096) as u32 >> (offset * 8)) as u8) ^ (i as u8 * 71)
                    } else {
                        ((n * 17 + (n / 4096) * 31 + i * 71) & 255) as u8
                    }
                })
                .collect();
            Box::new(crate::nvme::InMemoryBackend::from_bytes(data).unwrap())
                as Box<dyn crate::NvmeBackend + Send>
        });
        super::s8_20_fixture::two_nvme_trial(scalar, commands, backends, [false; 2])
    }

    #[test]
    fn two_nvme_memory_ab_correctness() {
        two_nvme_memory_trial(false, 8);
        two_nvme_memory_trial(true, 8);
        two_nvme_memory_trial(false, 256);
        two_nvme_memory_trial(true, 256);
    }

    #[test]
    #[ignore = "large workload correctness check"]
    fn two_nvme_memory_long_correctness() {
        two_nvme_memory_trial(false, 4096);
        two_nvme_memory_trial(true, 4096);
    }

    #[test]
    #[ignore = "release benchmark requires actual process UID 501 and nice -5"]
    fn two_nvme_memory_ab_benchmark() {
        assert!(!cfg!(debug_assertions), "release build required");
        let pid = std::process::id();
        let output = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "uid=", "-o", "nice="])
            .output()
            .expect("ps must inspect the benchmark process");
        assert!(output.status.success());
        let fields = String::from_utf8(output.stdout).unwrap();
        let values: Vec<i32> = fields
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        assert_eq!(
            values,
            [501, -5],
            "benchmark PID {pid} must have UID 501 and NI -5"
        );
        println!(
            "pid={pid} uid=501 nice=-5; preliminary sample, memory-only, two controllers, 4096 4KiB reads each"
        );
        for scalar in [false, true] {
            two_nvme_memory_trial(scalar, 4096);
        }
        for pair in 0..7 {
            let order = if pair % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            for scalar in order {
                let elapsed = two_nvme_memory_trial(scalar, 4096);
                println!(
                    "pair={pair} variant={} elapsed_ns={} correctness=pass",
                    if scalar { "B" } else { "A" },
                    elapsed.as_nanos()
                );
            }
        }
    }

    fn parallel_two_board_controllers_io(stop_before_dma: bool) {
        use crate::{AccessWidth, NvmeConfig, PCI_ECAM_DESCRIPTOR};

        let first = NvmeConfig::default();
        let mut second = first.clone();
        second.serial[0] = b'X';
        second.subsystem_uuid[0] ^= 1;
        second.namespace_uuid[0] ^= 1;
        let mut board =
            crate::firmware_board::test_parallel_two_nvme_board([first, second]).unwrap();
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        patch(&mut board, cr3 + 0x2000 + 8, &0x20_0083u64.to_le_bytes());
        const PT_NVME: u64 = TABLES_0 + 0x5000;
        let mut expected = Vec::new();
        for (i, slot) in [4u64, 8].into_iter().enumerate() {
            let cfg = PCI_ECAM_DESCRIPTOR.base + (slot << 15);
            let phys = GuestPhysicalAddress::new;
            let low = board
                .bus_mut()
                .read_physical(phys(cfg + 0x10), AccessWidth::Dword)
                .unwrap();
            let high = board
                .bus_mut()
                .read_physical(phys(cfg + 0x14), AccessWidth::Dword)
                .unwrap();
            let bar = (high << 32) | (low & !0xf);
            patch(
                &mut board,
                TABLES_0 + 0x3000 + ((bar >> 21) & 0x1ff) * 8,
                &(PT_NVME | 0x63).to_le_bytes(),
            );
            patch(
                &mut board,
                PT_NVME + (((bar + 0x1000) >> 12) & 0x1ff) * 8,
                &((bar + 0x1000) | 0x73).to_le_bytes(),
            );
            let asq = 0x30_0000 + i as u64 * 0x1_0000;
            let acq = asq + 0x1000;
            let io_sq = asq + 0x2000;
            let io_cq = asq + 0x3000;
            let data = asq + 0x4000;
            let sector = vec![0x31 + i as u8; 512];
            board
                .nvme_at(i)
                .unwrap()
                .attach_backend(Box::new(
                    crate::nvme::InMemoryBackend::from_bytes(sector.clone()).unwrap(),
                ))
                .unwrap();
            expected.push(sector);
            for (addr, width, value) in [
                (cfg + 4, AccessWidth::Word, 6),
                (bar + 0x24, AccessWidth::Dword, 0x000f_000f),
                (bar + 0x28, AccessWidth::Qword, asq),
                (bar + 0x30, AccessWidth::Qword, acq),
                (bar + 0x14, AccessWidth::Dword, 0x0046_0001),
            ] {
                board
                    .bus_mut()
                    .write_physical(phys(addr), width, value, |_| {})
                    .unwrap();
            }
            for (at, opcode, cid, nsid, prp, cdw10, cdw11) in [
                (asq, 0x05, 0x20u16, 0u32, io_cq, 0x0003_0001u32, 1u32),
                (asq + 64, 0x01, 0x30, 0, io_sq, 0x0003_0001, 0x0001_0001),
                (io_sq, 0x02, 0x40, 1, data, 0, 0),
            ] {
                let mut command = [0u8; 64];
                command[0] = opcode;
                command[2..4].copy_from_slice(&cid.to_le_bytes());
                command[4..8].copy_from_slice(&nsid.to_le_bytes());
                command[24..32].copy_from_slice(&prp.to_le_bytes());
                command[40..44].copy_from_slice(&cdw10.to_le_bytes());
                command[44..48].copy_from_slice(&cdw11.to_le_bytes());
                patch(&mut board, at, &command);
            }
            let code = [
                mov_eax(2),
                mov_ebx((bar + 0x1000) as u32),
                vec![0x89, 0x03],
                mov_eax(1),
                mov_ebx((bar + 0x1008) as u32),
                vec![0x89, 0x03],
                mov_ebx((io_cq + 12) as u32),
                vec![0x8b, 0x03],
                mov_ebx(data as u32),
                vec![0x8b, 0x13, 0xf4],
            ]
            .concat();
            let (code_at, stack) = if i == 0 {
                (CODE_0, STACK_0)
            } else {
                (CODE_1, STACK_1)
            };
            patch(&mut board, code_at, &code);
            let mut state = long_state(code_at, stack, cr3, false);
            if stop_before_dma && i == 1 {
                state.activity = Some(CpuActivity::Halted);
                state.rflags &= !u64::from(od_isa::real_mode_exec::EFLAGS_IF);
            }
            install(&mut board, i, state, 0xd01);
        }
        let (report, ()) = if stop_before_dma {
            let first = board.nvme_at(0).unwrap();
            let (notify, observed) = std::sync::mpsc::sync_channel(1);
            let notified = AtomicBool::new(false);
            let quantum = |call: QuantumCall<'_, '_>| {
                let stop = call.stop;
                let mut poll = || {
                    if first.doorbell_pending() && !notified.swap(true, SEQ) {
                        notify.send(()).unwrap();
                        let deadline = Instant::now() + WAIT;
                        while !stop() {
                            assert!(Instant::now() < deadline);
                            thread::yield_now();
                        }
                        return true;
                    }
                    stop()
                };
                with_set(|set| {
                    run_vcpu_set_quantum_shared(
                        call.env,
                        call.vcpu,
                        call.cpu,
                        call.lapic,
                        call.source,
                        Some(call.gate),
                        call.budget,
                        &mut poll,
                        set,
                        call.consecutive_faults,
                        call.machine_stop,
                        call.nvme_pending,
                    )
                })
            };
            run_threads(&mut board, config(64, 128), &quantum, |control| {
                observed.recv_timeout(WAIT).unwrap();
                control.stop_all(WAIT).unwrap();
                assert!(first.doorbell_pending());
                assert_eq!(cell(control, 0x30_1000 + 12), 0);
                control
                    .with_vcpu(1, |vcpu| vcpu.state.activity = Some(CpuActivity::Running))
                    .unwrap();
                control.resume();
                assert!(control.wait_finished(WAIT));
            })
            .unwrap()
        } else {
            run(&mut board, config(64, 128), |control| {
                assert!(control.wait_finished(WAIT))
            })
        };
        assert_joined(&report, 2);
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        for (i, sector) in expected.iter().enumerate() {
            let asq = 0x30_0000 + i as u64 * 0x1_0000;
            assert_eq!(dword(&mut board, asq + 0x1000 + 16 + 12), 0x0001_0030);
            assert_eq!(dword(&mut board, asq + 0x3000 + 12), 0x0001_0040);
            assert_eq!(read(&mut board, asq + 0x4000, 512), *sector);
            assert_eq!(
                board.vcpu(i).unwrap().state.gpr[Register::Rax as usize],
                0x0001_0040
            );
            assert_eq!(
                board.vcpu(i).unwrap().state.gpr[Register::Rdx as usize],
                u64::from(u32::from_le_bytes(sector[..4].try_into().unwrap()))
            );
            assert!(!board.nvme_at(i).unwrap().doorbell_pending());
        }
    }

    fn nvme_identify_board() -> (LoadedFirmwareBoard, u64, u64) {
        nvme_identify_board_with_vcpus(2)
    }

    fn nvme_identify_board_with_vcpus(count: usize) -> (LoadedFirmwareBoard, u64, u64) {
        use crate::{AccessWidth, NvmeConfig, PCI_ECAM_DESCRIPTOR, host_parallel_board_with_nvme};

        const ASQ: u64 = 0x30_0000;
        const PT_NVME: u64 = TABLES_0 + 0x5000;
        const PCI_FUNCTION: u64 = PCI_ECAM_DESCRIPTOR.base + (4 << 15);

        let mut board = host_parallel_board_with_nvme(count, NvmeConfig::default()).unwrap();
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        // The first bank is identity mapped. Map the second 2 MiB for the DMA buffer.
        patch(&mut board, cr3 + 0x2000 + 8, &0x20_0083u64.to_le_bytes());
        let bus = board.bus_mut();
        let bar_low = bus
            .read_physical(
                GuestPhysicalAddress::new(PCI_FUNCTION + 0x10),
                AccessWidth::Dword,
            )
            .unwrap();
        let bar_high = bus
            .read_physical(
                GuestPhysicalAddress::new(PCI_FUNCTION + 0x14),
                AccessWidth::Dword,
            )
            .unwrap();
        let bar = (bar_high << 32) | (bar_low & !0xF);
        for (address, width, value) in [
            (PCI_FUNCTION + 4, AccessWidth::Word, 6),
            (bar + 0x24, AccessWidth::Dword, 0x000F_000F),
            (bar + 0x28, AccessWidth::Qword, ASQ),
            (bar + 0x30, AccessWidth::Qword, NVME_IDENTIFY_CQ),
            (bar + 0x14, AccessWidth::Dword, 0x0046_0001),
        ] {
            bus.write_physical(GuestPhysicalAddress::new(address), width, value, |_| {})
                .unwrap();
        }
        let nvme = board.nvme().unwrap();
        assert!(nvme.is_ready());
        let doorbell = bar + 0x1000;
        patch(
            &mut board,
            TABLES_0 + 0x3000 + ((doorbell >> 21) & 0x1ff) * 8,
            &(PT_NVME | 0x63).to_le_bytes(),
        );
        patch(
            &mut board,
            PT_NVME + ((doorbell >> 12) & 0x1ff) * 8,
            &(doorbell | 0x73).to_le_bytes(),
        );
        let mut identify = [0; 64];
        identify[..4].copy_from_slice(&((NVME_IDENTIFY_CID << 16) | 0x06).to_le_bytes());
        identify[24..32].copy_from_slice(&NVME_IDENTIFY_BUFFER.to_le_bytes());
        identify[40..44].copy_from_slice(&1u32.to_le_bytes());
        patch(&mut board, ASQ, &identify);

        (board, doorbell, cr3)
    }

    #[test]
    fn four_vcpu_large_quantum_ap_nvme_dma_completes_before_following_load() {
        let (mut board, doorbell, cr3) = nvme_identify_board_with_vcpus(4);
        let code = [
            mov_eax(1),
            mov_ebx(u32::try_from(doorbell).unwrap()),
            vec![0x89, 0x03],
            mov_ebx((NVME_IDENTIFY_BUFFER + 4) as u32),
            vec![0x8b, 0x03, 0xf4],
        ]
        .concat();
        patch(&mut board, CODE_1, &code);
        for cpu in 0..4 {
            let mut state = long_state(CODE_1, STACK_1 + cpu as u64 * 0x1000, cr3, false);
            if cpu != 1 {
                state.activity = Some(CpuActivity::Halted);
                state.rflags = 2;
            }
            install(&mut board, cpu, state, 0xd01);
        }
        let (report, ()) = run_threads(
            &mut board,
            config(65_536, 64),
            &fixture_quantum,
            |control| {
                assert!(control.wait_finished(WAIT));
            },
        )
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_joined(&report, 4);
        assert_eq!(
            dword(&mut board, NVME_IDENTIFY_CQ + 12),
            NVME_IDENTIFY_CID | (1 << 16)
        );
        assert_eq!(read(&mut board, NVME_IDENTIFY_BUFFER + 4, 8), b"OD-NVME-");
        assert_eq!(
            board.vcpu(1).unwrap().state.gpr[Register::Rax as usize],
            u64::from(u32::from_le_bytes(*b"OD-N"))
        );
        assert!(!board.nvme().unwrap().doorbell_pending());
    }

    #[test]
    fn parallel_nvme_drain_services_each_controller_and_preserves_stop() {
        use crate::{AccessWidth, BusDevice, DeviceAccess, IoSpace, NvmeConfig, NvmeDevice};
        let (mut board, first_doorbell, _) = nvme_identify_board();
        let first = board.nvme().unwrap();
        let (mut device, second) = NvmeDevice::new_with_handle(NvmeConfig::default()).unwrap();
        let access = |offset, width| DeviceAccess {
            space: IoSpace::Mmio,
            offset,
            width,
        };
        const ASQ2: u64 = 0x31_0000;
        const ACQ2: u64 = 0x31_1000;
        const BUF2: u64 = 0x31_2000;
        for (offset, width, value) in [
            (0x24, AccessWidth::Dword, 0x000f_000f),
            (0x28, AccessWidth::Qword, ASQ2),
            (0x30, AccessWidth::Qword, ACQ2),
            (0x14, AccessWidth::Dword, 0x0046_0001),
        ] {
            device.write(access(offset, width), value).unwrap();
        }
        let mut identify = [0u8; 64];
        identify[..4].copy_from_slice(&(0x52u32 << 16 | 0x06).to_le_bytes());
        identify[24..32].copy_from_slice(&BUF2.to_le_bytes());
        identify[40..44].copy_from_slice(&1u32.to_le_bytes());
        patch(&mut board, ASQ2, &identify);
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(first_doorbell),
                AccessWidth::Dword,
                1,
                |_| {},
            )
            .unwrap();
        device.write(access(0x1000, AccessWidth::Dword), 1).unwrap();
        assert!(first.doorbell_pending() && second.doorbell_pending());
        board.enable_clock_owner().unwrap();
        board.set_execution_mode(ExecutionMode::Parallel);
        {
            let parts = board.thread_parts().unwrap();
            let mut controllers = parts.nvme;
            controllers.push(second.clone());
            let com1 = Mutex::new(parts.com1);
            let env = ThreadQuantumEnv {
                bus: parts.bus,
                uart: parts.uart,
                acpi_pm: parts.acpi_pm,
                pit: parts.pit,
                pit_ioapic_source: None,
                stop_on_pit_write: parts.pit_ioapic_source.is_some(),
                nvme: controllers,
                xhci: None,
                nic: None,
                nvme_scalar: false,
                uart_irq_source: parts.uart_irq_source,
                uart_ioapic_source: parts.uart_ioapic_source,
                rdtsc_clock: parts.rdtsc_clock,
                rdrand_source: parts.rdrand_source,
                parallel_time: None,
                com1: &com1,
                uart_pump_active: std::sync::atomic::AtomicBool::new(false),
            };
            assert!(env.service_nvme_until(&mut || true, &mut |_| {}));
            assert!(first.doorbell_pending() && second.doorbell_pending());
            let dma_published = std::cell::Cell::new(false);
            assert!(
                env.service_nvme_until(&mut || dma_published.get(), &mut |_| {
                    // Sampling takes the controller lock; the callback must run after releasing it.
                    let _ = first.doorbell_pending();
                    dma_published.set(true);
                })
            );
            assert!(dma_published.get());
            assert!(
                second.doorbell_pending(),
                "STOP preserves the second controller's pending work"
            );
            assert!(!env.service_nvme_until(&mut || false, &mut |_| {}));
        }
        assert!(!first.doorbell_pending() && !second.doorbell_pending());
        assert_eq!(
            dword(&mut board, NVME_IDENTIFY_CQ + 12),
            NVME_IDENTIFY_CID | (1 << 16)
        );
        assert_eq!(dword(&mut board, ACQ2 + 12), 0x52 | (1 << 16));
    }

    #[test]
    fn exclusive_linux_ap_doorbell_drains_before_the_next_instruction_or_at_exact_budget() {
        for (budget, stop_before_dma) in [(3, false), (64, false), (3, true)] {
            let (mut board, doorbell, cr3) = nvme_identify_board();
            let nvme = board.nvme().unwrap();
            let code = [
                mov_eax(1),
                mov_ebx(u32::try_from(doorbell).unwrap()),
                vec![0x89, 0x03], // mov [rbx], eax: ring the admin SQ doorbell
                mov_ebx((NVME_IDENTIFY_BUFFER + 4) as u32),
                vec![0x8b, 0x03, 0xf4], // mov eax, [rbx]; hlt
            ]
            .concat();
            patch(&mut board, CODE_1, &code);
            install(
                &mut board,
                1,
                long_state(CODE_1, STACK_1, cr3, false),
                0xD01,
            );
            let mut faults = 0;
            let first = with_set(|set| {
                board.run_exclusive_set_quantum(
                    1,
                    budget,
                    &mut || stop_before_dma && nvme.doorbell_pending(),
                    set,
                    Some(&mut faults),
                    None,
                )
            })
            .unwrap();
            assert_eq!(first.cpu.instructions_executed, 3);
            if stop_before_dma {
                assert!(nvme.doorbell_pending());
                assert_eq!(dword(&mut board, NVME_IDENTIFY_CQ + 12), 0);
                board.service_exclusive_linux_nvme();
            }
            assert!(!nvme.doorbell_pending());
            assert_eq!(
                dword(&mut board, NVME_IDENTIFY_CQ + 12),
                NVME_IDENTIFY_CID | (1 << 16)
            );
            assert_eq!(read(&mut board, NVME_IDENTIFY_BUFFER + 4, 8), b"OD-NVME-");
            let next = with_set(|set| {
                board.run_exclusive_set_quantum(1, 3, &mut || false, set, Some(&mut faults), None)
            })
            .unwrap();
            assert_eq!(next.cpu.instructions_executed, 3);
            assert_eq!(
                board.vcpu(1).unwrap().state.gpr[Register::Rax as usize],
                u64::from(u32::from_le_bytes(*b"OD-N"))
            );
        }
    }

    #[test]
    fn a_guest_nvme_doorbell_completes_dma_before_the_next_instruction_or_budget_stop() {
        for (budget, stop_before_dma) in [(3, false), (64, false), (64, true), (3, true)] {
            let (mut board, doorbell, cr3) = nvme_identify_board();
            let nvme = board.nvme().unwrap();

            let code = [
                mov_eax(1),
                mov_ebx(u32::try_from(doorbell).unwrap()),
                vec![0x89, 0x03], // mov [rbx], eax
                mov_ebx((NVME_IDENTIFY_BUFFER + 4) as u32),
                vec![0x8B, 0x03, 0xF4], // mov eax, [rbx]; hlt
            ]
            .concat();
            patch(&mut board, CODE_0, &code);
            install(
                &mut board,
                0,
                long_state(CODE_0, STACK_0, cr3, false),
                0xD01,
            );
            let page = GuestPhysicalAddress::new(NVME_IDENTIFY_BUFFER);
            let generation = board
                .bus_mut()
                .physical_memory()
                .code_page_generation(page)
                .unwrap();
            let start_ns = board.clock().now_ns();

            let (report, ()) = if stop_before_dma {
                let active_peer = budget == 3;
                if active_peer {
                    patch(&mut board, CODE_1, &[0xF4]);
                    let mut state = long_state(CODE_1, STACK_1, cr3, false);
                    state.activity = Some(CpuActivity::Halted);
                    state.rflags &= !u64::from(od_isa::real_mode_exec::EFLAGS_IF);
                    install(&mut board, 1, state, 0xD01);
                }
                let (notified, doorbell_written) = std::sync::mpsc::sync_channel(1);
                let (drain_announced, drain_started) = std::sync::mpsc::sync_channel(1);
                let observed = AtomicBool::new(false);
                let allow_drain = AtomicBool::new(false);
                let quantum = |call: QuantumCall<'_, '_>| {
                    assert_eq!(call.cpu, BOOT_VCPU_INDEX);
                    if active_peer && call.nvme_pending.as_deref().copied() == Some(true) {
                        assert_eq!(call.budget, 0);
                        drain_announced.send(()).unwrap();
                        let deadline = Instant::now() + WAIT;
                        while !allow_drain.load(SEQ) && !(call.stop)() {
                            assert!(Instant::now() < deadline);
                            thread::yield_now();
                        }
                    }
                    let stop = call.stop;
                    let mut poll = || {
                        if !observed.load(SEQ) && nvme.doorbell_pending() {
                            observed.store(true, SEQ);
                            notified.send(()).unwrap();
                            let deadline = Instant::now() + WAIT;
                            while !stop() {
                                assert!(Instant::now() < deadline);
                                thread::yield_now();
                            }
                            return true;
                        }
                        stop()
                    };
                    with_set(|set| {
                        run_vcpu_set_quantum_shared(
                            call.env,
                            call.vcpu,
                            call.cpu,
                            call.lapic,
                            call.source,
                            Some(call.gate),
                            call.budget,
                            &mut poll,
                            set,
                            call.consecutive_faults,
                            call.machine_stop,
                            call.nvme_pending,
                        )
                    })
                };
                run_threads(&mut board, config(64, budget), &quantum, |control| {
                    doorbell_written.recv_timeout(WAIT).unwrap();
                    let proof = control.stop_all(WAIT).unwrap();
                    assert_eq!(proof.now_ns, start_ns + 3);
                    assert_eq!(control.retired()[0], 3);
                    assert_eq!(cell(control, NVME_IDENTIFY_BUFFER + 4), 0);
                    assert!(nvme.doorbell_pending());
                    if active_peer {
                        control
                            .with_vcpu(1, |vcpu| vcpu.state.activity = Some(CpuActivity::Running))
                            .unwrap();
                    }
                    control.resume();
                    if active_peer {
                        drain_started.recv_timeout(WAIT).unwrap();
                        // While the owner is draining, the other runnable vCPU cannot end the
                        // run at the exhausted guest budget.
                        assert!(!control.wait_finished(Duration::from_millis(50)));
                        allow_drain.store(true, SEQ);
                    }
                    assert!(control.wait_finished(WAIT));
                })
                .unwrap()
            } else {
                run(&mut board, config(64, budget), |control| {
                    assert!(control.wait_finished(WAIT));
                })
            };
            assert_joined(&report, 2);
            assert_eq!(report.cpus[1].retired, 0);
            assert_eq!(
                read(&mut board, NVME_IDENTIFY_BUFFER + 4, 8),
                b"OD-NVME-",
                "budget {budget}: {report:?}"
            );
            assert_eq!(
                dword(&mut board, NVME_IDENTIFY_CQ + 12),
                NVME_IDENTIFY_CID | (1 << 16)
            );
            assert!(!nvme.doorbell_pending());
            assert_ne!(
                board
                    .bus_mut()
                    .physical_memory()
                    .code_page_generation(page)
                    .unwrap(),
                generation
            );
            if budget == 3 {
                assert_eq!(report.finished, ParallelFinish::BudgetExhausted);
                assert_eq!(report.cpus[0].retired, 3);
                assert_eq!(board.clock().now_ns() - start_ns, 3);
            } else {
                assert_eq!(report.finished, ParallelFinish::AllIdle);
                assert_eq!(report.cpus[0].retired, 6);
                assert_eq!(board.clock().now_ns() - start_ns, 6);
                assert_eq!(
                    board.vcpu(0).unwrap().state.gpr[Register::Rax as usize],
                    u64::from(u32::from_le_bytes(*b"OD-N"))
                );
            }
        }
    }

    #[test]
    fn a_pending_nvme_doorbell_is_serviced_when_the_board_starts_idle() {
        use crate::AccessWidth;
        use od_isa::real_mode_exec::EFLAGS_IF;

        for (budget, legacy, finish) in [
            (64, false, ParallelFinish::AllIdle),
            (0, true, ParallelFinish::BudgetExhausted),
        ] {
            let (mut board, doorbell, _) = nvme_identify_board();
            let bsp = board.vcpu_mut(0).unwrap();
            bsp.state.activity = Some(CpuActivity::Halted);
            bsp.state.rflags &= !u64::from(EFLAGS_IF);
            if legacy {
                bsp.legacy = Vcpu::new_ap(1).legacy;
            }
            let initial_state = bsp.state.clone();
            let initial_legacy = bsp.legacy;
            let start_ns = board.clock().now_ns();
            let frame = GuestPhysicalAddress::new(NVME_IDENTIFY_BUFFER);
            let generation = board
                .bus_mut()
                .physical_memory()
                .code_page_generation(frame)
                .unwrap();
            board
                .bus_mut()
                .write_physical(
                    GuestPhysicalAddress::new(doorbell),
                    AccessWidth::Dword,
                    1,
                    |_| {},
                )
                .unwrap();
            let nvme = board.nvme().unwrap();
            assert!(nvme.doorbell_pending());

            let (report, ()) = run(&mut board, config(64, budget), |control| {
                assert!(control.wait_finished(WAIT));
            });
            assert_eq!(report.finished, finish);
            assert_joined(&report, 2);
            assert_eq!(
                read(&mut board, NVME_IDENTIFY_BUFFER + 4, 8),
                b"OD-NVME-",
                "budget {budget}: {report:?}",
            );
            assert_eq!(
                dword(&mut board, NVME_IDENTIFY_CQ + 12),
                NVME_IDENTIFY_CID | (1 << 16),
            );
            assert!(!nvme.doorbell_pending());
            assert_eq!(report.cpus[0].calls, 1);
            assert_eq!(report.cpus[1].calls, 0);
            assert!(report.cpus.iter().all(|cpu| cpu.retired == 0));
            assert_eq!(board.clock().now_ns(), start_ns);
            let bsp = board.vcpu(0).unwrap();
            assert_eq!(bsp.state, initial_state);
            assert_eq!(bsp.legacy, initial_legacy);
            let completed = board
                .bus_mut()
                .physical_memory()
                .code_page_generation(frame)
                .unwrap();
            assert_ne!(completed, generation);

            let (reopened, ()) = run(&mut board, config(64, budget), |control| {
                assert!(control.wait_finished(WAIT));
            });
            assert_eq!(reopened.finished, finish);
            assert!(reopened.cpus.iter().all(|cpu| cpu.calls == 0));
            assert_eq!(
                board
                    .bus_mut()
                    .physical_memory()
                    .code_page_generation(frame)
                    .unwrap(),
                completed,
            );
            assert_eq!(board.clock().now_ns(), start_ns);
        }
    }

    #[test]
    fn a_startup_nvme_completion_interrupt_wakes_the_halted_destination() {
        use crate::apic_pair::{NVME_PIN, SCI_LEVEL_LOW};
        use crate::firmware_board::vcpu_quantum::{is_quantum_boundary, quantum_progress};
        use crate::smp_scheduler::{
            BoardSmpHost, Finished, QuantumPolicy, SmpScheduler, StopRequest,
        };
        use crate::{AccessWidth, IO_APIC_MMIO_BASE};

        for (cpu, vector, handler_rip, counter, code_rip, stack, interleaved) in [
            (0, TO_BSP, HANDLER_0, COUNTER_0, CODE_0, STACK_0, false),
            (1, TO_AP, HANDLER_1, COUNTER_1, CODE_1, STACK_1, false),
            (1, TO_AP, HANDLER_1, COUNTER_1, CODE_1, STACK_1, true),
        ] {
            let (mut board, doorbell, cr3) = nvme_identify_board();
            assert!(board.enable_pit_ioapic_irq());
            assert!(board.enable_uart_ioapic_irq4());
            system(&mut board, false);
            let mut handler = [
                mov_ebx((doorbell + 4).try_into().unwrap()),
                mov_eax(1),
                vec![0x89, 0x03], // mov [rbx], eax: acknowledge the completion queue
                count_and_eoi(counter),
            ]
            .concat();
            handler.extend([0x48, 0xCF]); // iretq
            patch(&mut board, handler_rip, &handler);
            patch(&mut board, code_rip, &[0xF4]);
            let mut target = long_state(code_rip, stack, cr3, true);
            target.activity = Some(CpuActivity::Halted);
            install(&mut board, cpu, target, 0xD01);
            if cpu != BOOT_VCPU_INDEX {
                let bsp = board.vcpu_mut(BOOT_VCPU_INDEX).unwrap();
                bsp.state.activity = Some(CpuActivity::Halted);
                bsp.state.rflags &= !(1 << 9);
            }

            let bus = board.bus_mut();
            bus.write_mmio_shared(
                cpu,
                GuestPhysicalAddress::new(LOCAL_APIC_MMIO_BASE + 0xf0),
                AccessWidth::Dword,
                0x1ff,
            )
            .unwrap();
            for (address, value) in [
                (IO_APIC_MMIO_BASE, (0x11 + 2 * NVME_PIN) as u64),
                (IO_APIC_MMIO_BASE + 0x10, (cpu as u64) << 24),
                (IO_APIC_MMIO_BASE, (0x10 + 2 * NVME_PIN) as u64),
                (
                    IO_APIC_MMIO_BASE + 0x10,
                    u64::from(SCI_LEVEL_LOW | u32::from(vector)),
                ),
                (doorbell, 1),
            ] {
                bus.write_physical(
                    GuestPhysicalAddress::new(address),
                    AccessWidth::Dword,
                    value,
                    |_| {},
                )
                .unwrap();
            }
            let nvme = board.nvme().unwrap();
            assert!(nvme.doorbell_pending());
            let start_ns = board.clock().now_ns();

            let (wakes, retired, other_retired) = if interleaved {
                board.enable_clock_owner().unwrap();
                board.service_exclusive_linux_nvme();
                let mut scheduler =
                    SmpScheduler::new(2, QuantumPolicy::Fixed(64), StopRequest::new()).unwrap();
                let mut faults = [0; 2];
                let mut host = BoardSmpHost::new(
                    &mut board,
                    |board: &mut LoadedFirmwareBoard,
                     index,
                     budget,
                     stop: &mut dyn FnMut() -> bool| {
                        let report = with_set(|set| {
                            board.run_exclusive_set_quantum(
                                index,
                                budget,
                                stop,
                                set,
                                Some(&mut faults[index]),
                                None,
                            )
                        })?;
                        assert!(
                            is_quantum_boundary(&report.cpu.exit),
                            "{:?}",
                            report.cpu.exit
                        );
                        Ok(quantum_progress(&report.cpu, report.device_ns))
                    },
                )
                .unwrap();
                assert_eq!(scheduler.run(&mut host, 64).unwrap(), Finished::AllIdle);
                let cpus = scheduler.counters();
                (cpus[cpu].wakes, cpus[cpu].retired, cpus[1 - cpu].retired)
            } else {
                let (report, ()) = run(&mut board, config(64, 64), |control| {
                    assert!(control.wait_finished(WAIT));
                });
                assert_eq!(report.finished, ParallelFinish::AllIdle);
                assert_joined(&report, 2);
                (
                    report.cpus[cpu].wakes,
                    report.cpus[cpu].retired,
                    report.cpus[1 - cpu].retired,
                )
            };
            assert_eq!(wakes, 1, "target {cpu}, interleaved {interleaved}");
            assert_eq!(dword(&mut board, counter), 1);
            assert_eq!(other_retired, 0);
            assert_eq!(board.clock().now_ns() - start_ns, retired);
            assert_eq!(
                board.local_apic_of(cpu).unwrap().vector_state(vector),
                (false, false)
            );
            assert!(!nvme.sample_pci_interrupts());
            assert!(!nvme.doorbell_pending());
        }
    }

    #[test]
    fn a_deferred_nvme_irq_sample_survives_stop_at_zero_budget() {
        use crate::AccessWidth;
        use std::sync::mpsc::{SyncSender, sync_channel};

        struct DelayedRefresh {
            ready: Arc<AtomicBool>,
            first: std::cell::Cell<Option<SyncSender<()>>>,
        }

        impl BoardIrqSource for DelayedRefresh {
            fn pending_vector(&self) -> Option<u8> {
                None
            }

            fn acknowledge(&mut self, _vector: u8) {}

            fn next_deadline_ns(&self) -> Option<u64> {
                None
            }

            fn needs_device_line_refresh(&self) -> bool {
                true
            }

            fn try_refresh_device_lines(&self) -> bool {
                if let Some(first) = self.first.take() {
                    first.send(()).unwrap();
                }
                self.ready.load(SEQ)
            }
        }

        let (mut board, doorbell, _) = nvme_identify_board();
        let (first, attempted) = sync_channel(1);
        let ready = Arc::new(AtomicBool::new(false));
        board.set_irq_source(Box::new(DelayedRefresh {
            ready: Arc::clone(&ready),
            first: std::cell::Cell::new(Some(first)),
        }));
        board.vcpu_mut(0).unwrap().state.activity = Some(CpuActivity::Halted);
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(doorbell),
                AccessWidth::Dword,
                1,
                |_| {},
            )
            .unwrap();
        let start_ns = board.clock().now_ns();
        let address = GuestPhysicalAddress::new(NVME_IDENTIFY_BUFFER);
        let (report, generation) = run(&mut board, config(64, 0), |control| {
            attempted.recv_timeout(WAIT).unwrap();
            assert_eq!(control.stop_all(WAIT).unwrap().now_ns, start_ns);
            assert_eq!(control.retired(), [0, 0]);
            assert_eq!(
                cell(control, NVME_IDENTIFY_BUFFER + 4),
                u32::from_le_bytes(*b"OD-N")
            );
            let generation = control
                .bus()
                .physical_memory()
                .code_page_generation(address)
                .unwrap();
            ready.store(true, SEQ);
            control.resume();
            assert!(control.wait_finished(WAIT));
            generation
        });
        assert_eq!(report.finished, ParallelFinish::BudgetExhausted);
        assert_joined(&report, 2);
        assert_eq!(report.cpus[0].calls, 2);
        assert!(report.cpus.iter().all(|cpu| cpu.retired == 0));
        assert_eq!(board.clock().now_ns(), start_ns);
        assert_eq!(
            board
                .bus_mut()
                .physical_memory()
                .code_page_generation(address)
                .unwrap(),
            generation,
        );
    }

    #[test]
    fn device_line_refresh_retries_end_when_the_call_must_end() {
        let (mut refreshes, mut asks) = (0, 0);
        let refreshed = retry_device_line_refresh(
            || {
                refreshes += 1;
                false
            },
            || {
                asks += 1;
                asks == 3
            },
        );
        assert!(!refreshed);
        assert_eq!((refreshes, asks), (3, 3));
        // Past the tries in a row: the end is still asked after every try.
        let (mut refreshes, mut asks) = (0u32, 0u32);
        let refreshed = retry_device_line_refresh(
            || {
                refreshes += 1;
                false
            },
            || {
                asks += 1;
                asks == REFRESH_SPIN_TRIES + 2
            },
        );
        assert!(!refreshed);
        assert_eq!(refreshes, REFRESH_SPIN_TRIES + 2);
        // A refresh that succeeds asks nothing.
        let mut asks = 0;
        assert!(retry_device_line_refresh(
            || true,
            || {
                asks += 1;
                true
            }
        ));
        assert_eq!(asks, 0);
    }

    #[test]
    fn device_line_refresh_succeeds_once_a_long_holder_releases_the_source() {
        let source = Arc::new(Mutex::new(()));
        let (held, released) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let holder = {
            let (source, held, released) = (
                Arc::clone(&source),
                Arc::clone(&held),
                Arc::clone(&released),
            );
            thread::spawn(move || {
                let guard = lock(&source);
                held.store(true, SEQ);
                // Far longer than the tries in a row: the waiter sleeps between rounds.
                thread::sleep(Duration::from_millis(20));
                released.store(true, SEQ);
                drop(guard);
            })
        };
        while !held.load(SEQ) {
            std::hint::spin_loop();
        }
        let mut tries = 0u32;
        let refreshed = retry_device_line_refresh(
            || match source.try_lock() {
                Ok(_) => {
                    assert!(released.load(SEQ), "the refresh ran under the holder");
                    true
                }
                Err(_) => false,
            },
            || {
                tries += 1;
                false
            },
        );
        holder.join().unwrap();
        assert!(refreshed);
        assert!(tries > REFRESH_SPIN_TRIES, "{tries} tries");
    }

    #[test]
    fn an_ioapic_pit_edge_reaches_the_ap_with_the_bsp_masked() {
        use crate::{AccessWidth, IO_APIC_MMIO_BASE, PortAddress};

        for ap_starts_halted in [true, false] {
            let mut board = board(2);
            assert!(board.enable_pit_ioapic_irq());
            system(&mut board, false);
            if ap_starts_halted {
                patch(&mut board, CODE_1, &[0xFA, 0xF4]); // cli; hlt
            } else {
                let code = [
                    mov_ebx(COUNTER_1 as u32),
                    vec![
                        0x8B, 0x03, // mov eax, [rbx]
                        0x85, 0xC0, // test eax, eax
                        0x74, 0xFA, // jz back to mov
                        0xFA, 0xF4, // cli; hlt
                    ],
                ]
                .concat();
                patch(&mut board, CODE_1, &code);
            }
            let cr3 = tables(&mut board, TABLES_1, 0x60_0000, 0);
            let mut ap = long_state(CODE_1, STACK_1, cr3, true);
            if ap_starts_halted {
                ap.activity = Some(CpuActivity::Halted);
            }
            install(&mut board, 1, ap, 0xD01);
            let bsp = board.vcpu_mut(0).unwrap();
            bsp.state.activity = Some(CpuActivity::Halted);
            bsp.state.rflags = 2;

            let bus = board.bus_mut();
            bus.write_mmio_shared(
                1,
                GuestPhysicalAddress::new(LOCAL_APIC_MMIO_BASE + 0xf0),
                AccessWidth::Dword,
                0x1ff,
            )
            .unwrap();
            for (offset, value) in [
                (0, 0x15),
                (0x10, 1 << 24), // INTIN2 destination APIC ID 1
                (0, 0x14),
                (0x10, u64::from(TO_AP)), // unmask and route as an edge
            ] {
                bus.write_mmio_shared(
                    0,
                    GuestPhysicalAddress::new(IO_APIC_MMIO_BASE + offset),
                    AccessWidth::Dword,
                    value,
                )
                .unwrap();
            }
            for (port, value) in [(0x43, 0x34), (0x40, 10), (0x40, 0)] {
                bus.write_port(PortAddress::new(port), AccessWidth::Byte, value)
                    .unwrap();
            }

            let (report, ()) = run(&mut board, config(10_000, 9_000), |control| {
                assert!(control.wait_finished(WAIT));
            });
            assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
            assert_joined(&report, 2);
            assert_eq!(
                (report.cpus[0].wakes, report.cpus[1].wakes),
                (0, u64::from(ap_starts_halted)),
                "{report:?}",
            );
            assert_eq!(dword(&mut board, COUNTER_1), 1);
            assert_eq!(report.cpus[0].retired, 0);
            assert_eq!(
                board.local_apic_of(1).unwrap().vector_state(TO_AP),
                (false, false),
            );
            assert_eq!(report.idle_jumps, u64::from(ap_starts_halted));
            assert_eq!(report.idle_heals, 0);
            assert!(
                (8_381..8_421).contains(&board.clock().now_ns()),
                "{report:?}"
            );
        }
    }

    #[test]
    fn ap_pit_programming_ends_each_parallel_quantum_at_the_port_write() {
        let mut board = board(2);
        assert!(board.enable_pit_ioapic_irq());
        let bsp = board.vcpu_mut(0).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags = 2;

        let cr3 = tables(&mut board, TABLES_1, 0x60_0000, 0);
        let code = [
            imm(&[0xBA], 0x43), // mov edx, control port
            mov_eax(0x34),
            vec![0xEE],         // out dx, al
            imm(&[0xBA], 0x40), // mov edx, channel 0
            mov_eax(10),
            vec![0xEE],
            mov_eax(0),
            vec![0xEE],
            mov_eax(0x1234),
            vec![0xF4], // hlt
        ]
        .concat();
        patch(&mut board, CODE_1, &code);
        let mut ap = long_state(CODE_1, STACK_1, cr3, false);
        ap.rflags = 2;
        install(&mut board, 1, ap, 0xD01);
        let calls = Mutex::new(Vec::new());
        let quantum = |call: QuantumCall<'_, '_>| {
            assert_eq!(call.cpu, 1);
            let result = fixture_quantum(call)?;
            lock(&calls).push(result.retired);
            Ok(result)
        };
        let (report, ()) = run_threads(&mut board, config(64, 64), &quantum, |control| {
            assert!(control.wait_finished(WAIT));
        })
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        assert_joined(&report, 2);
        assert_eq!(*lock(&calls), [3, 3, 2, 2]);
        assert_eq!(
            board.vcpu(1).unwrap().state.gpr[Register::Rax as usize],
            0x1234
        );
    }

    #[test]
    fn a_guest_pm_stop_retires_the_port_write_and_preempts_the_next_instruction() {
        use crate::acpi_pm::{ACPI_PM_BASE_PORT, ACPI_RESET_REG, ACPI_RESET_VALUE};
        use crate::clock_owner::NS_PER_RETIRED;
        use od_isa::real_mode_exec::EFLAGS_IF;

        for (port, value, reason, budget) in [
            (ACPI_PM_BASE_PORT + 5, 0x34, MachineStopReason::Shutdown, 64),
            (
                ACPI_RESET_REG,
                ACPI_RESET_VALUE,
                MachineStopReason::Reset,
                3,
            ),
        ] {
            let mut board = board(2);
            let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
            let [port_low, port_high] = port.to_le_bytes();
            patch(
                &mut board,
                CODE_1,
                &[
                    0xBA, port_low, port_high, 0x00, 0x00, // mov edx, port
                    0xB0, value, // mov al, value
                    0xEE,  // out dx, al
                    0xF4,  // must not retire
                ],
            );
            let bsp = board.vcpu_mut(BOOT_VCPU_INDEX).unwrap();
            bsp.state.activity = Some(CpuActivity::Halted);
            bsp.state.rflags &= !u64::from(EFLAGS_IF);
            install(
                &mut board,
                1,
                long_state(CODE_1, STACK_1, cr3, false),
                0xD01,
            );
            let start_ns = board.clock().now_ns();
            let (report, ()) = run(&mut board, config(64, budget), |control| {
                assert!(control.wait_finished(WAIT));
                assert_eq!(control.retired()[1], 3);
                assert_eq!(control.now_ns(), start_ns + 3 * NS_PER_RETIRED);
            });
            assert_eq!(
                report.finished,
                ParallelFinish::GuestStop(reason),
                "{report:?}"
            );
            assert_joined(&report, 2);
            assert_eq!(report.cpus[1].calls, 1);
            assert_eq!(board.vcpu(1).unwrap().state.rip, CODE_1 + 8);
            assert_eq!(board.acpi_pm().unwrap().stop_request(), Some(reason));

            let (repeated, ()) = run(&mut board, config(64, 64), |control| {
                assert!(control.wait_finished(WAIT));
                assert_eq!(control.retired()[1], 0);
                assert_eq!(control.now_ns(), start_ns + 3 * NS_PER_RETIRED);
            });
            assert_eq!(repeated.finished, ParallelFinish::GuestStop(reason));
            assert_joined(&repeated, 2);
            assert_eq!(board.vcpu(1).unwrap().state.rip, CODE_1 + 8);
        }
    }

    #[test]
    fn a_latched_pm_stop_takes_precedence_at_parallel_startup() {
        use crate::acpi_pm::{
            ACPI_PM_BASE_PORT, ACPI_PM_TMR_BLK, ACPI_RESET_REG, ACPI_RESET_VALUE,
        };
        use crate::{AccessWidth, PortAddress};
        use od_isa::real_mode_exec::EFLAGS_IF;

        for (budget, activity, port, value, reason) in [
            (
                64,
                CpuActivity::Halted,
                ACPI_PM_BASE_PORT + 5,
                0x34,
                MachineStopReason::Shutdown,
            ),
            (
                0,
                CpuActivity::Running,
                ACPI_RESET_REG,
                ACPI_RESET_VALUE,
                MachineStopReason::Reset,
            ),
        ] {
            let mut board = board(2);
            let bsp = board.vcpu_mut(0).unwrap();
            bsp.state.activity = Some(activity);
            bsp.state.rflags &= !u64::from(EFLAGS_IF);
            let initial_state = bsp.state.clone();
            board
                .bus_mut()
                .read_port(PortAddress::new(ACPI_PM_TMR_BLK), AccessWidth::Dword)
                .unwrap();
            board
                .bus_mut()
                .write_port(PortAddress::new(port), AccessWidth::Byte, u32::from(value))
                .unwrap();
            let pm = board.acpi_pm().unwrap();
            assert_eq!(pm.stop_request(), Some(reason));
            assert!(pm.timer_tick_pending());
            let start_ns = board.clock().now_ns();
            let (report, ()) = run(&mut board, config(64, budget), |control| {
                assert!(control.wait_finished(WAIT));
            });
            assert_eq!(
                report.finished,
                ParallelFinish::GuestStop(reason),
                "{report:?}"
            );
            assert_joined(&report, 2);
            assert!(
                report
                    .cpus
                    .iter()
                    .all(|cpu| cpu.calls == 0 && cpu.retired == 0)
            );
            assert_eq!(board.clock().now_ns(), start_ns);
            assert_eq!(board.vcpu(0).unwrap().state, initial_state);
            assert!(pm.timer_tick_pending());
        }
    }

    #[test]
    fn a_latched_pm_stop_leaves_startup_nvme_work_pending() {
        use crate::acpi_pm::{ACPI_RESET_REG, ACPI_RESET_VALUE};
        use crate::{AccessWidth, PortAddress};

        let (mut board, doorbell, _) = nvme_identify_board();
        board
            .bus_mut()
            .write_physical(
                GuestPhysicalAddress::new(doorbell),
                AccessWidth::Dword,
                1,
                |_| {},
            )
            .unwrap();
        board
            .bus_mut()
            .write_port(
                PortAddress::new(ACPI_RESET_REG),
                AccessWidth::Byte,
                u32::from(ACPI_RESET_VALUE),
            )
            .unwrap();
        let nvme = board.nvme().unwrap();
        assert!(nvme.doorbell_pending());
        let start_ns = board.clock().now_ns();

        let (report, ()) = run(&mut board, config(64, 0), |control| {
            assert!(control.wait_finished(WAIT));
        });
        assert_eq!(
            report.finished,
            ParallelFinish::GuestStop(MachineStopReason::Reset)
        );
        assert_joined(&report, 2);
        assert!(
            report
                .cpus
                .iter()
                .all(|cpu| cpu.calls == 0 && cpu.retired == 0)
        );
        assert!(nvme.doorbell_pending());
        assert_eq!(dword(&mut board, NVME_IDENTIFY_BUFFER + 4), 0);
        assert_eq!(dword(&mut board, NVME_IDENTIFY_CQ + 12), 0);
        assert_eq!(board.clock().now_ns(), start_ns);
    }

    #[test]
    fn rdtsc_cuts_shared_quanta_and_charges_the_clock_for_each_vcpu_read() {
        use crate::clock_owner::NS_PER_RETIRED;
        use od_isa::real_mode_exec::EFLAGS_IF;

        const RDTSC_TICK_NS: u64 = 1_000;
        for readers in [1, 2] {
            let mut board = board(2);
            let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
            let code = [
                0x0F, 0x31, // rdtsc
                0x89, 0xC3, // mov ebx, eax
                0x0F, 0x31, // rdtsc
                0xF4, // hlt
            ];
            for (cpu, rip, rsp) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
                patch(&mut board, rip, &code);
                let mut state = long_state(rip, rsp, cr3, false);
                if cpu == BOOT_VCPU_INDEX && readers == 1 {
                    state.activity = Some(CpuActivity::Halted);
                    state.rflags &= !u64::from(EFLAGS_IF);
                }
                install(&mut board, cpu, state, 0xD01);
            }
            let start_clock = board.clock();
            let quantum = |call: QuantumCall<'_, '_>| {
                with_set(|set| fixture_quantum_with_set(call, &set.with_rdtsc()))
            };
            let (report, ()) = run_threads(&mut board, config(64, 64), &quantum, |control| {
                assert!(control.wait_finished(WAIT));
            })
            .unwrap();

            assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
            assert_joined(&report, 2);
            assert_eq!(report.idle_jumps, 0, "{report:?}");
            assert_eq!(
                board.clock().now_ns() - start_clock.now_ns(),
                readers * (4 * NS_PER_RETIRED + 2 * RDTSC_TICK_NS),
            );
            for cpu in (2 - readers as usize)..2 {
                assert_eq!(report.cpus[cpu].calls, 3);
                assert_eq!(report.cpus[cpu].retired, 4);
                let state = &board.vcpu(cpu).unwrap().state;
                let first = state.gpr[Register::Rbx as usize];
                let second = state.gpr[Register::Rax as usize];
                assert!(second > first, "{state:?}");
                if readers == 1 {
                    assert_eq!(first, start_clock.tsc());
                    let mut next_clock = start_clock;
                    next_clock
                        .advance_time_ns(NS_PER_RETIRED + RDTSC_TICK_NS)
                        .unwrap();
                    assert_eq!(second, next_clock.tsc());
                }
            }
        }
    }

    #[test]
    fn four_vcpu_large_quantum_retires_more_than_4096_in_one_call() {
        let mut board = board(4);
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        // mov ecx,5000; dec ecx; jnz dec; hlt: 10,002 instructions.
        patch(
            &mut board,
            CODE_1,
            &[0xb9, 0x88, 0x13, 0, 0, 0xff, 0xc9, 0x75, 0xfc, 0xf4],
        );
        for cpu in 0..4 {
            let mut state = long_state(CODE_1, STACK_1 + cpu as u64 * 0x1000, cr3, false);
            if cpu != 1 {
                state.activity = Some(CpuActivity::Halted);
                state.rflags = 2;
            }
            install(&mut board, cpu, state, 0xd01);
        }
        let largest_call = AtomicU64::new(0);
        let start = AtomicBool::new(false);
        let quantum = |call: QuantumCall<'_, '_>| {
            let cpu = call.cpu;
            let deadline_cut = call.deadline_cut;
            if cpu == 1 {
                while !start.load(SEQ) && !(call.stop)() {
                    thread::yield_now();
                }
            }
            let executed = fixture_quantum(call)?;
            if cpu == 1 && !deadline_cut {
                largest_call.fetch_max(executed.retired, SEQ);
            }
            Ok(executed)
        };
        let (report, ()) = run_threads(&mut board, config(65_536, 20_000), &quantum, |control| {
            for cpu in [0, 2, 3] {
                wait_for_sleep(control, cpu);
            }
            start.store(true, SEQ);
            assert!(control.wait_finished(WAIT));
        })
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_joined(&report, 4);
        assert_eq!(report.cpus[1].retired, 10_002);
        assert_eq!(board.vcpu(1).unwrap().state.gpr[Register::Rcx as usize], 0);
        assert!(
            largest_call.load(SEQ) > 4096,
            "the fixture must exercise the larger quantum"
        );
    }

    #[test]
    fn four_vcpus_rdtsc_charge_and_halt_with_large_quantum() {
        use crate::clock_owner::NS_PER_RETIRED;
        const RDTSC_TICK_NS: u64 = 1_000;
        let mut board = board(4);
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        let code = [0x0f, 0x31, 0x89, 0xc3, 0x0f, 0x31, 0xf4];
        patch(&mut board, CODE_0, &code);
        for cpu in 0..4 {
            install(
                &mut board,
                cpu,
                long_state(CODE_0, STACK_0 + cpu as u64 * 0x1000, cr3, false),
                0xd01,
            );
        }
        let start = board.clock();
        let quantum = |call: QuantumCall<'_, '_>| {
            with_set(|set| fixture_quantum_with_set(call, &set.with_rdtsc()))
        };
        let (report, ()) = run_threads(&mut board, config(65_536, 64), &quantum, |control| {
            assert!(control.wait_finished(WAIT));
        })
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_joined(&report, 4);
        assert_eq!(
            board.clock().now_ns() - start.now_ns(),
            4 * (4 * NS_PER_RETIRED + 2 * RDTSC_TICK_NS)
        );
        for cpu in 0..4 {
            assert_eq!(report.cpus[cpu].retired, 4);
            let state = &board.vcpu(cpu).unwrap().state;
            assert!(state.gpr[Register::Rax as usize] > state.gpr[Register::Rbx as usize]);
        }
    }

    #[test]
    fn a_parallel_quantum_accounts_for_ticks_already_queued_by_its_peer() {
        use crate::acpi_pm::ACPI_PM_TMR_READ_TICK_NS;
        use crate::clock_owner::NS_PER_RETIRED;
        use crate::pit_8254::PIT_PORT_B_READ_TICK_NS;
        use crate::{ACPI_PM_TMR_BLK, AccessWidth, PortAddress};

        let mut board = board(2);
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            patch(&mut board, rip, &[0xf4]); // HLT
            install(&mut board, cpu, long_state(rip, stack, cr3, false), 0xd01);
        }
        // Standalone host inspection must not count as work of either worker.
        board
            .bus_mut()
            .read_port(PortAddress::new(ACPI_PM_TMR_BLK), AccessWidth::Dword)
            .unwrap();
        let start_ns = board.clock().now_ns();
        let queued = AtomicBool::new(false);
        let sampled = AtomicBool::new(false);
        let charged = AtomicU64::new(0);
        let wait = |flag: &AtomicBool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !flag.load(SEQ) {
                assert!(Instant::now() < deadline, "the other vCPU did not arrive");
                thread::yield_now();
            }
        };
        let (report, ended) = run_threads(
            &mut board,
            config(16, 64),
            &|call| {
                if call.cpu == 0 && !queued.load(SEQ) {
                    // Hold this call open after the device access, as if vCPU 0 were
                    // preempted between the port reads and returning its quantum.
                    for (port, width) in [
                        (ACPI_PM_TMR_BLK, AccessWidth::Dword),
                        (0x61, AccessWidth::Byte),
                    ] {
                        call.env
                            .bus
                            .read_port_shared(PortAddress::new(port), width)
                            .unwrap();
                    }
                    queued.store(true, SEQ);
                    wait(&sampled);
                }
                let first_peer_call = call.cpu == 1 && !sampled.load(SEQ);
                if first_peer_call {
                    wait(&queued);
                }
                let executed = fixture_quantum(call)?;
                if first_peer_call {
                    charged.store(executed.device_ns, SEQ);
                    sampled.store(true, SEQ);
                }
                Ok(executed)
            },
            |control| control.wait_finished(Duration::from_secs(15)),
        )
        .unwrap();
        assert!(ended);
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        let device_ns = ACPI_PM_TMR_READ_TICK_NS + PIT_PORT_B_READ_TICK_NS;
        assert_eq!(charged.load(SEQ), device_ns);
        assert_eq!(report.idle_jumps, 0);
        assert!(report.cpus.iter().all(|cpu| cpu.retired == 1));
        assert_eq!(
            board.clock().now_ns() - start_ns,
            2 * NS_PER_RETIRED + device_ns
        );
    }

    #[test]
    fn a_long_mode_error_charges_the_retired_prefix_before_finishing() {
        let mut board = board(1);
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        patch(&mut board, CODE_0, &[0xb8, 0x78, 0x56, 0x34, 0x12, 0xf1]);
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, cr3, false),
            0xd01,
        );
        let start_ns = board.clock().now_ns();
        let (report, at_finish) =
            run_threads(&mut board, config(16, 64), &fixture_quantum, |control| {
                assert!(control.wait_finished(WAIT));
                (control.retired()[0], control.now_ns() - start_ns)
            })
            .unwrap();
        assert!(
            matches!(
                &report.finished,
                ParallelFinish::Error {
                    cpu: 0,
                    error: FirmwareBoardError::VcpuQuantum { .. }
                }
            ),
            "{:?}",
            report.finished
        );
        assert_joined(&report, 1);
        assert_eq!(
            board.vcpu(0).unwrap().state.gpr[Register::Rax as usize],
            0x1234_5678
        );
        assert_eq!(board.vcpu(0).unwrap().state.rip, CODE_0 + 5);
        assert_eq!(report.cpus[0].retired, 1);
        assert_eq!(at_finish, (1, crate::clock_owner::NS_PER_RETIRED));
        assert_eq!(
            board.clock().now_ns() - start_ns,
            crate::clock_owner::NS_PER_RETIRED
        );
    }

    // No test-only hooks and no sleeps. The pending NMI is posted BEFORE the worker and
    // its wake sink exist, so the first boundary observes Held and no new kick can hide
    // a failure to reconsider the latch after IRETQ unblocks NMI.
    #[test]
    fn source_free_pending_nmi_unblocked_by_iret_precedes_next_guest_store() {
        use std::sync::atomic::AtomicBool;
        const Q: u64 = 65_536;
        let mut board = board(2);
        let cr3 = tables(&mut board, TABLES_0, 0x80_0000, 0);
        system(&mut board, false);

        // IDT[2] -> HANDLER_0, 64-bit ring-0 interrupt gate.
        let mut gate = [0u8; 16];
        gate[0..2].copy_from_slice(&(HANDLER_0 as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
        gate[5] = 0x8e;
        gate[6..8].copy_from_slice(&((HANDLER_0 >> 16) as u16).to_le_bytes());
        patch(&mut board, IDT_AT + 2 * 16, &gate);
        // The handler records that it ran and halts. The resumed guest's very first
        // instruction writes COUNTER_0, so the two words establish the order.
        let mut handler = mov_ebx(COUNTER_1 as u32);
        handler.extend([0x89, 0x03, 0xf4]); // mov [rbx],eax; hlt
        patch(&mut board, HANDLER_0, &handler);
        patch(&mut board, HANDLER_1, &[0x48, 0xcf]); // iretq
        patch(&mut board, CODE_0, &[0x89, 0x03, 0xf4]); // mov [rbx],eax; hlt
        patch(&mut board, COUNTER_0, &0u32.to_le_bytes());
        patch(&mut board, COUNTER_1, &0u32.to_le_bytes());

        let frame_rsp = STACK_0 + 0x100;
        let resumed_rsp = STACK_0 + 0x800;
        for (index, value) in [CODE_0, 0x08, 0x02, resumed_rsp, 0x10]
            .into_iter()
            .enumerate()
        {
            patch(
                &mut board,
                frame_rsp + 8 * index as u64,
                &value.to_le_bytes(),
            );
        }
        let mut state = long_state(HANDLER_1, frame_rsp, cr3, true);
        state.nmi_blocked = true;
        state.rflags = 2; // IF is irrelevant to NMI.
        state.gpr[Register::Rbx as usize] = COUNTER_0;
        state.gpr[Register::Rax as usize] = 1;
        install(&mut board, 0, state, 0xd01);
        let lapic = board.local_apic_of(0).unwrap();
        lapic.write_icr(0, 0, 4 << 8).unwrap(); // NMI to the BSP.
        assert!(lapic.pending_nmi());
        let entered_blocked = AtomicBool::new(false);

        let (report, ()) = run_threads_with(
            &mut board,
            config(Q, Q),
            true, // source_free, independent of whether the fixture board has NVMe
            &|call| {
                if call.cpu == 0 && !entered_blocked.load(SEQ) {
                    assert!(call.vcpu.state.nmi_blocked);
                    assert!(call.lapic.pending_nmi());
                    assert_eq!(call.budget, Q, "exercise the full production quantum");
                    entered_blocked.store(true, SEQ);
                }
                fixture_quantum(call)
            },
            None,
            |control| assert!(control.wait_finished(WAIT)),
        )
        .unwrap();

        assert_joined(&report, 2);
        assert!(entered_blocked.load(SEQ));
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(report.cpus[0].nmi_delivered, 1, "{report:?}");
        assert_eq!(dword(&mut board, COUNTER_1), 1, "NMI handler must run");
        assert_eq!(
            dword(&mut board, COUNTER_0),
            0,
            "resumed store ran before NMI"
        );
        assert!(!board.local_apic_of(0).unwrap().pending_nmi());
    }

    #[test]
    fn stop_acknowledges_a_worker_already_waiting_for_an_exclusive_owner() {
        let mut board = board(2);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            install(
                &mut board,
                cpu,
                long_state(rip, stack, TABLES_0, false),
                0xd01,
            );
        }
        let acquired = AtomicBool::new(false);
        let (report, ()) = run_threads(
            &mut board,
            config(16, 64),
            &|call| {
                if call.cpu == 0 && !acquired.load(SEQ) {
                    call.gate.acquire_for_descriptor().unwrap();
                    acquired.store(true, SEQ);
                    let deadline = Instant::now() + Duration::from_secs(60);
                    while !(call.stop)() && Instant::now() < deadline {
                        thread::yield_now();
                    }
                    let saw_stop = (call.stop)();
                    call.gate.release();
                    assert!(saw_stop, "the owner must observe STOP");
                }
                Ok(Executed::default())
            },
            |control| {
                assert!(control.wait_until(Duration::from_secs(60), || {
                    let peer = &control.shared.cells[1];
                    acquired.load(SEQ) && peer.quiet.load(SEQ) && !peer.safe.load(SEQ)
                }));
                control
                    .stop_all(Duration::from_secs(10))
                    .expect("both workers acknowledge");
                assert!(control.shared.cells.iter().all(|cpu| cpu.safe.load(SEQ)));
            },
        )
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::Stopped);
        assert!(report.cpus.iter().all(|cpu| cpu.retired == 0));
    }

    #[test]
    fn two_workers_loading_one_available_tss_cannot_both_commit_tr() {
        const TSS: u64 = 0x18;
        const AVAILABLE: u64 = 0x0000_8900_0000_0067;
        const BASE_HIGH: u64 = 0x1234;
        let mut board = board(2);
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        system(&mut board, false);
        patch(&mut board, GDT_AT + TSS, &AVAILABLE.to_le_bytes());
        patch(&mut board, GDT_AT + TSS + 8, &BASE_HIGH.to_le_bytes());
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            patch(&mut board, rip, &[0x0f, 0x00, 0xd8, 0xf4]); // LTR AX; HLT
            let mut guest = long_state(rip, stack + 0x800, cr3, true);
            guest.gpr[Register::Rax as usize] = TSS;
            guest.gdtr.as_mut().unwrap().limit = (TSS + 15) as u16;
            install(&mut board, cpu, guest, 0xd01);
        }

        let entered = AtomicUsize::new(0);
        let (report, ()) = run_threads(
            &mut board,
            config(16, 64),
            &|call| {
                let deadline = Instant::now() + Duration::from_secs(60);
                entered.fetch_or(1 << call.cpu, SEQ);
                while entered.load(SEQ) != 3 {
                    assert!(Instant::now() < deadline, "both workers must reach LTR");
                    thread::yield_now();
                }
                fixture_quantum(call)
            },
            |control| assert!(control.wait_finished(Duration::from_secs(60))),
        )
        .unwrap();

        let ParallelFinish::Error {
            cpu: loser,
            error: FirmwareBoardError::VcpuQuantum { detail, .. },
        } = &report.finished
        else {
            panic!("the second LTR must fault: {report:?}");
        };
        assert!(
            detail.contains("vector: 13") && detail.contains("error_code: Some(24)"),
            "{detail}"
        );
        let winner = 1 - *loser;
        let tr = board.vcpu(winner).unwrap().state.tr.as_ref().unwrap();
        assert_eq!(tr.selector, TSS as u16);
        assert_eq!(tr.base, BASE_HIGH << 32);
        assert_eq!(tr.access, 0x8b);
        assert!(board.vcpu(*loser).unwrap().state.tr.is_none());
        assert_eq!(report.cpus[*loser].retired, 0);
        assert!(report.cpus.iter().all(|cpu| cpu.split_locks == 0));
        let image = read(&mut board, GDT_AT + TSS, 16);
        assert_eq!(
            u64::from_le_bytes(image[..8].try_into().unwrap()),
            AVAILABLE | (1 << 41)
        );
        assert_eq!(
            u64::from_le_bytes(image[8..].try_into().unwrap()),
            BASE_HIGH
        );
    }

    #[test]
    fn interpreter_keeps_the_fault_limit_across_quantum_boundaries() {
        const LIMIT: u64 = 256;
        const STACK_TOP: u64 = STACK_0 + 0x4800;
        let mut board = board(1);
        let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
        system(&mut board, false);
        let mut gate = read(&mut board, IDT_AT + u64::from(TO_BSP) * 16, 16);
        gate[..2].copy_from_slice(&(CODE_0 as u16).to_le_bytes());
        gate[6..8].copy_from_slice(&((CODE_0 >> 16) as u16).to_le_bytes());
        patch(&mut board, IDT_AT + 14 * 16, &gate);
        patch(&mut board, CODE_0, &[0xf0, 0xff, 0x03]); // LOCK INC dword [RBX]
        let mut state = long_state(CODE_0, STACK_TOP, cr3, true);
        state.gpr[Register::Rbx as usize] = 0x4000_0000; // An absent PDPT entry.
        install(&mut board, 0, state, 0xd01);

        let (report, ()) = run_threads(
            &mut board,
            config(64, 1024),
            &|call| {
                let memory = call.env.bus.physical_memory();
                let frame =
                    GuestPhysicalAddress::new(call.vcpu.state.gpr[Register::Rsp as usize] - 8);
                let before = memory.code_page_generation(frame).unwrap();
                // Split the fault chain at each newly written frame without retiring a step.
                let mut stop =
                    || (call.stop)() || memory.code_page_generation(frame).unwrap() != before;
                with_set(|set| {
                    run_vcpu_set_quantum_shared(
                        call.env,
                        call.vcpu,
                        call.cpu,
                        call.lapic,
                        call.source,
                        Some(call.gate),
                        call.budget,
                        &mut stop,
                        set,
                        call.consecutive_faults,
                        call.machine_stop,
                        call.nvme_pending,
                    )
                })
            },
            |control| assert!(control.wait_finished(Duration::from_secs(60))),
        )
        .unwrap();

        assert!(
            matches!(&report.finished, ParallelFinish::Error {
            cpu: 0, error: FirmwareBoardError::VcpuQuantum { detail, .. }
        } if detail.contains("RepeatLimit")),
            "{report:?}"
        );
        assert_eq!(report.cpus[0].calls, LIMIT);
        assert_eq!(report.cpus[0].retired, 0);
        assert_eq!(
            board.state().gpr[Register::Rsp as usize],
            STACK_TOP - 48 * LIMIT
        );
    }

    fn config(quantum: u64, budget: u64) -> ParallelConfig {
        ParallelConfig {
            quantum,
            budget,
            split_timeout: Duration::from_secs(20),
            spin_duration: Duration::from_micros(50),
            end_when_idle: true,
            pre_sleep: None,
            pre_park: None,
            barrier_window: None,
            standing_window: None,
            cohort_quiet: None,
            cohort_lost: None,
            qos_error: None,
        }
    }

    /// The run does not end when everything sleeps: the test posts the events itself.
    fn open_config(quantum: u64) -> ParallelConfig {
        ParallelConfig {
            end_when_idle: false,
            ..config(quantum, u64::MAX)
        }
    }

    fn run<R>(
        board: &mut LoadedFirmwareBoard,
        config: ParallelConfig,
        controller: impl FnOnce(&ParallelControl<'_, '_>) -> R,
    ) -> (ParallelReport, R) {
        run_threads(board, config, &fixture_quantum, controller).expect("the board splits")
    }

    #[test]
    fn device_clock_failure_preserves_the_retired_guest_prefix() {
        let mut board = board(2);
        let cr3 = tables(&mut board, TABLES_0, 0x80_0000, 0);
        let code = mov_eax(1);
        patch(&mut board, CODE_0, &code);
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, cr3, false),
            0xD01,
        );

        let (result, ()) = run_threads(
            &mut board,
            config(1, 1),
            &|call| {
                let mut completed = fixture_quantum(call)?;
                completed.device_ns = u64::MAX;
                Ok(completed)
            },
            |control| assert!(control.wait_finished(Duration::from_secs(5))),
        )
        .unwrap();
        assert_eq!(
            result.finished,
            ParallelFinish::Error {
                cpu: 0,
                error: FirmwareBoardError::Config("parallel: the clock refused the device charge"),
            }
        );
        assert_eq!(result.cpus[0].retired, 1);
        assert_eq!(board.state().rip, CODE_0 + code.len() as u64);
        assert_eq!(board.state().gpr[Register::Rax as usize], 1);
    }

    #[test]
    fn two_running_vcpus_cannot_both_retire_the_last_budgeted_instruction() {
        const TIMEOUT: Duration = Duration::from_secs(10);
        let mut board = board(2);
        for (cpu, (code, stack, root)) in [(CODE_0, STACK_0, TABLES_0), (CODE_1, STACK_1, TABLES_1)]
            .into_iter()
            .enumerate()
        {
            let cr3 = tables(&mut board, root, 0x80_0000, 0);
            patch(&mut board, code, &mov_eax(1));
            install(&mut board, cpu, long_state(code, stack, cr3, false), 0xD01);
        }
        let admitted = AtomicUsize::new(0);
        let release = AtomicBool::new(false);
        let (report, ()) = run_threads(
            &mut board,
            config(1, 1),
            &|call| {
                assert_eq!(call.budget, 1);
                let executed = fixture_quantum(call)?;
                assert_eq!(executed.retired, 1);
                // Keep the real retirement uncharged until the competing worker has tried
                // to enter the scheduler with the same remaining budget.
                admitted.fetch_add(1, SEQ);
                while !release.load(SEQ) {
                    thread::yield_now();
                }
                Ok(executed)
            },
            |control| {
                let ready = control.wait_until(TIMEOUT, || {
                    let count = admitted.load(SEQ);
                    count == 2 || (count == 1 && control.shared.remaining.load(SEQ) == 0)
                });
                let finished_before_retirement = control.is_finished();
                release.store(true, SEQ);
                assert!(ready, "workers did not reach the instruction boundary");
                assert!(!finished_before_retirement);
                assert!(control.wait_finished(TIMEOUT));
            },
        )
        .unwrap();
        assert_joined(&report, 2);
        assert_eq!(report.finished, ParallelFinish::BudgetExhausted);
        assert_eq!(report.cpus.iter().map(|cpu| cpu.retired).sum::<u64>(), 1);
        assert_eq!(admitted.load(SEQ), 1);
        assert_eq!(board.clock().now_ns(), 1);
    }

    #[test]
    fn a_short_quantum_returns_its_unused_retirement_credits() {
        let mut board = board(1);
        let cr3 = tables(&mut board, TABLES_0, 0x80_0000, 0);
        patch(&mut board, CODE_0, &[mov_eax(1), mov_eax(2)].concat());
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, cr3, false),
            0xD01,
        );

        let calls = AtomicUsize::new(0);
        let (report, ()) = run_threads(
            &mut board,
            config(8, 2),
            &|call| {
                let index = calls.fetch_add(1, SEQ);
                assert_eq!(call.budget, [2, 2, 1][index]);
                if index == 0 {
                    return Ok(Executed::default());
                }
                fixture_quantum(QuantumCall { budget: 1, ..call })
            },
            |control| assert!(control.wait_finished(Duration::from_secs(10))),
        )
        .unwrap();
        assert_joined(&report, 1);
        assert_eq!(report.finished, ParallelFinish::BudgetExhausted);
        assert_eq!(report.cpus[0].retired, 2);
        assert_eq!(report.cpus[0].calls, 3);
        assert_eq!(board.clock().now_ns(), 2);
    }

    #[test]
    fn sipi_telemetry_samples_serialized_retirements_and_absence() {
        let mut board = board(3);
        let second_call = AtomicBool::new(false);
        let release = AtomicBool::new(false);
        let (report, ()) = run_threads(
            &mut board,
            open_config(8),
            &|call| {
                assert_eq!(call.cpu, 0);
                if !second_call.swap(true, SEQ) {
                    Ok(Executed {
                        retired: 3,
                        ..Executed::default()
                    })
                } else {
                    while !release.load(SEQ) && !(call.stop)() {
                        thread::yield_now();
                    }
                    Ok(Executed::default())
                }
            },
            |control| {
                assert!(control.wait_until(WAIT, || control.retired()[0] == 3));
                assert_eq!(control.cpu_report(1).first_sipi_vector, None);
                control.lapic(0).unwrap().write_icr(0, 1, 0x062a).unwrap();
                assert!(
                    control.wait_until(WAIT, || control.cpu_report(1).first_sipi_retired.is_some())
                );
                let ap = control.cpu_report(1);
                assert_eq!(ap.first_sipi_vector, Some(0x2a));
                assert_eq!(ap.first_sipi_retired, Some(3));
                release.store(true, SEQ);
            },
        )
        .unwrap();
        assert_eq!(report.cpus[1].first_sipi_vector, Some(0x2a));
        assert_eq!(report.cpus[1].first_sipi_retired, Some(3));
        for cpu in [0, 2] {
            assert_eq!(report.cpus[cpu].first_sipi_vector, None);
            assert_eq!(report.cpus[cpu].first_sipi_retired, None);
        }
    }

    #[test]
    fn a_stop_before_the_first_quantum_reports_each_vcpus_initial_state() {
        use crate::smp_scheduler::{QuantumPolicy, SmpScheduler, StopRequest};
        use crate::vm_snapshot::VmSnapshot;
        use od_isa::real_mode_exec::EFLAGS_IF;

        const VCPU_COUNT: usize = 3;
        const ALL_ARRIVED: usize = (1 << VCPU_COUNT) - 1;
        const TIMEOUT: Duration = Duration::from_secs(10);
        static ARRIVED: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: AtomicBool = AtomicBool::new(false);

        fn hold_first_barrier(cpu: usize) {
            ARRIVED.fetch_or(1 << cpu, SEQ);
            while !RELEASE.load(SEQ) {
                thread::yield_now();
            }
        }

        let mut board = board(VCPU_COUNT);
        let bsp = board.vcpu_mut(0).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags |= u64::from(EFLAGS_IF);
        let restarting = board.vcpu_mut(2).unwrap();
        restarting.state.activity = Some(CpuActivity::Running);
        restarting.legacy = None;
        restarting.skip_first_boundary = true;
        let scheduler =
            SmpScheduler::new(VCPU_COUNT, QuantumPolicy::Fixed(8), StopRequest::new()).unwrap();
        let config = ParallelConfig {
            barrier_window: Some(hold_first_barrier),
            ..open_config(8)
        };
        let (report, ()) = run_threads(
            &mut board,
            config,
            &|_| panic!("STOP must precede the first guest quantum"),
            |control| {
                let arrived = control.wait_until(TIMEOUT, || ARRIVED.load(SEQ) == ALL_ARRIVED);
                if !arrived {
                    RELEASE.store(true, SEQ);
                }
                assert!(arrived, "workers did not reach the first barrier");

                let proof = thread::scope(|scope| {
                    let release_on_stop = scope.spawn(|| {
                        let saw_stop = control.wait_until(TIMEOUT, || control.stopped());
                        RELEASE.store(true, SEQ);
                        saw_stop
                    });
                    let proof = control.stop_all(TIMEOUT);
                    assert!(release_on_stop.join().unwrap(), "STOP was never published");
                    proof.unwrap()
                });
                assert_eq!(
                    proof.acks,
                    [
                        StopAck::Asleep(SchedActivity::Halted),
                        StopAck::Asleep(SchedActivity::WaitForSipi),
                        StopAck::RepRestart,
                    ]
                );
                assert_eq!(proof.now_ns, 0);
                assert!(control.shared.cells[0].if_set.load(SEQ));
                assert!(VmSnapshot::take_parallel(control, &proof, &scheduler).is_ok());
            },
        )
        .unwrap();
        assert_joined(&report, VCPU_COUNT);
        assert_eq!(report.finished, ParallelFinish::Stopped);
        assert!(report.cpus.iter().all(|cpu| cpu.retired == 0));
    }

    #[test]
    fn a_stopped_vcpu_edit_is_reflected_in_the_next_stop_proof() {
        use crate::smp_scheduler::{QuantumPolicy, SmpScheduler, StopRequest};
        use crate::vm_snapshot::{SnapshotError, VmSnapshot};
        use od_isa::real_mode_exec::EFLAGS_IF;

        const TIMEOUT: Duration = Duration::from_secs(10);
        let mut board = board(2);
        let bsp = board.vcpu_mut(BOOT_VCPU_INDEX).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags &= !u64::from(EFLAGS_IF);
        let scheduler = SmpScheduler::new(2, QuantumPolicy::Fixed(8), StopRequest::new()).unwrap();

        let (report, ()) = run_threads(
            &mut board,
            open_config(8),
            &|_| panic!("the board must remain stopped"),
            |control| {
                let before = control.stop_all(TIMEOUT).unwrap();
                assert_eq!(
                    before.acks[BOOT_VCPU_INDEX],
                    StopAck::Asleep(SchedActivity::Halted)
                );
                control
                    .with_vcpu(BOOT_VCPU_INDEX, |vcpu| {
                        vcpu.state.activity = Some(CpuActivity::Running);
                        vcpu.state.rflags |= u64::from(EFLAGS_IF);
                        vcpu.skip_first_boundary = true;
                    })
                    .unwrap();

                let after = control.stop_all(TIMEOUT).unwrap();
                assert_eq!(after.now_ns, before.now_ns);
                assert_eq!(after.acks[BOOT_VCPU_INDEX], StopAck::RepRestart);
                assert_eq!(control.activity(BOOT_VCPU_INDEX), SchedActivity::Running);
                assert!(control.shared.cells[BOOT_VCPU_INDEX].if_set.load(SEQ));
                assert_eq!(
                    VmSnapshot::take_parallel(control, &before, &scheduler),
                    Err(SnapshotError::StaleSafePoint)
                );
                let snapshot = VmSnapshot::take_parallel(control, &after, &scheduler).unwrap();
                assert!(snapshot.vcpus()[BOOT_VCPU_INDEX].skip_first_boundary);
            },
        )
        .unwrap();
        assert_joined(&report, 2);
        assert_eq!(report.finished, ParallelFinish::Stopped);
        assert!(report.cpus.iter().all(|cpu| cpu.retired == 0));
    }

    fn assert_joined(report: &ParallelReport, vcpus: usize) {
        assert_eq!(report.threads_started, vcpus, "{report:?}");
        assert_eq!(
            report.threads_exited, vcpus,
            "no vCPU thread is left: {report:?}"
        );
    }

    fn cell(control: &ParallelControl<'_, '_>, at: u64) -> u32 {
        control
            .bus()
            .physical_memory()
            .load_u32(GuestPhysicalAddress::new(at))
            .unwrap()
    }

    const WAIT: Duration = Duration::from_secs(60);

    #[test]
    fn idle_frame_coalescing_survives_overlapping_idle_checks() {
        use std::sync::atomic::AtomicBool;
        struct WakeAt(crate::VirtualClockHandle);
        impl BoardIrqSource for WakeAt {
            fn pending_vector(&self) -> Option<u8> {
                None
            }
            fn acknowledge(&mut self, _: u8) {}
            fn next_deadline_ns(&self) -> Option<u64> {
                self.wake_ns()
            }
            fn wake_ns(&self) -> Option<u64> {
                (self.0.snapshot().now_ns() < 10).then_some(10)
            }
        }
        let mut board = board(2);
        board.set_irq_source(Box::new(WakeAt(board.clock_handle().clone())));
        let bsp = board.vcpu_mut(0).unwrap();
        bsp.state.activity = Some(od_isa::CpuActivity::Halted);
        bsp.state.rflags |= 1 << 9;
        let first_frame = AtomicBool::new(false);
        let release = AtomicBool::new(false);
        let seen = Mutex::new(Vec::new());
        let callback = |now, retired, _: &crate::MachineBus, _: &crate::DisplayHandle| {
            lock(&seen).push((now, retired));
            if now == 3 {
                first_frame.store(true, SEQ);
                let deadline = Instant::now() + Duration::from_secs(5);
                while !release.load(SEQ) && Instant::now() < deadline {
                    thread::yield_now();
                }
            }
        };
        let frames = ParallelFrameObserver::new(3, &callback).unwrap();
        let (report, (first, reached)) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                budget: 100,
                ..ParallelConfig::default()
            },
            &|_| panic!("a halted CPU cannot retire"),
            None,
            ThreadRunOptions {
                windows: true,
                source_free: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: false,
                frame_observer: Some(&frames),
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| {
                let first = control.wait_until(Duration::from_secs(5), || first_frame.load(SEQ));
                let reached = thread::scope(|scope| {
                    let other = scope.spawn(|| control.shared.idle_check());
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while control.clock.snapshot().now_ns() < 10 && Instant::now() < deadline {
                        thread::yield_now();
                    }
                    let reached = control.clock.snapshot().now_ns() >= 10;
                    release.store(true, SEQ);
                    other.join().unwrap();
                    reached
                });
                assert!(control.wait_finished(Duration::from_secs(5)));
                (first, reached)
            },
        )
        .unwrap();
        assert!(
            first && reached,
            "a second idle check must advance to the real wake"
        );
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        assert_eq!(*lock(&seen), [(3, 0), (10, 0)]);
    }

    #[test]
    fn irq_epoch_invalidates_warm_bsp_cache_through_real_wake_sink() {
        use crate::firmware_board::vcpu_quantum::BootProcessorSource;
        use crate::irq_source::{IrqBoundaryHook, IrqCounters};
        use crate::lapic_irq_source::LapicIrqSource;
        use crate::paged_memory_adapter::poll_pending_irq;
        let lapic = crate::LocalApic::with_cpus(2).unwrap();
        let (a0, a1) = (lapic.handle_for(0).unwrap(), lapic.handle_for(1).unwrap());
        a0.set_global_enabled(true).unwrap();
        a1.set_global_enabled(true).unwrap();
        a0.0.lock().unwrap().cpus[0].local.svr = 0x1ff;
        let kicks = Arc::new(Kicks::new(None, 2));
        let wake = kicks.clone();
        a0.set_wake_sink(Some(Arc::new(move |cpu| wake.kick_irq(cpu))));
        let mut inert = NoIrqSource;
        let source_ref: &mut dyn BoardIrqSource = &mut inert;
        let locked = SpinMutex::new(source_ref);
        let mut scoped = ScopedBoardSource(&locked);
        assert!(scoped.stable_between_device_accesses());
        let mut source = BootProcessorSource::new(
            &mut scoped,
            LapicIrqSource::new(a0.clone()).with_epoch(kicks.cells[0].irq_epoch.clone()),
        );
        let accesses = AtomicU64::new(0);
        let mut counters = IrqCounters::default();
        let mut hook = IrqBoundaryHook {
            source: &mut source,
            counters: &mut counters,
            delivered_mirror: None,
            boundary_flags: 0,
            device_accesses: Some(&accesses),
            polled: None,
            observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
            cr8: None,
        };
        let mut state = od_isa::LongModeState::default();
        state.rflags = 0x202;
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        assert_eq!(poll_pending_irq(&mut hook, &state), None);
        let prior_epoch = hook.polled.unwrap().epoch;
        a1.write_icr(1, 0, 0x51).unwrap();
        assert!(kicks.flag(0));
        assert_ne!(hook.source.pending_vector_epoch(), prior_epoch);
        assert_eq!(poll_pending_irq(&mut hook, &state), Some(0x51));
        a0.set_wake_sink(None);
    }

    #[test]
    fn irq_epoch_invalidates_warm_ap_cache_after_peer_ipi() {
        use crate::irq_source::{Cr8TprLink, IrqBoundaryHook, IrqCounters, boundary_flags};
        use crate::lapic_irq_source::LapicIrqSource;
        use crate::paged_memory_adapter::poll_pending_irq;
        let lapic = crate::LocalApic::with_cpus(2).unwrap();
        let (a0, a1) = (lapic.handle_for(0).unwrap(), lapic.handle_for(1).unwrap());
        a0.set_global_enabled(true).unwrap();
        a1.set_global_enabled(true).unwrap();
        a1.0.lock().unwrap().cpus[1].local.svr = 0x1ff;
        let native = Arc::new(AtomicU8::new(0));
        let kicks = Arc::new(Kicks::new(
            Some(vec![Arc::new(AtomicU8::new(0)), native.clone()]),
            2,
        ));
        let wake = kicks.clone();
        a0.set_wake_sink(Some(Arc::new(move |cpu| wake.kick_irq(cpu))));
        let mut source =
            LapicIrqSource::new(a1.clone()).with_epoch(kicks.cells[1].irq_epoch.clone());
        let cell = std::cell::Cell::new(0);
        let link = Cr8TprLink::new(&cell, a1.clone());
        let accesses = AtomicU64::new(0);
        let mut counters = IrqCounters::default();
        let mut hook = IrqBoundaryHook {
            source: &mut source,
            counters: &mut counters,
            delivered_mirror: None,
            boundary_flags: boundary_flags(false, Some(&link)),
            device_accesses: Some(&accesses),
            polled: None,
            observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
            cr8: Some(&link),
        };
        let mut state = od_isa::LongModeState::default();
        state.rflags = 0x202;
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        assert_eq!(poll_pending_irq(&mut hook, &state), None);
        #[cfg(feature = "lock-wait-metrics")]
        let before = a1.0.metrics().acquisition_count;
        for _ in 0..100 {
            assert_eq!(poll_pending_irq(&mut hook, &state), None);
        }
        #[cfg(feature = "lock-wait-metrics")]
        assert_eq!(
            a1.0.metrics().acquisition_count,
            before,
            "warm boundaries must not lock APIC for TPR or vector"
        );
        std::thread::scope(|scope| {
            scope
                .spawn(|| a0.write_icr(0, 1, 0x51).unwrap())
                .join()
                .unwrap();
        });
        assert!(kicks.flag(1));
        assert_eq!(native.load(SEQ), 1);
        assert_eq!(poll_pending_irq(&mut hook, &state), Some(0x51));
        cell.set(6);
        assert_eq!(poll_pending_irq(&mut hook, &state), None);
        assert_eq!(a1.tpr(), 0x60);
        // IA32_APIC_BASE changes use this same path and do not touch the bus.
        let epoch_before = kicks.cells[1]
            .irq_epoch
            .load(std::sync::atomic::Ordering::Acquire);
        a1.set_global_enabled(false).unwrap();
        assert!(
            kicks.cells[1]
                .irq_epoch
                .load(std::sync::atomic::Ordering::Acquire)
                > epoch_before
        );
        assert_eq!(poll_pending_irq(&mut hook, &state), None);
        assert_eq!(cell.get(), 0, "APIC disable reset TPR and must refresh CR8");
        a0.set_wake_sink(None);
    }

    /// The wake sink hears every request posted to a Local APIC (a Fixed vector from a device or
    /// an IPI, INIT, SIPI, NMI), with the index of the target, and nothing the vCPU does to itself
    /// by reading; a snapshot restore keeps it; with no sink nothing is called.
    #[test]
    fn the_wake_sink_hears_every_request_posted_to_a_local_apic() {
        let lapic = crate::LocalApic::with_cpus(2).unwrap();
        let (a0, a1) = (lapic.handle_for(0).unwrap(), lapic.handle_for(1).unwrap());
        a0.set_global_enabled(true).unwrap();
        a1.set_global_enabled(true).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let seen = Arc::clone(&seen);
            Arc::new(move |cpu: usize| lock(&seen).push(cpu))
        };
        a0.set_wake_sink(Some(sink));
        let heard = || std::mem::take(&mut *lock(&seen));
        a1.request_fixed_edge(0x40).unwrap();
        assert_eq!(heard(), vec![1], "a device vector");
        a0.write_icr(0, 1, 0x41).unwrap();
        assert_eq!(heard(), vec![1], "a Fixed IPI");
        a0.write_icr(0, 0, 0x42).unwrap();
        assert_eq!(heard(), vec![0], "a Fixed IPI to itself");
        a0.write_icr(0, 1, 0xC500).unwrap();
        assert_eq!(heard(), vec![1], "INIT");
        a0.write_icr(0, 1, 0x0608).unwrap();
        assert_eq!(heard(), vec![1], "SIPI");
        a0.write_icr(0, 1, 0x0400).unwrap();
        assert_eq!(heard(), vec![1], "NMI");
        let _ = (
            a1.pending(),
            a1.eligible(),
            a1.vector_state(0x40),
            a1.pending_nmi(),
        );
        assert_eq!(heard(), Vec::<usize>::new(), "reading posts nothing");
        let state = a0.snapshot_pair();
        a0.restore_pair(&state).unwrap();
        a1.request_fixed_edge(0x43).unwrap();
        assert_eq!(heard(), vec![1], "a restore keeps the sink");
        a0.set_wake_sink(None);
        a1.request_fixed_edge(0x44).unwrap();
        assert_eq!(heard(), Vec::<usize>::new(), "no sink, no call");
    }

    #[test]
    fn two_vcpu_threads_exchange_fixed_ipis_and_end_asleep() {
        let mut board = exchange_board();
        let (report, ()) = run(&mut board, config(32, 1_000_000), |control| {
            assert!(control.wait_finished(WAIT), "the run does not end");
        });
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_eq!(report.idle_heals, 0);
        assert_joined(&report, 2);
        assert_eq!(board.vcpu(0).unwrap().activity(), CpuActivity::Halted);
        assert_eq!(board.vcpu(1).unwrap().activity(), CpuActivity::Halted);
        assert_eq!(dword(&mut board, COUNTER_1), ROUNDS);
        assert_eq!(dword(&mut board, COUNTER_0), ROUNDS);
        for cpu in 0..2 {
            for vector in [TO_AP, TO_BSP] {
                assert_eq!(
                    board.local_apic_of(cpu).unwrap().vector_state(vector),
                    (false, false),
                    "cpu {cpu} vector {vector:#x}"
                );
            }
        }
        // The wake sink and the execution mode are back to what the board had.
        assert_eq!(board.execution_mode(), ExecutionMode::Interleaved);
    }

    #[test]
    #[ignore = "release A/B benchmark; run the built test binary under nice -n -5 /usr/bin/time -lp"]
    fn two_vcpu_fixed_ipi_exchange_spin_ab_benchmark() {
        assert!(!cfg!(debug_assertions), "release build required");
        let pid = std::process::id();
        let output = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "uid=", "-o", "nice="])
            .output()
            .expect("ps must inspect the benchmark process");
        assert!(output.status.success());
        let fields = String::from_utf8(output.stdout).unwrap();
        let values: Vec<i32> = fields
            .split_whitespace()
            .map(|value| value.parse().unwrap())
            .collect();
        assert_eq!(values.len(), 2);
        assert_ne!(values[0], 0, "benchmark PID {pid} must not run as root");
        assert_eq!(values[1], -5, "benchmark PID {pid} must have NI -5");

        const WARMUP_PAIRS: usize = 1;
        const MEASURED_PAIRS: usize = 5;
        const EXCHANGE_ROUNDS: u32 = 1_000;
        fn sample(spin_duration: Duration, rounds: u32) -> (u128, u64) {
            // Board construction stays outside the wall interval; every run performs the same
            // fixed IPI→HLT guest exchange with an exact guest request/reply count.
            let mut board = long_exchange_board(rounds);
            let config = ParallelConfig {
                spin_duration,
                ..config(32, 10_000_000)
            };
            let started = Instant::now();
            let (report, ()) = run(&mut board, config, |control| {
                assert!(control.wait_finished(WAIT), "the run does not end");
            });
            let elapsed_ns = started.elapsed().as_nanos();
            assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
            assert_eq!((report.threads_started, report.threads_exited), (2, 2));
            assert_eq!(dword(&mut board, COUNTER_1), rounds);
            assert_eq!(dword(&mut board, COUNTER_0), rounds);
            assert_eq!(board.vcpu(0).unwrap().activity(), CpuActivity::Halted);
            assert_eq!(board.vcpu(1).unwrap().activity(), CpuActivity::Halted);
            for cpu in 0..2 {
                for vector in [TO_AP, TO_BSP] {
                    assert_eq!(
                        board.local_apic_of(cpu).unwrap().vector_state(vector),
                        (false, false),
                        "cpu {cpu} vector {vector:#x}"
                    );
                }
            }
            (elapsed_ns, report.cpus.iter().map(|cpu| cpu.retired).sum())
        }
        println!(
            "spin_exchange A/B: two active vCPUs; fixed IPI↔HLT; rounds_per_direction={EXCHANGE_ROUNDS}; warmup_pairs={WARMUP_PAIRS}; measured_pairs={MEASURED_PAIRS}; wall timer covers run_threads setup/start/exchange/join; outer /usr/bin/time -lp reports aggregate process user/sys CPU"
        );
        for pair in 0..(WARMUP_PAIRS + MEASURED_PAIRS) {
            let order = if pair % 2 == 0 {
                [("50us", Duration::from_micros(50)), ("0us", Duration::ZERO)]
            } else {
                [("0us", Duration::ZERO), ("50us", Duration::from_micros(50))]
            };
            for (variant, spin) in order {
                let (wall_ns, retired) = sample(spin, EXCHANGE_ROUNDS);
                if pair >= WARMUP_PAIRS {
                    println!(
                        "pair={} variant={} spin_us={} wall_ns={} rounds_per_direction={} retired={}",
                        pair - WARMUP_PAIRS,
                        variant,
                        spin.as_micros(),
                        wall_ns,
                        EXCHANGE_ROUNDS,
                        retired
                    );
                }
            }
        }
    }

    #[test]
    fn the_exchange_is_right_every_time_under_every_quantum() {
        for quantum in [1u64, 2, 3, 7, 100, 1024] {
            for _ in 0..25 {
                let mut board = exchange_board();
                let (report, ()) = run(&mut board, config(quantum, 1_000_000), |control| {
                    assert!(control.wait_finished(WAIT), "quantum {quantum}: no end");
                });
                assert_eq!(
                    report.finished,
                    ParallelFinish::AllIdle,
                    "quantum {quantum}: {report:?}"
                );
                assert_joined(&report, 2);
                assert_eq!(report.idle_heals, 0, "quantum {quantum}: {report:?}");
                assert_eq!(dword(&mut board, COUNTER_1), ROUNDS, "quantum {quantum}");
                assert_eq!(dword(&mut board, COUNTER_0), ROUNDS, "quantum {quantum}");
            }
        }
    }

    /// A vCPU asleep in `HLT` with IF = 1 and its Local APIC enabled, the boot processor asleep for
    /// good (IF = 0): the fixture of the wake-up tests.
    fn sleeping_ap_board() -> LoadedFirmwareBoard {
        let mut board = board(2);
        system(&mut board, false);
        patch(&mut board, CODE_1, &ap_program(false));
        let cr3_1 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3_1, true),
            0xD01,
        );
        let mut sleeper = long_state(CODE_0, STACK_0, cr3_1, false);
        sleeper.rflags = 2;
        sleeper.activity = Some(CpuActivity::Halted);
        install(&mut board, 0, sleeper, 0xD01);
        board
    }

    /// The same, but the boot processor runs a loop (`jmp .`, IF = 0) for good: the machine is never
    /// all idle, so the idle arbiter cannot heal a lost wake-up by finding the pending vector of a
    /// sleeper (it does when everything sleeps), and a thread that sleeps through a post stays
    /// asleep.
    fn sleeping_ap_board_with_a_busy_boot_processor() -> LoadedFirmwareBoard {
        let mut board = sleeping_ap_board();
        patch(&mut board, CODE_0, &[0xEB, 0xFE]);
        let cr3_1 = board.vcpu(1).unwrap().state.cr3.unwrap();
        install(
            &mut board,
            0,
            {
                let mut spinner = long_state(CODE_0, STACK_0, cr3_1, false);
                spinner.rflags = 2;
                spinner
            },
            0xD01,
        );
        board
    }

    fn wait_for_sleep(control: &ParallelControl<'_, '_>, cpu: usize) {
        assert!(
            control.wait_until(WAIT, || {
                control.activity(cpu) == SchedActivity::Halted && control.cpu_report(cpu).sleeps > 0
            }),
            "vCPU {cpu} does not go to sleep"
        );
    }

    /// Step 2: a kick that comes right before the vCPU falls asleep is not lost. The controller
    /// posts the next IPI after a delay of a different length every round, the moment it sees the
    /// handler's count, so the post sweeps the path of the AP from the `IRETQ` to the park (some
    /// IPIs come before the AP has halted and need no wake, some after it sleeps): thousands of
    /// times, each wait bounded. The window itself is held open by the test below.
    #[test]
    fn a_wake_up_posted_around_the_sleep_is_never_lost() {
        wake_up_around_the_sleep(3000);
    }

    /// The long form: `OD_S6_WAKE_ROUNDS` rounds (default 50 000).
    #[test]
    #[ignore = "long: OD_S6_WAKE_ROUNDS=50000 cargo test --release -p od-machine --offline --lib -- --ignored parallel_run::tests::wake_up_many_rounds --nocapture"]
    fn wake_up_many_rounds() {
        let rounds = std::env::var("OD_S6_WAKE_ROUNDS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(50_000);
        wake_up_around_the_sleep(rounds);
        wake_up_between_the_look_and_the_park(rounds / 10, false);
    }

    fn wake_up_around_the_sleep(rounds: u32) {
        let mut board = sleeping_ap_board_with_a_busy_boot_processor();
        let lapic = board.local_apic_of(1).unwrap();
        let sender = board.local_apic_of(0).unwrap();
        let rounds_total = rounds;
        let (report, ()) = run(&mut board, open_config(8), |control| {
            wait_for_sleep(control, 1);
            for round in 1..=rounds_total {
                let jitter = u64::from(round).wrapping_mul(2_654_435_761) % 6000;
                for _ in 0..jitter {
                    std::hint::spin_loop();
                }
                sender.write_icr(0, 1, FIXED | u32::from(TO_AP)).unwrap();
                // A tight poll, so that the next post follows the handler's count at once.
                let deadline = Instant::now() + Duration::from_secs(20);
                while cell(control, COUNTER_1) < round {
                    assert!(
                        Instant::now() < deadline,
                        "round {round}: the IPI was lost (counter {}, vectors {:?})",
                        cell(control, COUNTER_1),
                        lapic.vector_state(TO_AP)
                    );
                    std::hint::spin_loop();
                }
            }
            // The last handler counts first and then writes its EOI: let it finish.
            assert!(
                control.wait_until(Duration::from_secs(20), || {
                    lapic.vector_state(TO_AP) == (false, false)
                        && control.activity(1) == SchedActivity::Halted
                }),
                "the last handler does not end"
            );
        });
        assert_joined(&report, 2);
        assert_eq!(dword(&mut board, COUNTER_1), rounds_total);
        assert_eq!(
            board.local_apic_of(1).unwrap().vector_state(TO_AP),
            (false, false)
        );
    }

    // The state of the injection of the test below (a plain `fn` hook cannot capture).
    static HOLD_AT_SLEEP: AtomicBool = AtomicBool::new(false);
    static HELD_AT_SLEEP: AtomicBool = AtomicBool::new(false);
    static RELEASE_SLEEP: AtomicBool = AtomicBool::new(false);
    static TEST_INJECTION: Mutex<()> = Mutex::new(());

    fn hold_vcpu_1_at_the_start_of_its_sleep(cpu: usize) {
        if cpu == 1 && HOLD_AT_SLEEP.load(Ordering::SeqCst) {
            HELD_AT_SLEEP.store(true, Ordering::SeqCst);
            while !RELEASE_SLEEP.load(Ordering::SeqCst) {
                std::hint::spin_loop();
            }
            HELD_AT_SLEEP.store(false, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_idle_arbiter_counts_recovery_of_a_pending_vector_without_a_kick() {
        let _injection = lock(&TEST_INJECTION);
        let mut board = sleeping_ap_board();
        let apic = board.local_apic_of(1).unwrap();
        let config = ParallelConfig {
            pre_sleep: Some(hold_vcpu_1_at_the_start_of_its_sleep),
            ..open_config(8)
        };
        HELD_AT_SLEEP.store(false, SEQ);
        RELEASE_SLEEP.store(false, SEQ);
        HOLD_AT_SLEEP.store(true, SEQ);

        let (report, ()) = run(&mut board, config, |control| {
            let reached = control.wait_until(WAIT, || HELD_AT_SLEEP.load(SEQ));
            let posted = reached.then(|| {
                // Put the vector behind the worker's last LAPIC look without publishing a kick.
                let wake = apic
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .wake
                    .0
                    .clone();
                apic.set_wake_sink(None);
                let posted = apic.request_fixed_edge(TO_AP);
                apic.set_wake_sink(wake);
                posted
            });
            HOLD_AT_SLEEP.store(false, SEQ);
            RELEASE_SLEEP.store(true, SEQ);
            assert!(reached, "AP did not reach the sleep window");
            posted.unwrap().unwrap();
            assert!(control.wait_until(WAIT, || {
                cell(control, COUNTER_1) == 1 && apic.vector_state(TO_AP) == (false, false)
            }));
        });
        assert_joined(&report, 2);
        assert_eq!(report.idle_heals, 1);
        assert_eq!(report.idle_jumps, 0);
    }

    /// Step 2, the window held open: the AP has looked at its Local APIC, found nothing and gone to
    /// sleep; the test holds it there (before the park), posts the IPI, and releases it. The kick
    /// that the post made (the flag, and the `unpark` token) must end the sleep at once: 500 rounds,
    /// each bounded. A kick that sets only the `unpark` token, or a flag that the sleeper clears
    /// after its look, loses it (the mutations recorded in MACHINE_CONTRACT.md, S6-34).
    #[test]
    fn a_wake_up_posted_while_the_vcpu_is_between_its_look_and_its_park_is_never_lost() {
        wake_up_between_the_look_and_the_park(500, false);
    }

    #[test]
    fn wake_up_at_spin_park_boundary() {
        wake_up_between_the_look_and_the_park(500, true);
    }

    #[test]
    #[ignore = "50,000 wake-boundary rounds"]
    fn wake_up_at_spin_park_boundary_many_rounds() {
        wake_up_between_the_look_and_the_park(50_000, true);
    }

    fn wake_up_between_the_look_and_the_park(rounds: u32, at_park: bool) {
        let _injection = lock(&TEST_INJECTION);
        let mut board = sleeping_ap_board_with_a_busy_boot_processor();
        let sender = board.local_apic_of(0).unwrap();
        let config = ParallelConfig {
            pre_sleep: (!at_park).then_some(hold_vcpu_1_at_the_start_of_its_sleep),
            pre_park: at_park.then_some(hold_vcpu_1_at_the_start_of_its_sleep),
            spin_duration: Duration::from_micros(50),
            ..open_config(8)
        };
        let rounds_total = rounds;
        HOLD_AT_SLEEP.store(false, Ordering::SeqCst);
        RELEASE_SLEEP.store(false, Ordering::SeqCst);
        let (report, ()) = run_threads(&mut board, config, &fixture_quantum, |control| {
            // Let the first sleep (the start) pass, then hold every later one.
            wait_for_sleep(control, 1);
            for round in 1..=rounds_total {
                RELEASE_SLEEP.store(false, Ordering::SeqCst);
                HELD_AT_SLEEP.store(false, Ordering::SeqCst);
                HOLD_AT_SLEEP.store(true, Ordering::SeqCst);
                // Wake the AP once, so that it comes round to its sleep and is held there.
                sender.write_icr(0, 1, FIXED | u32::from(TO_AP)).unwrap();
                let deadline = Instant::now() + Duration::from_secs(20);
                while !HELD_AT_SLEEP.load(Ordering::SeqCst) {
                    assert!(
                        Instant::now() < deadline,
                        "round {round}: the AP does not come to sleep"
                    );
                    std::hint::spin_loop();
                }
                // It has handled the IPI of this round and looked at its APIC; post the next one
                // now: between the look and the park.
                let handled = cell(control, COUNTER_1);
                sender.write_icr(0, 1, FIXED | u32::from(TO_AP)).unwrap();
                HOLD_AT_SLEEP.store(false, Ordering::SeqCst);
                RELEASE_SLEEP.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(20);
                while cell(control, COUNTER_1) < handled + 1 {
                    assert!(
                        Instant::now() < deadline,
                        "round {round}: the IPI posted between the look and the park was lost"
                    );
                    std::hint::spin_loop();
                }
                // Back to sleep (held by the next round).
                assert!(control.wait_until(Duration::from_secs(20), || {
                    control.activity(1) == SchedActivity::Halted
                }));
            }
        })
        .unwrap();
        HOLD_AT_SLEEP.store(false, Ordering::SeqCst);
        RELEASE_SLEEP.store(true, Ordering::SeqCst);
        assert_joined(&report, 2);
        assert!(dword(&mut board, COUNTER_1) >= rounds_total, "{report:?}");
    }

    #[test]
    fn four_vcpu_large_quantum_ipi_wakes_each_halted_ap_and_stop_acknowledges() {
        let mut board = board(4);
        system(&mut board, false);
        patch(&mut board, CODE_0, &[0xeb, 0xfe]);
        patch(&mut board, CODE_1, &ap_program(false));
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        let mut boot = long_state(CODE_0, STACK_0, cr3, false);
        boot.rflags = 2;
        install(&mut board, 0, boot, 0xd01);
        for cpu in 1..4 {
            install(
                &mut board,
                cpu,
                long_state(CODE_1, STACK_1 + (cpu as u64 - 1) * 0x1000, cr3, true),
                0xd01,
            );
        }
        let sender = board.local_apic_of(0).unwrap();
        let (report, ()) = run_threads(
            &mut board,
            open_config(65_536),
            &fixture_quantum,
            |control| {
                for cpu in 1..4 {
                    wait_for_sleep(control, cpu);
                }
                for cpu in 1..4 {
                    sender
                        .write_icr(0, cpu as u8, FIXED | u32::from(TO_AP))
                        .unwrap();
                    assert!(control.wait_until(WAIT, || cell(control, COUNTER_1) == cpu as u32));
                    wait_for_sleep(control, cpu);
                }
                let proof = control
                    .stop_all(WAIT)
                    .expect("all four vCPUs acknowledge STOP");
                assert_eq!(proof.acks.len(), 4);
            },
        )
        .unwrap();
        assert_joined(&report, 4);
        assert_eq!(report.finished, ParallelFinish::Stopped);
        assert_eq!(dword(&mut board, COUNTER_1), 3);
    }

    #[test]
    #[ignore = "synthetic timing: run under ordinary UID at nice -5"]
    fn descriptor_gate_three_halted_peers_microbench() {
        const PAIRS: usize = 200_000;
        let mut board = board(4);
        system(&mut board, false);
        patch(&mut board, CODE_0, &[0xeb, 0xfe]);
        patch(&mut board, CODE_1, &ap_program(false));
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        let mut boot = long_state(CODE_0, STACK_0, cr3, false);
        boot.rflags = 2;
        install(&mut board, 0, boot, 0xd01);
        for cpu in 1..4 {
            install(
                &mut board,
                cpu,
                long_state(CODE_1, STACK_1 + (cpu as u64 - 1) * 0x1000, cr3, true),
                0xd01,
            );
        }
        let sender = board.local_apic_of(0).unwrap();
        let start = AtomicBool::new(false);
        let done = AtomicBool::new(false);
        let results = Mutex::new(Vec::new());
        let (report, ()) = run_threads(
            &mut board,
            open_config(8),
            &|call| {
                if call.cpu == 0 && start.load(SEQ) && !done.load(SEQ) {
                    let mut elapsed = Vec::new();
                    for _ in 0..2 {
                        let t = Instant::now();
                        for _ in 0..PAIRS {
                            call.gate.acquire_for_descriptor().unwrap();
                            call.gate.release();
                        }
                        elapsed.push(t.elapsed());
                    }
                    *lock(&results) = elapsed;
                    done.store(true, SEQ);
                }
                fixture_quantum(call)
            },
            |control| {
                for cpu in 1..4 {
                    wait_for_sleep(control, cpu);
                    assert!(control.wait_until(WAIT, || {
                        let peer = &control.shared.cells[cpu];
                        peer.quiet.load(SEQ) && !peer.busy.load(SEQ)
                    }));
                }
                start.store(true, SEQ);
                assert!(control.wait_until(Duration::from_secs(120), || done.load(SEQ)));
                for cpu in 1..4 {
                    sender
                        .write_icr(0, cpu as u8, FIXED | u32::from(TO_AP))
                        .unwrap();
                    assert!(control.wait_until(WAIT, || cell(control, COUNTER_1) == cpu as u32));
                    wait_for_sleep(control, cpu);
                }
                control.stop_all(WAIT).expect("all vCPUs acknowledge STOP");
            },
        )
        .unwrap();
        assert_joined(&report, 4);
        assert_eq!(report.finished, ParallelFinish::Stopped);
        assert_eq!(dword(&mut board, COUNTER_1), 3);
        let times = lock(&results);
        assert_eq!(times.len(), 2);
        println!(
            "pairs={PAIRS} cold_ns={} warm_ns={} calls={:?} wakes={:?}",
            times[0].as_nanos(),
            times[1].as_nanos(),
            report.cpus.iter().map(|c| c.calls).collect::<Vec<_>>(),
            report.cpus.iter().map(|c| c.wakes).collect::<Vec<_>>()
        );
    }

    #[test]
    fn worker_gate_iretq_pair_requires_no_preserved_owner_kick() {
        let mut board = sleeping_ap_board();
        let (report, ()) = run(&mut board, open_config(8), |control| {
            let ordinary = WorkerGate {
                shared: control.shared,
                cpu: 0,
                preserve_owner_kick: false,
            };
            let pending_nmi = WorkerGate {
                shared: control.shared,
                cpu: 0,
                preserve_owner_kick: true,
            };
            assert!(ordinary.allows_iretq_read_pair());
            assert!(!pending_nmi.allows_iretq_read_pair());
        });
        assert_joined(&report, 2);
    }

    #[test]
    fn descriptor_owner_leaves_itself_and_a_sleeping_peer_unflagged() {
        let mut board = sleeping_ap_board_with_a_busy_boot_processor();
        let sender = board.local_apic_of(0).unwrap();
        let start = AtomicBool::new(false);
        let observed = AtomicBool::new(false);
        let release = AtomicBool::new(false);
        let owner_was_kicked = AtomicBool::new(false);
        let quantum = |call: QuantumCall<'_, '_>| {
            if call.cpu == 0 && !observed.load(SEQ) {
                let until = Instant::now() + WAIT;
                while !start.load(SEQ) && !(call.stop)() && Instant::now() < until {
                    thread::yield_now();
                }
                if start.load(SEQ) {
                    call.gate.acquire_for_descriptor().unwrap();
                    call.gate.release();
                    owner_was_kicked.store(
                        (call.stop)() || call.native_stop.is_some_and(|byte| byte.load(SEQ) != 0),
                        SEQ,
                    );
                    observed.store(true, SEQ);
                    while !release.load(SEQ) && Instant::now() < until {
                        thread::yield_now();
                    }
                }
            }
            fixture_quantum(call)
        };
        let (report, ()) = run_threads_with(
            &mut board,
            open_config(65_536),
            true,
            &quantum,
            None,
            |control| {
                wait_for_sleep(control, 1);
                assert!(control.wait_until(WAIT, || {
                    let peer = &control.shared.cells[1];
                    peer.quiet.load(SEQ)
                        && !peer.busy.load(SEQ)
                        && !control.shared.kicks.flag(1)
                        && control.shared.kicks.cells[1]
                            .native_stop
                            .as_ref()
                            .is_some_and(|byte| byte.load(SEQ) == 0)
                }));
                let sleeps = control.cpu_report(1).sleeps;
                start.store(true, SEQ);
                let completed = control.wait_until(WAIT, || observed.load(SEQ));
                let peer_flagged = control.shared.kicks.flag(1);
                let peer_native = control.shared.kicks.cells[1]
                    .native_stop
                    .as_ref()
                    .unwrap()
                    .load(SEQ);
                let peer_still_asleep = control.activity(1) == SchedActivity::Halted
                    && control.shared.cells[1].quiet.load(SEQ)
                    && !control.shared.cells[1].busy.load(SEQ)
                    && control.cpu_report(1).sleeps == sleeps;
                release.store(true, SEQ);
                assert!(completed, "descriptor owner did not finish");
                assert!(!owner_was_kicked.load(SEQ), "owner received its own kick");
                assert!(!peer_flagged && peer_native == 0 && peer_still_asleep);
                sender.write_icr(0, 1, FIXED | u32::from(TO_AP)).unwrap();
                assert!(control.wait_until(WAIT, || cell(control, COUNTER_1) == 1));
                wait_for_sleep(control, 1);
                let proof = control.stop_all(WAIT).expect("STOP must still acknowledge");
                assert_eq!(proof.acks.len(), 2);
            },
        )
        .unwrap();
        assert_joined(&report, 2);
        assert_eq!(dword(&mut board, COUNTER_1), 1);
    }

    #[test]
    fn event_posted_to_exclusive_waiter_survives_owner_release() {
        let mut board = board(2);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            let mut state = long_state(rip, stack, TABLES_0, false);
            state.rflags = 2; // Keep the real IRQ pending until after observation.
            install(&mut board, cpu, state, 0xd01);
            board
                .local_apic_of(cpu)
                .unwrap()
                .set_global_enabled(true)
                .unwrap();
        }
        let started = [AtomicBool::new(false), AtomicBool::new(false)];
        let arrived = AtomicUsize::new(0);
        let winner = AtomicUsize::new(NO_OWNER);
        let release = AtomicBool::new(false);
        let completed = AtomicUsize::new(0);
        let loser_saw_event = AtomicBool::new(false);
        let (report, ()) = run_threads_with(
            &mut board,
            open_config(8),
            true,
            &|call| {
                if !started[call.cpu].swap(true, SEQ) {
                    arrived.fetch_add(1, SEQ);
                    let until = Instant::now() + WAIT;
                    while arrived.load(SEQ) != 2 && Instant::now() < until {
                        thread::yield_now();
                    }
                    assert_eq!(arrived.load(SEQ), 2, "both workers must contend");
                    call.gate.acquire().unwrap();
                    if winner
                        .compare_exchange(NO_OWNER, call.cpu, SEQ, SEQ)
                        .is_ok()
                    {
                        while !release.load(SEQ) && Instant::now() < until {
                            thread::yield_now();
                        }
                    } else {
                        loser_saw_event.store(
                            (call.stop)()
                                && call.native_stop.is_some_and(|byte| byte.load(SEQ) != 0)
                                && call.lapic.vector_state(0x51).0,
                            SEQ,
                        );
                    }
                    completed.fetch_or(1 << call.cpu, SEQ);
                    call.gate.release();
                }
                Ok(Executed::default())
            },
            None,
            |control| {
                let lost = control.wait_until(WAIT, || {
                    let owner = winner.load(SEQ);
                    if owner == NO_OWNER {
                        return false;
                    }
                    let peer = &control.shared.cells[1 - owner];
                    peer.busy.load(SEQ) && peer.quiet.load(SEQ) && peer.split_losses.load(SEQ) > 0
                });
                if !lost {
                    release.store(true, SEQ);
                    panic!("no exclusive waiter reached the gate");
                }
                let loser = 1 - winner.load(SEQ);
                let kick = &control.shared.kicks.cells[loser];
                // Clear the boundary kick from contention before posting a distinct real event.
                // The vCPU is quiet inside acquire and cannot clear these fields itself.
                kick.flag.store(false, SEQ);
                kick.native_stop.as_ref().unwrap().store(0, SEQ);
                let epoch = kick.irq_epoch.load(SEQ);
                control
                    .lapic(loser)
                    .unwrap()
                    .request_fixed_edge(0x51)
                    .unwrap();
                let event_posted = kick.flag.load(SEQ)
                    && kick.native_stop.as_ref().unwrap().load(SEQ) != 0
                    && kick.irq_epoch.load(SEQ) == epoch + 1;
                release.store(true, SEQ);
                assert!(event_posted, "real IRQ did not publish its wake state");
                assert!(control.wait_until(WAIT, || completed.load(SEQ) == 3));
                assert!(
                    loser_saw_event.load(SEQ),
                    "gate release lost the real IRQ wake"
                );
                control.stop_all(WAIT).expect("STOP must still acknowledge");
            },
        )
        .unwrap();
        assert_joined(&report, 2);
        assert!(loser_saw_event.load(SEQ));
    }

    static COHORT_TEST_ENTERED: AtomicBool = AtomicBool::new(false);
    static COHORT_TEST_RELEASE: AtomicBool = AtomicBool::new(false);
    static COHORT_TEST_LOST: AtomicBool = AtomicBool::new(false);

    fn note_cohort_lost(cpu: usize) {
        assert_eq!(cpu, 0);
        COHORT_TEST_LOST.store(true, SEQ);
    }

    fn hold_cohort_quiet(cpu: usize) {
        assert_eq!(cpu, 0);
        COHORT_TEST_ENTERED.store(true, SEQ);
        let until = Instant::now() + WAIT;
        while !COHORT_TEST_RELEASE.load(SEQ) && Instant::now() < until {
            thread::yield_now();
        }
        assert!(COHORT_TEST_RELEASE.load(SEQ), "cohort test hook timed out");
    }

    #[test]
    fn cohort_quiet_handoff_preserves_irq_and_concurrent_stop() {
        COHORT_TEST_ENTERED.store(false, SEQ);
        COHORT_TEST_RELEASE.store(false, SEQ);
        COHORT_TEST_LOST.store(false, SEQ);
        let mut board = board(2);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            install(
                &mut board,
                cpu,
                long_state(rip, stack, TABLES_0, false),
                0xd01,
            );
        }
        let started = [AtomicBool::new(false), AtomicBool::new(false)];
        let ready = AtomicUsize::new(0);
        let start_zero = AtomicBool::new(false);
        let start_one = AtomicBool::new(false);
        let owner_ready = AtomicBool::new(false);
        let release_owner = AtomicBool::new(false);
        let zero_owner = AtomicBool::new(false);
        let release_zero = AtomicBool::new(false);
        let saw_irq = AtomicBool::new(false);
        let complete = AtomicUsize::new(0);
        let (report, ()) = run_threads_with(
            &mut board,
            ParallelConfig {
                cohort_quiet: Some(hold_cohort_quiet),
                cohort_lost: Some(note_cohort_lost),
                ..open_config(8)
            },
            true,
            &|call| {
                if !started[call.cpu].swap(true, SEQ) {
                    ready.fetch_or(1 << call.cpu, SEQ);
                    let start = if call.cpu == 0 {
                        &start_zero
                    } else {
                        &start_one
                    };
                    let until = Instant::now() + WAIT;
                    while !start.load(SEQ) && Instant::now() < until {
                        thread::yield_now();
                    }
                    assert!(start.load(SEQ), "controller did not start requester");
                    call.gate.acquire_for_descriptor().unwrap();
                    if call.cpu == 1 {
                        owner_ready.store(true, SEQ);
                        while !release_owner.load(SEQ) && Instant::now() < until {
                            thread::yield_now();
                        }
                        assert!(release_owner.load(SEQ), "controller did not release owner");
                    } else {
                        saw_irq.store(
                            call.lapic.vector_state(0x51).0
                                && call.native_stop.is_some_and(|byte| byte.load(SEQ) != 0),
                            SEQ,
                        );
                        zero_owner.store(true, SEQ);
                        while !release_zero.load(SEQ) && Instant::now() < until {
                            thread::yield_now();
                        }
                        assert!(
                            release_zero.load(SEQ),
                            "controller did not release second owner"
                        );
                    }
                    complete.fetch_or(1 << call.cpu, SEQ);
                    call.gate.release();
                }
                Ok(Executed::default())
            },
            None,
            |control| {
                assert!(control.wait_until(WAIT, || ready.load(SEQ) == 3));
                // A previous eligible request from CPU1 gives CPU0 the gathering hint.
                control
                    .shared
                    .last_descriptor_request
                    .store(1, Ordering::Relaxed);
                control.shared.active_descriptor_requests.store(1, SEQ);
                start_zero.store(true, SEQ);
                assert!(control.wait_until(WAIT, || COHORT_TEST_ENTERED.load(SEQ)));
                assert!(control.shared.cells[0].quiet.load(SEQ));
                assert_eq!(control.shared.split_owner.load(SEQ), NO_OWNER);
                start_one.store(true, SEQ);
                assert!(control.wait_until(WAIT, || owner_ready.load(SEQ)));
                assert_eq!(control.shared.split_owner.load(SEQ), 1);
                assert!(!control.shared.cells[1].quiet.load(SEQ));
                control.lapic(0).unwrap().request_fixed_edge(0x51).unwrap();
                assert!(
                    control.shared.kicks.cells[0]
                        .native_stop
                        .as_ref()
                        .unwrap()
                        .load(SEQ)
                        != 0
                );
                COHORT_TEST_RELEASE.store(true, SEQ);
                assert!(control.wait_until(WAIT, || COHORT_TEST_LOST.load(SEQ)));
                assert!(control.shared.cells[0].quiet.load(SEQ));
                let proof = thread::scope(|scope| {
                    let release_on_stop = scope.spawn(|| {
                        let seen = control.wait_until(WAIT, || control.stopped());
                        release_owner.store(true, SEQ);
                        let acquired = control.wait_until(WAIT, || zero_owner.load(SEQ));
                        let owner = control.shared.split_owner.load(SEQ);
                        let quiet = control.shared.cells[0].quiet.load(SEQ);
                        release_zero.store(true, SEQ);
                        (seen, acquired, owner, quiet)
                    });
                    let proof = control.stop_all(WAIT);
                    let (seen, acquired, owner, quiet) = release_on_stop.join().unwrap();
                    assert!(seen && acquired);
                    assert_eq!(owner, 0);
                    assert!(!quiet, "the new owner must clear quiet after CAS");
                    proof.expect("STOP while the owner and contender are active")
                });
                assert_eq!(complete.load(SEQ), 3);
                assert!(saw_irq.load(SEQ));
                assert_eq!(proof.acks.len(), 2);
            },
        )
        .unwrap();
        assert_joined(&report, 2);
    }

    #[test]
    fn cohort_hint_ignores_same_cpu_held_and_split_requests() {
        let mut board = sleeping_ap_board();
        let (report, ()) = run_threads_with(
            &mut board,
            open_config(8),
            true,
            &fixture_quantum,
            None,
            |control| {
                wait_for_sleep(control, 0);
                wait_for_sleep(control, 1);
                let shared = control.shared;
                assert_eq!(
                    shared.last_descriptor_request.load(Ordering::Relaxed),
                    NO_OWNER
                );
                shared.acquire_exclusive(0, false, false).unwrap();
                shared.split_release(0, false);
                assert_eq!(shared.last_descriptor_request.load(Ordering::Relaxed), 0);
                shared.acquire_exclusive(0, false, false).unwrap();
                shared.split_release(0, false);
                assert_eq!(shared.last_descriptor_request.load(Ordering::Relaxed), 0);
                shared.last_descriptor_request.store(1, Ordering::Relaxed);
                shared.acquire_exclusive(0, false, true).unwrap();
                shared.split_release(0, true);
                assert_eq!(shared.last_descriptor_request.load(Ordering::Relaxed), 1);
                shared.acquire_exclusive(0, true, false).unwrap();
                shared.split_release(0, false);
                assert_eq!(shared.last_descriptor_request.load(Ordering::Relaxed), 1);
            },
        )
        .unwrap();
        assert_joined(&report, 2);
    }

    static COHORT_TIMEOUT_HOOKS: AtomicUsize = AtomicUsize::new(0);

    fn count_timeout_gather(cpu: usize) {
        assert_eq!(cpu, 0);
        COHORT_TIMEOUT_HOOKS.fetch_add(1, SEQ);
    }

    static LOSER_TIMEOUT_ENTERED: AtomicBool = AtomicBool::new(false);
    static LOSER_TIMEOUT_RELEASE_HOOK: AtomicBool = AtomicBool::new(false);
    static LOSER_TIMEOUT_LOST: AtomicBool = AtomicBool::new(false);

    fn hold_loser_timeout_gather(cpu: usize) {
        assert_eq!(cpu, 0);
        LOSER_TIMEOUT_ENTERED.store(true, SEQ);
        let until = Instant::now() + WAIT;
        while !LOSER_TIMEOUT_RELEASE_HOOK.load(SEQ) && Instant::now() < until {
            thread::yield_now();
        }
        assert!(
            LOSER_TIMEOUT_RELEASE_HOOK.load(SEQ),
            "gather hook timed out"
        );
    }

    fn note_loser_timeout_cas(cpu: usize) {
        assert_eq!(cpu, 0);
        LOSER_TIMEOUT_LOST.store(true, SEQ);
    }

    #[test]
    fn gathered_loser_timeout_clears_quiet_without_releasing_owner() {
        LOSER_TIMEOUT_ENTERED.store(false, SEQ);
        LOSER_TIMEOUT_RELEASE_HOOK.store(false, SEQ);
        LOSER_TIMEOUT_LOST.store(false, SEQ);
        let mut board = board(2);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            install(
                &mut board,
                cpu,
                long_state(rip, stack, TABLES_0, false),
                0xd01,
            );
        }
        let started = [AtomicBool::new(false), AtomicBool::new(false)];
        let ready = AtomicUsize::new(0);
        let begin = [AtomicBool::new(false), AtomicBool::new(false)];
        let owner_ready = AtomicBool::new(false);
        let release_owner = AtomicBool::new(false);
        let release_loser = AtomicBool::new(false);
        let (sender, receiver) = std::sync::mpsc::channel();
        // Even if a controller assertion fails, do not strand either worker or the hook.
        struct ReleaseOnDrop<'a> {
            begin: &'a [AtomicBool; 2],
            owner: &'a AtomicBool,
            loser: &'a AtomicBool,
        }
        impl Drop for ReleaseOnDrop<'_> {
            fn drop(&mut self) {
                for flag in self.begin {
                    flag.store(true, SEQ);
                }
                LOSER_TIMEOUT_RELEASE_HOOK.store(true, SEQ);
                self.owner.store(true, SEQ);
                self.loser.store(true, SEQ);
            }
        }
        let (report, ()) = run_threads_with(
            &mut board,
            ParallelConfig {
                split_timeout: Duration::from_millis(50),
                cohort_quiet: Some(hold_loser_timeout_gather),
                cohort_lost: Some(note_loser_timeout_cas),
                ..open_config(8)
            },
            true,
            &|call| {
                if !started[call.cpu].swap(true, SEQ) {
                    ready.fetch_or(1 << call.cpu, SEQ);
                    let until = Instant::now() + WAIT;
                    while !begin[call.cpu].load(SEQ) && Instant::now() < until {
                        thread::yield_now();
                    }
                    assert!(begin[call.cpu].load(SEQ), "controller did not start worker");
                    if call.cpu == 1 {
                        call.gate.acquire_for_descriptor().unwrap();
                        owner_ready.store(true, SEQ);
                        while !release_owner.load(SEQ) && Instant::now() < until {
                            thread::yield_now();
                        }
                        call.gate.release();
                    } else {
                        let outcome = call.gate.acquire_for_descriptor();
                        sender.send(outcome).unwrap();
                        while !release_loser.load(SEQ) && Instant::now() < until {
                            thread::yield_now();
                        }
                    }
                }
                Ok(Executed::default())
            },
            None,
            |control| {
                let _cleanup = ReleaseOnDrop {
                    begin: &begin,
                    owner: &release_owner,
                    loser: &release_loser,
                };
                assert!(control.wait_until(WAIT, || ready.load(SEQ) == 3));
                control
                    .shared
                    .last_descriptor_request
                    .store(1, Ordering::Relaxed);
                control.shared.active_descriptor_requests.store(1, SEQ);
                begin[0].store(true, SEQ);
                assert!(control.wait_until(WAIT, || LOSER_TIMEOUT_ENTERED.load(SEQ)));
                assert!(control.shared.cells[0].quiet.load(SEQ));
                assert_eq!(control.shared.split_owner.load(SEQ), NO_OWNER);
                begin[1].store(true, SEQ);
                assert!(control.wait_until(WAIT, || owner_ready.load(SEQ)));
                assert_eq!(control.shared.split_owner.load(SEQ), 1);
                // Keep the winning gate held until the losing requester times out.
                LOSER_TIMEOUT_RELEASE_HOOK.store(true, SEQ);
                let outcome = receiver.recv_timeout(WAIT);
                let lost = LOSER_TIMEOUT_LOST.load(SEQ);
                let owner = control.shared.split_owner.load(SEQ);
                let loser_quiet = control.shared.cells[0].quiet.load(SEQ);
                let loser_safe = control.shared.cells[0].safe.load(SEQ);
                let loser_busy = control.shared.cells[0].busy.load(SEQ);
                let ending = control.is_finished();
                release_loser.store(true, SEQ);
                release_owner.store(true, SEQ);
                assert_eq!(
                    outcome.unwrap().unwrap_err(),
                    "the exclusive vCPU did not release in time"
                );
                assert!(lost, "the gathered requester must lose its CAS");
                assert_eq!(
                    owner, 1,
                    "the loser must not release the other owner's gate"
                );
                assert!(!loser_quiet && !loser_safe && loser_busy && !ending);
            },
        )
        .unwrap();
        assert_joined(&report, 2);
        assert_eq!(report.finished, ParallelFinish::Stopped);
    }

    #[test]
    fn cohort_same_cpu_skips_gather_and_other_cpu_gathers_before_timeout() {
        COHORT_TIMEOUT_HOOKS.store(0, SEQ);
        let mut board = board(2);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            install(
                &mut board,
                cpu,
                long_state(rip, stack, TABLES_0, false),
                0xd01,
            );
        }
        let started = [AtomicBool::new(false), AtomicBool::new(false)];
        let ready = AtomicUsize::new(0);
        let begin = AtomicUsize::new(0);
        let stage = AtomicUsize::new(0);
        let release = AtomicBool::new(false);
        let (report, ()) = run_threads_with(
            &mut board,
            ParallelConfig {
                split_timeout: Duration::from_millis(20),
                cohort_quiet: Some(count_timeout_gather),
                ..open_config(8)
            },
            true,
            &|call| {
                if !started[call.cpu].swap(true, SEQ) {
                    ready.fetch_or(1 << call.cpu, SEQ);
                    let until = Instant::now() + WAIT;
                    if call.cpu == 0 {
                        while begin.load(SEQ) < 1 && Instant::now() < until {
                            thread::yield_now();
                        }
                        assert!(begin.load(SEQ) >= 1);
                        let error = call.gate.acquire_for_descriptor().unwrap_err();
                        assert_eq!(error, "the other vCPUs did not stand still in time");
                        stage.store(1, SEQ);
                        while begin.load(SEQ) < 2 && Instant::now() < until {
                            thread::yield_now();
                        }
                        assert!(begin.load(SEQ) >= 2);
                        let error = call.gate.acquire_for_descriptor().unwrap_err();
                        assert_eq!(error, "the other vCPUs did not stand still in time");
                        stage.store(2, SEQ);
                    }
                    while !release.load(SEQ) && Instant::now() < until {
                        thread::yield_now();
                    }
                    assert!(release.load(SEQ));
                }
                Ok(Executed::default())
            },
            None,
            |control| {
                assert!(control.wait_until(WAIT, || ready.load(SEQ) == 3));
                assert!(
                    !control.shared.cells[1].quiet.load(SEQ),
                    "peer must be active"
                );
                control.shared.active_descriptor_requests.store(1, SEQ);
                control
                    .shared
                    .last_descriptor_request
                    .store(0, Ordering::Relaxed);
                begin.store(1, SEQ);
                let timed = control.wait_until(WAIT, || stage.load(SEQ) >= 1);
                let owner = control.shared.split_owner.load(SEQ);
                let quiet = control.shared.cells[0].quiet.load(SEQ);
                let hooks_before = COHORT_TIMEOUT_HOOKS.load(SEQ);
                if !timed {
                    release.store(true, SEQ);
                }
                assert!(timed, "same-CPU descriptor acquire did not time out");
                assert_eq!(owner, NO_OWNER);
                assert!(!quiet, "timed-out owner must not remain quiet");
                assert_eq!(
                    hooks_before, 0,
                    "same CPU must not enter gather with active peer"
                );
                assert!(!control.shared.cells[1].quiet.load(SEQ));
                control
                    .shared
                    .last_descriptor_request
                    .store(1, Ordering::Relaxed);
                begin.store(2, SEQ);
                let completed = control.wait_until(WAIT, || stage.load(SEQ) >= 2);
                let hooks_after = COHORT_TIMEOUT_HOOKS.load(SEQ);
                let final_owner = control.shared.split_owner.load(SEQ);
                let final_quiet = control.shared.cells[0].quiet.load(SEQ);
                release.store(true, SEQ);
                assert!(completed, "different-CPU gather did not time out");
                assert_eq!(hooks_after, 1, "different CPU must enter gather");
                assert_eq!(final_owner, NO_OWNER);
                assert!(
                    !final_quiet,
                    "gathering requester must clear quiet after timeout"
                );
            },
        )
        .unwrap();
        assert_joined(&report, 2);
    }

    #[test]
    fn exclusive_loser_publishes_quiet_and_retries_after_release() {
        let mut board = board(2);
        for (cpu, rip, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
            install(
                &mut board,
                cpu,
                long_state(rip, stack, TABLES_0, false),
                0xd01,
            );
        }
        let started = [AtomicBool::new(false), AtomicBool::new(false)];
        let arrived = AtomicUsize::new(0);
        let winner = AtomicUsize::new(NO_OWNER);
        let release = AtomicBool::new(false);
        let completed = AtomicUsize::new(0);
        let (report, ()) = run_threads(
            &mut board,
            open_config(8),
            &|call| {
                if !started[call.cpu].swap(true, SEQ) {
                    arrived.fetch_add(1, SEQ);
                    while arrived.load(SEQ) != 2 && !(call.stop)() {
                        thread::yield_now();
                    }
                    call.gate.acquire().unwrap();
                    if winner
                        .compare_exchange(NO_OWNER, call.cpu, SEQ, SEQ)
                        .is_ok()
                    {
                        while !release.load(SEQ) && !(call.stop)() {
                            thread::yield_now();
                        }
                    }
                    completed.fetch_or(1 << call.cpu, SEQ);
                    call.gate.release();
                }
                Ok(Executed::default())
            },
            |control| {
                let observed = control.wait_until(WAIT, || {
                    let owner = winner.load(SEQ);
                    if owner == NO_OWNER {
                        return false;
                    }
                    let loser = &control.shared.cells[1 - owner];
                    loser.busy.load(SEQ)
                        && loser.quiet.load(SEQ)
                        && loser.split_losses.load(SEQ) > 0
                });
                release.store(true, SEQ);
                assert!(observed, "loser did not reach quiet contention");
                assert!(control.wait_until(WAIT, || completed.load(SEQ) == 3));
            },
        )
        .unwrap();
        assert_joined(&report, 2);
        assert_eq!(completed.load(SEQ), 3);
    }

    /// A vCPU asleep in `HLT` makes no guest call or step while nothing is posted.
    #[test]
    fn a_sleeping_vcpu_runs_nothing_and_acknowledges_a_stop_at_once() {
        let mut board = sleeping_ap_board();
        let (report, ()) = run(&mut board, open_config(8), |control| {
            wait_for_sleep(control, 1);
            let before = (control.cpu_report(1), control.retired());
            thread::sleep(Duration::from_millis(100));
            assert_eq!(
                (control.cpu_report(1), control.retired()),
                before,
                "a sleeper makes no call and retires nothing"
            );
            let started = Instant::now();
            let proof = control
                .stop_all(Duration::from_secs(5))
                .expect("both vCPUs sleep");
            assert!(started.elapsed() < Duration::from_secs(1));
            assert_eq!(
                proof.acks,
                vec![
                    StopAck::Asleep(SchedActivity::Halted),
                    StopAck::Asleep(SchedActivity::Halted)
                ]
            );
            control.resume();
        });
        assert_joined(&report, 2);
        assert_eq!(report.cpus[1].calls, report.cpus[1].calls.max(1));
    }

    /// An IPI to a vCPU that sleeps while the machine is stopped does not start it before the
    /// resume, and is not lost: it stays in its Local APIC and is taken after the resume.
    #[test]
    fn an_ipi_to_a_sleeping_stopped_vcpu_waits_for_the_resume_and_is_not_lost() {
        for _ in 0..50 {
            let mut board = sleeping_ap_board();
            let lapic = board.local_apic_of(1).unwrap();
            let sender = board.local_apic_of(0).unwrap();
            let (report, ()) = run(&mut board, open_config(8), |control| {
                wait_for_sleep(control, 1);
                control.stop_all(Duration::from_secs(5)).expect("stop");
                let (calls, retired, now) = (
                    control.cpu_report(1).calls,
                    control.retired(),
                    control.now_ns(),
                );
                sender.write_icr(0, 1, FIXED | u32::from(TO_AP)).unwrap();
                sender
                    .write_icr(0, 1, FIXED | u32::from(TO_AP + 1))
                    .unwrap();
                thread::sleep(Duration::from_millis(30));
                // Not started: no call, no step, the vector still waits in the IRR, the vCPU is
                // still halted, the clock stands.
                assert_eq!(control.cpu_report(1).calls, calls);
                assert_eq!(control.retired(), retired);
                assert_eq!(control.now_ns(), now);
                assert_eq!(cell(control, COUNTER_1), 0);
                assert_eq!(lapic.vector_state(TO_AP), (true, false));
                assert_eq!(control.activity(1), SchedActivity::Halted);
                control.resume();
                assert!(
                    control.wait_until(Duration::from_secs(20), || cell(control, COUNTER_1) >= 1),
                    "the IPI posted during the stop was lost"
                );
                // The handler counts first and writes its EOI after (S6-36 review, m-1): wait for
                // the EOI and for the sleep, or the run may end with the vector still in service.
                assert!(
                    control.wait_until(Duration::from_secs(20), || {
                        lapic.vector_state(TO_AP) == (false, false)
                            && control.activity(1) == SchedActivity::Halted
                    }),
                    "the handler does not end"
                );
            });
            assert_joined(&report, 2);
            assert_eq!(dword(&mut board, COUNTER_1), 1);
            assert_eq!(
                board.local_apic_of(1).unwrap().vector_state(TO_AP),
                (false, false)
            );
        }
    }

    /// A vCPU that cannot reach a safe point (its call is stuck for a while): the stop times out
    /// with the vCPU named, the request is withdrawn, and nothing is lost; a later stop succeeds.
    #[test]
    fn a_stop_that_times_out_names_the_stuck_vcpu_changes_nothing_and_can_be_repeated() {
        let mut board = exchange_board();
        let stuck = AtomicBool::new(true);
        let entered = AtomicBool::new(false);
        let quantum = |call: QuantumCall<'_, '_>| {
            if call.cpu == 1 && stuck.swap(false, Ordering::SeqCst) {
                entered.store(true, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(400));
            }
            fixture_quantum(call)
        };
        let (report, ()) = run_threads(&mut board, config(32, 1_000_000), &quantum, |control| {
            assert!(control.wait_until(WAIT, || entered.load(Ordering::SeqCst)));
            let error = control.stop_all(Duration::from_millis(60)).unwrap_err();
            assert_eq!(error, ParallelStopError::Timeout { unacked: vec![1] });
            assert!(!control.stopped(), "the request is withdrawn");
            let proof = control
                .stop_all(Duration::from_secs(20))
                .expect("the second stop");
            assert_eq!(proof.acks.len(), 2);
            control.resume();
            assert!(control.wait_finished(WAIT));
        })
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_joined(&report, 2);
        assert_eq!(dword(&mut board, COUNTER_1), ROUNDS);
        assert_eq!(dword(&mut board, COUNTER_0), ROUNDS);
    }

    #[test]
    fn an_error_during_stop_is_not_acknowledged_by_the_exiting_workers() {
        let mut board = exchange_board();
        let entered = AtomicBool::new(false);
        let quantum = |call: QuantumCall<'_, '_>| {
            if call.cpu == 1 {
                entered.store(true, SEQ);
                let deadline = Instant::now() + WAIT;
                while !(call.stop)() {
                    assert!(
                        Instant::now() < deadline,
                        "the controller must request STOP"
                    );
                    thread::yield_now();
                }
                return Err(FirmwareBoardError::Config("error during STOP").into());
            }
            fixture_quantum(call)
        };
        let (report, ()) = run_threads(&mut board, config(32, u64::MAX), &quantum, |control| {
            assert!(control.wait_until(WAIT, || entered.load(SEQ)));
            // Pause the controller after publishing the request, until the workers finish.
            control.shared.stop_all.store(true, SEQ);
            assert!(control.wait_finished(WAIT));
            let deadline = Instant::now() + WAIT;
            while control.shared.exited.load(SEQ) != control.vcpu_count() {
                assert!(Instant::now() < deadline, "workers must finish");
                thread::yield_now();
            }
            assert!(control.shared.cells.iter().all(|cell| cell.safe.load(SEQ)));
            let stopped = control.stopped();
            let access = control.with_vcpu(1, |_| ());
            assert!(matches!(
                control.wait_for_stop(WAIT),
                Err(ParallelStopError::Finished)
            ));
            assert!(!stopped);
            assert!(access.is_none());
            assert!(!control.shared.stop_all.load(SEQ));
        })
        .unwrap();
        assert!(matches!(
            report.finished,
            ParallelFinish::Error {
                cpu: 1,
                error: FirmwareBoardError::Config("error during STOP"),
            }
        ));
        assert_joined(&report, 2);
    }

    /// The exchange with `rounds` replies, so that a stop can land in the middle or run a longer
    /// fixed IPI workload. The immediate is 32-bit for the bounded diagnostic benchmark.
    fn long_exchange_board(rounds: u32) -> LoadedFirmwareBoard {
        let mut board = exchange_board();
        let mut code = count_and_eoi(COUNTER_0);
        let send = send_ipi_from_r8(TO_AP, 1);
        code.extend([0x41, 0x81, 0xF9]); // cmp r9d, rounds
        code.extend_from_slice(&rounds.to_le_bytes());
        code.extend([0x73, send.len() as u8]); // jae over the send
        code.extend(send);
        code.extend([0x48, 0xCF]);
        patch(&mut board, HANDLER_0, &code);
        board
    }

    /// Stop in the middle of the IPI exchange: no counter grows while stopped, the clock stands,
    /// the vCPUs are where they were; after the resume the exchange ends right. Repeated.
    #[test]
    fn stopping_in_the_middle_of_an_ipi_exchange_and_resuming_ends_right() {
        stop_in_the_middle_of_an_exchange(100);
    }

    /// The long form: `OD_S6_STOP_RUNS` attempts (default 1000), results in the report of S6-34.
    #[test]
    #[ignore = "long: OD_S6_STOP_RUNS=1000 cargo test --release -p od-machine --offline --lib -- --ignored parallel_run::tests::stop_in_the_middle_many_runs --nocapture"]
    fn stop_in_the_middle_many_runs() {
        let attempts = std::env::var("OD_S6_STOP_RUNS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(1000);
        stop_in_the_middle_of_an_exchange(attempts);
    }

    fn stop_in_the_middle_of_an_exchange(attempts: usize) {
        const ROUNDS_: u32 = 100;

        let mut landed_inside = 0;
        for attempt in 0..attempts {
            let mut board = long_exchange_board(ROUNDS_);
            let threshold = 40 + (attempt as u64 * 37) % 4000;
            let (report, inside) = run(&mut board, config(1, 10_000_000), |control| {
                let seen = control.wait_until(WAIT, || {
                    control.retired().iter().sum::<u64>() >= threshold || control.is_finished()
                });
                assert!(seen);
                let stop = control.stop_all(Duration::from_secs(10));
                let Ok(proof) = stop else {
                    // The exchange was already over: nothing to stop.
                    assert!(control.wait_finished(WAIT));
                    return false;
                };
                let snapshot = |c: &ParallelControl<'_, '_>| {
                    (
                        c.retired(),
                        (0..2)
                            .map(|cpu| c.cpu_report(cpu).calls)
                            .collect::<Vec<_>>(),
                        cell(c, COUNTER_0),
                        cell(c, COUNTER_1),
                        c.now_ns(),
                    )
                };
                let first = snapshot(control);
                assert_eq!(first.4, proof.now_ns);
                thread::sleep(Duration::from_millis(5));
                assert_eq!(snapshot(control), first, "nothing moves while stopped");
                control.resume();
                assert!(control.wait_finished(WAIT), "the exchange does not end");
                first.2 < u32::from(ROUNDS_) || first.3 < u32::from(ROUNDS_)
            });
            if inside {
                landed_inside += 1;
            }
            assert_eq!(
                report.finished,
                ParallelFinish::AllIdle,
                "attempt {attempt}: {report:?}"
            );
            assert_joined(&report, 2);
            assert_eq!(
                dword(&mut board, COUNTER_1),
                u32::from(ROUNDS_),
                "attempt {attempt}"
            );
            assert_eq!(
                dword(&mut board, COUNTER_0),
                u32::from(ROUNDS_),
                "attempt {attempt}"
            );
            for cpu in 0..2 {
                for vector in [TO_AP, TO_BSP] {
                    assert_eq!(
                        board.local_apic_of(cpu).unwrap().vector_state(vector),
                        (false, false)
                    );
                }
            }
        }
        eprintln!(
            "stop in the middle: {landed_inside} of {attempts} stops landed inside the exchange"
        );
        assert!(
            landed_inside >= attempts / 2,
            "only {landed_inside} of {attempts} stops landed inside the exchange"
        );
    }

    /// Step 5: what the controller reads after the acknowledgement is what the vCPU left: a guest
    /// that stores a counter and then increments the register shows `register - memory` of 0 or 1
    /// at every boundary, never anything else.
    #[test]
    fn the_stopped_state_and_the_ram_the_controller_reads_agree_with_what_the_vcpu_left() {
        let mut board = board(2);
        system(&mut board, false);
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        // mov ebx, DATA; xor eax, eax; again: mov [rbx], eax; inc eax; jmp again
        let mut code = mov_ebx(DATA as u32);
        code.extend([0x31, 0xC0, 0x89, 0x03, 0xFF, 0xC0, 0xEB, 0xFA]);
        patch(&mut board, CODE_1, &code);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            0xD01,
        );
        let mut sleeper = long_state(CODE_0, STACK_0, cr3, false);
        sleeper.rflags = 2;
        sleeper.activity = Some(CpuActivity::Halted);
        install(&mut board, 0, sleeper, 0xD01);
        let (report, ()) = run(&mut board, open_config(5), |control| {
            let mut last = 0u64;
            for round in 0..300 {
                thread::sleep(Duration::from_micros(100 + (round * 53) % 400));
                control.stop_all(Duration::from_secs(10)).expect("stop");
                let memory = u64::from(cell(control, DATA));
                let register = control
                    .with_vcpu(1, |vcpu| vcpu.state.gpr[Register::Rax as usize])
                    .expect("a stopped vCPU can be read");
                assert!(
                    register == memory || register == memory + 1,
                    "round {round}: eax {register} memory {memory}"
                );
                assert!(memory >= last, "round {round}: the counter went back");
                last = memory;
                control.resume();
            }
            assert!(last > 0);
        });
        assert_joined(&report, 2);
    }

    /// Step 7: the controller ending the run, with a vCPU that never stops by itself, joins every
    /// thread.
    #[test]
    fn the_end_of_the_run_stops_a_vcpu_in_a_loop_and_joins_every_thread() {
        let mut board = board(2);
        system(&mut board, false);
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        patch(&mut board, CODE_1, &[0xEB, 0xFE]); // jmp .
        patch(&mut board, CODE_0, &[0xEB, 0xFE]);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            0xD01,
        );
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, cr3, false),
            0xD01,
        );
        let (report, ()) = run(&mut board, config(1024, u64::MAX), |control| {
            thread::sleep(Duration::from_millis(50));
            assert!(!control.is_finished());
            control.finish();
        });
        assert_eq!(report.finished, ParallelFinish::Stopped);
        assert_joined(&report, 2);
        assert!(report.cpus[0].retired > 0 && report.cpus[1].retired > 0);
        // The budget ends a run as well.
        let (report, ()) = run(&mut board, config(1024, 50_000), |control| {
            assert!(control.wait_finished(WAIT));
        });
        assert_eq!(report.finished, ParallelFinish::BudgetExhausted);
        assert_joined(&report, 2);
        let total: u64 = report.cpus.iter().map(|cpu| cpu.retired).sum();
        assert!((50_000..50_000 + 2 * 1024).contains(&total), "{total}");
    }

    /// Step 7: the error of one vCPU (here an instruction outside the set) stops every thread and
    /// is the result; a panic in one thread the same.
    #[test]
    fn the_error_or_the_panic_of_one_vcpu_ends_the_run_for_all() {
        let mut board = board(2);
        system(&mut board, false);
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        patch(&mut board, CODE_1, &[0x0F, 0x0B]); // ud2
        patch(&mut board, CODE_0, &[0xEB, 0xFE]);
        install(
            &mut board,
            1,
            long_state(CODE_1, STACK_1, cr3, false),
            0xD01,
        );
        install(
            &mut board,
            0,
            long_state(CODE_0, STACK_0, cr3, false),
            0xD01,
        );
        let (report, ()) = run(&mut board, config(64, u64::MAX), |control| {
            assert!(
                control.wait_finished(WAIT),
                "the error does not end the run"
            );
        });
        assert!(
            matches!(report.finished, ParallelFinish::Error { cpu: 1, .. }),
            "{report:?}"
        );
        assert_joined(&report, 2);

        let panicking = |call: QuantumCall<'_, '_>| {
            if call.cpu == 1 {
                panic!("vCPU 1 panics (expected by the test)");
            }
            fixture_quantum(call)
        };
        let (report, ()) = run_threads(&mut board, config(64, u64::MAX), &panicking, |control| {
            assert!(
                control.wait_finished(WAIT),
                "the panic does not end the run"
            );
        })
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::Panicked { cpu: 1 });
        assert_joined(&report, 2);
    }

    #[test]
    fn a_guest_stop_preserves_a_worker_error_in_either_publication_order() {
        use std::time::Instant;

        for first in [0, 1] {
            let mut board = board(2);
            system(&mut board, false);
            let cr3 = board.cr3();
            for (cpu, code, stack) in [(0, CODE_0, STACK_0), (1, CODE_1, STACK_1)] {
                install(&mut board, cpu, long_state(code, stack, cr3, false), 0xD01);
            }
            let entered = [AtomicBool::new(false), AtomicBool::new(false)];
            let quantum = |call: QuantumCall<'_, '_>| {
                entered[call.cpu].store(true, SEQ);
                let deadline = Instant::now() + WAIT;
                while !entered[1 - call.cpu].load(SEQ) {
                    assert!(Instant::now() < deadline, "both workers must enter");
                    std::thread::yield_now();
                }
                if call.cpu != first {
                    while !(call.stop)() {
                        assert!(
                            Instant::now() < deadline,
                            "first worker must publish a stop"
                        );
                        std::thread::yield_now();
                    }
                }
                if call.cpu == 0 {
                    *call.machine_stop = Some(MachineStopReason::Shutdown);
                    Ok(Executed {
                        retired: 1,
                        partial_rep: false,
                        device_ns: 0,
                    })
                } else {
                    Err(FirmwareBoardError::Config("expected host error").into())
                }
            };
            let (report, ()) = run_threads(&mut board, config(64, u64::MAX), &quantum, |control| {
                assert!(control.wait_finished(WAIT));
            })
            .unwrap();
            assert!(
                matches!(
                    report.finished,
                    ParallelFinish::Error {
                        cpu: 1,
                        error: FirmwareBoardError::Config("expected host error"),
                    }
                ),
                "{report:?}"
            );
            assert_eq!(report.cpus[0].retired, 1);
            assert_joined(&report, 2);
        }
    }

    // ---- the split LOCK (step 8) -------------------------------------------------------------

    /// The operand of the split `LOCK` tests: a dword that starts two bytes before the end of the
    /// 4 KiB page at linear 0x40_0000.
    const SPLIT_LINEAR: u64 = 0x40_0FFE;
    const DONE_LINEAR: u64 = 0x40_0100;

    fn lock_inc_program(operand: u64, repeat: u32) -> Vec<u8> {
        let mut code = mov_ebx(operand as u32);
        code.extend(imm(&[0xB9], repeat)); // mov ecx, repeat
        code.extend([0xF0, 0xFF, 0x03]); // again: lock inc dword [rbx]
        code.extend([0xFF, 0xC9]); // dec ecx
        code.extend([0x75, 0xF9]); // jnz again
        code.extend(mov_ebx(DONE_LINEAR as u32));
        code.extend([0xF0, 0xFF, 0x03]); // lock inc dword [rbx]
        code.push(0xF4); // hlt
        code
    }

    /// `vcpus` processors on one table set; the operand page is a 2 MiB leaf (`pages = false`) or
    /// two 4 KiB pages in distant frames (`pages = true`: the operand crosses the page).
    fn counter_board(vcpus: usize, operand: u64, repeat: u32, pages: bool) -> LoadedFirmwareBoard {
        let mut board = board(vcpus);
        system(&mut board, false);
        let cr3 = tables(&mut board, TABLES_0, 0x60_0000, 0);
        if pages {
            // PD entry 2 -> a page table whose entries 0 and 1 are two distant frames.
            let pt = TABLES_0 + 0x5000;
            let pd = TABLES_0 + 0x2000;
            patch(&mut board, pd + 2 * 8, &(pt | 3).to_le_bytes());
            patch(&mut board, pt, &(0x10_0000u64 | 3).to_le_bytes());
            patch(&mut board, pt + 8, &(0x30_0000u64 | 3).to_le_bytes());
        }
        patch(&mut board, CODE_0, &lock_inc_program(operand, repeat));
        for cpu in 0..vcpus {
            install(
                &mut board,
                cpu,
                long_state(CODE_0, STACK_0 - 0x1000 * cpu as u64, cr3, false),
                0xD01,
            );
        }
        board
    }

    fn operand_value(board: &mut LoadedFirmwareBoard, operand: u64, pages: bool) -> u32 {
        if pages {
            // The two bytes at the end of the first frame, the two at the start of the second.
            let low = read(board, 0x10_0000 + (operand & 0xFFF), 2);
            let high = read(board, 0x30_0000, 2);
            u32::from_le_bytes([low[0], low[1], high[0], high[1]])
        } else {
            dword(board, 0x60_0000 + (operand - 0x40_0000))
        }
    }

    fn done_value(board: &mut LoadedFirmwareBoard, pages: bool) -> u32 {
        dword(board, if pages { 0x10_0100 } else { 0x60_0100 })
    }

    /// The litmus counter: every vCPU does `repeat` times `LOCK INC dword [operand]`; the final
    /// count is exact. With the operand split (the unaligned dword across a cache line and a page,
    /// in one 2 MiB leaf or in two frames) the executing vCPU stops every other one around each
    /// operation (step 8); aligned it is one host atomic.
    fn litmus_counter(vcpus: usize, operand: u64, repeat: u32, pages: bool) -> ParallelReport {
        let mut board = counter_board(vcpus, operand, repeat, pages);
        let (report, ()) = run(&mut board, config(64, u64::MAX), |control| {
            assert!(control.wait_finished(WAIT), "the counters do not finish");
        });
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_joined(&report, vcpus);
        assert_eq!(
            operand_value(&mut board, operand, pages),
            vcpus as u32 * repeat,
            "{vcpus} vCPUs x {repeat}: the counter lost an update ({report:?})"
        );
        assert_eq!(done_value(&mut board, pages), vcpus as u32);
        assert_eq!(board.execution_mode(), ExecutionMode::Interleaved);
        report
    }

    /// S6-36, sensitivity part 2 (SMP.md 5.1): a guest counter of `LOCK INC` on 2 and 4 vCPUs. In
    /// the normal build the count is exact. In the build with the test-only feature
    /// `nonatomic-lock-test` (the locked read-modify-write of RAM is a plain load and a plain
    /// store) the update of one vCPU is lost now and then, so the count is BELOW the exact number:
    /// the test fails if the weakened build still counts exactly (the check would then not see a
    /// non-atomic `LOCK`). The rounds are repeated until a loss is seen (at most `ATTEMPTS`).
    #[test]
    fn the_lock_inc_counter_is_exact_and_loses_updates_in_the_nonatomic_lock_build() {
        const ATTEMPTS: usize = 20;
        let repeat = 20_000u32;
        for vcpus in [2usize, 4] {
            let exact = vcpus as u32 * repeat;
            let mut lost = Vec::new();
            for _ in 0..ATTEMPTS {
                let mut board = counter_board(vcpus, 0x40_0F00, repeat, false);
                let (report, ()) = run(&mut board, config(64, u64::MAX), |control| {
                    assert!(control.wait_finished(WAIT), "the counters do not finish");
                });
                assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
                assert_joined(&report, vcpus);
                let value = operand_value(&mut board, 0x40_0F00, false);
                assert_eq!(done_value(&mut board, false), vcpus as u32);
                assert!(value <= exact, "{vcpus} vCPUs: {value} above {exact}");
                lost.push(exact - value);
                if cfg!(feature = "nonatomic-lock-test") && value < exact {
                    break;
                }
                if !cfg!(feature = "nonatomic-lock-test") {
                    assert_eq!(
                        value, exact,
                        "{vcpus} vCPUs: the LOCK INC counter lost an update"
                    );
                    if lost.len() == 3 {
                        break;
                    }
                }
            }
            eprintln!(
                "LOCK INC counter, {vcpus} vCPUs x {repeat}, exact {exact}, lost per attempt {lost:?} [{}]",
                if cfg!(feature = "nonatomic-lock-test") {
                    "nonatomic-lock-test"
                } else {
                    "normal build"
                }
            );
            if cfg!(feature = "nonatomic-lock-test") {
                assert!(
                    lost.iter().any(|lost| *lost > 0),
                    "{vcpus} vCPUs: no update was lost in {ATTEMPTS} attempts with a non-atomic LOCK"
                );
            }
        }
    }

    #[test]
    fn the_aligned_lock_counter_is_exact_on_two_and_four_vcpus() {
        for vcpus in [2usize, 4] {
            for _ in 0..5 {
                let report = litmus_counter(vcpus, 0x40_0F00, 1500, false);
                assert!(
                    report.cpus.iter().all(|cpu| cpu.split_locks == 0),
                    "{report:?}"
                );
            }
        }
    }

    #[test]
    fn the_split_lock_counter_through_a_page_is_exact_on_two_and_four_vcpus() {
        for pages in [false, true] {
            for vcpus in [2usize, 4] {
                for _ in 0..5 {
                    let report = litmus_counter(vcpus, SPLIT_LINEAR, 400, pages);
                    for cpu in &report.cpus {
                        assert_eq!(cpu.split_locks, 400, "pages {pages}: {report:?}");
                    }
                }
            }
        }
    }

    /// The split operand and an aligned operand overlap: `LOCK INC dword [0x40_0FFE]` on some vCPUs
    /// (bytes FFE..1001) and `LOCK INC dword [0x40_1000]` on the others (bytes 1000..1003, one host
    /// atomic). The two touch the bytes 1000 and 1001 in common; the operations of the first kind
    /// are atomic with respect to the second only because the vCPU that executes one stops the
    /// others around it (step 8). The final bytes are exact for both counters, in one 2 MiB leaf
    /// and across two frames, on two and four vCPUs. (The count of the split operand stays below
    /// 65536, so it never carries into the aligned one.)
    #[test]
    fn a_split_lock_is_atomic_against_an_aligned_lock_on_the_bytes_they_share() {
        for pages in [false, true] {
            for vcpus in [2usize, 4] {
                for _ in 0..5 {
                    mixed_litmus(vcpus, pages, 300);
                }
            }
        }
    }

    /// The long form of the two litmus counters (the split one and the mixed one): `OD_S6_LITMUS_RUNS`
    /// rounds (default 200) over 2 and 4 vCPUs, both table layouts.
    #[test]
    #[ignore = "long: OD_S6_LITMUS_RUNS=200 cargo test --release -p od-machine --offline --lib -- --ignored parallel_run::tests::split_lock_litmus_many_runs --nocapture"]
    fn split_lock_litmus_many_runs() {
        let runs: usize = std::env::var("OD_S6_LITMUS_RUNS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(200);
        let started = Instant::now();
        let mut losses = 0;
        for _ in 0..runs {
            for pages in [false, true] {
                for vcpus in [2usize, 4] {
                    let report = litmus_counter(vcpus, SPLIT_LINEAR, 1000, pages);
                    losses += report.cpus.iter().map(|cpu| cpu.split_losses).sum::<u64>();
                    mixed_litmus(vcpus, pages, 1000);
                }
            }
        }
        eprintln!(
            "split lock litmus: {runs} rounds x 2 and 4 vCPUs x 2 layouts x 2 counters, \
             {losses} lost requests for the gate, {:.1} s",
            started.elapsed().as_secs_f64()
        );
    }

    fn mixed_litmus(vcpus: usize, pages: bool, repeat: u32) {
        let mut board = counter_board(vcpus, SPLIT_LINEAR, repeat, pages);
        // The odd vCPUs run the aligned counter (the code page 1 of the fixture).
        patch(&mut board, CODE_1, &lock_inc_program(0x40_1000, repeat));
        let cr3 = board.vcpu(0).unwrap().state.cr3.unwrap();
        for cpu in (1..vcpus).step_by(2) {
            install(
                &mut board,
                cpu,
                long_state(CODE_1, STACK_0 - 0x1000 * cpu as u64, cr3, false),
                0xD01,
            );
        }
        let (report, ()) = run(&mut board, config(64, u64::MAX), |control| {
            assert!(control.wait_finished(WAIT));
        });
        assert_eq!(report.finished, ParallelFinish::AllIdle, "{report:?}");
        assert_joined(&report, vcpus);
        let (splitters, aligned) = (vcpus.div_ceil(2) as u32, (vcpus / 2) as u32);
        let (low, high) = if pages {
            (
                read(&mut board, 0x10_0000 + 0xFFE, 2),
                read(&mut board, 0x30_0000, 4),
            )
        } else {
            let all = read(&mut board, 0x60_0FFE, 6);
            (all[..2].to_vec(), all[2..].to_vec())
        };
        assert_eq!(
            u32::from(u16::from_le_bytes([low[0], low[1]])),
            splitters * repeat,
            "pages {pages}, {vcpus} vCPUs: the split counter ({report:?})"
        );
        assert_eq!(
            u32::from_le_bytes([high[0], high[1], high[2], high[3]]),
            aligned * repeat,
            "pages {pages}, {vcpus} vCPUs: the aligned counter lost an update ({report:?})"
        );
        assert_eq!(done_value(&mut board, pages), vcpus as u32);
    }

    /// With four vCPUs hammering one split operand the exchange for the gate is lost by somebody:
    /// the losers stood still before any effect and asked again (no operation twice, none lost:
    /// the exact count above proves it, the counter below proves the race really happened).
    #[test]
    fn simultaneous_split_lock_requests_have_a_loser_and_lose_nothing() {
        let mut losses = 0;
        for _ in 0..10 {
            let report = litmus_counter(4, SPLIT_LINEAR, 300, true);
            losses += report.cpus.iter().map(|cpu| cpu.split_losses).sum::<u64>();
        }
        assert!(
            losses > 0,
            "no request ever lost the gate: the race was not exercised"
        );
    }

    /// A split `LOCK` that cannot get the others quiet in time fails before any effect (a typed
    /// error, the run ends in an error); it does not run as two host accesses.
    #[test]
    fn a_split_lock_that_cannot_stop_the_others_fails_before_any_effect() {
        let mut board = counter_board(2, SPLIT_LINEAR, 5, false);
        let one_in_its_call = AtomicBool::new(false);
        let quantum = |call: QuantumCall<'_, '_>| {
            if call.cpu == 1 {
                // vCPU 1 never comes back from its call within the time allowed.
                one_in_its_call.store(true, SEQ);
                thread::sleep(Duration::from_millis(800));
            } else {
                // vCPU 0 asks for the gate only once vCPU 1 is inside its call: a vCPU 1 that has
                // not started yet stands at the barrier, which is quiet (a race of the thread
                // start, not of the gate).
                let until = Instant::now() + Duration::from_secs(5);
                while !one_in_its_call.load(SEQ) && Instant::now() < until {
                    thread::yield_now();
                }
            }
            fixture_quantum(call)
        };
        let config = ParallelConfig {
            split_timeout: Duration::from_millis(100),
            ..config(64, u64::MAX)
        };
        let (report, ()) = run_threads(&mut board, config, &quantum, |control| {
            assert!(control.wait_finished(WAIT));
        })
        .unwrap();
        assert!(
            matches!(report.finished, ParallelFinish::Error { cpu: 0, .. }),
            "{report:?}"
        );
        assert_joined(&report, 2);
        assert_eq!(
            operand_value(&mut board, SPLIT_LINEAR, false),
            0,
            "no effect before the gate"
        );
    }

    #[test]
    fn without_a_gate_the_parallel_split_lock_is_still_refused_and_counted() {
        // The interleaved scheduler, the memory in the parallel mode, no gate: S6-31/S6-32.
        let mut board = counter_board(1, SPLIT_LINEAR, 1, false);
        board.set_execution_mode(ExecutionMode::Parallel);
        let result = quantum(&mut board, 0, 100);
        assert!(result.is_err(), "{result:?}");
        assert_eq!(board.bus_mut().physical_memory().split_lock_refusals(), 1);
        let _ = LOCAL_APIC_MMIO_BASE;
    }
    #[test]
    fn qos_failure_stops_without_guest_execution_and_runs_worker_cleanup() {
        let mut board = board(1);
        let ran = AtomicBool::new(false);
        let exited = AtomicBool::new(false);
        let quantum = |_: QuantumCall<'_, '_>| {
            ran.store(true, SEQ);
            unreachable!("a failed QoS setup must not enter the guest")
        };
        let on_exit = |_: usize| {
            exited.store(true, SEQ);
        };
        let config = ParallelConfig {
            qos_error: Some(22),
            ..open_config(64)
        };
        let (report, state) = run_threads_with(
            &mut board,
            config,
            false,
            &quantum,
            Some(&on_exit),
            |control| {
                assert!(control.wait_finished(WAIT));
                let deadline = Instant::now() + WAIT;
                while control.shared.exited.load(SEQ) != 1 && Instant::now() < deadline {
                    std::thread::yield_now();
                }
                let cell = &control.shared.cells[0];
                (
                    cell.safe.load(SEQ),
                    cell.quiet.load(SEQ),
                    cell.busy.load(SEQ),
                )
            },
        )
        .unwrap();
        assert_eq!(
            report.finished,
            ParallelFinish::Error {
                cpu: 0,
                error: FirmwareBoardError::Config("setting vCPU QoS failed")
            }
        );
        assert_eq!(state, (true, true, false));
        assert!(!ran.load(SEQ));
        assert!(exited.load(SEQ));
        assert_joined(&report, 1);
    }

    /// The JIT host quantum can query the board source while leaving the source and clock locks
    /// available to another thread between operations. The ordinary run is the control.
    #[test]
    fn a_source_free_run_holds_no_board_lock_across_the_quantum_call() {
        use std::sync::atomic::AtomicBool;
        for source_free in [false, true] {
            let mut board = board(1);
            system(&mut board, false);
            assert!(board.enable_pit_pic_irq());
            install(
                &mut board,
                0,
                long_state(CODE_0, STACK_0, 0x1000, false),
                0xD01,
            );
            let inside = AtomicBool::new(false);
            let release = AtomicBool::new(false);
            let quantum = |call: QuantumCall<'_, '_>| {
                assert!(call.source.pit_write_ends_quantum(), "real PIT source");
                inside.store(true, SEQ);
                while !release.load(SEQ) && !(call.stop)() {
                    std::hint::spin_loop();
                }
                Ok(Executed {
                    retired: 1,
                    partial_rep: false,
                    device_ns: 0,
                })
            };
            let (report, (irq_free, owner_free)) = run_threads_with(
                &mut board,
                open_config(64),
                source_free,
                &quantum,
                None,
                |control| {
                    assert!(
                        control.wait_until(WAIT, || inside.load(SEQ)),
                        "the quantum is not entered"
                    );
                    let irq_free = control.shared.irq.try_lock().is_some();
                    let owner_free = control.shared.owner.try_lock().is_some();
                    release.store(true, SEQ);
                    control.finish();
                    (irq_free, owner_free)
                },
            )
            .unwrap();
            assert_joined(&report, 1);
            assert!(
                owner_free,
                "the clock owner's lock is free (source_free {source_free})"
            );
            assert_eq!(
                irq_free, source_free,
                "the source's lock is free across the call exactly when the run is source free"
            );
        }
    }
}

#[cfg(test)]
mod qos_option_tests {
    use super::{VcpuQos, parse_vcpu_qos};
    use std::ffi::OsStr;

    #[cfg(target_os = "macos")]
    #[test]
    fn interactive_qos_is_set_on_the_calling_thread() {
        std::thread::spawn(|| {
            use std::ffi::c_void;
            unsafe extern "C" {
                fn pthread_self() -> *mut c_void;
                fn pthread_get_qos_class_np(
                    thread: *mut c_void,
                    class: *mut u32,
                    priority: *mut i32,
                ) -> i32;
            }
            assert_eq!(super::set_vcpu_qos(), 0);
            let (mut class, mut priority) = (0, 1);
            // SAFETY: pthread_self is valid for this live thread and both outputs are writable.
            let result =
                unsafe { pthread_get_qos_class_np(pthread_self(), &mut class, &mut priority) };
            assert_eq!((result, class, priority), (0, 0x21, 0));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn qos_option_is_explicit_and_platform_checked() {
        assert_eq!(parse_vcpu_qos(None).unwrap(), VcpuQos::Default);
        assert_eq!(
            parse_vcpu_qos(Some(OsStr::new("default"))).unwrap(),
            VcpuQos::Default
        );
        assert!(parse_vcpu_qos(Some(OsStr::new("invalid"))).is_err());
        let interactive = parse_vcpu_qos(Some(OsStr::new("user-interactive")));
        if cfg!(target_os = "macos") {
            assert_eq!(interactive.unwrap(), VcpuQos::UserInteractive);
        } else {
            assert!(interactive.is_err());
        }
    }
}

/// Pins the measured test-build layout (ISSUE-874); test-only ParallelConfig hooks make it
/// different from the ordinary production layout. Before changing these expectations, remeasure
/// both layouts and compare the parallel workload as in PM22, including the production build.
#[cfg(test)]
mod shared_state_layout {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn shared_state_layout_is_pinned() {
        type S = SharedState<'static>;
        assert_eq!(size_of::<S>(), 528);
        assert_eq!(size_of::<ParallelConfig>(), 112);
        let fields = [
            ("frame_retired", offset_of!(S, frame_retired), 224),
            ("stop_all", offset_of!(S, stop_all), 523),
            ("finish", offset_of!(S, finish), 524),
            ("split_owner", offset_of!(S, split_owner), 368),
            (
                "last_descriptor_request",
                offset_of!(S, last_descriptor_request),
                376,
            ),
            ("owner", offset_of!(S, owner), 400),
            ("accounted_retired", offset_of!(S, accounted_retired), 424),
            ("irq", offset_of!(S, irq), 432),
            ("remaining", offset_of!(S, remaining), 472),
        ];
        for (name, actual, expected) in fields {
            assert_eq!(actual, expected, "SharedState::{name} moved");
        }
    }
}

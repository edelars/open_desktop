//! Scheduler of the interleaved mode: one host thread runs N vCPUs in turns (S6-15).
//!
//! The scheduler is a loop over three decisions, all taken at a boundary between steps (an
//! instruction, or the restart point of a partly executed `REP`, SMP_CONTRACT.md 8):
//!
//! 1. STOP is read; the shared instruction budget is read.
//! 2. The boundary of every vCPU, in index order: first the INIT and SIPI waiting in its own Local
//!    APIC ([`SmpHost::boundary`]: `apply_pending_startup`), then its NMI (`deliver_pending_nmi`).
//!    A halted vCPU whose Local APIC holds an acceptable vector (IF = 1) is woken.
//! 3. The next vCPU in `Running` state runs one turn: a quantum of steps through the existing
//!    interpreter loop ([`SmpHost::run`]), cut so that it cannot pass the nearest timer deadline of
//!    any Local APIC ([`ClockOwner::step_budget`]). When no vCPU is `Running` the clock jumps to the
//!    nearest deadline of all vCPUs in one move ([`ClockOwner::idle_step`], the idle arbiter): there
//!    is no waiting and no host time.
//!
//! `WaitForSipi` and `Shutdown` vCPUs are never run; a `Halted` one is not run until it is woken.
//!
//! The quantum is fixed (default), or drawn per turn from a seeded SplitMix64 between recorded
//! limits (1 step included), or the caller gives the sequence of steps ("whose step"): one entry is
//! one step of the named vCPU, nothing else is decided. Quantum and step are counted in steps: a
//! retired instruction is one step, and so is one return of the interpreter with partial progress
//! of a `REP`. The shared budget is in retired instructions; the counters are per vCPU.
//!
//! Time (D7): the scheduler charges a quantum's retired instructions and device nanoseconds and
//! advances idle time through the host's [`SchedulerClock`]. SMP hosts use [`ClockOwner`]. The
//! standalone one-vCPU Linux host advances the unclaimed clock without LAPIC timer dispatch.
//!
//! Not here: threads, priorities, fairness heuristics (no measurement asks for them), switching
//! inside an instruction. A LAPIC event raised during a turn (an ICR write for another vCPU or for
//! the running one) is applied at the next boundary, after the turn; a host may end its call
//! earlier when it sees one. The standalone Linux host uses only its board interrupt source at
//! the boundaries and for wakeups.

#![cfg_attr(not(test), allow(dead_code))]

use crate::clock_owner::{ClockOwner, ClockOwnerError, IdleOutcome, IdleStep};
use crate::host_wake::{HostWake, IdleAnchor, IdlePacing};
use crate::idle_arbiter::{IdleDecision, SchedActivity, WakeView, decide};
use crate::vcpu::{BOOT_VCPU_INDEX, NmiBoundary};
use crate::{FirmwareBoardError, LoadedFirmwareBoard, LocalApicHandle, VirtualClockHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Quantum of the default policy, in steps. Not measured: no measurement asks for another value.
pub(crate) const DEFAULT_QUANTUM: u64 = 1024;
/// Limits of the seeded quantum, in steps, both ends included. A turn of 1 step is possible.
pub(crate) const SEED_QUANTUM_MIN: u64 = 1;
pub(crate) const SEED_QUANTUM_MAX: u64 = 256;

/// SplitMix64 (Steele, Lea, Flood 2014): `state += 0x9E3779B97F4A7C15`, then the two xor-shift and
/// multiply rounds with `0xBF58476D1CE4E5B9` and `0x94D049BB133111EB`, then `z ^ (z >> 31)`. Any
/// seed (0 included) is valid. Own code so that the sequence is fixed by this file and not by a
/// dependency.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SplitMix64(u64);

impl SplitMix64 {
    pub(crate) const fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `min..=max` (`1 <= min <= max`): `min + next_u64() % (max - min + 1)`. The modulo
    /// bias is below 2^-56 for the limits used here and is accepted.
    pub(crate) fn in_range(&mut self, min: u64, max: u64) -> u64 {
        debug_assert!(1 <= min && min <= max);
        min + self.next_u64() % (max - min + 1)
    }
}

/// How the length of a turn is decided.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum QuantumPolicy {
    /// Every turn is this many steps (at least 1).
    Fixed(u64),
    /// Every turn is drawn from [`SplitMix64`]`(seed)` in `min..=max` (`1 <= min <= max`).
    Seeded { seed: u64, min: u64, max: u64 },
    /// The sequence of vCPU indexes, one entry per step. A turn is one step of the named vCPU; the
    /// vCPU must be `Running` at that point. After the last entry the run ends ([`Finished::ScheduleEnd`]).
    Schedule(Vec<usize>),
}

impl QuantumPolicy {
    /// The seeded policy with the recorded limits.
    pub(crate) const fn seeded(seed: u64) -> Self {
        Self::Seeded {
            seed,
            min: SEED_QUANTUM_MIN,
            max: SEED_QUANTUM_MAX,
        }
    }
}

impl Default for QuantumPolicy {
    fn default() -> Self {
        Self::Fixed(DEFAULT_QUANTUM)
    }
}

/// A STOP request, shared between the scheduler and whoever asks (the host of a run, a device, a
/// test). Read at every boundary and by the interpreter loop of a turn through the stop predicate.
#[derive(Clone, Debug, Default)]
pub(crate) struct StopRequest {
    flag: Arc<AtomicBool>,
    /// Ends the real-time idle wait of the loop when the request comes from another thread.
    wake: Option<Arc<HostWake>>,
}

impl StopRequest {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A request that also wakes `wake` (the board's [`HostWake`]).
    pub(crate) fn with_wake(wake: Arc<HostWake>) -> Self {
        Self {
            flag: Arc::default(),
            wake: Some(wake),
        }
    }

    pub(crate) fn request(&self) {
        self.flag.store(true, Ordering::Release);
        if let Some(wake) = &self.wake {
            wake.notify();
        }
    }

    pub(crate) fn clear(&self) {
        self.flag.store(false, Ordering::Release);
    }

    pub(crate) fn requested(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// What one call of [`SmpHost::run`] did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Executed {
    /// Instructions retired by the call (the unit of the budget; one ns each).
    pub(crate) retired: u64,
    /// The call ended on the restart point of a `REP` that made progress without finishing: one
    /// more step, no retirement.
    pub(crate) partial_rep: bool,
    /// Nanoseconds of device time (PM timer, PIT, RDTSC ticks) the call has to charge to the clock,
    /// after the retired instructions.
    pub(crate) device_ns: u64,
}

impl Executed {
    pub(crate) fn followed_by(self, next: Self) -> Self {
        Self {
            retired: self.retired + next.retired,
            partial_rep: next.partial_rep,
            device_ns: self.device_ns.saturating_add(next.device_ns),
        }
    }
}

/// Effects known to have completed before a quantum failed. The scheduler owns their charge.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct RunFailure<E>(Box<(Executed, E)>);

impl<E> RunFailure<E> {
    #[cold]
    pub(crate) fn after(executed: Executed, error: E) -> Self {
        Self(Box::new((executed, error)))
    }

    pub(crate) fn into_parts(self) -> (Executed, E) {
        *self.0
    }

    pub(crate) fn with_prefix(mut self, prefix: Executed) -> Self {
        let (executed, _) = self.0.as_mut();
        *executed = prefix.followed_by(*executed);
        self
    }
}

impl<E> From<E> for RunFailure<E> {
    fn from(error: E) -> Self {
        Self::after(Executed::default(), error)
    }
}

pub(crate) enum SchedulerClock<'a> {
    Owned(&'a mut ClockOwner),
    Standalone(&'a VirtualClockHandle),
}

impl SchedulerClock<'_> {
    /// The clock of an SMP host (the standalone one-vCPU Linux clock is never paced).
    fn is_owned(&self) -> bool {
        matches!(self, Self::Owned(_))
    }

    fn now_ns(&self) -> u64 {
        match self {
            Self::Owned(owner) => owner.now_ns(),
            Self::Standalone(clock) => clock.snapshot().now_ns(),
        }
    }

    fn step_budget(&self, quantum: u64, deadline: Option<u64>) -> u64 {
        match self {
            Self::Owned(owner) => owner.step_budget(quantum, deadline),
            Self::Standalone(_) => quantum,
        }
    }

    fn account(&mut self, executed: Executed) -> Result<(), ClockOwnerError> {
        match self {
            Self::Owned(owner) => {
                if executed.retired != 0 {
                    owner.account_retired(executed.retired)?;
                }
                if executed.device_ns != 0 {
                    owner.account_device_ns(executed.device_ns)?;
                }
            }
            Self::Standalone(clock) => {
                for ns in [executed.retired, executed.device_ns] {
                    if ns != 0 {
                        clock
                            .advance_standalone(ns)
                            .map_err(ClockOwnerError::Clock)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn idle_step(
        &mut self,
        stopped: bool,
        views: &[WakeView],
        deadlines: &[u64],
    ) -> Result<IdleStep, ClockOwnerError> {
        match self {
            Self::Owned(owner) => owner.idle_step(stopped, views, deadlines),
            Self::Standalone(clock) => {
                // The one-vCPU Linux host has already checked the board source for a wake now.
                let (outcome, idle_ns) = match (stopped, deadlines.first()) {
                    (true, _) => (IdleOutcome::Stopped, 0),
                    (false, None) => (IdleOutcome::AllIdle, 0),
                    (false, Some(deadline)) => {
                        let idle = deadline.saturating_sub(clock.snapshot().now_ns());
                        clock
                            .advance_standalone(idle)
                            .map_err(ClockOwnerError::Clock)?;
                        (IdleOutcome::NoProgress, idle)
                    }
                };
                Ok(IdleStep {
                    outcome,
                    idle_ns,
                    fired: Vec::new(),
                })
            }
        }
    }
}

/// What one boundary of one vCPU applied.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct BoundaryReport {
    pub(crate) init: bool,
    pub(crate) started: bool,
    pub(crate) nmi_delivered: bool,
}

/// What the scheduler needs from the machine it drives.
pub(crate) trait SmpHost {
    type Error;

    fn vcpu_count(&self) -> usize;
    fn activity(&self, cpu: usize) -> SchedActivity;
    /// `RFLAGS.IF` of the vCPU.
    fn if_set(&self, cpu: usize) -> bool;
    fn apic(&self, cpu: usize) -> LocalApicHandle;
    /// The board's clock policy, borrowed only while the scheduler operates on it.
    fn scheduler_clock(&mut self) -> SchedulerClock<'_>;
    /// Observe a completed quantum after virtual time has been charged.
    fn after_quantum(&mut self, _progress: crate::QuantumProgress) {}
    /// Publish accounting even when the quantum ends in an error or final stop.
    fn after_accounted(&mut self, _progress: crate::QuantumProgress) {}
    /// Consume an architectural request whose effect is relative to successfully accounted time.
    /// Return true to end this vCPU's current scheduler quantum after committing it.
    fn after_clock_accounted(&mut self, _cpu: usize) -> bool {
        false
    }
    fn wants_quantum_hook(&self) -> bool {
        false
    }
    /// How the scheduler spends the time of a guest whose vCPUs all sleep. A host that never
    /// asks for real time keeps the default and the loop does not change by a single operation.
    fn idle_pacing(&self) -> IdlePacing {
        IdlePacing::Instant
    }
    /// The longest chunk of a [`IdlePacing::Realtime`] wait.
    fn idle_poll(&self) -> Duration {
        crate::host_wake::DEFAULT_IDLE_POLL
    }
    /// [`IdlePacing::Realtime`]: wait up to `max` of real time for something the host did (input
    /// queued, a stop requested), and give the host its polling hook with `progress`. The default
    /// only sleeps.
    fn idle_wait(&mut self, max: Duration, _progress: crate::QuantumProgress) {
        std::thread::sleep(max);
    }
    /// The machine asked to stop (the guest or the host wrote S5 to the ACPI PM): something only
    /// the end of a quantum looks at, so the idle loop asks. Never by default.
    fn machine_stop_pending(&self) -> bool {
        false
    }
    /// Serve the devices of the machine that have work between two turns (and before the
    /// scheduler idles): whatever the quantum hook or the guest left for them. A device that
    /// raised an interrupt line lets the next `wake_ready` pass see it. Returns whether a device
    /// was served. Nothing by default.
    fn serve_devices(&mut self) -> bool {
        false
    }
    /// A non-maskable event can make this halted vCPU runnable at its next boundary.
    fn boundary_can_resume(&self, _cpu: usize) -> bool {
        false
    }
    fn lapic_can_wake(&self, cpu: usize) -> bool {
        self.apic(cpu).eligible().is_some()
    }
    /// The nearest virtual time (ns) at which the machine, apart from the Local APIC timers the
    /// owner knows, has an edge a vCPU must not run past: the deadline of the board's interrupt
    /// source (the PIT line of the boot processor). `None` (the default) when nothing limits a
    /// turn. The scheduler passes it to [`ClockOwner::step_budget`] for every call of a turn and
    /// to [`ClockOwner::idle_step`] for an idle jump (S6-16d, condition (a)). A deadline the clock
    /// has reached is the host's to consume on its next call: an idle jump that reaches it ends in
    /// `NoProgress` with a skip above 0, which is not an error; the same answer without a skip
    /// (the host did not consume it) is [`SmpError::IdleNoProgress`].
    fn board_deadline(&self) -> Option<u64> {
        None
    }
    /// The deadline the idle arbiter jumps to when nobody runs: the nearest virtual time at which
    /// the board can wake a halted vCPU (the next edge of its source that would be deliverable), as
    /// opposed to [`Self::board_deadline`], every edge a running vCPU must not run past. `None`
    /// when the board cannot wake anybody (the line is masked or in service, no edge is scheduled):
    /// the jump then goes to a Local APIC timer or the run ends as [`Finished::AllIdle`]. The
    /// default is [`Self::board_deadline`] (S6-21 step 1).
    fn idle_deadline(&self) -> Option<u64> {
        self.board_deadline()
    }
    /// Whether the interrupt source of the board has a vector for the halted `cpu` now, so that the
    /// scheduler wakes it (IF = 1 is the scheduler's own test) although no vector waits in its
    /// Local APIC. Only the boot processor is offered the source of the board; `false` for every
    /// other vCPU and by default (S6-21 step 1).
    fn board_wakes(&self, _cpu: usize) -> bool {
        false
    }
    /// The boundary of `cpu`: the INIT and SIPI waiting in its Local APIC, then its NMI, in that
    /// order. Nothing waiting is not an error.
    fn boundary(&mut self, cpu: usize) -> Result<BoundaryReport, Self::Error>;
    /// Set a halted `cpu` (IF = 1, an acceptable vector in its Local APIC) to `Running`.
    fn wake(&mut self, cpu: usize) -> Result<(), Self::Error>;
    /// The acknowledgement of a stop request by `cpu` (S6-24, SMP_CONTRACT.md 9): `Some` when the
    /// vCPU stands on a safe point, that is when everything that can change its guest state is in
    /// the host's vCPU structure (no live host-register value, no instruction in flight), or when
    /// it is asleep; `None` when it has not arrived yet. The default is what the interleaved mode
    /// gives by construction: only one vCPU runs and its call has ended on a boundary.
    fn stop_ack(&self, cpu: usize) -> Option<StopAck> {
        Some(match self.activity(cpu) {
            SchedActivity::Running => StopAck::Boundary,
            asleep => StopAck::Asleep(asleep),
        })
    }
    /// One round of progress of `cpu` toward its safe point, called by [`SmpScheduler::stop_all`]
    /// while [`Self::stop_ack`] answers `None`. It runs no guest instruction and does not move the
    /// clock. The default does nothing: a host whose vCPUs always acknowledge never needs it.
    fn settle(&mut self, _cpu: usize) -> Result<(), Self::Error> {
        Ok(())
    }
    /// Run `cpu` (in `Running` state) for at most `budget` (at least 1) steps with the existing
    /// interpreter loop, ending on a boundary: the budget is used up, or a partial `REP` progress
    /// (counted as a step), or the vCPU halts or shuts down, or `stop()` answers true. It must
    /// poll `stop` between steps. The host does not move the clock.
    ///
    /// `device_ns` is charged after the whole call; device time depends on the number of calls, so
    /// the host must call `run` so that device ticks are not skipped (see the test
    /// `device_time_is_charged_after_the_retired_instructions`).
    fn run(
        &mut self,
        cpu: usize,
        budget: u64,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Executed, RunFailure<Self::Error>>;
}

/// Why a run ended without an error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Finished {
    /// STOP was requested; no vCPU was run after the boundary that saw it.
    Stopped,
    /// The shared instruction budget is used up.
    BudgetExhausted,
    /// Nothing runs and nothing can wake: every vCPU waits for SIPI or has shut down, or is halted
    /// with no acceptable vector and no deadline that could give one.
    AllIdle,
    /// The explicit schedule has no more entries.
    ScheduleEnd,
}

/// A policy or a vCPU count the scheduler cannot be built with.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct PolicyError(pub(crate) &'static str);

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SmpError<E> {
    /// The scheduler was built for another number of vCPUs than the host has.
    VcpuCountMismatch {
        scheduler: usize,
        host: usize,
    },
    Host(E),
    Clock(ClockOwnerError),
    /// The explicit schedule names a vCPU the host does not have.
    ScheduleCpuOutOfRange {
        position: usize,
        cpu: usize,
    },
    /// The explicit schedule names a vCPU that is not `Running` at that point.
    ScheduleCpuNotRunning {
        position: usize,
        cpu: usize,
        activity: SchedActivity,
    },
    /// A running vCPU came back from the host without a step: the loop would never end.
    NoProgress {
        cpu: usize,
    },
    /// The idle arbiter found a due deadline that no dispatch consumed.
    IdleNoProgress,
}

/// Per vCPU counters (the budget is shared, these are not).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct VcpuCounters {
    pub(crate) turns: u64,
    /// Steps: retired instructions and partial `REP` returns.
    pub(crate) steps: u64,
    pub(crate) retired: u64,
    pub(crate) wakes: u64,
    pub(crate) halts: u64,
    pub(crate) halted_ns: u64,
    pub(crate) init_applied: u64,
    pub(crate) started: u64,
    /// First SIPI application boundary, in virtual nanoseconds.
    pub(crate) first_sipi_ns: Option<u64>,
    pub(crate) first_sipi_vector: Option<u8>,
    pub(crate) first_sipi_retired: Option<u64>,
    pub(crate) nmi_delivered: u64,
}

/// One turn as it ran (kept only with [`SmpScheduler::record_turns`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TurnRecord {
    pub(crate) cpu: usize,
    /// The quantum the policy gave (before the cut by the nearest deadline and by the budget).
    pub(crate) quantum: u64,
    pub(crate) steps: u64,
    pub(crate) retired: u64,
}

/// A turn that STOP or the end of the shared budget cut before its quantum was used up (S6-24).
/// The next [`SmpScheduler::run`] continues it without a boundary: the continuous run has none
/// inside a turn either, so a run cut and resumed is the run that was never cut.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TurnCarry {
    cpu: usize,
    /// The quantum the policy gave (for the [`TurnRecord`]).
    quantum: u64,
    /// Steps of the quantum not used yet (not cut by the budget).
    left: u64,
    /// What the turn did before it was cut.
    steps: u64,
    retired: u64,
}

/// Everything the scheduler remembers between two calls of [`SmpScheduler::run`] (S6-24): the
/// position of the quantum generator, the schedule position, the turn that was cut and the
/// round-robin start (the current vCPU), the counters and the idle totals. The STOP handle is
/// the caller's and is not part of it. A value, not a file: the format is `S9-24`/`S9-25`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SchedulerState {
    policy: QuantumPolicy,
    rng: SplitMix64,
    position: usize,
    next_cpu: usize,
    carry: Option<TurnCarry>,
    resume_turn: bool,
    counters: Vec<VcpuCounters>,
    turns: Option<Vec<TurnRecord>>,
    idle_ns: u64,
    idle_jumps: u64,
}

/// How one vCPU acknowledged a stop request (SMP_CONTRACT.md 9).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StopAck {
    /// A completed instruction: the vCPU stands on a boundary.
    Boundary,
    /// The restart point of a partly executed `REP` (progress after some iteration).
    RepRestart,
    /// `Halted`, `WaitForSipi` or `Shutdown`: no guest instruction is needed to stop.
    Asleep(SchedActivity),
}

/// The proof that every vCPU acknowledged the stop (S6-24): one acknowledgement per vCPU, in
/// index order, and the virtual time at which they stood. A flag without it is not a stop (G6).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SafePoint {
    pub(crate) acks: Vec<StopAck>,
    pub(crate) now_ns: u64,
    /// Rounds the stop needed (0 when every vCPU stood on a safe point at once).
    pub(crate) rounds: u64,
}

/// Why [`SmpScheduler::stop_all`] gave no [`SafePoint`].
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum StopError<E> {
    VcpuCountMismatch {
        scheduler: usize,
        host: usize,
    },
    /// The round limit passed with these vCPUs (index order) still not on a safe point. The STOP
    /// request was withdrawn and nothing else changed: every vCPU has the activity it had, every
    /// pending event and deadline is where it was, and no snapshot exists.
    Timeout {
        unacked: Vec<usize>,
        rounds: u64,
    },
    Host(E),
}

#[derive(Debug)]
pub(crate) struct SmpScheduler {
    policy: QuantumPolicy,
    rng: SplitMix64,
    /// Next entry of an explicit schedule.
    position: usize,
    /// Where the round-robin search for the next `Running` vCPU starts.
    next_cpu: usize,
    /// The turn the last run left unfinished, if STOP or the budget cut it.
    carry: Option<TurnCarry>,
    /// [`Self::resume`] was called: the next run continues `carry`.
    resume_turn: bool,
    stop: StopRequest,
    counters: Vec<VcpuCounters>,
    turns: Option<Vec<TurnRecord>>,
    idle_ns: u64,
    /// Idle jumps; in [`IdlePacing::Realtime`] one per chunk of waiting, not per episode.
    idle_jumps: u64,
    /// The anchor of the current real-time idle episode (see [`Self::pace_idle`]).
    idle_anchor: Option<IdleAnchor>,
}

/// The first value of the generator for a policy.
fn initial_seed(policy: &QuantumPolicy) -> u64 {
    match policy {
        QuantumPolicy::Seeded { seed, .. } => *seed,
        _ => 0,
    }
}

impl SmpScheduler {
    pub(crate) fn new(
        vcpu_count: usize,
        policy: QuantumPolicy,
        stop: StopRequest,
    ) -> Result<Self, PolicyError> {
        if vcpu_count == 0 {
            return Err(PolicyError("no vCPUs"));
        }
        match &policy {
            QuantumPolicy::Fixed(0) => return Err(PolicyError("quantum 0")),
            QuantumPolicy::Seeded { min, max, .. } if *min == 0 || min > max => {
                return Err(PolicyError("seeded quantum needs 1 <= min <= max"));
            }
            _ => {}
        }
        Ok(Self {
            rng: SplitMix64::new(initial_seed(&policy)),
            policy,
            position: 0,
            next_cpu: 0,
            carry: None,
            resume_turn: false,
            stop,
            counters: vec![VcpuCounters::default(); vcpu_count],
            turns: None,
            idle_ns: 0,
            idle_jumps: 0,
            idle_anchor: None,
        })
    }

    /// Keep a [`TurnRecord`] of every turn from now on (off by default: a long run is long).
    pub(crate) fn record_turns(&mut self) {
        self.turns.get_or_insert_with(Vec::new);
    }

    pub(crate) fn counters(&self) -> &[VcpuCounters] {
        &self.counters
    }

    pub(crate) fn turns(&self) -> &[TurnRecord] {
        self.turns.as_deref().unwrap_or(&[])
    }

    /// The recorded turns as the sequence of "whose step": a turn of `n` steps is `n` entries.
    /// This is the input form of [`QuantumPolicy::Schedule`]. The schedule reproduces the run if
    /// the host does not depend on how its calls are cut and no boundary event was raised for the
    /// running vCPU during a turn. An event raised during a turn (an ICR write) is applied at the
    /// next boundary, so the boundary of the recorded and of the replayed run may differ. This is a
    /// limit for S6-19.
    pub(crate) fn executed_schedule(&self) -> Vec<usize> {
        self.turns()
            .iter()
            .flat_map(|turn| std::iter::repeat_n(turn.cpu, turn.steps as usize))
            .collect()
    }

    pub(crate) fn retired_total(&self) -> u64 {
        self.counters.iter().map(|c| c.retired).sum()
    }

    /// Virtual nanoseconds skipped while nothing ran, and the number of clock jumps.
    pub(crate) fn idle(&self) -> (u64, u64) {
        (self.idle_ns, self.idle_jumps)
    }

    /// Run until STOP, the end of the budget (retired instructions of all vCPUs together), nothing
    /// left to run, or the end of an explicit schedule. Counters keep adding up over calls.
    pub(crate) fn run<H: SmpHost>(
        &mut self,
        host: &mut H,
        budget: u64,
    ) -> Result<Finished, SmpError<H::Error>> {
        let count = host.vcpu_count();
        if count != self.counters.len() {
            return Err(SmpError::VcpuCountMismatch {
                scheduler: self.counters.len(),
                host: count,
            });
        }
        let mut remaining = budget;
        loop {
            if self.stop.requested() {
                return Ok(Finished::Stopped);
            }
            if remaining == 0 {
                return Ok(Finished::BudgetExhausted);
            }
            if let QuantumPolicy::Schedule(list) = &self.policy
                && self.position >= list.len()
            {
                return Ok(Finished::ScheduleEnd);
            }
            // A turn cut by STOP or by the end of the budget goes on from where it stood, with no
            // boundary (the continuous run has none inside a turn), but only after the explicit
            // `resume` (S6-24). A plain new `run` starts a new turn on a boundary, as it always
            // did: what the caller changed between the runs is taken at once.
            if let Some(carry) = self.carry.take()
                && std::mem::take(&mut self.resume_turn)
            {
                self.turn(host, carry.cpu, carry.quantum, Some(carry), &mut remaining)?;
                continue;
            }
            self.resume_turn = false;
            self.boundaries(host)?;
            host.serve_devices();
            self.wake_ready(host)?;
            if !(0..count).any(|cpu| host.activity(cpu) == SchedActivity::Running) {
                if let Some(finished) = self.idle_step(host)? {
                    return Ok(finished);
                }
                continue;
            }
            let (cpu, quantum) = self.select(host)?;
            self.turn(host, cpu, quantum, None, &mut remaining)?;
        }
    }

    /// The scheduler's own state as a value (S6-24). Call it on a stopped scheduler. With
    /// [`Self::record_turns`] on the state holds a copy of the whole turn record, so taking it,
    /// putting it back and comparing it cost as much as the record is long (one entry a turn, for
    /// the whole run so far): a long recorded run makes every snapshot as big as the record.
    pub(crate) fn state(&self) -> SchedulerState {
        SchedulerState {
            policy: self.policy.clone(),
            rng: self.rng.clone(),
            position: self.position,
            next_cpu: self.next_cpu,
            carry: self.carry,
            resume_turn: self.resume_turn,
            counters: self.counters.clone(),
            turns: self.turns.clone(),
            idle_ns: self.idle_ns,
            idle_jumps: self.idle_jumps,
        }
    }

    /// Put the scheduler back into a state taken by [`Self::state`] (S6-24). The STOP handle is
    /// kept. A state of another number of vCPUs is refused and nothing changes.
    pub(crate) fn set_state(&mut self, state: SchedulerState) -> Result<(), PolicyError> {
        if state.counters.len() != self.counters.len() {
            return Err(PolicyError("state of another number of vCPUs"));
        }
        let SchedulerState {
            policy,
            rng,
            position,
            next_cpu,
            carry,
            resume_turn,
            counters,
            turns,
            idle_ns,
            idle_jumps,
        } = state;
        self.policy = policy;
        self.rng = rng;
        self.position = position;
        self.next_cpu = next_cpu;
        self.carry = carry;
        self.resume_turn = resume_turn;
        self.counters = counters;
        self.turns = turns;
        self.idle_ns = idle_ns;
        self.idle_jumps = idle_jumps;
        Ok(())
    }

    /// The state of power-on: the generator at its seed, no schedule position, no cut turn, the
    /// first vCPU current, counters and idle totals at 0 (the turn record, if kept, empty). The
    /// policy and the STOP handle are kept (S6-24, the board reset of the scheduler).
    pub(crate) fn reset(&mut self) {
        self.rng = SplitMix64::new(initial_seed(&self.policy));
        self.position = 0;
        self.next_cpu = 0;
        self.carry = None;
        self.resume_turn = false;
        self.counters.fill(VcpuCounters::default());
        if let Some(turns) = self.turns.as_mut() {
            turns.clear();
        }
        self.idle_ns = 0;
        self.idle_jumps = 0;
    }

    /// The number of vCPUs the scheduler was built for.
    pub(crate) fn vcpu_count(&self) -> usize {
        self.counters.len()
    }

    /// Whether a stop is in force: [`Self::stop_all`] succeeded (or STOP was requested) and
    /// [`Self::resume`] has not been called.
    pub(crate) fn paused(&self) -> bool {
        self.stop.requested()
    }

    /// The explicit command that lets the guest run again after [`Self::stop_all`] (SMP_CONTRACT.md 9):
    /// the stop request is withdrawn and the turn that the stop (or the end of the budget) cut is
    /// continued by the next `run`, with no boundary before it. Nothing else changes.
    pub(crate) fn resume(&mut self) {
        self.stop.clear();
        self.resume_turn = true;
    }

    /// Stop every vCPU (S6-24, SMP_CONTRACT.md 9): request STOP and collect the acknowledgement of
    /// each vCPU ([`SmpHost::stop_ack`]: a completed instruction, the restart point of a `REP`, or
    /// asleep), in rounds. A vCPU that does not acknowledge gets [`SmpHost::settle`] before the next
    /// round; after `round_limit` rounds (the common bounded deadline) the stop fails with the list
    /// of vCPUs that did not arrive ([`StopError::Timeout`]): the request is withdrawn and nothing
    /// is published. On success the request stays in force (every `run` ends as `Stopped`) until
    /// [`Self::resume`]. The clock is not touched: virtual time stands over the whole stop. A vector
    /// or IPI that arrives later stays pending in its Local APIC.
    pub(crate) fn stop_all<H: SmpHost>(
        &mut self,
        host: &mut H,
        round_limit: u64,
    ) -> Result<SafePoint, StopError<H::Error>> {
        let count = host.vcpu_count();
        if count != self.counters.len() {
            return Err(StopError::VcpuCountMismatch {
                scheduler: self.counters.len(),
                host: count,
            });
        }
        self.stop.request();
        let mut rounds = 0;
        loop {
            let acks: Vec<Option<StopAck>> = (0..count).map(|cpu| host.stop_ack(cpu)).collect();
            if acks.iter().all(Option::is_some) {
                return Ok(SafePoint {
                    acks: acks.into_iter().flatten().collect(),
                    now_ns: host.scheduler_clock().now_ns(),
                    rounds,
                });
            }
            if rounds >= round_limit {
                self.stop.clear();
                return Err(StopError::Timeout {
                    unacked: (0..count).filter(|&cpu| acks[cpu].is_none()).collect(),
                    rounds,
                });
            }
            for cpu in (0..count).filter(|&cpu| acks[cpu].is_none()) {
                if let Err(error) = host.settle(cpu) {
                    self.stop.clear();
                    return Err(StopError::Host(error));
                }
            }
            rounds += 1;
        }
    }

    /// The boundary of every vCPU in index order: INIT and SIPI, then NMI (done by the host).
    fn boundaries<H: SmpHost>(&mut self, host: &mut H) -> Result<(), SmpError<H::Error>> {
        for cpu in 0..self.counters.len() {
            let report = host.boundary(cpu).map_err(SmpError::Host)?;
            let now = host.scheduler_clock().now_ns();
            let counters = &mut self.counters[cpu];
            counters.init_applied += u64::from(report.init);
            counters.started += u64::from(report.started);
            if report.started {
                counters.first_sipi_ns.get_or_insert(now);
            }
            counters.nmi_delivered += u64::from(report.nmi_delivered);
        }
        Ok(())
    }

    /// Wake every halted vCPU with IF = 1 and an acceptable vector (the same test as the arbiter's
    /// `WakeNow`; for the boot processor also a vector of the board's source,
    /// [`SmpHost::board_wakes`]). One that is not acceptable yet stays halted and is skipped.
    fn wake_ready<H: SmpHost>(&mut self, host: &mut H) -> Result<(), SmpError<H::Error>> {
        for cpu in 0..self.counters.len() {
            if host.activity(cpu) == SchedActivity::Halted
                && host.if_set(cpu)
                && (host.lapic_can_wake(cpu) || host.board_wakes(cpu))
            {
                host.wake(cpu).map_err(SmpError::Host)?;
                self.counters[cpu].wakes += 1;
            }
        }
        Ok(())
    }

    /// Read the same idle decision the scheduler will use, without advancing the clock.
    fn can_continue_after_quantum<H: SmpHost>(&self, host: &H, now: u64) -> bool {
        let views: Vec<_> = (0..self.counters.len())
            .map(|cpu| WakeView {
                activity: host.activity(cpu),
                if_set: host.if_set(cpu),
                apic: host.apic(cpu),
            })
            .collect();
        if views.iter().enumerate().any(|(cpu, view)| {
            let pending = view.apic.pending_startup();
            view.activity == SchedActivity::Running
                || (view.activity == SchedActivity::WaitForSipi && pending.sipi.is_some())
                || (pending.init && pending.sipi.is_some())
                || host.boundary_can_resume(cpu)
                || (view.activity == SchedActivity::Halted && view.if_set && host.board_wakes(cpu))
        }) {
            return true;
        }
        let deadlines: Vec<_> = host.idle_deadline().into_iter().collect();
        matches!(
            crate::idle_arbiter::decide(now, false, &views, &deadlines),
            crate::idle_arbiter::IdleDecision::Runnable(_)
                | crate::idle_arbiter::IdleDecision::WakeNow(_)
                | crate::idle_arbiter::IdleDecision::AdvanceTo(_)
        )
    }

    /// Nobody runs: one idle decision with at most one clock jump. `None` means "go round again".
    fn idle_step<H: SmpHost>(
        &mut self,
        host: &mut H,
    ) -> Result<Option<Finished>, SmpError<H::Error>> {
        let views: Vec<WakeView> = (0..self.counters.len())
            .map(|cpu| WakeView {
                activity: host.activity(cpu),
                if_set: host.if_set(cpu),
                apic: host.apic(cpu),
            })
            .collect();
        let mut deadlines: Vec<u64> = host.idle_deadline().into_iter().collect();
        if host.idle_pacing() == IdlePacing::Realtime {
            self.pace_idle(host, &views, &mut deadlines);
        } else {
            self.idle_anchor = None;
        }
        // A host wake during pacing can have queued device input after the preceding turn.
        // Publish it and re-check runnable vCPUs before an AllIdle decision ends the run.
        if host.serve_devices() {
            self.wake_ready(host)?;
            if (0..self.counters.len()).any(|cpu| host.activity(cpu) == SchedActivity::Running) {
                return Ok(None);
            }
        }
        let step = host
            .scheduler_clock()
            .idle_step(self.stop.requested(), &views, &deadlines)
            .map_err(SmpError::Clock)?;
        self.idle_ns += step.idle_ns;
        for (cpu, view) in views.iter().enumerate() {
            if view.activity == SchedActivity::Halted {
                self.counters[cpu].halted_ns += step.idle_ns;
            }
        }
        self.idle_jumps += u64::from(step.idle_ns > 0);
        match step.outcome {
            IdleOutcome::Stopped => Ok(Some(Finished::Stopped)),
            IdleOutcome::AllIdle => Ok(Some(Finished::AllIdle)),
            // The clock moved (or a vCPU can be woken now): the next round wakes and picks.
            IdleOutcome::Advanced(_) | IdleOutcome::Woken(_) | IdleOutcome::Runnable(_) => Ok(None),
            // The jump reached the deadline of the board and nobody has a vector yet: the host
            // consumes the deadline on its next call (condition (a)). Without a skip nothing moved.
            IdleOutcome::NoProgress if step.idle_ns > 0 && !deadlines.is_empty() => Ok(None),
            IdleOutcome::NoProgress => Err(SmpError::IdleNoProgress),
        }
    }

    /// [`IdlePacing::Realtime`]: spend the idle time in real time. The episode has an anchor
    /// (real time, virtual time, retired count); the clock is moved to `anchor.now_ns +
    /// anchor.at.elapsed()` but never past the nearest deadline, so what the loop itself spends
    /// outside the wait (hook, serving, preemption) is counted and the clock is never ahead of
    /// real time. The anchor is dropped when anything retired since (a vCPU ran). When the
    /// clock is not a whole chunk behind the loop waits first: one chunk, the host's polling interval
    /// cut at the nearest deadline, ended early by the host's wake. With no deadline at all the
    /// clock still follows real time and the run does not end, but only while a vCPU sleeps
    /// with IF = 1 (input can wake it); with `cli; hlt` nothing ever can, and the run ends as
    /// `AllIdle` like the default mode. A machine stop seen after the wait is made a STOP
    /// request.
    fn pace_idle<H: SmpHost>(
        &mut self,
        host: &mut H,
        views: &[WakeView],
        deadlines: &mut Vec<u64>,
    ) {
        let (owned, now) = {
            let clock = host.scheduler_clock();
            (clock.is_owned(), clock.now_ns())
        };
        if !owned || self.stop.requested() {
            self.idle_anchor = None;
            return;
        }
        let want = match decide(now, false, views, deadlines) {
            IdleDecision::AdvanceTo(to) => to - now,
            IdleDecision::AllIdle
                if views
                    .iter()
                    .any(|view| view.activity == SchedActivity::Halted && view.if_set) =>
            {
                u64::MAX
            }
            _ => return,
        };
        let retired = self.retired_total();
        let anchor = IdleAnchor::continued(self.idle_anchor, now, retired);
        self.idle_anchor = Some(anchor);
        let chunk = host.idle_poll().min(Duration::from_nanos(want));
        let progress = crate::QuantumProgress {
            retired,
            quanta: self.counters.iter().map(|c| c.turns).sum(),
        };
        // A clock a whole chunk behind real time (the loop was slow) catches up without
        // sleeping, but the host's poll still runs: a stop request must not wait for a loop that
        // never sleeps.
        let behind = u128::from(anchor.owed(now)) >= chunk.as_nanos();
        host.idle_wait(if behind { Duration::ZERO } else { chunk }, progress);
        if host.machine_stop_pending() {
            self.stop.request();
            return;
        }
        if self.stop.requested() {
            return;
        }
        // At least 1 ns, so that the jump makes progress; never past the deadline.
        let advance = anchor.owed(now).clamp(1, want);
        if advance < want {
            deadlines.push(now + advance);
        }
    }

    /// The vCPU of the next turn and the quantum the policy gives it. At least one vCPU runs.
    fn select<H: SmpHost>(&mut self, host: &H) -> Result<(usize, u64), SmpError<H::Error>> {
        let count = self.counters.len();
        if let QuantumPolicy::Schedule(list) = &self.policy {
            let position = self.position;
            let cpu = list[position];
            if cpu >= count {
                return Err(SmpError::ScheduleCpuOutOfRange { position, cpu });
            }
            let activity = host.activity(cpu);
            if activity != SchedActivity::Running {
                return Err(SmpError::ScheduleCpuNotRunning {
                    position,
                    cpu,
                    activity,
                });
            }
            self.position += 1;
            return Ok((cpu, 1));
        }
        let cpu = (0..count)
            .map(|offset| (self.next_cpu + offset) % count)
            .find(|&cpu| host.activity(cpu) == SchedActivity::Running)
            .expect("the caller saw a running vCPU");
        self.next_cpu = (cpu + 1) % count;
        let quantum = match &self.policy {
            QuantumPolicy::Fixed(quantum) => *quantum,
            QuantumPolicy::Seeded { min, max, .. } => self.rng.in_range(*min, *max),
            QuantumPolicy::Schedule(_) => unreachable!("handled above"),
        };
        Ok((cpu, quantum))
    }

    /// One turn of `cpu`: calls of the host until the quantum (cut to the shared budget) is used
    /// up, the vCPU stops running, or STOP is seen. Each call is cut by the nearest deadline and
    /// followed by the charge of what it retired and by the timer dispatch of the owner. A turn
    /// that STOP or the end of the budget interrupts with quantum left is kept in `carry`, to be
    /// continued by the next run (`resume` is that carry; the turn then is not counted again).
    fn turn<H: SmpHost>(
        &mut self,
        host: &mut H,
        cpu: usize,
        quantum: u64,
        resume: Option<TurnCarry>,
        remaining: &mut u64,
    ) -> Result<(), SmpError<H::Error>> {
        let stop = self.stop.clone();
        let (mut quantum_left, mut steps, mut retired) = resume.map_or((quantum, 0, 0), |carry| {
            (carry.left, carry.steps, carry.retired)
        });
        if resume.is_none() {
            self.counters[cpu].turns += 1;
        } else if let Some(turns) = self.turns.as_mut() {
            // The record of the cut turn was kept with its steps so far; the finished turn
            // replaces it.
            turns.pop();
        }
        if resume.is_some() && host.activity(cpu) != SchedActivity::Running {
            // The vCPU is not running any more (the state was replaced between the runs): the
            // turn ends here.
            quantum_left = 0;
        }
        while quantum_left > 0 && *remaining > 0 {
            // The cut is recomputed at every call (S6-24 review M1): a partial `REP` spends a step
            // of the quantum but retires nothing, so the quantum left can fall behind the shared
            // budget only by steps; the part of the budget that is left must go on with this vCPU,
            // as the continuous run would, not be given to another vCPU by a new turn.
            let left = quantum_left.min(*remaining);
            let deadline = host.board_deadline();
            let clock = host.scheduler_clock();
            let budget = clock.step_budget(left, deadline);
            let now_before = clock.now_ns();
            let (executed, failure) = match host.run(cpu, budget, &mut || stop.requested()) {
                Ok(executed) => (executed, None),
                Err(failure) => {
                    let (executed, error) = failure.into_parts();
                    (executed, Some(error))
                }
            };
            let mut clock = host.scheduler_clock();
            // Condition (c): only the scheduler moves the clock; a host that touched it would make
            // the charge below a double count.
            debug_assert_eq!(
                clock.now_ns(),
                now_before,
                "SmpHost::run must not move the clock"
            );
            let done = executed.retired + u64::from(executed.partial_rep);
            let counters = &mut self.counters[cpu];
            counters.steps += done;
            counters.retired += executed.retired;
            steps += done;
            retired += executed.retired;
            quantum_left = quantum_left.saturating_sub(done);
            *remaining = remaining.saturating_sub(executed.retired);
            // The guest has already retired this prefix even if advancing virtual time fails.
            let accounting = clock.account(executed);
            let now_after = clock.now_ns();
            if host.wants_quantum_hook() {
                host.after_accounted(crate::QuantumProgress {
                    retired: self.retired_total(),
                    quanta: self.counters.iter().map(|c| c.turns).sum(),
                });
            }
            accounting.map_err(SmpError::Clock)?;
            if host.after_clock_accounted(cpu) {
                quantum_left = 0;
            }
            let elapsed = now_after.saturating_sub(now_before);
            for sibling in 0..self.counters.len() {
                if sibling != cpu && host.activity(sibling) == SchedActivity::Halted {
                    self.counters[sibling].halted_ns += elapsed;
                }
            }
            if host.wants_quantum_hook()
                && failure.is_none()
                && *remaining > 0
                && !stop.requested()
                && self.can_continue_after_quantum(host, now_after)
            {
                host.after_quantum(crate::QuantumProgress {
                    retired: self.retired_total(),
                    quanta: self.counters.iter().map(|c| c.turns).sum(),
                });
            }
            if let Some(error) = failure {
                if let Some(turns) = self.turns.as_mut() {
                    turns.push(TurnRecord {
                        cpu,
                        quantum,
                        steps,
                        retired,
                    });
                }
                return Err(SmpError::Host(error));
            }
            let running = host.activity(cpu) == SchedActivity::Running;
            if host.activity(cpu) == SchedActivity::Halted {
                self.counters[cpu].halts += 1;
            }
            if done == 0 && executed.device_ns == 0 && running && !stop.requested() {
                return Err(SmpError::NoProgress { cpu });
            }
            if !running {
                quantum_left = 0;
            }
            if !running || stop.requested() {
                break;
            }
        }
        if quantum_left > 0 && (stop.requested() || *remaining == 0) {
            self.carry = Some(TurnCarry {
                cpu,
                quantum,
                left: quantum_left,
                steps,
                retired,
            });
        }
        if let Some(turns) = self.turns.as_mut() {
            turns.push(TurnRecord {
                cpu,
                quantum,
                steps,
                retired,
            });
        }
        Ok(())
    }
}

/// The board as a [`SmpHost`]: activity, IF and Local APICs of its vCPUs, the board's single clock
/// owner ([`LoadedFirmwareBoard::enable_clock_owner`] must have been called), and at every boundary
/// `apply_pending_startup` (INIT, SIPI) then `deliver_pending_nmi`.
///
/// The quantum itself is the caller's: `run` is the existing interpreter loop of the board. For a
/// vCPU in long mode it is [`LoadedFirmwareBoard::run_vcpu_set_quantum`] (S6-16d: the vCPU's own CR3
/// and EFER, its own Local APIC, no clock calls) with the `Cpl0ProfileSet` the caller builds; the
/// boot processor's Linux loop is not replaced by it. A vCPU in a legacy mode (an application
/// processor after SIPI, `Vcpu::legacy` is `Some`, S6-16c) is not run by `run`: the host executes its
/// trampoline on the RAM of the board ([`crate::ap_legacy_exec::run_legacy`]) and, when the
/// trampoline's 64-bit jump has retired, calls `run` for the rest of the budget in the same call (a
/// call that retired nothing would be `NoProgress` to the scheduler). Whatever the legacy models
/// refuse is an error, never a silent skip.
///
/// The interrupt source of the board (PIC, IOAPIC, PIT: `irq_source`) belongs to the boot processor
/// (S6-21 step 1): its quantum asks the source at every instruction boundary and delivers through
/// its IDT (`run_vcpu_set_quantum`), the host wakes a halted boot processor when the source has a
/// vector ([`SmpHost::board_wakes`]), lifts a deadline the clock has reached
/// ([`SmpHost::board_deadline`]) and gives the idle jump the wake time of the source
/// ([`SmpHost::idle_deadline`]). No other vCPU is offered the source.
///
/// The `run` closure must not call `charge_retired`, `charge_ns`, `idle_to` or any other
/// [`ClockOwner`] method: only the scheduler moves the clock. This is a condition of wiring the
/// closure in (S6-16/S6-17).
pub(crate) struct BoardSmpHost<'a, 'h, R> {
    board: &'a mut LoadedFirmwareBoard,
    run: R,
    standalone_linux: bool,
    compatibility32: bool,
    long_mode_ns: Vec<Option<u64>>,
    diagnostic_retired: u64,
    quantum_hook: Option<&'h mut (dyn FnMut(&LoadedFirmwareBoard, crate::QuantumProgress) + 'h)>,
}

impl<'a, 'h, R> BoardSmpHost<'a, 'h, R>
where
    R: FnMut(
        &mut LoadedFirmwareBoard,
        usize,
        u64,
        &mut dyn FnMut() -> bool,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>>,
{
    pub(crate) fn new(
        board: &'a mut LoadedFirmwareBoard,
        run: R,
    ) -> Result<Self, FirmwareBoardError> {
        if !board.clock_owner_enabled() {
            return Err(FirmwareBoardError::Config(
                "smp scheduler: the board has no clock owner (enable_clock_owner)",
            ));
        }
        let count = board.vcpu_count();
        Ok(Self {
            board,
            run,
            standalone_linux: false,
            compatibility32: false,
            long_mode_ns: vec![None; count],
            diagnostic_retired: 0,
            quantum_hook: None,
        })
    }

    pub(crate) fn for_standalone_linux(
        board: &'a mut LoadedFirmwareBoard,
        run: R,
    ) -> Result<Self, FirmwareBoardError> {
        if board.vcpu_count() != 1 || board.clock_owner_enabled() {
            return Err(FirmwareBoardError::Config(
                "standalone Linux scheduling requires one vCPU and a standalone clock",
            ));
        }
        Ok(Self {
            board,
            run,
            standalone_linux: true,
            compatibility32: false,
            long_mode_ns: vec![None; 1],
            diagnostic_retired: 0,
            quantum_hook: None,
        })
    }

    /// The earliest wake of a halted vCPU with IF = 1 (see `SmpHost::idle_deadline`).
    fn halted_wake_deadline(&self, now: u64) -> Option<u64> {
        (0..self.board.vcpu_count())
            .filter_map(|cpu| {
                let vcpu = self.board.vcpu(cpu)?;
                if vcpu.activity() != od_isa::CpuActivity::Halted || !vcpu.interrupts_enabled() {
                    return None;
                }
                if cpu == BOOT_VCPU_INDEX {
                    self.board.irq_wake_ns()
                } else {
                    self.board.ap_pit_wake_ns(cpu)
                }
            })
            .filter(|wake| *wake > now)
            .min()
    }

    pub(crate) fn board(&self) -> &LoadedFirmwareBoard {
        self.board
    }

    pub(crate) fn set_compatibility32(&mut self, enabled: bool) {
        self.compatibility32 = enabled;
    }

    pub(crate) fn set_quantum_hook(
        &mut self,
        hook: Option<&'h mut (dyn FnMut(&LoadedFirmwareBoard, crate::QuantumProgress) + 'h)>,
    ) {
        self.quantum_hook = hook;
    }

    pub(crate) fn long_mode_ns(&self) -> &[Option<u64>] {
        &self.long_mode_ns
    }

    fn set_journal_retired_base(&self, retired: u64) {
        if let Some(log) = self.board.bus().device_error_log() {
            log.set_retired_base(retired);
        }
        if let Some(log) = self.board.bus().msr_gp_journal() {
            log.set_retired_base(retired);
        }
        if let Some(log) = self.board.cr0_journal() {
            log.set_retired_base(retired);
        }
    }
}

impl<R> SmpHost for BoardSmpHost<'_, '_, R>
where
    R: FnMut(
        &mut LoadedFirmwareBoard,
        usize,
        u64,
        &mut dyn FnMut() -> bool,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>>,
{
    type Error = FirmwareBoardError;

    fn after_quantum(&mut self, progress: crate::QuantumProgress) {
        if let Some(hook) = self.quantum_hook.as_deref_mut() {
            // The hook may queue host input; the scheduler's `serve_devices` serves it before
            // the next turn, or before it idles.
            hook(self.board, progress);
        }
    }

    fn after_accounted(&mut self, progress: crate::QuantumProgress) {
        self.board.set_unified_progress(Some(progress));
    }

    fn idle_pacing(&self) -> IdlePacing {
        if self.standalone_linux {
            IdlePacing::Instant
        } else {
            self.board.idle_pacing()
        }
    }

    fn idle_poll(&self) -> Duration {
        self.board.idle_poll_interval()
    }

    /// Give the host's hook its poll (it may queue input, notice a stop or write S5 to the ACPI
    /// PM), then sleep until something the host did or the end of the chunk. The epoch is taken
    /// before the hook runs, so a notification in between is not lost. A machine stop the hook
    /// just wrote is not slept on.
    fn idle_wait(&mut self, max: Duration, progress: crate::QuantumProgress) {
        let wake = self.board.host_wake();
        let seen = wake.epoch();
        if let Some(hook) = self.quantum_hook.as_deref_mut() {
            hook(self.board, progress);
        }
        if self.machine_stop_pending() {
            return;
        }
        wake.wait(seen, max);
    }

    fn machine_stop_pending(&self) -> bool {
        self.board
            .acpi_pm()
            .and_then(|pm| pm.stop_request())
            .is_some()
    }

    fn after_clock_accounted(&mut self, cpu: usize) -> bool {
        if !self
            .board
            .vcpu(cpu)
            .is_some_and(|vcpu| vcpu.pending_tsc_write.is_some())
        {
            return false;
        }
        let now_tsc = self.board.clock().tsc();
        let Some(vcpu) = self.board.vcpu_mut(cpu) else {
            return false;
        };
        let Some(requested) = vcpu.pending_tsc_write.take() else {
            return false;
        };
        vcpu.guest_tsc_offset = requested.wrapping_sub(now_tsc);
        true
    }

    fn wants_quantum_hook(&self) -> bool {
        self.quantum_hook.is_some()
    }

    fn boundary_can_resume(&self, cpu: usize) -> bool {
        let Some(vcpu) = self.board.vcpu(cpu) else {
            return false;
        };
        vcpu.activity() == od_isa::CpuActivity::Halted
            && !vcpu.state.nmi_blocked
            && vcpu.legacy.is_none()
            && vcpu.state.sti_shadow == Some(od_isa::StiShadow::Clear)
            && self.apic(cpu).pending_nmi()
    }

    fn vcpu_count(&self) -> usize {
        self.board.vcpu_count()
    }

    fn activity(&self, cpu: usize) -> SchedActivity {
        SchedActivity::from(
            self.board
                .vcpu(cpu)
                .expect("a vCPU of the board")
                .activity(),
        )
    }

    fn if_set(&self, cpu: usize) -> bool {
        self.board
            .vcpu(cpu)
            .expect("a vCPU of the board")
            .interrupts_enabled()
    }

    fn apic(&self, cpu: usize) -> LocalApicHandle {
        self.board
            .local_apic_of(cpu)
            .expect("a Local APIC per vCPU")
    }

    fn scheduler_clock(&mut self) -> SchedulerClock<'_> {
        if self.standalone_linux {
            SchedulerClock::Standalone(self.board.clock_handle())
        } else {
            SchedulerClock::Owned(
                self.board
                    .clock_owner_mut()
                    .expect("checked in BoardSmpHost::new"),
            )
        }
    }

    fn lapic_can_wake(&self, cpu: usize) -> bool {
        !self.standalone_linux && self.apic(cpu).eligible().is_some()
    }

    fn serve_devices(&mut self) -> bool {
        if self.standalone_linux {
            return false;
        }
        let xhci = self.board.service_xhci_between_turns();
        let nic = self.board.service_nic_between_turns();
        xhci || nic
    }

    /// The edge of the board's source the clock has not reached. An edge the clock has reached is
    /// the boot processor's to take at its own boundary: its quantum asks the source at every
    /// instruction boundary ([`LoadedFirmwareBoard::run_vcpu_set_quantum`]) and the real sources
    /// apply every due edge when they are asked (`catch_up`), after which their
    /// `next_deadline_ns` is not in the past (`BoardIrqSource::next_deadline_ns`). The filter is
    /// needed for test sources and for the invariant of the trait: a deadline at or before now
    /// would otherwise cut the turns of the other vCPUs to one step each (S6-21 step 1).
    fn board_deadline(&self) -> Option<u64> {
        if self.standalone_linux {
            // The Linux quantum keeps its existing interrupt-source budget calculation.
            return None;
        }
        let now = self.board.clock().now_ns();
        self.board
            .irq_deadline_ns()
            .filter(|deadline| *deadline > now)
    }

    /// The earliest edge that can wake a halted vCPU with IF = 1. The BSP may
    /// accept the board source directly. An AP can wake from a PIT edge routed
    /// to its LAPIC through IOAPIC INTIN2.
    fn idle_deadline(&self) -> Option<u64> {
        let now = self.board.clock().now_ns();
        // The end of an xHCI port reset owes the guest an event, whoever sleeps: serve it then.
        let port_reset = self.board.xhci_port_deadline_ns().filter(|due| *due > now);
        port_reset
            .into_iter()
            .chain(self.halted_wake_deadline(now))
            .min()
    }

    fn board_wakes(&self, cpu: usize) -> bool {
        cpu == BOOT_VCPU_INDEX
            && self
                .board
                .irq_wake_ns()
                .is_some_and(|wake| wake <= self.board.clock().now_ns())
    }

    fn boundary(&mut self, cpu: usize) -> Result<BoundaryReport, FirmwareBoardError> {
        if self.standalone_linux {
            return Ok(BoundaryReport::default());
        }
        let startup = self.board.apply_pending_startup(cpu)?;
        let nmi = self
            .board
            .deliver_pending_nmi_with_compatibility(cpu, self.compatibility32)?;
        Ok(BoundaryReport {
            init: startup.init,
            started: startup.started,
            nmi_delivered: nmi == NmiBoundary::Delivered,
        })
    }

    /// A `Running` vCPU of the board stands on a completed instruction, or, when its last call
    /// ended inside a `REP` (`skip_first_boundary`), on the restart point of that `REP`: all of its
    /// state is the [`crate::vcpu::Vcpu`] (the quantum reads and writes it at every call). A
    /// vCPU that is not there, or whose Local APIC the board cannot find, does not acknowledge.
    fn stop_ack(&self, cpu: usize) -> Option<StopAck> {
        let vcpu = self.board.vcpu(cpu)?;
        self.board.local_apic_of(cpu)?;
        Some(match SchedActivity::from(vcpu.activity()) {
            SchedActivity::Running if vcpu.skip_first_boundary => StopAck::RepRestart,
            SchedActivity::Running => StopAck::Boundary,
            asleep => StopAck::Asleep(asleep),
        })
    }

    fn wake(&mut self, cpu: usize) -> Result<(), FirmwareBoardError> {
        let vcpu = self
            .board
            .vcpu_mut(cpu)
            .ok_or(FirmwareBoardError::Config("smp scheduler: no such vCPU"))?;
        vcpu.state.activity = Some(od_isa::CpuActivity::Running);
        Ok(())
    }

    fn run(
        &mut self,
        cpu: usize,
        budget: u64,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        let vcpu = self
            .board
            .vcpu(cpu)
            .ok_or(FirmwareBoardError::Config("smp scheduler: no such vCPU"))?;
        if vcpu.legacy.is_none() {
            self.set_journal_retired_base(self.diagnostic_retired);
            let result = (self.run)(self.board, cpu, budget, stop);
            let retired = match &result {
                Ok(executed) => executed.retired,
                Err(failure) => failure.0.0.retired,
            };
            self.diagnostic_retired = self.diagnostic_retired.saturating_add(retired);
            return result;
        }
        let display_candidate = self.board.has_interleaved_display_pci_candidate();
        if display_candidate {
            self.board
                .apply_pending_display_pci_update()
                .map_err(|error| RunFailure::after(Executed::default(), error))?;
        }
        let legacy = crate::ap_legacy_exec::run_legacy(self.board, cpu, budget, stop)?;
        // `run_legacy` uses BoardRam only and cannot issue PCI config/MMIO writes; the entry
        // boundary above covers any pending snapshot before a same-turn long-mode handoff.
        let mut executed = legacy.executed;
        self.diagnostic_retired = self.diagnostic_retired.saturating_add(executed.retired);
        if legacy.entered_long_mode {
            let elapsed = executed
                .retired
                .saturating_mul(crate::FIRMWARE_EXECUTION_CYCLE_NS)
                .saturating_add(executed.device_ns);
            self.long_mode_ns[cpu]
                .get_or_insert(self.board.clock().now_ns().saturating_add(elapsed));
        }
        // The trampoline reached long mode: the rest of the budget is the long-mode quantum, in this
        // call, because the scheduler takes a call without a step for lack of progress.
        let left = budget.saturating_sub(executed.retired);
        if legacy.entered_long_mode && left > 0 {
            self.set_journal_retired_base(self.diagnostic_retired);
            let result = (self.run)(self.board, cpu, left, stop);
            let retired = match &result {
                Ok(rest) => rest.retired,
                Err(failure) => failure.0.0.retired,
            };
            self.diagnostic_retired = self.diagnostic_retired.saturating_add(retired);
            let rest = result.map_err(|failure| failure.with_prefix(executed))?;
            executed = executed.followed_by(rest);
        }
        Ok(executed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interleaved_harness::{
        FILL, HLT, HZ, NEVER_RIP, Ram, SPIN, VECTOR, Vcpu as TestCpu,
    };
    use crate::{
        AccessWidth, BusDevice, DeviceAccess, FirmwareBoardConfig, IoSpace, LocalApic, PciEcam,
        VirtualClockHandle, firmware_board::assemble_board,
    };
    use od_isa::execute::{RunConfig, RunExit, RunResult, run, run_with_halt_profile};
    use od_isa::memory::{AccessContext, PrivilegeLevel};
    use od_isa::{CpuActivity, HaltProfile, LongModeState, Register};
    use std::convert::Infallible;
    use std::time::Instant;

    const IF_BIT: u64 = 1 << 9;
    /// The cell the racing programs update.
    const CELL: u64 = 0x3e00;
    const CODE: [u64; 4] = [0x100, 0x200, 0x300, 0x400];

    /// `mov rax,[rbx]; inc rax; mov [rbx],rax; dec rcx; jnz top; hlt`: a non-atomic increment
    /// of the cell, `rcx` times. Five steps an iteration, then the `hlt`.
    const INC_LOOP: [u8; 15] = [
        0x48, 0x8b, 0x03, 0x48, 0xff, 0xc0, 0x48, 0x89, 0x03, 0x48, 0xff, 0xc9, 0x75, 0xf2, 0xf4,
    ];
    const INC_LOOP_HLT: u64 = 14;

    /// The machine under the scheduler: real `od_isa::execute` on identity RAM, one LAPIC per vCPU
    /// on one clock, the single clock owner.
    struct Rig {
        ram: Ram,
        cpus: Vec<TestCpu>,
        device: LocalApic,
        owner: ClockOwner,
        stop: StopRequest,
        /// `(cpu, n)`: that vCPU asks for STOP before its (n + 1)-th instruction of the run.
        stop_hook: Option<(usize, u64)>,
        polls: u64,
        /// Device nanoseconds every call reports.
        device_ns: u64,
        /// `(cpu, budget)` of every call of the host.
        calls: Vec<(usize, u64)>,
        boundaries: Vec<usize>,
        /// `(cpu, now)` of every wake.
        wakes: Vec<(usize, u64)>,
        /// vCPUs with an NMI waiting; the imitated boundary takes it (see `boundary`).
        nmi_waiting: Vec<usize>,
        /// vCPUs that took an NMI (vector 2), in order.
        nmi_taken: Vec<usize>,
        /// The deadline of the board's interrupt source; the imitated boundary consumes it once
        /// the clock has reached it. The real source does not keep a past deadline after its
        /// catch-up; this field models a test source that does, to exercise the host's filter.
        board_deadline: Option<u64>,
        /// Keep a reached deadline instead of consuming it (a host that never consumes it).
        keep_board_deadline: bool,
        /// vCPUs that do not acknowledge a stop (`stop_ack` is `None`) until `settle` brings them
        /// (`settle_arrives`) or for ever.
        stuck: Vec<usize>,
        settle_arrives: bool,
        /// The vCPU of every `settle` call.
        settles: Vec<usize>,
        hook_seen: Option<Vec<(u64, u64)>>,
        nmi_on_halt: bool,
        /// Idle pacing of the host, its chunk, the wake-up of the wait, the `max` of every wait
        /// and the wait (1-based) at which the host asks for STOP instead of sleeping.
        pacing: IdlePacing,
        poll: Duration,
        wake: Arc<HostWake>,
        waits: Vec<(Duration, u64)>,
        stop_at_wait: Option<usize>,
        /// The host asks for STOP at the first wait asked at or after this virtual time.
        stop_at_now: Option<u64>,
        /// The machine's own stop (S5 to the ACPI PM) shows from this wait (1-based) on.
        machine_stop_at_wait: Option<usize>,
        /// Real time `serve_devices` spends on every loop (the loop's own cost).
        serve_cost: Duration,
    }

    impl Rig {
        fn new(cpus: Vec<TestCpu>) -> Self {
            let clock = VirtualClockHandle::new(HZ).unwrap();
            let device = LocalApic::with_shared_timers(clock.clone(), HZ, cpus.len()).unwrap();
            let apics = (0..cpus.len())
                .map(|cpu| device.handle_for(cpu).unwrap())
                .collect();
            let owner = ClockOwner::new(&clock, apics).unwrap();
            let mut rig = Self {
                ram: Ram(vec![0; crate::interleaved_harness::RAM_SIZE]),
                cpus,
                device,
                owner,
                stop: StopRequest::new(),
                stop_hook: None,
                polls: 0,
                device_ns: 0,
                calls: Vec::new(),
                boundaries: Vec::new(),
                wakes: Vec::new(),
                nmi_waiting: Vec::new(),
                nmi_taken: Vec::new(),
                board_deadline: None,
                keep_board_deadline: false,
                stuck: Vec::new(),
                settle_arrives: false,
                settles: Vec::new(),
                hook_seen: None,
                nmi_on_halt: false,
                pacing: IdlePacing::Instant,
                poll: crate::host_wake::DEFAULT_IDLE_POLL,
                wake: Arc::new(HostWake::new()),
                waits: Vec::new(),
                stop_at_wait: None,
                stop_at_now: None,
                machine_stop_at_wait: None,
                serve_cost: Duration::ZERO,
            };
            for cpu in 0..rig.cpus.len() {
                rig.write(cpu, 0xf0, 0x1ff);
            }
            rig
        }

        /// The waits that slept (a zero one is the host's poll while the clock catches up).
        fn slept(&self) -> usize {
            self.waits
                .iter()
                .filter(|(chunk, _)| !chunk.is_zero())
                .count()
        }

        /// `INC_LOOP` on each of `count` vCPUs (code at `CODE[i]`), `iterations` times, one cell.
        fn racing(count: usize, iterations: u64) -> Self {
            let cpus = (0..count)
                .map(|i| {
                    let mut cpu = TestCpu::new(CODE[i], CODE[i] + INC_LOOP_HLT, CELL, 0);
                    cpu.state.gpr[Register::Rcx as usize] = iterations;
                    cpu
                })
                .collect();
            let mut rig = Self::new(cpus);
            for i in 0..count {
                rig.ram.load(CODE[i], &INC_LOOP);
            }
            rig
        }

        /// vCPU programs that never end: `jmp -2`.
        fn spinning(count: usize) -> Self {
            let cpus = (0..count)
                .map(|i| TestCpu::new(CODE[i], NEVER_RIP, CELL, 0))
                .collect();
            let mut rig = Self::new(cpus);
            for i in 0..count {
                rig.ram.load(CODE[i], &SPIN);
            }
            rig
        }

        fn write(&mut self, cpu: usize, offset: u64, value: u64) {
            let access = DeviceAccess {
                space: IoSpace::Mmio,
                offset,
                width: AccessWidth::Dword,
            };
            self.device.write_from_cpu(cpu, access, value).unwrap();
        }

        /// One-shot LAPIC timer of `cpu`, `count` ns after now.
        fn arm(&mut self, cpu: usize, count: u64) {
            self.write(cpu, 0x320, u64::from(VECTOR));
            self.write(cpu, 0x3e0, 0xb);
            self.write(cpu, 0x380, count);
        }

        fn now(&self) -> u64 {
            self.owner.now_ns()
        }

        fn cell(&self) -> u64 {
            let at = CELL as usize;
            u64::from_le_bytes(self.ram.0[at..at + 8].try_into().unwrap())
        }

        fn scheduler(&self, policy: QuantumPolicy) -> SmpScheduler {
            SmpScheduler::new(self.cpus.len(), policy, self.stop.clone()).unwrap()
        }
    }

    impl SmpHost for Rig {
        type Error = Infallible;

        fn vcpu_count(&self) -> usize {
            self.cpus.len()
        }

        fn activity(&self, cpu: usize) -> SchedActivity {
            SchedActivity::from(self.cpus[cpu].state.activity.unwrap())
        }

        fn if_set(&self, cpu: usize) -> bool {
            self.cpus[cpu].state.rflags & IF_BIT != 0
        }

        fn apic(&self, cpu: usize) -> LocalApicHandle {
            self.device.handle_for(cpu).unwrap()
        }

        fn scheduler_clock(&mut self) -> SchedulerClock<'_> {
            SchedulerClock::Owned(&mut self.owner)
        }

        fn idle_pacing(&self) -> IdlePacing {
            self.pacing
        }
        fn idle_poll(&self) -> Duration {
            self.poll
        }
        fn idle_wait(&mut self, max: Duration, _progress: crate::QuantumProgress) {
            let now = self.now();
            self.waits.push((max, now));
            if self.stop_at_wait == Some(self.slept())
                || self.stop_at_now.is_some_and(|at| now >= at)
            {
                self.stop.request();
                return;
            }
            let seen = self.wake.epoch();
            self.wake.wait(seen, max);
        }
        fn machine_stop_pending(&self) -> bool {
            self.machine_stop_at_wait
                .is_some_and(|at| self.slept() >= at)
        }
        fn serve_devices(&mut self) -> bool {
            if !self.serve_cost.is_zero() {
                std::thread::sleep(self.serve_cost);
            }
            false
        }
        fn wants_quantum_hook(&self) -> bool {
            self.hook_seen.is_some()
        }
        fn after_quantum(&mut self, progress: crate::QuantumProgress) {
            let now = self.now();
            if let Some(seen) = &mut self.hook_seen {
                seen.push((progress.retired, now));
            }
        }
        fn boundary_can_resume(&self, cpu: usize) -> bool {
            self.activity(cpu) == SchedActivity::Halted && self.nmi_waiting.contains(&cpu)
        }

        fn board_deadline(&self) -> Option<u64> {
            self.board_deadline
        }

        fn stop_ack(&self, cpu: usize) -> Option<StopAck> {
            if self.stuck.contains(&cpu) {
                return None;
            }
            Some(match self.activity(cpu) {
                SchedActivity::Running => StopAck::Boundary,
                asleep => StopAck::Asleep(asleep),
            })
        }

        fn settle(&mut self, cpu: usize) -> Result<(), Infallible> {
            self.settles.push(cpu);
            if self.settle_arrives {
                self.stuck.retain(|&stuck| stuck != cpu);
            }
            Ok(())
        }

        fn boundary(&mut self, cpu: usize) -> Result<BoundaryReport, Infallible> {
            self.boundaries.push(cpu);
            if !self.keep_board_deadline
                && self
                    .board_deadline
                    .is_some_and(|deadline| deadline <= self.now())
            {
                self.board_deadline = None;
            }
            // A minimal imitation of `deliver_pending_nmi` for the order of the boundary: an NMI
            // is taken by a running or halted vCPU whatever IF is and makes it `Running` (entering
            // the IDT is not modelled); a vCPU waiting for SIPI or shut down holds it. The real
            // delivery needs the board with paging and an IDT and is covered by the board's tests.
            let mut report = BoundaryReport::default();
            let takes = matches!(
                self.cpus[cpu].state.activity,
                Some(CpuActivity::Running | CpuActivity::Halted)
            );
            if takes && let Some(at) = self.nmi_waiting.iter().position(|&waiting| waiting == cpu) {
                self.nmi_waiting.remove(at);
                self.nmi_taken.push(cpu);
                self.cpus[cpu].state.activity = Some(CpuActivity::Running);
                self.cpus[cpu].hlt_rip = NEVER_RIP;
                report.nmi_delivered = true;
            }
            Ok(report)
        }

        /// The vector is taken and ended at once (entering the IDT is not modelled); the vCPU
        /// continues after its `hlt` with the stop address of the next program segment.
        fn wake(&mut self, cpu: usize) -> Result<(), Infallible> {
            let now = self.now();
            let vector = self.apic(cpu).acknowledge();
            assert!(vector.is_some(), "woken with an eligible vector");
            self.write(cpu, 0xb0, 0);
            let vcpu = &mut self.cpus[cpu];
            vcpu.state.activity = Some(CpuActivity::Running);
            vcpu.hlt_rip = if vcpu.later_hlt.is_empty() {
                NEVER_RIP
            } else {
                vcpu.later_hlt.remove(0)
            };
            self.wakes.push((cpu, now));
            Ok(())
        }

        fn run(
            &mut self,
            cpu: usize,
            budget: u64,
            stop: &mut dyn FnMut() -> bool,
        ) -> Result<Executed, RunFailure<Infallible>> {
            assert_eq!(
                self.activity(cpu),
                SchedActivity::Running,
                "the scheduler runs only a running vCPU"
            );
            assert!(budget >= 1);
            self.calls.push((cpu, budget));
            let context = AccessContext {
                privilege: PrivilegeLevel::Ring0,
                ..AccessContext::default()
            };
            let Self {
                ram,
                cpus,
                polls,
                stop_hook,
                stop: request,
                device_ns,
                nmi_waiting,
                nmi_on_halt,
                ..
            } = self;
            let hook = *stop_hook;
            let mut poll = || {
                if let Some((hook_cpu, after)) = hook
                    && hook_cpu == cpu
                {
                    *polls += 1;
                    if *polls > after {
                        request.request();
                    }
                }
                stop()
            };
            let vcpu = &mut cpus[cpu];
            let hlt_rip = vcpu.hlt_rip;
            let mut result = RunResult {
                exit: RunExit::StopAddress,
                instructions_executed: 0,
                rflags_defined: 0,
            };
            if vcpu.state.rip != hlt_rip {
                result = run(
                    &mut vcpu.state,
                    ram,
                    RunConfig {
                        instruction_budget: budget,
                        stop_rip: Some(hlt_rip),
                        context,
                    },
                    &mut poll,
                );
            }
            let mut retired = result.instructions_executed;
            if result.exit == RunExit::StopAddress && budget > retired {
                result = run_with_halt_profile(
                    &mut vcpu.state,
                    ram,
                    RunConfig {
                        instruction_budget: budget - retired,
                        stop_rip: None,
                        context,
                    },
                    &HaltProfile::Long64V1,
                    &mut poll,
                );
                retired += result.instructions_executed;
            }
            assert!(
                matches!(
                    result.exit,
                    RunExit::StopAddress
                        | RunExit::Halted
                        | RunExit::InstructionBudgetExhausted
                        | RunExit::RepIterationBudgetExhausted
                        | RunExit::StopRequested
                ),
                "{:?}",
                result.exit
            );
            vcpu.retired += retired;
            if *nmi_on_halt && vcpu.state.activity == Some(CpuActivity::Halted) {
                *nmi_on_halt = false;
                nmi_waiting.push(cpu);
            }
            Ok(Executed {
                retired,
                partial_rep: result.exit == RunExit::RepIterationBudgetExhausted,
                device_ns: *device_ns,
            })
        }
    }

    fn finished(rig: &mut Rig, policy: QuantumPolicy, budget: u64) -> (SmpScheduler, Finished) {
        let mut scheduler = rig.scheduler(policy);
        scheduler.record_turns();
        let result = scheduler.run(rig, budget).unwrap();
        (scheduler, result)
    }

    #[test]
    fn splitmix64_matches_the_reference_sequence_and_the_range_includes_both_ends() {
        // The first outputs of the reference implementation with seed 0.
        let mut rng = SplitMix64::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
        assert_eq!(rng.next_u64(), 0x06C4_5D18_8009_454F);
        let mut rng = SplitMix64::new(42);
        let drawn: Vec<u64> = (0..200).map(|_| rng.in_range(1, 3)).collect();
        assert!(drawn.iter().all(|n| (1..=3).contains(n)));
        for wanted in 1..=3 {
            assert!(drawn.contains(&wanted), "{wanted} is drawn");
        }
        assert!((0..50).all(|_| rng.in_range(1, 1) == 1));
    }

    #[test]
    fn a_policy_without_a_quantum_is_refused() {
        let stop = StopRequest::new();
        let build = |policy| SmpScheduler::new(2, policy, stop.clone()).err();
        assert!(build(QuantumPolicy::Fixed(0)).is_some());
        assert!(
            build(QuantumPolicy::Seeded {
                seed: 1,
                min: 0,
                max: 4
            })
            .is_some()
        );
        assert!(
            build(QuantumPolicy::Seeded {
                seed: 1,
                min: 5,
                max: 4
            })
            .is_some()
        );
        assert!(SmpScheduler::new(0, QuantumPolicy::default(), stop.clone()).is_err());
        assert!(build(QuantumPolicy::default()).is_none());
        assert!(build(QuantumPolicy::seeded(7)).is_none());
        assert!(build(QuantumPolicy::Schedule(vec![])).is_none());
    }

    /// The same program as one vCPU of `Rig::racing`, run straight through the interpreter.
    fn direct_run(iterations: u64) -> (LongModeState, Vec<u8>, u64) {
        let mut cpu = TestCpu::new(CODE[0], CODE[0] + INC_LOOP_HLT, CELL, 0);
        cpu.state.gpr[Register::Rcx as usize] = iterations;
        let mut ram = Ram(vec![0; crate::interleaved_harness::RAM_SIZE]);
        ram.load(CODE[0], &INC_LOOP);
        let context = AccessContext {
            privilege: PrivilegeLevel::Ring0,
            ..AccessContext::default()
        };
        let first = run(
            &mut cpu.state,
            &mut ram,
            RunConfig {
                instruction_budget: 1_000_000,
                stop_rip: Some(CODE[0] + INC_LOOP_HLT),
                context,
            },
            || false,
        );
        let second = run_with_halt_profile(
            &mut cpu.state,
            &mut ram,
            RunConfig {
                instruction_budget: 1,
                stop_rip: None,
                context,
            },
            &HaltProfile::Long64V1,
            || false,
        );
        let retired = first.instructions_executed + second.instructions_executed;
        (cpu.state, ram.0, retired)
    }

    #[test]
    fn one_vcpu_gives_the_result_of_a_direct_run_under_every_policy() {
        let (state, memory, retired) = direct_run(20);
        assert_eq!(retired, 20 * 5 + 1);
        assert_eq!(
            u64::from_le_bytes(memory[CELL as usize..CELL as usize + 8].try_into().unwrap()),
            20
        );
        let policies = [
            QuantumPolicy::Fixed(1),
            QuantumPolicy::Fixed(7),
            QuantumPolicy::default(),
            QuantumPolicy::seeded(1),
            QuantumPolicy::seeded(99),
            QuantumPolicy::Seeded {
                seed: 3,
                min: 1,
                max: 2,
            },
        ];
        for policy in policies {
            let mut rig = Rig::racing(1, 20);
            let (scheduler, result) = finished(&mut rig, policy.clone(), 1_000_000);
            assert_eq!(result, Finished::AllIdle, "{policy:?}");
            assert_eq!(rig.cpus[0].state, state, "{policy:?}");
            assert_eq!(rig.ram.0, memory, "{policy:?}");
            assert_eq!(scheduler.counters()[0].retired, retired, "{policy:?}");
            // D7: one retired instruction is one nanosecond, and nothing else moved the clock.
            assert_eq!(rig.now(), retired, "{policy:?}");
            assert_eq!(scheduler.idle(), (0, 0));
        }
    }

    /// Final cell, per-vCPU counters, the executed schedule, the whole RAM and the architectural
    /// state of every vCPU of a seeded two-vCPU race.
    type Race = (
        u64,
        Vec<VcpuCounters>,
        Vec<usize>,
        Vec<u8>,
        Vec<LongModeState>,
    );

    fn race(seed: u64) -> Race {
        let mut rig = Rig::racing(2, 20);
        // Short turns: the programs are a hundred steps long.
        let policy = QuantumPolicy::Seeded {
            seed,
            min: 1,
            max: 16,
        };
        let (scheduler, result) = finished(&mut rig, policy, 1_000_000);
        assert_eq!(result, Finished::AllIdle);
        (
            rig.cell(),
            scheduler.counters().to_vec(),
            scheduler.executed_schedule(),
            rig.ram.0.clone(),
            rig.cpus.iter().map(|cpu| cpu.state.clone()).collect(),
        )
    }

    #[test]
    fn the_same_seed_gives_the_same_run_and_different_seeds_give_different_schedules() {
        let first = race(5);
        assert_eq!(race(5), first);
        // Both vCPUs ran all their steps: 20 iterations of 5 steps and the `hlt`.
        assert_eq!(first.1[0].retired, 101);
        assert_eq!(first.1[1].retired, 101);
        assert_eq!(first.2.len(), 202);
        // The update is not atomic, so the cell is the observable of the interleaving.
        assert!(first.0 >= 20 && first.0 <= 40, "{}", first.0);
        let runs: Vec<_> = (1..=8).map(race).collect();
        for (seed, run) in (1..=8).zip(&runs) {
            assert_eq!(&race(seed), run, "seed {seed} twice");
        }
        for pair in runs.windows(2) {
            assert_ne!(pair[0].2, pair[1].2, "neighbouring seeds share a schedule");
        }
        let cells: std::collections::BTreeSet<u64> = runs.iter().map(|run| run.0).collect();
        assert!(
            cells.len() > 1,
            "the final cell never depends on the seed: {cells:?}"
        );
        // The quanta stay inside the recorded limits, and a turn of one step happens.
        let mut rig = Rig::racing(2, 20);
        let (scheduler, _) = finished(
            &mut rig,
            QuantumPolicy::Seeded {
                seed: 11,
                min: 1,
                max: 4,
            },
            1_000_000,
        );
        assert!(
            scheduler
                .turns()
                .iter()
                .all(|turn| (1..=4).contains(&turn.quantum))
        );
        assert!(scheduler.turns().iter().any(|turn| turn.quantum == 1));
    }

    #[test]
    fn a_recorded_schedule_replays_to_the_same_result() {
        // The test host does not depend on how its calls are cut and the programs raise no
        // boundary events, which is what a replay by schedule needs (an event raised during a turn
        // is applied at the next boundary, so a real run may diverge: a limit for S6-19).
        let (cell, counters, schedule, ram, cpu_states) = race(9);
        let mut rig = Rig::racing(2, 20);
        let (scheduler, result) = finished(
            &mut rig,
            QuantumPolicy::Schedule(schedule.clone()),
            1_000_000,
        );
        assert_eq!(result, Finished::ScheduleEnd);
        assert_eq!(scheduler.executed_schedule(), schedule);
        assert_eq!(rig.cell(), cell);
        assert_eq!(scheduler.counters()[0].retired, counters[0].retired);
        assert_eq!(scheduler.counters()[1].retired, counters[1].retired);
        // The whole RAM and the state of every vCPU, not only the cell and the counters.
        assert!(rig.ram.0 == ram, "RAM differs after the replay");
        let states: Vec<LongModeState> = rig.cpus.iter().map(|cpu| cpu.state.clone()).collect();
        assert_eq!(states, cpu_states);
    }

    #[test]
    fn quantum_hook_observes_halt_before_future_timer_wake() {
        let mut rig = Rig::spinning(1);
        rig.cpus[0].hlt_rip = CODE[0];
        rig.cpus[0].state.rflags |= IF_BIT;
        rig.ram.load(CODE[0], &[0xf4, 0xeb, 0xfe]);
        rig.arm(0, 10);
        rig.hook_seen = Some(Vec::new());
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(4), 2);
        assert_eq!(result, Finished::BudgetExhausted);
        assert_eq!(scheduler.counters()[0].wakes, 1);
        assert_eq!(rig.hook_seen.unwrap(), [(1, 1)]);
    }

    #[test]
    fn quantum_hook_observes_halt_before_unblocked_nmi_with_if_clear() {
        let mut rig = Rig::spinning(1);
        rig.cpus[0].hlt_rip = CODE[0];
        rig.cpus[0].state.rflags &= !IF_BIT;
        rig.ram.load(CODE[0], &[0xf4, 0xeb, 0xfe]);
        rig.nmi_on_halt = true;
        rig.hook_seen = Some(Vec::new());
        let (_, result) = finished(&mut rig, QuantumPolicy::Fixed(4), 2);
        assert_eq!(result, Finished::BudgetExhausted);
        assert_eq!(rig.nmi_taken, [0]);
        assert_eq!(rig.hook_seen.unwrap(), [(1, 1)]);
    }

    #[test]
    fn quantum_hook_observes_halt_when_sipi_waits_for_the_ap_boundary() {
        struct Probe {
            rig: Rig,
            seen: Vec<(u64, u64)>,
        }
        impl SmpHost for Probe {
            type Error = Infallible;
            fn vcpu_count(&self) -> usize {
                self.rig.vcpu_count()
            }
            fn activity(&self, cpu: usize) -> SchedActivity {
                self.rig.activity(cpu)
            }
            fn if_set(&self, cpu: usize) -> bool {
                self.rig.if_set(cpu)
            }
            fn apic(&self, cpu: usize) -> LocalApicHandle {
                self.rig.apic(cpu)
            }
            fn scheduler_clock(&mut self) -> SchedulerClock<'_> {
                self.rig.scheduler_clock()
            }
            fn boundary(&mut self, cpu: usize) -> Result<BoundaryReport, Infallible> {
                self.rig.boundary(cpu)
            }
            fn wake(&mut self, cpu: usize) -> Result<(), Infallible> {
                self.rig.wake(cpu)
            }
            fn wants_quantum_hook(&self) -> bool {
                true
            }
            fn after_quantum(&mut self, progress: crate::QuantumProgress) {
                self.seen.push((progress.retired, self.rig.now()));
            }
            fn run(
                &mut self,
                cpu: usize,
                budget: u64,
                stop: &mut dyn FnMut() -> bool,
            ) -> Result<Executed, RunFailure<Infallible>> {
                let result = self.rig.run(cpu, budget, stop);
                self.rig.apic(0).write_icr(0, 1, sipi(8)).unwrap();
                result
            }
        }
        let mut rig = Rig::spinning(2);
        rig.cpus[0].hlt_rip = CODE[0];
        rig.ram.load(CODE[0], &[0xf4]);
        rig.cpus[1].state.activity = Some(CpuActivity::WaitForSipi);
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(4));
        let mut probe = Probe {
            rig,
            seen: Vec::new(),
        };
        // This minimal rig leaves SIPI pending; that is enough to test the observation before
        // the target's next boundary (the real host applies it there).
        assert_eq!(scheduler.run(&mut probe, 10).unwrap(), Finished::AllIdle);
        assert_eq!(probe.seen, [(1, 1)]);
    }

    #[test]
    fn halted_vcpu_accumulates_time_while_its_sibling_runs_before_wake() {
        let mut rig = Rig::spinning(2);
        rig.cpus[0].state.activity = Some(od_isa::CpuActivity::Halted);
        rig.cpus[1].hlt_rip = CODE[1];
        rig.ram.load(CODE[1], &[0xf4]);
        rig.cpus[1].state.rflags |= IF_BIT;
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(4));
        assert_eq!(
            scheduler.run(&mut rig, 1).unwrap(),
            Finished::BudgetExhausted
        );
        assert_eq!(rig.activity(1), SchedActivity::Halted);
        rig.cpus[0].state.activity = Some(od_isa::CpuActivity::Running);
        assert_eq!(
            scheduler.run(&mut rig, 4).unwrap(),
            Finished::BudgetExhausted
        );
        assert_eq!(scheduler.counters()[1].halted_ns, 4);
        rig.device
            .handle_for(1)
            .unwrap()
            .request_fixed_edge(VECTOR)
            .unwrap();
        assert_eq!(
            scheduler.run(&mut rig, 1).unwrap(),
            Finished::BudgetExhausted
        );
        assert_eq!(scheduler.counters()[1].wakes, 1);
        assert_eq!(scheduler.counters()[1].halted_ns, 4);
    }

    #[test]
    fn an_explicit_schedule_runs_exactly_as_given() {
        // One iteration: six steps a vCPU (load, inc, store, dec, jnz, hlt).
        // Interleaved load/load/.../store/store loses an update: the cell is 1.
        let lost = [0, 1, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1];
        let mut rig = Rig::racing(2, 1);
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Schedule(lost.to_vec()), 1000);
        assert_eq!(result, Finished::ScheduleEnd);
        assert_eq!(scheduler.executed_schedule(), lost);
        assert!(scheduler.turns().iter().all(|turn| turn.steps == 1));
        assert_eq!(rig.cell(), 1);
        assert_eq!(
            rig.calls.iter().map(|call| call.0).collect::<Vec<_>>(),
            lost
        );
        // One vCPU after the other: both updates count.
        let serial = [0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1];
        let mut rig = Rig::racing(2, 1);
        let (scheduler, result) =
            finished(&mut rig, QuantumPolicy::Schedule(serial.to_vec()), 1000);
        assert_eq!((result, rig.cell()), (Finished::ScheduleEnd, 2));
        assert_eq!(scheduler.counters()[0].retired, 6);
        assert_eq!(scheduler.counters()[1].retired, 6);
        // A prefix leaves the rest untouched.
        let mut rig = Rig::racing(2, 1);
        let (scheduler, _) = finished(&mut rig, QuantumPolicy::Schedule(vec![1, 1]), 1000);
        assert_eq!(
            (
                scheduler.counters()[0].retired,
                scheduler.counters()[1].retired
            ),
            (0, 2)
        );
    }

    #[test]
    fn a_schedule_naming_a_vcpu_that_cannot_run_is_an_error_and_runs_nothing_more() {
        let mut rig = Rig::racing(2, 1);
        let mut scheduler = rig.scheduler(QuantumPolicy::Schedule(vec![0, 0, 0, 0, 0, 0, 0]));
        // cpu 0 halts after its sixth step; the seventh entry names it again while cpu 1 runs.
        let error = scheduler.run(&mut rig, 1000).unwrap_err();
        assert_eq!(
            error,
            SmpError::ScheduleCpuNotRunning {
                position: 6,
                cpu: 0,
                activity: SchedActivity::Halted
            }
        );
        assert_eq!(rig.calls.len(), 6);
        let mut rig = Rig::racing(2, 1);
        let mut scheduler = rig.scheduler(QuantumPolicy::Schedule(vec![0, 2]));
        assert_eq!(
            scheduler.run(&mut rig, 1000).unwrap_err(),
            SmpError::ScheduleCpuOutOfRange {
                position: 1,
                cpu: 2
            }
        );
    }

    /// `rep stosd` with 32-bit addresses (`f3 67 ab`): the interpreter stops it after
    /// `REP_ITERATION_WORK_LIMIT` iterations with RIP on the `REP`.
    fn rep_and_loop(count: u64) -> Rig {
        let mut rep = TestCpu::new(0x100, 0x103, 0, 0xaaaa);
        // The harness vCPU has DF set; the REP goes upwards.
        rep.state.rflags &= !(1 << 10);
        rep.state.gpr[Register::Rcx as usize] = count;
        rep.state.gpr[Register::Rdi as usize] = 0x1000;
        let mut looper = TestCpu::new(CODE[1], CODE[1] + INC_LOOP_HLT, CELL, 0);
        looper.state.gpr[Register::Rcx as usize] = 3;
        let mut rig = Rig::new(vec![rep, looper]);
        rig.ram.load(0x100, &[0xf3, 0x67, 0xab, HLT]);
        rig.ram.load(CODE[1], &INC_LOOP);
        rig
    }

    #[test]
    fn a_long_rep_does_not_hold_the_second_vcpu_longer_than_a_quantum() {
        // 2500 iterations are three interpreter calls: 1024, 1024 and 452 (the last retires).
        let mut rig = rep_and_loop(2500);
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(2), 10_000);
        assert_eq!(result, Finished::AllIdle);
        // The first turn is two partial-progress returns: two steps, nothing retired, and the
        // REP is far from done when vCPU 1 gets its turn.
        assert_eq!(
            scheduler.turns()[..3],
            [
                TurnRecord {
                    cpu: 0,
                    quantum: 2,
                    steps: 2,
                    retired: 0
                },
                TurnRecord {
                    cpu: 1,
                    quantum: 2,
                    steps: 2,
                    retired: 2
                },
                TurnRecord {
                    cpu: 0,
                    quantum: 2,
                    steps: 2,
                    retired: 2
                },
            ]
        );
        assert_eq!(rig.calls[..3], [(0, 2), (0, 1), (1, 2)]);
        // The REP finished: all 2500 dwords are written, and not one more.
        let dword = |at: usize| u32::from_le_bytes(rig.ram.0[at..at + 4].try_into().unwrap());
        assert_eq!(dword(0x1000), 0xaaaa);
        assert_eq!(dword(0x1000 + 4 * 2499), 0xaaaa);
        assert_eq!(dword(0x1000 + 4 * 2500), 0);
        assert_eq!(rig.cpus[0].state.gpr[Register::Rcx as usize], 0);
        assert_eq!(rig.cell(), 3);
        // The REP is one retirement and one nanosecond, however many calls it took.
        assert_eq!(scheduler.counters()[0].retired, 2);
        assert_eq!(scheduler.counters()[0].steps, 4);
    }

    #[test]
    fn all_halted_the_timer_of_one_lapic_wakes_it_and_time_skips_to_the_nearest_deadline() {
        // Segment one, `hlt`, segment two, `hlt`: each segment is one filler and one `hlt`.
        let cpu = |base: u64| {
            let mut cpu = TestCpu::new(base, base + 3, CELL, 7);
            cpu.later_hlt = vec![base + 7];
            cpu
        };
        let mut rig = Rig::new(vec![cpu(CODE[0]), cpu(CODE[1])]);
        for base in [CODE[0], CODE[1]] {
            rig.ram.load(base, &[FILL[0], FILL[1], FILL[2], HLT]);
            rig.ram.load(base + 4, &[FILL[0], FILL[1], FILL[2], HLT]);
        }
        // The later deadline belongs to vCPU 0, the earlier to vCPU 1: the queues of all vCPUs count.
        rig.arm(0, 9000);
        rig.arm(1, 5000);
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(100), 1000);
        assert_eq!(result, Finished::AllIdle);
        assert_eq!(rig.wakes, [(1, 5000), (0, 9000)]);
        let counters = scheduler.counters();
        assert_eq!((counters[0].wakes, counters[1].wakes), (1, 1));
        assert_eq!((counters[0].retired, counters[1].retired), (4, 4));
        // 4 instructions, a jump to 5000, 2 more, a jump to 9000, 2 more.
        assert_eq!(rig.now(), 9002);
        assert_eq!(scheduler.idle(), (4996 + 3998, 2));
        assert_eq!(rig.now(), scheduler.retired_total() + scheduler.idle().0);
        // Both ended halted for good: nothing can wake them any more.
        assert_eq!(rig.activity(0), SchedActivity::Halted);
        assert_eq!(rig.activity(1), SchedActivity::Halted);
    }

    #[test]
    fn a_halted_vcpu_with_a_vector_it_cannot_take_stays_skipped_until_it_can() {
        // vCPU 0 spins; vCPU 1 is halted with a pending vector and IF = 0; vCPU 2 waits for SIPI;
        // vCPU 3 has shut down. Only vCPU 0 runs.
        let mut rig = Rig::spinning(4);
        rig.cpus[1].state.activity = Some(CpuActivity::Halted);
        rig.cpus[1].state.rflags &= !IF_BIT;
        rig.cpus[2].state.activity = Some(CpuActivity::WaitForSipi);
        rig.cpus[3].state.activity = Some(CpuActivity::Shutdown);
        rig.apic(1).request_fixed_edge(VECTOR).unwrap();
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(7), 50);
        assert_eq!(result, Finished::BudgetExhausted);
        let retired: Vec<u64> = scheduler.counters().iter().map(|c| c.retired).collect();
        assert_eq!(retired, [50, 0, 0, 0]);
        assert_eq!(scheduler.counters()[1].turns, 0);
        assert_eq!(scheduler.counters()[1].wakes, 0);
        assert!(rig.wakes.is_empty());
        // IF = 1: the vector is acceptable, the vCPU wakes at the next boundary and runs.
        rig.cpus[1].state.rflags |= IF_BIT;
        rig.cpus[1].hlt_rip = NEVER_RIP;
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(7));
        assert_eq!(
            scheduler.run(&mut rig, 50).unwrap(),
            Finished::BudgetExhausted
        );
        assert_eq!(scheduler.counters()[1].wakes, 1);
        assert!(scheduler.counters()[1].retired > 0);
        assert_eq!(
            scheduler.counters()[2].turns + scheduler.counters()[3].turns,
            0
        );
    }

    #[test]
    fn an_nmi_on_the_boundary_comes_before_the_wake_of_a_halted_vcpu_with_if_clear() {
        // IF = 0 with no vector: only the NMI can start vCPU 1. IF = 1 with an acceptable vector:
        // the NMI is still taken first, so the vCPU is already `Running` when the wake is looked at
        // and the wake path does not run (the NMI is not lost behind the interrupt).
        for (interrupt_flag, vector) in [(false, false), (true, true)] {
            let mut rig = Rig::spinning(2);
            rig.cpus[1].state.activity = Some(CpuActivity::Halted);
            if interrupt_flag {
                rig.cpus[1].state.rflags |= IF_BIT;
            } else {
                rig.cpus[1].state.rflags &= !IF_BIT;
            }
            if vector {
                rig.apic(1).request_fixed_edge(VECTOR).unwrap();
            }
            rig.nmi_waiting.push(1);
            let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(5), 40);
            assert_eq!(result, Finished::BudgetExhausted);
            let counters = scheduler.counters();
            assert_eq!(counters[1].nmi_delivered, 1);
            assert_eq!(counters[1].wakes, 0, "interrupt flag {interrupt_flag}");
            assert!(rig.wakes.is_empty());
            assert_eq!(rig.nmi_taken, [1]);
            assert!(rig.nmi_waiting.is_empty());
            assert_eq!(rig.activity(1), SchedActivity::Running);
            assert!(counters[1].retired > 0 && counters[1].turns > 0);
            // Both vCPUs ran, in turn.
            assert!(counters[0].retired > 0);
        }
    }

    #[test]
    fn nothing_runs_and_nothing_can_wake_ends_the_run_without_moving_the_clock() {
        let mut rig = Rig::spinning(3);
        rig.cpus[0].state.activity = Some(CpuActivity::WaitForSipi);
        rig.cpus[1].state.activity = Some(CpuActivity::Shutdown);
        rig.cpus[2].state.activity = Some(CpuActivity::WaitForSipi);
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::default(), 100);
        assert_eq!(result, Finished::AllIdle);
        assert_eq!((rig.now(), scheduler.retired_total()), (0, 0));
        assert!(rig.calls.is_empty());
        // The boundary of every vCPU ran, in index order.
        assert_eq!(rig.boundaries, [0, 1, 2]);
    }

    #[test]
    fn stop_during_the_quantum_of_the_second_vcpu_stops_every_vcpu() {
        let mut rig = Rig::spinning(2);
        rig.stop_hook = Some((1, 3));
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(10), 1000);
        assert_eq!(result, Finished::Stopped);
        // vCPU 0 had its whole quantum; vCPU 1 stopped after 3 of its 10 steps; nobody ran after.
        assert_eq!(scheduler.counters()[0].retired, 10);
        assert_eq!(scheduler.counters()[1].retired, 3);
        assert_eq!(rig.calls, [(0, 10), (1, 10)]);
        assert_eq!(rig.now(), 13);
        // Stopped stays stopped at the next boundary, whatever is asked, and runs nothing.
        let mut again = rig.scheduler(QuantumPolicy::Fixed(10));
        assert_eq!(again.run(&mut rig, 1000).unwrap(), Finished::Stopped);
        assert_eq!(rig.calls.len(), 2);
        // The caller clears the request to go on; the run continues from where it stopped.
        rig.stop.clear();
        rig.stop_hook = None;
        assert_eq!(again.run(&mut rig, 20).unwrap(), Finished::BudgetExhausted);
        assert_eq!(again.retired_total(), 20);
    }

    /// Cut the run of `racing(2, 40)` into two with the cut taken from `cut`, and compare it with
    /// the run that was not cut: counters, turns, the cell and the clock.
    fn raced_in_two(policy: QuantumPolicy, cut: u64, through_state: bool) {
        let whole = {
            let mut rig = Rig::racing(2, 40);
            let mut scheduler = rig.scheduler(policy.clone());
            scheduler.record_turns();
            assert_eq!(scheduler.run(&mut rig, 1_000).unwrap(), Finished::AllIdle);
            (
                scheduler.counters().to_vec(),
                scheduler.executed_schedule(),
                scheduler.turns().to_vec(),
                rig.cell(),
                rig.now(),
            )
        };
        let mut rig = Rig::racing(2, 40);
        let mut scheduler = rig.scheduler(policy.clone());
        scheduler.record_turns();
        assert_eq!(
            scheduler.run(&mut rig, cut).unwrap(),
            Finished::BudgetExhausted
        );
        if through_state {
            let state = scheduler.state();
            scheduler.reset();
            assert_eq!(scheduler.retired_total(), 0);
            assert_ne!(scheduler.state(), state);
            scheduler.set_state(state.clone()).unwrap();
            assert_eq!(scheduler.state(), state);
        }
        scheduler.resume();
        assert_eq!(
            scheduler.run(&mut rig, 1_000 - cut).unwrap(),
            Finished::AllIdle
        );
        let split = (
            scheduler.counters().to_vec(),
            scheduler.executed_schedule(),
            scheduler.turns().to_vec(),
            rig.cell(),
            rig.now(),
        );
        assert_eq!(split, whole, "{policy:?} cut {cut}");
    }

    /// `rep stosb; hlt` on each of `count` vCPUs: `iterations` iterations, so a REP longer than
    /// the work limit of one call (1024) comes back as a partial `REP` that retires nothing.
    fn repping(count: usize, iterations: u64) -> Rig {
        let cpus = (0..count)
            .map(|i| {
                let mut cpu = TestCpu::new(CODE[i], CODE[i] + 2, CELL, 0);
                cpu.state.gpr[Register::Rcx as usize] = iterations;
                cpu.state.gpr[Register::Rdi as usize] = 0x3d00 - 0x900 * i as u64;
                cpu
            })
            .collect();
        let mut rig = Rig::new(cpus);
        for i in 0..count {
            rig.ram.load(CODE[i], &[0xf3, 0xaa, 0xf4]);
        }
        rig
    }

    /// Run `repping(2, 2100)` whole and in pieces of `cut` retired instructions each, resuming
    /// every piece, and compare counters, turns, memory and the clock.
    fn repped_in_pieces(policy: QuantumPolicy, cut: u64) {
        let outcome = |cut: Option<u64>| {
            let mut rig = repping(2, 2100);
            let mut scheduler = rig.scheduler(policy.clone());
            scheduler.record_turns();
            match cut {
                None => assert_eq!(scheduler.run(&mut rig, 1_000).unwrap(), Finished::AllIdle),
                Some(cut) => {
                    let mut pieces = 0;
                    loop {
                        match scheduler.run(&mut rig, cut).unwrap() {
                            Finished::AllIdle => break,
                            Finished::BudgetExhausted => scheduler.resume(),
                            other => panic!("{other:?}"),
                        }
                        pieces += 1;
                        assert!(pieces < 1_000, "the pieces never end");
                    }
                }
            }
            (
                scheduler.counters().to_vec(),
                scheduler.executed_schedule(),
                scheduler.turns().to_vec(),
                rig.ram.0.clone(),
                rig.now(),
            )
        };
        assert_eq!(outcome(Some(cut)), outcome(None), "{policy:?} cut {cut}");
    }

    #[test]
    fn a_budget_that_ends_inside_a_partial_rep_goes_on_with_the_same_vcpu() {
        // The call that the budget cut ends on a partial REP: a step of the quantum was spent, no
        // instruction retired, so the budget has a rest. The rest is the same vCPU's (the quantum
        // is not over), as in the run that was not cut (S6-24 review M1).
        let mut rig = repping(2, 2100);
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(5_000));
        scheduler.record_turns();
        assert_eq!(
            scheduler.run(&mut rig, 1).unwrap(),
            Finished::BudgetExhausted
        );
        assert_eq!(rig.calls, [(0, 1), (0, 1), (0, 1)], "vCPU 1 got nothing");
        assert_eq!(scheduler.counters()[1].steps, 0);
        assert_eq!(scheduler.counters()[0].retired, 1);
        // Partial, partial, then the REP retires: three steps of the quantum in one turn.
        assert_eq!(scheduler.counters()[0].steps, 3);
        for cut in [1, 2, 3, 4, 7] {
            for quantum in [1, 2, 3, 4, 5, 5_000] {
                repped_in_pieces(QuantumPolicy::Fixed(quantum), cut);
            }
            for seed in 0..20 {
                repped_in_pieces(QuantumPolicy::seeded(seed), cut);
            }
        }
    }

    #[test]
    fn a_run_cut_by_the_budget_goes_on_as_the_run_that_was_not_cut() {
        for seed in 0..40 {
            for cut in [1, 2, 7, 33, 100, 150, 199] {
                raced_in_two(QuantumPolicy::seeded(seed), cut, false);
                raced_in_two(QuantumPolicy::seeded(seed), cut, true);
            }
        }
        for quantum in [1, 3, 64, 1024] {
            for cut in [1, 5, 100, 199] {
                raced_in_two(QuantumPolicy::Fixed(quantum), cut, cut % 2 == 1);
            }
        }
    }

    #[test]
    fn the_stop_inside_a_turn_leaves_the_rest_of_the_quantum_for_the_run_that_follows() {
        let mut rig = Rig::spinning(2);
        rig.stop_hook = Some((1, 3));
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(10));
        scheduler.record_turns();
        assert_eq!(scheduler.run(&mut rig, 1000).unwrap(), Finished::Stopped);
        assert_eq!(scheduler.counters()[1].retired, 3);
        // The resumed turn of vCPU 1 has its 7 steps; the record shows one turn of 10.
        rig.stop_hook = None;
        scheduler.resume();
        assert_eq!(
            scheduler.run(&mut rig, 17).unwrap(),
            Finished::BudgetExhausted
        );
        assert_eq!(scheduler.counters()[1].retired, 10);
        assert_eq!(scheduler.counters()[1].turns, 1);
        // The 7 steps that were left, then the next turn of vCPU 0 with the rest of the budget.
        assert_eq!(scheduler.counters()[0].retired, 20);
        assert_eq!(
            scheduler
                .turns()
                .iter()
                .map(|turn| (turn.cpu, turn.steps))
                .collect::<Vec<_>>(),
            [(0, 10), (1, 10), (0, 10)]
        );
    }

    #[test]
    fn a_plain_run_after_a_cut_starts_a_new_turn_and_only_the_resume_continues_the_cut_one() {
        let counters = |resume: bool| {
            let mut rig = Rig::spinning(2);
            let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(10));
            assert_eq!(
                scheduler.run(&mut rig, 5).unwrap(),
                Finished::BudgetExhausted
            );
            if resume {
                scheduler.resume();
            }
            scheduler.run(&mut rig, 10).unwrap();
            let c = scheduler.counters();
            (c[0].retired, c[1].retired, c[0].turns, c[1].turns)
        };
        // Plain: vCPU 0 keeps its 5, the next turn is vCPU 1's, with the full 10 steps.
        assert_eq!(counters(false), (5, 10, 1, 1));
        // Resumed: vCPU 0 finishes its quantum (5 more), vCPU 1 takes the 5 that are left.
        assert_eq!(counters(true), (10, 5, 1, 1));
    }

    fn halted_and_waiting() -> Rig {
        let mut rig = Rig::spinning(3);
        rig.cpus[1].state.activity = Some(CpuActivity::Halted);
        rig.cpus[2].state.activity = Some(CpuActivity::WaitForSipi);
        rig
    }

    #[test]
    fn stop_all_takes_the_acknowledgement_of_every_vcpu_the_sleeping_ones_included() {
        let mut rig = halted_and_waiting();
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(10));
        scheduler.run(&mut rig, 25).unwrap();
        let (now, state) = (rig.now(), scheduler.state());
        let point = scheduler.stop_all(&mut rig, 4).unwrap();
        assert_eq!(
            point.acks,
            [
                StopAck::Boundary,
                StopAck::Asleep(SchedActivity::Halted),
                StopAck::Asleep(SchedActivity::WaitForSipi)
            ]
        );
        assert_eq!((point.now_ns, point.rounds), (now, 0));
        // Time stands, the scheduler keeps its state, and nothing runs until the explicit resume.
        assert_eq!(rig.now(), now);
        assert_eq!(scheduler.state(), state);
        assert!(scheduler.paused());
        let calls = rig.calls.len();
        assert_eq!(scheduler.run(&mut rig, 1000).unwrap(), Finished::Stopped);
        assert_eq!((rig.calls.len(), rig.now()), (calls, now));
        scheduler.resume();
        assert!(!scheduler.paused());
        assert_eq!(
            scheduler.run(&mut rig, 10).unwrap(),
            Finished::BudgetExhausted
        );
        assert!(rig.now() > now);
    }

    #[test]
    fn a_stop_without_the_acknowledgement_of_every_vcpu_is_no_stop() {
        let mut rig = halted_and_waiting();
        rig.stuck = vec![1];
        let mut scheduler = rig.scheduler(QuantumPolicy::Fixed(10));
        scheduler.run(&mut rig, 25).unwrap();
        let (now, state, calls) = (rig.now(), scheduler.state(), rig.calls.len());
        // vCPU 1 never arrives: the stop times out with its number, publishes no safe point,
        // withdraws the request and leaves everything where it was.
        let error = scheduler.stop_all(&mut rig, 3).unwrap_err();
        assert_eq!(
            error,
            StopError::Timeout {
                unacked: vec![1],
                rounds: 3
            }
        );
        assert_eq!(rig.settles, [1, 1, 1]);
        assert!(!scheduler.paused());
        assert!(!rig.stop.requested());
        assert_eq!(
            (rig.now(), scheduler.state(), rig.calls.len()),
            (now, state, calls)
        );
        assert_eq!(rig.activity(1), SchedActivity::Halted);
        assert_eq!(rig.activity(2), SchedActivity::WaitForSipi);
        // Two vCPUs stuck are both named; a limit of 0 rounds gives up at once.
        rig.stuck = vec![0, 2];
        assert_eq!(
            scheduler.stop_all(&mut rig, 0).unwrap_err(),
            StopError::Timeout {
                unacked: vec![0, 2],
                rounds: 0
            }
        );
        // A vCPU that the host brings to its safe point in time gives a stop.
        rig.stuck = vec![1];
        rig.settle_arrives = true;
        rig.settles.clear();
        let point = scheduler.stop_all(&mut rig, 3).unwrap();
        assert_eq!((point.rounds, point.acks.len()), (1, 3));
        assert_eq!(rig.settles, [1]);
        assert!(scheduler.paused());
    }

    #[test]
    fn the_state_of_the_scheduler_of_another_number_of_vcpus_is_refused() {
        let rig = Rig::spinning(2);
        let two = rig.scheduler(QuantumPolicy::Fixed(10));
        let mut three = SmpScheduler::new(3, QuantumPolicy::Fixed(10), StopRequest::new()).unwrap();
        let before = three.state();
        assert_eq!(
            three.set_state(two.state()),
            Err(PolicyError("state of another number of vCPUs"))
        );
        assert_eq!(three.state(), before);
    }

    #[test]
    fn the_budget_is_shared_and_cuts_the_last_turn() {
        let mut rig = Rig::spinning(2);
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(30), 100);
        assert_eq!(result, Finished::BudgetExhausted);
        let turns: Vec<(usize, u64)> = scheduler.turns().iter().map(|t| (t.cpu, t.steps)).collect();
        assert_eq!(turns, [(0, 30), (1, 30), (0, 30), (1, 10)]);
        assert_eq!(scheduler.retired_total(), 100);
        assert_eq!(rig.now(), 100);
        assert_eq!(
            (
                scheduler.counters()[0].retired,
                scheduler.counters()[1].retired
            ),
            (60, 40)
        );
    }

    #[test]
    fn a_turn_does_not_pass_the_nearest_timer_deadline() {
        let mut rig = Rig::spinning(2);
        rig.arm(1, 5);
        let (scheduler, _) = finished(&mut rig, QuantumPolicy::Fixed(1000), 1000);
        // vCPU 0's turn is cut at the deadline of the timer of vCPU 1 and goes on after the
        // dispatch (one-shot: no further deadline), so the tick time does not depend on the quantum.
        assert_eq!(rig.calls[..2], [(0, 5), (0, 995)]);
        assert_eq!(scheduler.turns()[0].steps, 1000);
        assert!(rig.apic(1).eligible().is_some(), "the timer fired");
    }

    #[test]
    fn device_time_is_charged_after_the_retired_instructions() {
        let mut rig = Rig::racing(1, 3);
        rig.device_ns = 10;
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(4), 1000);
        assert_eq!(result, Finished::AllIdle);
        let calls = rig.calls.len() as u64;
        assert!(calls > 1);
        assert_eq!(rig.now(), scheduler.retired_total() + 10 * calls);
    }

    #[test]
    fn a_board_deadline_cuts_the_first_call_of_a_turn_and_the_clock_stays_the_schedulers() {
        // Without a deadline the whole shared budget is one call.
        let mut rig = Rig::spinning(1);
        finished(&mut rig, QuantumPolicy::Fixed(1000), 120);
        assert_eq!(rig.calls[0], (0, 120));
        // The board source has an edge at 50 ns: the call stops there (D7: one instruction, one
        // ns, so 50 steps), and the owner charges them. Once the clock has reached the deadline
        // and the host has not taken it yet, the turn goes one step at a time.
        let mut rig = Rig::spinning(1);
        rig.board_deadline = Some(50);
        rig.keep_board_deadline = true;
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(1000), 120);
        assert_eq!(result, Finished::BudgetExhausted);
        assert_eq!(rig.calls[0], (0, 50));
        assert_eq!(rig.calls[1], (0, 1));
        assert_eq!(rig.now(), 120);
        assert_eq!(scheduler.retired_total(), 120);
    }

    #[test]
    fn an_idle_jump_to_the_board_deadline_is_not_an_error_once_the_host_takes_the_deadline() {
        // Condition (a): the only vCPU is halted with IF = 1 and nothing but the board's source
        // can end its sleep. The clock jumps to the source's edge in one move; the arbiter then
        // answers `NoProgress` (the edge is due and nobody consumed it), which with a skip above 0
        // is not an error. The host takes the edge at the next boundary; nothing can wake the
        // vCPU after that. Rig models the lift; BoardSmpHost lifts a due deadline itself (S6-21 step 1).
        let mut rig = Rig::spinning(1);
        rig.cpus[0].state.activity = Some(CpuActivity::Halted);
        rig.cpus[0].state.rflags |= IF_BIT;
        rig.board_deadline = Some(100);
        let (scheduler, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
        assert_eq!(result, Finished::AllIdle);
        assert_eq!(scheduler.idle(), (100, 1));
        assert_eq!(rig.now(), 100);
        assert!(rig.calls.is_empty(), "nothing ran");
    }

    #[test]
    fn a_board_deadline_the_host_never_takes_is_an_idle_no_progress_error() {
        let mut rig = Rig::spinning(1);
        rig.cpus[0].state.activity = Some(CpuActivity::Halted);
        rig.cpus[0].state.rflags |= IF_BIT;
        rig.board_deadline = Some(100);
        rig.keep_board_deadline = true;
        let mut scheduler = rig.scheduler(QuantumPolicy::default());
        // The first jump reaches the deadline; the second round finds it due and still there.
        assert_eq!(scheduler.run(&mut rig, 1000), Err(SmpError::IdleNoProgress));
        assert_eq!(scheduler.idle(), (100, 1));
    }

    #[test]
    fn the_scheduler_refuses_a_host_with_another_number_of_vcpus() {
        let mut rig = Rig::spinning(2);
        let mut scheduler =
            SmpScheduler::new(3, QuantumPolicy::default(), rig.stop.clone()).unwrap();
        assert_eq!(
            scheduler.run(&mut rig, 10).unwrap_err(),
            SmpError::VcpuCountMismatch {
                scheduler: 3,
                host: 2
            }
        );
    }

    // The board as the host: NMI, INIT and SIPI on the boundary, idle time through the board's owner.

    /// ICR_LOW of INIT assert and SIPI with a vector, physical, no shorthand.
    const INIT_ASSERT: u32 = (5 << 8) | (3 << 14);
    const NMI: u32 = 4 << 8;
    fn sipi(vector: u8) -> u32 {
        (6 << 8) | u32::from(vector)
    }

    fn board(vcpu_count: usize) -> LoadedFirmwareBoard {
        let config = FirmwareBoardConfig {
            vcpu_count,
            ..FirmwareBoardConfig::default()
        };
        let mut board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .into_linux_board(0x1000, 0x1000)
            .unwrap();
        board.enable_clock_owner().unwrap();
        board
    }

    #[test]
    fn board_hook_continuation_recognizes_only_unblocked_pending_nmi() {
        let mut board = board(2);
        let bsp = board.vcpu_mut(0).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags &= !IF_BIT;
        bsp.state.sti_shadow = Some(od_isa::StiShadow::Clear);
        let mut host = BoardSmpHost::new(&mut board, |_, _, _, _| Ok(Executed::default())).unwrap();
        host.apic(1).write_icr(1, 0, 4 << 8).unwrap();
        let scheduler = SmpScheduler::new(2, QuantumPolicy::Fixed(4), StopRequest::new()).unwrap();
        assert!(scheduler.can_continue_after_quantum(&host, 0));
        host.board.vcpu_mut(0).unwrap().state.nmi_blocked = true;
        assert!(!scheduler.can_continue_after_quantum(&host, 0));
    }

    type Runner = fn(
        &mut LoadedFirmwareBoard,
        usize,
        u64,
        &mut dyn FnMut() -> bool,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>>;

    /// The boot processor sends `icr` words to vCPU 1 on its first call and halts on its second;
    /// no other vCPU can be run.
    fn bsp_sends(
        board: &mut LoadedFirmwareBoard,
        cpu: usize,
        words: &[u32],
        call: &mut u32,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        assert_eq!(cpu, 0, "only the boot processor can run");
        *call += 1;
        if *call == 1 {
            for word in words {
                board
                    .local_apic_of(0)
                    .unwrap()
                    .write_icr(0, 1, *word)
                    .unwrap();
            }
        } else {
            board.vcpu_mut(0).unwrap().state.activity = Some(CpuActivity::Halted);
        }
        Ok(Executed {
            retired: 1,
            ..Executed::default()
        })
    }

    #[test]
    fn init_and_sipi_are_applied_on_the_boundary_of_the_target_and_the_started_vcpu_runs_in_real_mode()
     {
        let mut board = board(2);
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, _, _: &mut dyn FnMut() -> bool| {
                bsp_sends(board, cpu, &[INIT_ASSERT, sipi(0x08)], &mut call)
            },
        )
        .unwrap();
        // Nothing starts the AP before the boot processor sends the words.
        assert_eq!(host.activity(1), SchedActivity::WaitForSipi);
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        let error = scheduler.run(&mut host, 1000).unwrap_err();
        // INIT and SIPI were applied by the AP's own boundary, INIT first (the AP is started), and
        // then the host ran it in real mode (S6-16c) at the SIPI address: the RAM of the board is
        // zero there, and `00` is no form of the real-mode model, so the model refuses it. A typed
        // error of the vCPU, not a silent skip and not a run as long mode (S6-16c: before it, this
        // error was "a vCPU in real mode cannot run yet").
        let SmpError::Host(FirmwareBoardError::ApLegacyRefused { cpu: 1, refusal }) = error else {
            panic!("{error:?}")
        };
        assert!(matches!(
            refusal,
            crate::ApLegacyRefusal::Real(od_isa::real_mode_exec::RealModeRefusal::Unsupported {
                linear: 0x8000,
                ..
            })
        ));
        let counters = scheduler.counters();
        assert_eq!((counters[1].init_applied, counters[1].started), (1, 1));
        assert_eq!((counters[0].init_applied, counters[0].started), (0, 0));
        assert_eq!(counters[1].retired, 0);
        assert_eq!(
            host.board().vcpu(1).unwrap().activity(),
            CpuActivity::Running
        );
        // The boot processor executed its two calls (send, halt) and nothing else.
        assert_eq!(counters[0].retired, 2);
    }

    #[test]
    fn an_nmi_for_a_vcpu_waiting_for_sipi_stays_pending_and_a_real_mode_target_is_an_error() {
        let mut board = board(2);
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, _, _: &mut dyn FnMut() -> bool| {
                bsp_sends(board, cpu, &[NMI], &mut call)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        // The AP waits for SIPI: the NMI is held, not an error, and nothing is delivered.
        assert_eq!(scheduler.run(&mut host, 1000).unwrap(), Finished::AllIdle);
        assert_eq!(scheduler.counters()[1].nmi_delivered, 0);
        assert!(host.apic(1).pending_nmi());
        // After SIPI the AP is in real mode, where NMI delivery is not modelled: an error from the
        // boundary of that vCPU, and the NMI stays pending.
        host.apic(0).write_icr(0, 1, sipi(0x08)).unwrap();
        let error = scheduler.run(&mut host, 1000).unwrap_err();
        assert_eq!(
            error,
            SmpError::Host(FirmwareBoardError::Config(
                "deliver_pending_nmi: NMI in real mode not modelled"
            ))
        );
        assert!(host.apic(1).pending_nmi());
        // The SIPI was applied in that same boundary, before the NMI was tried (the counters of a
        // boundary that fails are not updated: the board shows it).
        assert_eq!(
            host.board().vcpu(1).unwrap().activity(),
            CpuActivity::Running
        );
    }

    #[test]
    fn the_board_host_needs_the_clock_owner_and_hands_out_the_boards_own() {
        let config = FirmwareBoardConfig {
            vcpu_count: 2,
            ..FirmwareBoardConfig::default()
        };
        let mut plain = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .into_linux_board(0x1000, 0x1000)
            .unwrap();
        let none: Runner = |_, _, _, _| unreachable!();
        assert!(matches!(
            BoardSmpHost::new(&mut plain, none),
            Err(FirmwareBoardError::Config(text)) if text.contains("clock owner")
        ));
        // With the owner the host's clock is the board's: the scheduler moves the clock of the
        // board, and nobody else can.
        let mut board = board(2);
        let host = BoardSmpHost::new(&mut board, none).unwrap();
        assert_eq!(host.board().clock().now_ns(), 0);
        let mut host = host;
        host.scheduler_clock()
            .account(Executed {
                device_ns: 5,
                ..Executed::default()
            })
            .unwrap();
        assert_eq!(host.board().clock().now_ns(), 5);
    }

    #[test]
    fn standalone_board_host_charges_failed_progress_before_reporting_error() {
        const ERROR: FirmwareBoardError = FirmwareBoardError::Config("test: late callback failure");
        let mut board = assemble_board(&FirmwareBoardConfig::default(), PciEcam::new(), None, None)
            .unwrap()
            .into_linux_board(0x1000, 0x1000)
            .unwrap();
        let start_ns = board.clock().now_ns();
        let run: Runner = |_, _, _, _| {
            Err(RunFailure::after(
                Executed {
                    retired: 1,
                    partial_rep: false,
                    device_ns: 1000,
                },
                ERROR,
            ))
        };
        let mut host = BoardSmpHost::for_standalone_linux(&mut board, run).unwrap();
        let mut scheduler =
            SmpScheduler::new(1, QuantumPolicy::Fixed(1), StopRequest::new()).unwrap();
        scheduler.record_turns();
        let SmpError::Host(observed) = scheduler.run(&mut host, 1).unwrap_err() else {
            panic!("expected the original callback error");
        };
        assert_eq!(observed, ERROR);
        assert_eq!(scheduler.counters()[0].retired, 1);
        assert_eq!(scheduler.turns()[0].retired, 1);
        assert_eq!(
            host.board().clock().now_ns() - start_ns,
            crate::clock_owner::NS_PER_RETIRED + 1000
        );
    }

    // ---- Real-time idle pacing (`IdlePacing::Realtime`). ----

    /// A halted single vCPU whose only way out is the board deadline at `deadline` ns.
    fn halted_until(deadline: u64) -> Rig {
        let mut rig = Rig::spinning(1);
        rig.cpus[0].state.activity = Some(CpuActivity::Halted);
        rig.cpus[0].state.rflags |= IF_BIT;
        rig.board_deadline = Some(deadline);
        rig
    }

    /// The same halted guest in the default mode and with `Instant` named: the same run, bit for
    /// bit (the idle jump, the clock, the calls), and the host is never asked to wait.
    #[test]
    fn instant_pacing_is_the_unchanged_idle_jump() {
        let run = |explicit: bool| {
            let mut rig = halted_until(50_000_000);
            if explicit {
                rig.pacing = IdlePacing::Instant;
            }
            let started = Instant::now();
            let (scheduler, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "no real waiting"
            );
            assert!(rig.waits.is_empty());
            (
                result,
                scheduler.idle(),
                rig.now(),
                rig.calls.clone(),
                rig.wakes.clone(),
            )
        };
        let (result, idle, now, calls, _) = run(false);
        assert_eq!(result, Finished::AllIdle);
        assert_eq!((idle, now), ((50_000_000, 1), 50_000_000));
        assert!(calls.is_empty());
        assert_eq!(run(true), run(false));
    }

    /// A busy guest is not touched by the mode: the same turns, the same clock, no wait.
    #[test]
    fn realtime_pacing_does_not_touch_a_busy_guest() {
        let run = |pacing| {
            let mut rig = Rig::spinning(2);
            rig.pacing = pacing;
            let (scheduler, result) = finished(&mut rig, QuantumPolicy::Fixed(100), 5_000);
            assert!(rig.waits.is_empty(), "a busy guest never waits");
            (result, scheduler.idle(), rig.now(), rig.calls.clone())
        };
        assert_eq!(run(IdlePacing::Instant), run(IdlePacing::Realtime));
    }

    /// The idle time of a halted guest takes real time, and the virtual clock never runs ahead of
    /// it. After the deadline nothing can wake the guest, and the run does not end by itself
    /// (`AllIdle` is a wait for the host); the host ends it with a stop request from another
    /// thread, which also wakes the wait.
    #[test]
    fn realtime_idle_takes_real_time_and_the_clock_never_runs_ahead_of_it() {
        let mut rig = halted_until(40_000_000);
        rig.pacing = IdlePacing::Realtime;
        rig.stop = StopRequest::with_wake(rig.wake.clone());
        let stop = rig.stop.clone();
        let started = Instant::now();
        let (scheduler, result) = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(90));
                stop.request();
            });
            finished(&mut rig, QuantumPolicy::default(), 1000)
        });
        let real = u64::try_from(started.elapsed().as_nanos()).unwrap();
        assert_eq!(
            result,
            Finished::Stopped,
            "AllIdle did not end a Realtime run"
        );
        assert!(
            rig.now() >= 40_000_000,
            "the deadline was reached ({})",
            rig.now()
        );
        assert!(
            rig.now() <= real,
            "the clock ({}) is not ahead of real time ({real})",
            rig.now()
        );
        assert!(
            real >= 40_000_000,
            "reaching a 40 ms deadline took at least 40 ms ({real})"
        );
        assert!(scheduler.idle().1 > 5, "the idle time went in chunks");
        assert!(
            rig.waits
                .iter()
                .all(|(wait, _)| *wait <= crate::host_wake::DEFAULT_IDLE_POLL),
            "no chunk is longer than the polling interval"
        );
    }

    /// The polling interval is a parameter of the host, not a constant of the loop. Every chunk is
    /// `min(poll, deadline - now)` for the virtual `now` the wait was asked at; real time does not
    /// enter (a slow machine stretches a wait, it does not change what is asked).
    #[test]
    fn the_chunk_is_the_hosts_polling_interval_cut_at_the_deadline() {
        const DEADLINE: u64 = 3_000_000;
        let mut rig = halted_until(DEADLINE);
        rig.pacing = IdlePacing::Realtime;
        rig.poll = Duration::from_millis(2);
        rig.stop_at_wait = Some(4);
        let (_, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
        assert_eq!(result, Finished::Stopped);
        assert!(!rig.waits.is_empty());
        // A zero wait is the catch-up of a clock a whole chunk behind (a stretched wait): the host
        // is only polled. Every other one is the chunk.
        for (chunk, now) in rig.waits.iter().filter(|(chunk, _)| !chunk.is_zero()) {
            // Past the deadline nothing is due any more (the board deadline was consumed): the
            // chunk is the polling interval alone.
            let expected = match DEADLINE.checked_sub(*now).filter(|left| *left > 0) {
                Some(left) => Duration::from_millis(2).min(Duration::from_nanos(left)),
                None => Duration::from_millis(2),
            };
            assert_eq!(*chunk, expected, "the chunk asked at {now} ns");
        }
        assert_eq!(rig.waits[0], (Duration::from_millis(2), 0));
    }

    /// What the loop itself spends outside the wait (here a 20 ms `serve_devices` per round) is
    /// credited to the clock by the episode's anchor: the clock follows real time, not only the
    /// sum of the waits (12 waits of 5 ms would be needed to reach a 60 ms deadline; the anchor
    /// needs a couple), a clock a whole chunk behind catches up without waiting, and it never
    /// runs ahead of real time.
    #[test]
    fn the_episode_anchor_credits_the_time_the_loop_spends_outside_the_wait() {
        const COST: Duration = Duration::from_millis(20);
        const DEADLINE: u64 = 60_000_000;
        let mut rig = halted_until(DEADLINE);
        rig.pacing = IdlePacing::Realtime;
        rig.poll = Duration::from_millis(5);
        rig.serve_cost = COST;
        // After the deadline the guest sleeps with IF = 1 and nothing to wake it: the first wait
        // there asks for the stop.
        rig.stop_at_now = Some(DEADLINE);
        let started = Instant::now();
        let (_, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
        let real = u64::try_from(started.elapsed().as_nanos()).unwrap();
        assert_eq!(result, Finished::Stopped);
        assert_eq!(rig.now(), DEADLINE);
        assert!(rig.now() <= real, "never ahead of real time ({real})");
        let slept = rig.slept();
        assert!(
            slept <= 4,
            "the loop's own time is credited: {slept} waits to reach the deadline"
        );
    }

    /// The machine's own stop (S5), seen after a wait, ends the run at once as a STOP: with no
    /// deadline and the guest sleeping with IF = 1 the loop would otherwise wait for the host
    /// for ever.
    #[test]
    fn a_machine_stop_seen_after_a_wait_ends_a_realtime_run() {
        let mut rig = halted_until(1_000_000);
        rig.pacing = IdlePacing::Realtime;
        rig.machine_stop_at_wait = Some(3);
        let (_, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
        assert_eq!(result, Finished::Stopped);
        assert_eq!(rig.slept(), 3, "it ended after the wait that saw it");
    }

    /// `AllIdle` is a wait for the host only while some vCPU sleeps in `HLT` with IF = 1 (input
    /// can wake it); with IF = 0 nothing ever can, and the run ends as in the default mode.
    #[test]
    fn all_idle_with_interrupts_masked_ends_a_realtime_run() {
        let mut rig = halted_until(1_000_000);
        rig.cpus[0].state.rflags &= !IF_BIT;
        rig.board_deadline = None;
        rig.pacing = IdlePacing::Realtime;
        let (_, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
        assert_eq!(result, Finished::AllIdle);
        assert!(rig.waits.is_empty(), "nothing was waited for");
        let mut rig = halted_until(1_000_000);
        rig.board_deadline = None;
        rig.pacing = IdlePacing::Realtime;
        rig.stop_at_wait = Some(2);
        let (_, result) = finished(&mut rig, QuantumPolicy::default(), 1000);
        assert_eq!(
            result,
            Finished::Stopped,
            "IF = 1: the loop waits for the host"
        );
    }

    /// A host event (input) in the middle of a long wait ends it at once: the clock advanced by
    /// the real time that passed, not by the interval to the (far) deadline.
    #[test]
    fn a_host_wake_ends_the_wait_and_advances_the_clock_by_the_time_that_passed() {
        const FAR: u64 = 5_000_000_000;
        let mut rig = halted_until(FAR);
        rig.pacing = IdlePacing::Realtime;
        rig.poll = Duration::from_secs(60);
        // The second wait asks for STOP at once; the first one is ended by the notification.
        rig.stop_at_wait = Some(2);
        let wake = rig.wake.clone();
        let started = Instant::now();
        let (scheduler, result) = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                wake.notify();
            });
            finished(&mut rig, QuantumPolicy::default(), 1000)
        });
        let real = u64::try_from(started.elapsed().as_nanos()).unwrap();
        assert_eq!(result, Finished::Stopped);
        assert_eq!(rig.slept(), 2);
        assert!(
            rig.now() >= 20_000_000,
            "the clock followed the 30 ms wait ({})",
            rig.now()
        );
        assert!(
            rig.now() < FAR,
            "far from the deadline: the wait ended early"
        );
        assert!(rig.now() <= real, "never ahead of real time");
        assert!(scheduler.idle().0 == rig.now());
    }

    /// A stop requested from another thread in the middle of a wait ends the run at once, not at
    /// the end of the chunk or of the interval to the deadline.
    #[test]
    fn a_stop_request_in_the_middle_of_a_wait_does_not_wait_for_the_deadline() {
        let mut rig = halted_until(600_000_000_000);
        rig.pacing = IdlePacing::Realtime;
        rig.poll = Duration::from_secs(600);
        rig.stop = StopRequest::with_wake(rig.wake.clone());
        let stop = rig.stop.clone();
        let started = Instant::now();
        let (_, result) = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                stop.request();
            });
            finished(&mut rig, QuantumPolicy::default(), 1000)
        });
        assert_eq!(result, Finished::Stopped);
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the stop ended a ten-minute chunk"
        );
        // Stopped: the clock stands where the stop found it.
        assert!(rig.now() < 600_000_000_000);
    }
}

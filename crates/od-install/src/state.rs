//! `install/state.json`: where an installation stands. Written by the process
//! that runs the installation, read by whoever shows or resumes it.
//!
//! It holds no password and no guest user name (the launch does not need them).
//! Four phases, `attempt` from 1, `restarts` within the attempt (manual mode:
//! within the run), `completion` and `failure` only in the phase they belong
//! to, and no key that this schema does not name: an unknown key or a key
//! given twice is refused, new keys mean a new `schema_version`. Every state
//! that is built, written or read satisfies [`InstallState::validate`].
//!
//! Schema v2 ([ADR-0034], "Схема v2") has the two [`InstallMode`]s. In
//! `unattended` mode (the S8-24 flow) the state has a `nonce` and an
//! `edition`, ends in `completed` (by the guest's markers) or `failed`. In
//! `manual` mode the user runs Setup and OOBE in the machine window: no nonce,
//! no edition, no `failed`; `installing` is resumable and `completed` comes only
//! from the user's finish ([`InstallState::complete_by_user`]). A v1 file reads
//! as `unattended`; a file is always written as v2.
//!
//! The file is replaced atomically (synced temporary file, then `rename`), so a
//! reader sees the old or the new state, never a torn one. A file of an unknown
//! `schema_version` is refused, not guessed at.
//!
//! [ADR-0034]: ../../../docs/decisions/ADR-0034-windows-install-from-iso-route.md

use crate::files::replace_file;
use crate::nonce::{Nonce, is_lower_hex};
use crate::plan::MAX_RESET_RESTARTS;
use serde_json::{Map, Value, json};
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// The schema this crate writes.
pub const STATE_SCHEMA_VERSION: u64 = 2;
/// The first schema, read as `mode = unattended` and never written.
pub const LEGACY_STATE_SCHEMA_VERSION: u64 = 1;
/// A state file is a few hundred bytes; anything larger is refused unread.
const MAX_STATE_BYTES: u64 = 64 * 1024;
const MAX_EDITION_NAME_BYTES: usize = 256;
const MAX_FAILURE_MESSAGE_BYTES: usize = 512;

/// How the installation is run (`mode` of schema v2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallMode {
    /// The user passes Setup and OOBE in the machine window; the answer file
    /// is minimal, there is no payload disk, nonce or edition choice, and no
    /// `failed` phase.
    Manual,
    /// The automatic S8-24 installation.
    Unattended,
}

impl InstallMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Unattended => "unattended",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "manual" => Some(Self::Manual),
            "unattended" => Some(Self::Unattended),
            _ => None,
        }
    }
}

/// `prepared` -> `installing` -> `completed` | `failed` (`unattended`), and
/// nothing else. In `unattended` mode there is no retry: after a failure the
/// next attempt is a new preparation ([`InstallState::next_attempt`]: new
/// nonce, re-created target, rebuilt `install/`), which the caller performs. In
/// `manual` mode `installing` is resumed by the next start
/// ([`InstallState::begin_attempt`]) and a new preparation is allowed from
/// `prepared` and `installing` ([`InstallState::next_attempt_manual`]). The file
/// is written only when a preparation has succeeded; "preparing" and
/// "interrupted" are not stored (an interrupted `unattended` run is `failed`,
/// see [`InstallState::resolved_for_reader`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallPhase {
    Prepared,
    Installing,
    Completed,
    Failed,
}

impl InstallPhase {
    /// The phase number of `INSTALL_PHASE.phase` (2 to 5), which is also the
    /// `aux0` of `install_exists` / `install_not_prepared` when a phase is named.
    pub fn wire_value(self) -> u32 {
        match self {
            Self::Prepared => 2,
            Self::Installing => 3,
            Self::Completed => 4,
            Self::Failed => 5,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Installing => "installing",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "prepared" => Self::Prepared,
            "installing" => Self::Installing,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

/// Which detector proved the completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompletionSource {
    /// The guest's markers on the payload disk (the product's evidence).
    PayloadMarker,
    /// The COM1 transcript: the test fixture's evidence, switched on only by
    /// an explicit parameter of the caller.
    Com1Marker,
    /// The user finished a `manual` installation and the host's check of the
    /// target passed ([`crate::finish`]).
    User,
}

impl CompletionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PayloadMarker => "payload_marker",
            Self::Com1Marker => "com1_marker",
            Self::User => "user",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "payload_marker" => Some(Self::PayloadMarker),
            "com1_marker" => Some(Self::Com1Marker),
            "user" => Some(Self::User),
            _ => None,
        }
    }

    /// Whether this evidence is the test fixture's rather than the guest's.
    pub fn is_test_source(self) -> bool {
        self == Self::Com1Marker
    }
}

impl From<crate::markers::Evidence> for CompletionSource {
    fn from(evidence: crate::markers::Evidence) -> Self {
        match evidence {
            crate::markers::Evidence::PayloadDisk => Self::PayloadMarker,
            crate::markers::Evidence::Com1 => Self::Com1Marker,
        }
    }
}

/// The reason of a `failed` installation: a closed list ([ADR-0034]); a reader
/// and a writer refuse any other value.
///
/// [ADR-0034]: ../../../docs/decisions/ADR-0034-windows-install-from-iso-route.md
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureCode {
    /// Stopped by the host (a stop request, SIGTERM, a lost control connection).
    HostStop,
    /// The runner is gone without a verdict (see
    /// [`InstallState::resolved_for_reader`]), or could not be started.
    RunnerExited,
    /// The runner stopped for a reason other than the guest's `Shutdown`.
    StopNotShutdown,
    BudgetExhausted,
    ResetLimitExhausted,
    /// The guest's markers are present but wrong.
    MarkerInvalid,
}

impl FailureCode {
    /// Every code, in the order of the ADR.
    pub const ALL: [FailureCode; 6] = [
        Self::HostStop,
        Self::RunnerExited,
        Self::StopNotShutdown,
        Self::BudgetExhausted,
        Self::ResetLimitExhausted,
        Self::MarkerInvalid,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostStop => "host_stop",
            Self::RunnerExited => "runner_exited",
            Self::StopNotShutdown => "stop_not_shutdown",
            Self::BudgetExhausted => "budget_exhausted",
            Self::ResetLimitExhausted => "reset_limit_exhausted",
            Self::MarkerInvalid => "marker_invalid",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.as_str() == text)
    }
}

/// Why an installation failed: a [`FailureCode`] (for the interface to switch
/// on) and a message of at most 512 bytes without control characters (for
/// people; it holds no secret).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failure {
    pub code: FailureCode,
    pub message: String,
}

impl Failure {
    pub fn new(code: FailureCode, message: &str) -> Self {
        Self {
            code,
            message: message.to_owned(),
        }
    }

    fn check(&self) -> Result<(), StateError> {
        if self.message.len() > MAX_FAILURE_MESSAGE_BYTES
            || self.message.chars().any(char::is_control)
        {
            return Err(StateError::Field("failure.message"));
        }
        Ok(())
    }
}

/// Which installer image the state belongs to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IsoIdentity {
    /// 64 lowercase hex digits.
    pub sha256: String,
    pub size_bytes: u64,
}

/// The edition chosen by index in the install image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Edition {
    /// 1 to 99, like `/IMAGE/INDEX` of the answer file.
    pub index: u32,
    /// At most 256 bytes without control characters.
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallState {
    pub phase: InstallPhase,
    pub mode: InstallMode,
    /// 1 for the first preparation; every new preparation adds 1.
    pub attempt: u32,
    /// The run's key (`OD8\nonce.txt`); `Some` exactly in `unattended` mode.
    pub nonce: Option<Nonce>,
    pub iso: IsoIdentity,
    /// `Some` exactly in `unattended` mode: in `manual` mode the user picks
    /// the edition in Setup and the host does not know it.
    pub edition: Option<Edition>,
    /// Guest resets the runner restarted through in this attempt
    /// (`unattended`) or in this run (`manual`: reset on every
    /// [`begin_attempt`](InstallState::begin_attempt)), 0 to
    /// [`MAX_RESET_RESTARTS`].
    pub restarts: u32,
    /// Set exactly when `phase` is `completed`.
    pub completion: Option<CompletionSource>,
    /// Set exactly when `phase` is `failed` (only `unattended` mode has it).
    pub failure: Option<Failure>,
    /// Seconds since the Unix epoch of the last change.
    pub updated_at: u64,
}

#[derive(Debug)]
pub enum StateError {
    Io(io::Error),
    Json,
    /// A `schema_version` other than 1 and [`STATE_SCHEMA_VERSION`].
    UnsupportedVersion(u64),
    /// The named field is missing, of the wrong type, out of range, unknown,
    /// given twice, or does not fit the mode and the phase.
    Field(&'static str),
    InvalidTransition {
        from: InstallPhase,
        action: &'static str,
    },
    /// A new attempt would erase the target of an installation that may hold
    /// the user's system (`installing`, or `failed` after a runner that may
    /// have finished), and no [`TargetDiscard::Confirmed`] was given.
    DiscardNotConfirmed(InstallPhase),
}

/// The caller's statement that the user has been **shown the warning** and has
/// agreed to erase the target disk: a new attempt out of `installing` (a manual
/// "start over") or out of `failed` re-creates the target, and everything on it
/// is lost, a Windows that Setup has already written included. The warning is
/// the application's to show; this crate only makes it impossible to forget the
/// argument. It is not needed from `prepared`, where the target is untouched.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetDiscard {
    Confirmed,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "state file I/O: {error}"),
            Self::Json => f.write_str("state file is not valid JSON"),
            Self::UnsupportedVersion(version) => {
                write!(f, "state file has unsupported schema_version {version}")
            }
            Self::Field(name) => write!(f, "state file field `{name}` is invalid"),
            Self::DiscardNotConfirmed(from) => write!(
                f,
                "a new attempt out of {} erases the target; the user must confirm",
                from.as_str()
            ),
            Self::InvalidTransition { from, action } => {
                write!(
                    f,
                    "cannot {action} while the installation is {}",
                    from.as_str()
                )
            }
        }
    }
}

impl std::error::Error for StateError {}

impl From<io::Error> for StateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Seconds since the Unix epoch; 0 if the clock is before it.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl InstallState {
    /// The state right after the first `unattended` preparation succeeded
    /// (attempt 1).
    pub fn prepared(
        nonce: Nonce,
        iso: IsoIdentity,
        edition: Edition,
        now: u64,
    ) -> Result<Self, StateError> {
        Self::prepared_unattended(1, nonce, iso, edition, now)
    }

    /// The state right after the first `manual` preparation succeeded.
    pub fn prepared_manual(iso: IsoIdentity, now: u64) -> Result<Self, StateError> {
        Self::prepared_manual_attempt(1, iso, now)
    }

    /// The state after a new `unattended` preparation that follows this one.
    /// Pure: nothing is read or written, and the files of the new attempt (a
    /// re-created target, a rebuilt `install/`) are the caller's work. The
    /// **nonce must be new**: it is refused if it equals this state's nonce. A
    /// new attempt may change the mode. See
    /// [`allows_new_attempt`](Self::allows_new_attempt) for where it may start.
    /// Out of `failed` the target is erased: `discard` must be
    /// `Some(`[`TargetDiscard::Confirmed`]`)`, and the application has shown
    /// the user the warning (from `prepared` it may be `None`).
    pub fn next_attempt(
        &self,
        nonce: Nonce,
        iso: IsoIdentity,
        edition: Edition,
        discard: Option<TargetDiscard>,
        now: u64,
    ) -> Result<Self, StateError> {
        let attempt = self.next_attempt_number(discard)?;
        if self.nonce.as_ref() == Some(&nonce) {
            return Err(StateError::Field("nonce"));
        }
        Self::prepared_unattended(attempt, nonce, iso, edition, now)
    }

    /// The state after a new `manual` preparation that follows this one (the
    /// "start over" of a manual installation); see
    /// [`next_attempt`](Self::next_attempt). Out of `installing` this **erases
    /// the target, a system that Setup has written included**: `discard` must
    /// be `Some(`[`TargetDiscard::Confirmed`]`)`, and the application has shown
    /// the user the warning before it passes it.
    pub fn next_attempt_manual(
        &self,
        iso: IsoIdentity,
        discard: Option<TargetDiscard>,
        now: u64,
    ) -> Result<Self, StateError> {
        let attempt = self.next_attempt_number(discard)?;
        Self::prepared_manual_attempt(attempt, iso, now)
    }

    /// Where a new preparation may follow: `unattended` after `failed` (or a
    /// preparation that was never started); `installing` of an `unattended`
    /// run must first be settled by the reader's rule
    /// ([`resolved_for_reader`](Self::resolved_for_reader)); `manual` after
    /// `prepared` and `installing`. A `completed` installation has none.
    pub fn allows_new_attempt(&self) -> bool {
        matches!(
            (self.mode, self.phase),
            (_, InstallPhase::Prepared)
                | (InstallMode::Unattended, InstallPhase::Failed)
                | (InstallMode::Manual, InstallPhase::Installing)
        )
    }

    fn next_attempt_number(&self, discard: Option<TargetDiscard>) -> Result<u32, StateError> {
        if !self.allows_new_attempt() {
            return Err(StateError::InvalidTransition {
                from: self.phase,
                action: "prepare another attempt",
            });
        }
        if self.phase != InstallPhase::Prepared && discard != Some(TargetDiscard::Confirmed) {
            return Err(StateError::DiscardNotConfirmed(self.phase));
        }
        self.attempt
            .checked_add(1)
            .ok_or(StateError::Field("attempt"))
    }

    fn prepared_unattended(
        attempt: u32,
        nonce: Nonce,
        iso: IsoIdentity,
        edition: Edition,
        now: u64,
    ) -> Result<Self, StateError> {
        let state = Self {
            phase: InstallPhase::Prepared,
            mode: InstallMode::Unattended,
            attempt,
            nonce: Some(nonce),
            iso,
            edition: Some(edition),
            restarts: 0,
            completion: None,
            failure: None,
            updated_at: now,
        };
        state.validate()?;
        Ok(state)
    }

    fn prepared_manual_attempt(
        attempt: u32,
        iso: IsoIdentity,
        now: u64,
    ) -> Result<Self, StateError> {
        let state = Self {
            phase: InstallPhase::Prepared,
            mode: InstallMode::Manual,
            attempt,
            nonce: None,
            iso,
            edition: None,
            restarts: 0,
            completion: None,
            failure: None,
            updated_at: now,
        };
        state.validate()?;
        Ok(state)
    }

    /// `prepared` -> `installing`: **call it only after the runner has started
    /// successfully.** A failed start of the runner (in either mode) leaves the
    /// phase `prepared` and answers `io_error`; recording `installing` first
    /// would turn a transient start failure into a state with no way back for
    /// `unattended` (a reader sees it as `failed`, and a retry re-converts nine
    /// gigabytes). In `manual`
    /// mode this is also the resumption of an `installing` run (the user
    /// started the machine again): the phase stays and the run's `restarts`
    /// count begins again. Nothing else may begin an installation (an
    /// `unattended` one has no retry from `failed` or `installing`).
    pub fn begin_attempt(&mut self, now: u64) -> Result<(), StateError> {
        match (self.mode, self.phase) {
            (_, InstallPhase::Prepared) | (InstallMode::Manual, InstallPhase::Installing) => {}
            _ => {
                return Err(StateError::InvalidTransition {
                    from: self.phase,
                    action: "begin the installation",
                });
            }
        }
        self.phase = InstallPhase::Installing;
        self.restarts = 0;
        self.updated_at = now;
        Ok(())
    }

    /// The runner restarted the guest after a reset (at most
    /// [`MAX_RESET_RESTARTS`] in an attempt or manual run).
    pub fn record_restart(&mut self, now: u64) -> Result<(), StateError> {
        self.expect_phase(InstallPhase::Installing, "record a restart")?;
        if self.restarts >= MAX_RESET_RESTARTS {
            return Err(StateError::Field("restarts"));
        }
        self.restarts += 1;
        self.updated_at = now;
        Ok(())
    }

    /// `installing` -> `completed` of an `unattended` run, with the guest's
    /// evidence (`payload_marker` or `com1_marker`). A `manual` installation
    /// completes only by [`complete_by_user`](Self::complete_by_user).
    pub fn complete(&mut self, source: CompletionSource, now: u64) -> Result<(), StateError> {
        self.expect_phase(InstallPhase::Installing, "complete")?;
        if self.mode != InstallMode::Unattended || source == CompletionSource::User {
            return Err(StateError::Field("completion"));
        }
        self.phase = InstallPhase::Completed;
        self.completion = Some(source);
        self.updated_at = now;
        Ok(())
    }

    /// `failed` or `installing` -> `completed` of an `unattended` installation
    /// whose runner is **gone** and that the **payload markers prove complete**
    /// ([`crate::retry::decide_retry`] said `InstalledNoRetry`: the runner died
    /// or was stopped after the guest had finished). `installing` is the main
    /// case: a VMHost killed after the guest's `Shutdown` but before it wrote
    /// `completed` leaves `installing` in the file (a reader sees it as
    /// `failed`/`runner_exited`, [`resolved_for_reader`](Self::resolved_for_reader)),
    /// and the caller, who holds the lock alone, has found no other holder. The
    /// `failure`, if there is one, is dropped, the source is `payload_marker`. No
    /// other source, mode or phase is accepted.
    pub fn complete_lost_run_by_payload(&mut self, now: u64) -> Result<(), StateError> {
        if !matches!(self.phase, InstallPhase::Failed | InstallPhase::Installing) {
            return Err(StateError::InvalidTransition {
                from: self.phase,
                action: "complete a lost run",
            });
        }
        if self.mode != InstallMode::Unattended {
            return Err(StateError::Field("completion"));
        }
        self.phase = InstallPhase::Completed;
        self.completion = Some(CompletionSource::PayloadMarker);
        self.failure = None;
        self.updated_at = now;
        Ok(())
    }

    /// `installing` -> `completed` of a `manual` installation, once the host's
    /// check of the target has passed ([`crate::finish`]); `source` is `user`.
    pub fn complete_by_user(&mut self, now: u64) -> Result<(), StateError> {
        self.expect_phase(InstallPhase::Installing, "finish")?;
        if self.mode != InstallMode::Manual {
            return Err(StateError::Field("completion"));
        }
        self.phase = InstallPhase::Completed;
        self.completion = Some(CompletionSource::User);
        self.updated_at = now;
        Ok(())
    }

    /// `installing` -> `failed` (`unattended` only: a manual installation has
    /// no `failed`). An invalid `failure` is refused and changes nothing.
    pub fn fail(&mut self, failure: Failure, now: u64) -> Result<(), StateError> {
        self.expect_phase(InstallPhase::Installing, "fail")?;
        if self.mode != InstallMode::Unattended {
            return Err(StateError::Field("failure"));
        }
        failure.check()?;
        self.phase = InstallPhase::Failed;
        self.failure = Some(failure);
        self.updated_at = now;
        Ok(())
    }

    /// What a reader should show. An `unattended` state that is `installing`
    /// while **nobody other than the reader** holds the bundle's lock means
    /// the runner is gone without a verdict: it is `failed` with
    /// [`FailureCode::RunnerExited`]. Every other state, a `manual` one
    /// included, is returned unchanged. The result is not written back.
    ///
    /// `no_other_holder` is the caller's answer to "is there another process
    /// that owns this installation": a reader that only peeks probes the lock
    /// and passes whether it was free; **a VMHost that already holds the lock
    /// itself passes `true`** (it is the only holder, so the `installing` it
    /// finds is the trace of a dead run). This crate takes no lock. A dead
    /// owner after the installation actually finished is not told apart here;
    /// check [`crate::retry::decide_retry`] before preparing another attempt.
    pub fn resolved_for_reader(mut self, no_other_holder: bool, now: u64) -> Self {
        if self.mode == InstallMode::Unattended
            && self.phase == InstallPhase::Installing
            && no_other_holder
        {
            self.phase = InstallPhase::Failed;
            self.failure = Some(Failure::new(
                FailureCode::RunnerExited,
                "the installation process ended without a verdict",
            ));
            self.updated_at = now;
        }
        self
    }

    fn expect_phase(&self, expected: InstallPhase, action: &'static str) -> Result<(), StateError> {
        if self.phase == expected {
            Ok(())
        } else {
            Err(StateError::InvalidTransition {
                from: self.phase,
                action,
            })
        }
    }

    /// The invariants that every state that is written or read satisfies.
    pub fn validate(&self) -> Result<(), StateError> {
        if self.attempt == 0 {
            return Err(StateError::Field("attempt"));
        }
        if self.iso.sha256.len() != 64 || !self.iso.sha256.bytes().all(|byte| is_lower_hex(&byte)) {
            return Err(StateError::Field("iso.sha256"));
        }
        if self.restarts > MAX_RESET_RESTARTS {
            return Err(StateError::Field("restarts"));
        }
        if let Some(edition) = &self.edition {
            if !(1..=99).contains(&edition.index) {
                return Err(StateError::Field("edition.index"));
            }
            if edition.name.len() > MAX_EDITION_NAME_BYTES
                || edition.name.chars().any(char::is_control)
            {
                return Err(StateError::Field("edition.name"));
            }
        }
        if let Some(failure) = &self.failure {
            failure.check()?;
        }
        match self.mode {
            InstallMode::Unattended => {
                if self.nonce.is_none() {
                    return Err(StateError::Field("nonce"));
                }
                if self.edition.is_none() {
                    return Err(StateError::Field("edition"));
                }
                if self.completion == Some(CompletionSource::User) {
                    return Err(StateError::Field("completion.source"));
                }
            }
            InstallMode::Manual => {
                if self.nonce.is_some() {
                    return Err(StateError::Field("nonce"));
                }
                if self.edition.is_some() {
                    return Err(StateError::Field("edition"));
                }
                if self.phase == InstallPhase::Failed {
                    return Err(StateError::Field("phase"));
                }
                if self
                    .completion
                    .is_some_and(|source| source != CompletionSource::User)
                {
                    return Err(StateError::Field("completion.source"));
                }
            }
        }
        let (completion, failure) = match self.phase {
            InstallPhase::Completed => (true, false),
            InstallPhase::Failed => (false, true),
            InstallPhase::Prepared | InstallPhase::Installing => (false, false),
        };
        if self.completion.is_some() != completion {
            return Err(StateError::Field("completion"));
        }
        if self.failure.is_some() != failure {
            return Err(StateError::Field("failure"));
        }
        if self.phase == InstallPhase::Prepared && self.restarts != 0 {
            return Err(StateError::Field("restarts"));
        }
        Ok(())
    }

    /// The file's bytes (schema v2); a state that breaks the invariants is refused.
    pub fn to_json(&self) -> Result<Vec<u8>, StateError> {
        self.validate()?;
        let mut value = json!({
            "schema_version": STATE_SCHEMA_VERSION,
            "mode": self.mode.as_str(),
            "phase": self.phase.as_str(),
            "attempt": self.attempt,
            "iso": {"sha256": self.iso.sha256, "size_bytes": self.iso.size_bytes},
            "restarts": self.restarts,
            "updated_at": self.updated_at,
        });
        if let Some(nonce) = &self.nonce {
            value["nonce"] = json!(nonce.as_str());
        }
        if let Some(edition) = &self.edition {
            value["edition"] = json!({"index": edition.index, "name": edition.name});
        }
        if let Some(source) = self.completion {
            value["completion"] = json!({"source": source.as_str()});
        }
        if let Some(failure) = &self.failure {
            value["failure"] = json!({"code": failure.code.as_str(), "message": failure.message});
        }
        let mut bytes = serde_json::to_vec_pretty(&value).expect("a JSON value serializes");
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Reads schema v1 (as `unattended`) and v2. An unknown key, a key given
    /// twice in one object, or a key that does not belong to the mode is refused.
    pub fn from_json(bytes: &[u8]) -> Result<Self, StateError> {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| StateError::Json)?;
        if has_duplicate_keys(bytes) {
            return Err(StateError::Field("(duplicate key)"));
        }
        let top = value.as_object().ok_or(StateError::Field("(root)"))?;
        let version = match top.get("schema_version").and_then(Value::as_u64) {
            Some(version @ (LEGACY_STATE_SCHEMA_VERSION | STATE_SCHEMA_VERSION)) => version,
            Some(other) => return Err(StateError::UnsupportedVersion(other)),
            None => return Err(StateError::Field("schema_version")),
        };
        let mut allowed = vec![
            "schema_version",
            "phase",
            "attempt",
            "nonce",
            "iso",
            "edition",
            "restarts",
            "completion",
            "failure",
            "updated_at",
        ];
        if version == STATE_SCHEMA_VERSION {
            allowed.push("mode");
        }
        only_keys(top, &allowed, "(root)")?;
        let mode = if version == STATE_SCHEMA_VERSION {
            InstallMode::parse(&string(top, "mode", "mode")?).ok_or(StateError::Field("mode"))?
        } else {
            InstallMode::Unattended
        };
        let iso = object(top, "iso")?;
        only_keys(iso, &["sha256", "size_bytes"], "iso")?;
        let edition = match top.get("edition") {
            None => None,
            Some(_) => {
                let map = object(top, "edition")?;
                only_keys(map, &["index", "name"], "edition")?;
                Some(Edition {
                    index: u32::try_from(unsigned(map, "index", "edition.index")?)
                        .map_err(|_| StateError::Field("edition.index"))?,
                    name: string(map, "name", "edition.name")?,
                })
            }
        };
        let completion = match top.get("completion") {
            None => None,
            Some(_) => {
                let map = object(top, "completion")?;
                only_keys(map, &["source"], "completion")?;
                Some(
                    CompletionSource::parse(&string(map, "source", "completion.source")?)
                        .ok_or(StateError::Field("completion.source"))?,
                )
            }
        };
        let failure = match top.get("failure") {
            None => None,
            Some(_) => {
                let map = object(top, "failure")?;
                only_keys(map, &["code", "message"], "failure")?;
                Some(Failure {
                    code: FailureCode::parse(&string(map, "code", "failure.code")?)
                        .ok_or(StateError::Field("failure.code"))?,
                    message: string(map, "message", "failure.message")?,
                })
            }
        };
        let nonce = match top.get("nonce") {
            None => None,
            Some(_) => Some(
                Nonce::parse(&string(top, "nonce", "nonce")?)
                    .map_err(|_| StateError::Field("nonce"))?,
            ),
        };
        let state = Self {
            phase: InstallPhase::parse(&string(top, "phase", "phase")?)
                .ok_or(StateError::Field("phase"))?,
            mode,
            attempt: u32::try_from(unsigned(top, "attempt", "attempt")?)
                .map_err(|_| StateError::Field("attempt"))?,
            nonce,
            iso: IsoIdentity {
                sha256: string(iso, "sha256", "iso.sha256")?,
                size_bytes: unsigned(iso, "size_bytes", "iso.size_bytes")?,
            },
            edition,
            restarts: u32::try_from(unsigned(top, "restarts", "restarts")?)
                .map_err(|_| StateError::Field("restarts"))?,
            completion,
            failure,
            updated_at: unsigned(top, "updated_at", "updated_at")?,
        };
        state.validate()?;
        Ok(state)
    }

    /// Reads `install/state.json` (or any state file). At most
    /// `MAX_STATE_BYTES` (64 KiB) bytes are read, whatever the file grows to after
    /// it was opened.
    pub fn read(path: &Path) -> Result<Self, StateError> {
        // Not a FIFO, device or link: opening one could block or read something
        // else. Checked before the open, and the open does not wait either.
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(StateError::Field("(not a regular file)"));
        }
        let file = open_without_waiting(path)?;
        if !file.metadata()?.is_file() {
            return Err(StateError::Field("(not a regular file)"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err(StateError::Field("(file size)"));
        }
        Self::from_json(&bytes)
    }

    /// Atomically replaces the file with this state (owner-only, `0600`); a
    /// state that breaks the invariants is refused and nothing is written.
    pub fn write(&self, path: &Path) -> Result<(), StateError> {
        replace_file(path, &self.to_json()?)?;
        Ok(())
    }
}

/// Opens `path` for reading with `O_NONBLOCK` (a FIFO swapped in after the
/// check would not block the open) and `O_NOFOLLOW` (nor a link).
fn open_without_waiting(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
}

/// Whether any JSON object of `bytes` (already known to be valid JSON) has a
/// key twice. `serde_json::Value` keeps the last of two equal keys silently.
fn has_duplicate_keys(bytes: &[u8]) -> bool {
    // One entry per open container: the keys seen so far for an object, `None`
    // for an array; and whether the next string of an object is a key.
    let mut open: Vec<(Option<Vec<String>>, bool)> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                let mut end = at + 1;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                if let Some((Some(seen), expect_key)) = open.last_mut()
                    && *expect_key
                {
                    let key =
                        serde_json::from_slice::<String>(&bytes[at..(end + 1).min(bytes.len())])
                            .unwrap_or_default();
                    if seen.contains(&key) {
                        return true;
                    }
                    seen.push(key);
                    *expect_key = false;
                }
                at = end;
            }
            b'{' => open.push((Some(Vec::new()), true)),
            b'[' => open.push((None, false)),
            b'}' | b']' => {
                open.pop();
            }
            b',' => {
                if let Some((Some(_), expect_key)) = open.last_mut() {
                    *expect_key = true;
                }
            }
            _ => {}
        }
        at += 1;
    }
    false
}

fn only_keys(
    map: &Map<String, Value>,
    allowed: &[&str],
    place: &'static str,
) -> Result<(), StateError> {
    if map.keys().all(|key| allowed.contains(&key.as_str())) {
        Ok(())
    } else {
        Err(StateError::Field(place))
    }
}

fn object<'a>(
    map: &'a Map<String, Value>,
    key: &'static str,
) -> Result<&'a Map<String, Value>, StateError> {
    map.get(key)
        .and_then(Value::as_object)
        .ok_or(StateError::Field(key))
}

fn string(map: &Map<String, Value>, key: &str, place: &'static str) -> Result<String, StateError> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(StateError::Field(place))
}

fn unsigned(map: &Map<String, Value>, key: &str, place: &'static str) -> Result<u64, StateError> {
    map.get(key)
        .and_then(Value::as_u64)
        .ok_or(StateError::Field(place))
}

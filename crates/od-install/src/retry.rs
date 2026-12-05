//! Whether a new attempt of an `unattended` installation is still needed.
//!
//! [`InstallState::resolved_for_reader`] turns `installing` without an owner
//! into `failed`, without looking at the guest's markers: if the runner died
//! after the guest had finished (the markers are on the payload disk), a retry
//! would erase a complete system. [`decide_retry`] is the check to make before
//! preparing another attempt.
//!
//! [`InstallState::resolved_for_reader`]: crate::state::InstallState::resolved_for_reader

use crate::markers::{Verdict, payload_image_verdict};
use crate::state::{InstallMode, InstallState};
use std::path::Path;

/// What the caller does with a `failed` installation that asks for a retry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RetryDecision {
    /// The payload disk holds this run's `firstlogon ok` and `shutdown ok`:
    /// the installation is **complete**. Do not retry; record the completion
    /// with [`InstallState::complete_lost_run_by_payload`] (`failed` or
    /// `installing` -> `completed`, source `payload_marker`) and answer the repeated
    /// preparation with `install_exists`.
    InstalledNoRetry,
    /// Nothing proves a completed installation (no payload disk, other nonce,
    /// no or wrong markers): a new attempt is allowed.
    RetryAllowed,
}

/// Looks at the payload disk of an `unattended` state before a retry.
///
/// A payload disk that cannot be read or does not belong to this run (missing,
/// other nonce, damaged) proves nothing and gives [`RetryDecision::RetryAllowed`];
/// only a [`Verdict::Completed`] stops the retry. A `manual` state has no
/// payload disk: its retry ("start over") is always the user's decision, so
/// the answer is `RetryAllowed`. `build_hash` is the marker check's optional
/// build expectation, as in [`payload_image_verdict`].
pub fn decide_retry(
    state: &InstallState,
    payload_disk: &Path,
    build_hash: Option<&str>,
) -> RetryDecision {
    let Some(nonce) = state
        .nonce
        .as_ref()
        .filter(|_| state.mode == InstallMode::Unattended)
    else {
        return RetryDecision::RetryAllowed;
    };
    match payload_image_verdict(payload_disk, nonce, build_hash) {
        Ok(Verdict::Completed) => RetryDecision::InstalledNoRetry,
        Ok(Verdict::Pending | Verdict::Rejected(_)) | Err(_) => RetryDecision::RetryAllowed,
    }
}

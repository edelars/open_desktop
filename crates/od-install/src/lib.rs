#![forbid(unsafe_code)]
//! Preparing and checking the installation of a guest OS from an ISO.
//!
//! One Rust implementation of what `tests/compat/windows_install.py` and
//! `tools/build/make_windows_unattend.py` do for the S8-24 pipeline, for the
//! product (`od-runner windows-install`, the VM host) to call. No process is
//! started and nothing here runs the guest.
//!
//! Modules:
//!
//! * [`unattend`]: the `Autounattend.xml` generator (byte-identical to the
//!   Python one for its parameters), the minimal answer file of a manual
//!   installation, and [`secret::Password`]. The password lives in one
//!   fixed-size buffer and is wiped on drop; this does not reach the I/O
//!   buffers of `od-storage` while it writes and verifies the medium (pieces
//!   of the password stay in freed heap there).
//! * [`guest_scripts`]: `od8prep.cmd` and `firstlogon.ps1` as embedded bytes.
//! * [`payload`]: the payload disk with the run's [`nonce`].
//! * [`markers`]: marker parsing and the two completion detectors.
//! * [`nvram`]: the boundary for the Secure Boot defaults NVRAM.
//! * [`state`] holds `install/state.json` (schema v2: modes `manual` and
//!   `unattended`); [`finish`] is the host's check at the end of a manual
//!   installation and [`retry`] the check before another unattended attempt.
//! * [`plan`]: topology and `boot-firmware` argv; [`bundle`]: file layout.
//! * [`limits`]: the input limits (disk sizes and the like).

pub mod bundle;
mod files;
pub mod finish;
pub mod guest_scripts;
pub mod limits;
pub mod markers;
pub mod nonce;
pub mod nvram;
pub mod payload;
pub mod plan;
pub mod retry;
pub mod secret;
pub mod start;
pub mod state;
pub mod unattend;

pub use bundle::BundleLayout;
pub use files::{new_target_path, recreate_target, replace_file};
pub use markers::{Completion, Evidence, MarkerError, Verdict};
pub use nonce::Nonce;
pub use secret::Password;
pub use start::{StartDecision, decide_start};
pub use state::{
    CompletionSource, Failure, FailureCode, InstallMode, InstallPhase, InstallState, TargetDiscard,
};
pub use unattend::{
    AnswerFile, AnswerFileParams, AnswerFileSource, BootTask, ManualAnswerOptions, OobeVariant,
    build_answer_file, build_manual_answer_file,
};

/// Lowercase hexadecimal text of `bytes`.
pub(crate) fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

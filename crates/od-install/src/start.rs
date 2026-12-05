//! What `START` of a `windows-x64` machine does, decided from what is known
//! about it ([INSTALL_MESSAGES section 6][messages] and ADR-0034, "Protection of
//! the installed disk"). A pure function: the runner and the VMHost both use it
//! and read no file here.
//!
//! [messages]: ../../../protocols/control/INSTALL_MESSAGES.md

use crate::state::{InstallMode, InstallPhase, InstallState};

/// The decision of `START`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartDecision {
    /// `ERROR install_not_prepared`; `aux0` is the phase number (3 or 5) or `0`
    /// without a state.
    NotPrepared { aux0: u32 },
    /// Run the installation (the runner with the medium). `resume` is true for
    /// a `manual` `installing`: the target is not cleared.
    Install { resume: bool },
    /// Run the installed system (the target only). `clean_install_dir`: remove
    /// `install/` first (`completed`, rule 3). `drop_boot_media`: the client is
    /// to remove the `boot_media` key from `config.plist` (it is no longer
    /// needed; cosmetics, **not** a condition of the start).
    Installed {
        clean_install_dir: bool,
        drop_boot_media: bool,
    },
    /// The decision depends on the target disk and its state could not be
    /// determined (no file, no permission, a directory...). **Nothing is
    /// started and nothing is dropped**: the caller reports an `io_error`.
    /// Never derived from an error as "not pristine".
    TargetUnknown,
}

/// The decision from the state of `install/state.json` (`None`: no file), the
/// `boot_media` flag of the configuration and whether the target is pristine
/// ([`crate::limits::check_target_pristine`]: `Some(true)` pristine,
/// `Some(false)` not, `None` the check itself failed). The target is only
/// looked at when it matters: without a state, and for `prepared`.
///
/// Without a state: `boot_media = 1` and a pristine target is a fresh bundle
/// (`install_not_prepared`: it must not boot an empty disk); `boot_media = 1`
/// and a target that is **not** pristine is an installed system whose client
/// did not remove the key (a lost reply of `FINISH_INSTALL`, a failed rewrite of
/// the configuration): it runs, and the client is to drop the key. Otherwise
/// the state decides: `prepared` installs (any mode) while the target is still
/// pristine, and needs a new preparation (`install_not_prepared`, `aux0` = the
/// phase) once it is not (the runner refuses such a start as well);
/// `installing` resumes only in `manual`; `unattended` `installing` (the trace
/// of a dead owner) and `failed` need a new `PREPARE_INSTALL`; `completed`
/// cleans `install/` and runs the installed system. When the target decides
/// and its state is unknown the answer is [`StartDecision::TargetUnknown`].
pub fn decide_start(
    state: Option<&InstallState>,
    boot_media: bool,
    target_pristine: Option<bool>,
) -> StartDecision {
    let Some(state) = state else {
        return match (boot_media, target_pristine) {
            (false, _) | (true, Some(false)) => StartDecision::Installed {
                clean_install_dir: false,
                drop_boot_media: boot_media,
            },
            (true, Some(true)) => StartDecision::NotPrepared { aux0: 0 },
            (true, None) => StartDecision::TargetUnknown,
        };
    };
    match (state.phase, state.mode) {
        (InstallPhase::Prepared, _) => match target_pristine {
            Some(true) => StartDecision::Install { resume: false },
            Some(false) => StartDecision::NotPrepared {
                aux0: InstallPhase::Prepared.wire_value(),
            },
            None => StartDecision::TargetUnknown,
        },
        (InstallPhase::Installing, InstallMode::Manual) => StartDecision::Install { resume: true },
        (phase @ (InstallPhase::Installing | InstallPhase::Failed), _) => {
            StartDecision::NotPrepared {
                aux0: phase.wire_value(),
            }
        }
        (InstallPhase::Completed, _) => StartDecision::Installed {
            clean_install_dir: true,
            drop_boot_media: boot_media,
        },
    }
}

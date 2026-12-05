//! `windows-install finish` (the end of a manual installation, INSTALL_MESSAGES 8) and
//! `windows-install status` (the state of the installation and, for VMHost, what `START` would do).

use super::lock::{self, Probe};
use super::{
    EXIT_BUSY_OR_UNSUPPORTED, EXIT_FAILED, Failure, Options, emit, emit_failure, emit_phase,
    emit_success, look_at_target, phase_name, read_state, remove_file_if_present, state_failure,
    sync_dir, target_gib, unknown_target,
};
use od_install::finish::{FinishError, check_manual_install_target};
use od_install::state::{InstallState, unix_now};
use od_install::{InstallMode, InstallPhase, StartDecision, decide_start};
use serde_json::{Value, json};
use std::process::ExitCode;

pub(super) fn finish(args: &[String]) -> ExitCode {
    match execute_finish(args) {
        Ok(()) => emit_success(Some("completed"), &[]),
        Err(failure) => emit_failure(failure),
    }
}

fn execute_finish(args: &[String]) -> Result<(), Failure> {
    let options = Options::parse(args, &["--bundle", "--lock-fd"], &[])?;
    let layout = options.bundle()?;
    let inherited = options.fd("--lock-fd")?;
    let _lock = lock::take(&layout, inherited)?;
    let Some(mut state) = read_state(&layout)? else {
        return Err(Failure::new(
            "install_not_prepared",
            EXIT_FAILED,
            "there is no installation state",
        )
        .with("phase", 0));
    };
    match (state.phase, state.mode) {
        (InstallPhase::Completed, _) => {
            return Err(Failure::new(
                "install_exists",
                EXIT_FAILED,
                "the installation is completed",
            )
            .in_phase("completed")
            .with("phase", 4));
        }
        (_, InstallMode::Unattended) => {
            return Err(Failure::new(
                "unsupported",
                EXIT_BUSY_OR_UNSUPPORTED,
                "only a manual installation is finished by the user",
            )
            .in_phase(phase_name(state.phase)));
        }
        (InstallPhase::Prepared, InstallMode::Manual) => {
            // The medium never ran: the disk is not read.
            return Err(incomplete(od_install::finish::FinishCheck::Gpt).in_phase("prepared"));
        }
        (InstallPhase::Installing, InstallMode::Manual) => {}
        (InstallPhase::Failed, InstallMode::Manual) => {
            return Err(Failure::new(
                "install_not_prepared",
                EXIT_FAILED,
                "the installation state is not usable",
            )
            .in_phase("failed")
            .with("phase", 5));
        }
    }
    target_gib(&layout)?;
    match check_manual_install_target(&layout.system_disk()) {
        Ok(()) => {}
        Err(FinishError::Incomplete(check)) => return Err(incomplete(check).in_phase("installing")),
        Err(FinishError::Unreadable(error)) => return Err(Failure::io("the target disk", &error)),
    }
    // The order of INSTALL_MESSAGES 8: `completed` first, the medium (and the password in its answer
    // file) after.
    state
        .complete_by_user(unix_now())
        .map_err(|error| state_failure(&error))?;
    state
        .write(&layout.install_state())
        .map_err(|error| state_failure(&error))?;
    emit_phase("completed", 0, state.attempt, state.restarts, &[]);
    remove_file_if_present(&layout.install_media())
        .map_err(|error| Failure::io("the installation medium", &error))?;
    sync_dir(&layout.install_dir());
    Ok(())
}

fn incomplete(check: od_install::finish::FinishCheck) -> Failure {
    Failure::new(
        "install_incomplete",
        EXIT_FAILED,
        "the target disk does not look like a finished installation",
    )
    .with("check", check.as_str())
    .with("aux0", check.aux0())
}

pub(super) fn status(args: &[String]) -> ExitCode {
    match execute_status(args) {
        Ok((line, None)) => {
            emit(line);
            ExitCode::SUCCESS
        }
        Ok((mut line, Some(failure))) => {
            // The state was read but `START` cannot be decided: the line keeps what is known, says
            // why (`error`) and carries no `start`; the exit code is the failure's.
            line["error"] = json!({"code": failure.code, "message": failure.message});
            emit(line);
            ExitCode::from(failure.exit)
        }
        Err(failure) => {
            // One status line even for a failure, so a reader of the last line sees what happened.
            emit(json!({
                "event": "status",
                "phase": "unreadable",
                "error": {"code": failure.code, "message": failure.message},
            }));
            ExitCode::from(failure.exit)
        }
    }
}

/// The state line and, when `--boot-media` asked for a decision that could not be taken, the failure.
fn execute_status(args: &[String]) -> Result<(Value, Option<Failure>), Failure> {
    let options = Options::parse(args, &["--bundle", "--boot-media"], &[])?;
    let layout = options.bundle()?;
    let boot_media = options.number("--boot-media", 0..=1)?;
    let state = read_state(&layout)?;
    let held = lock::probe(&layout)? == Probe::Held;
    let mut line = match &state {
        None => json!({"event": "status", "phase": "none"}),
        Some(state) => {
            // Without another holder an `installing` of an unattended run is the trace of a dead
            // owner; with one it is printed as it is (the holder is the runner or VMHost).
            let shown = state.clone().resolved_for_reader(!held, unix_now());
            state_line(&shown)
        }
    };
    line["lock_held"] = json!(held);
    let mut failure = None;
    if let Some(boot_media) = boot_media {
        // `START` from the state as the file holds it (a runner that is gone and an installation
        // that needs a new preparation are `not_prepared` either way). The target is `null` when
        // it could not be looked at; where the decision needs it, the answer is a refusal, never
        // "installed" (that would have VMHost drop the medium of a machine that never installed).
        let look = look_at_target(&layout);
        line["target_pristine"] = look.pristine.map_or(Value::Null, Value::Bool);
        match decide_start(state.as_ref(), boot_media == 1, look.pristine) {
            StartDecision::TargetUnknown => failure = Some(unknown_target(&look)),
            decision => line["start"] = start_json(decision),
        }
    }
    Ok((line, failure))
}

fn state_line(state: &InstallState) -> Value {
    let mut line = json!({
        "event": "status",
        "phase": state.phase.as_str(),
        "mode": state.mode.as_str(),
        "attempt": state.attempt,
        "restarts": state.restarts,
        "updated_at": state.updated_at,
    });
    if let Some(edition) = &state.edition {
        line["edition"] = json!({"index": edition.index, "name": edition.name});
    }
    if let Some(completion) = state.completion {
        line["completion"] = json!({"source": completion.as_str()});
    }
    if let Some(failure) = &state.failure {
        line["failure"] = json!({"code": failure.code.as_str(), "message": failure.message});
    }
    line
}

/// What `START` does, as `od_install::start::decide_start` decided (VMHost executes the answer).
fn start_json(decision: StartDecision) -> Value {
    match decision {
        StartDecision::NotPrepared { aux0 } => json!({
            "action": "not_prepared", "aux0": aux0, "clear_install_dir": false, "drop_boot_media": false,
        }),
        StartDecision::Install { resume } => json!({
            "action": if resume { "resume_install" } else { "install" },
            "aux0": 0, "clear_install_dir": false, "drop_boot_media": false,
        }),
        StartDecision::Installed {
            clean_install_dir,
            drop_boot_media,
        } => json!({
            "action": "installed", "aux0": 0,
            "clear_install_dir": clean_install_dir, "drop_boot_media": drop_boot_media,
        }),
        // Never printed: `status` refuses before (see `execute_status`).
        StartDecision::TargetUnknown => Value::Null,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use od_install::state::IsoIdentity;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn bundle(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("od-wi-status-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("disks")).unwrap();
        fs::create_dir_all(dir.join("install")).unwrap();
        dir
    }

    fn status_of(dir: &std::path::Path, extra: &[&str]) -> (Value, Option<Failure>) {
        let mut args = vec!["--bundle".to_owned(), dir.to_string_lossy().into_owned()];
        args.extend(extra.iter().map(|argument| (*argument).to_owned()));
        execute_status(&args).expect("a status line")
    }

    fn target(dir: &std::path::Path, touched: bool) {
        let file = fs::File::create(dir.join("disks/system.raw")).unwrap();
        file.set_len(1 << 20).unwrap();
        if touched {
            use std::io::Write;
            let mut file = file;
            file.write_all(b"EFI PART").unwrap();
        }
    }

    fn prepared(dir: &std::path::Path) {
        let iso = IsoIdentity {
            sha256: "cd".repeat(32),
            size_bytes: 1 << 30,
        };
        let state = InstallState::prepared_manual(iso, 1_000).unwrap();
        state.write(&dir.join("install/state.json")).unwrap();
    }

    #[test]
    fn a_target_that_cannot_be_looked_at_gives_no_start_with_the_medium_key() {
        // No file, no permission, a directory: never "installed, drop the key".
        for variant in ["missing", "unreadable", "directory"] {
            let dir = bundle(variant);
            let path = dir.join("disks/system.raw");
            match variant {
                "unreadable" => {
                    target(&dir, true);
                    fs::set_permissions(&path, fs::Permissions::from_mode(0)).unwrap();
                    if fs::File::open(&path).is_ok() {
                        // Running as root: the permission does not stop it. Nothing to see.
                        let _ = fs::remove_dir_all(&dir);
                        continue;
                    }
                }
                "directory" => fs::create_dir(&path).unwrap(),
                _ => {}
            }
            let (line, failure) = status_of(&dir, &["--boot-media", "1"]);
            let failure = failure.unwrap_or_else(|| panic!("{variant}: a refusal"));
            assert_eq!(
                (failure.code, failure.exit),
                ("io_error", EXIT_FAILED),
                "{variant}"
            );
            assert!(line.get("start").is_none(), "{variant}: {line}");
            assert_eq!(line["target_pristine"], Value::Null, "{variant}");
            assert_eq!(line["phase"], "none");
            // Without the key the target is not what decides: the installed system, as before.
            let (line, failure) = status_of(&dir, &["--boot-media", "0"]);
            assert!(failure.is_none(), "{variant}");
            assert_eq!(line["start"]["action"], "installed", "{variant}");
            assert_eq!(line["start"]["drop_boot_media"], false);
            // Without `--boot-media` nothing about the target is asked or printed.
            let (line, failure) = status_of(&dir, &[]);
            assert!(
                failure.is_none()
                    && line.get("start").is_none()
                    && line.get("target_pristine").is_none()
            );
            if variant == "unreadable" {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn start_in_the_status_is_the_decision_run_executes() {
        let dir = bundle("table");
        // No state, the key, a pristine target: a fresh bundle.
        target(&dir, false);
        let (line, failure) = status_of(&dir, &["--boot-media", "1"]);
        assert!(failure.is_none());
        assert_eq!(line["target_pristine"], true);
        assert_eq!(line["start"]["action"], "not_prepared");
        assert_eq!(line["start"]["aux0"], 0);
        // No state, the key, a touched target: the installed system, and the key goes.
        target(&dir, true);
        let (line, _) = status_of(&dir, &["--boot-media", "1"]);
        assert_eq!(line["target_pristine"], false);
        assert_eq!(line["start"]["action"], "installed");
        assert_eq!(line["start"]["drop_boot_media"], true);
        assert_eq!(line["start"]["clear_install_dir"], false);
        // `prepared` on a pristine target installs; on a touched one `run` refuses, so the answer is
        // `not_prepared` with the phase.
        prepared(&dir);
        target(&dir, false);
        let (line, _) = status_of(&dir, &["--boot-media", "1"]);
        assert_eq!(line["phase"], "prepared");
        assert_eq!(line["start"]["action"], "install");
        target(&dir, true);
        let (line, _) = status_of(&dir, &["--boot-media", "1"]);
        assert_eq!(line["start"]["action"], "not_prepared");
        assert_eq!(line["start"]["aux0"], 2);
        // `prepared` and a target that cannot be looked at: no decision.
        fs::remove_file(dir.join("disks/system.raw")).unwrap();
        let (line, failure) = status_of(&dir, &["--boot-media", "0"]);
        assert!(failure.is_some() && line.get("start").is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}

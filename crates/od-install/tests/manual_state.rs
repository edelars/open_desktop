//! `install/state.json` of the manual mode and the compatibility rules of
//! schema v2.

mod common;

use common::{NONCE, OTHER_NONCE, TempDir, nonce};
use od_install::state::{
    CompletionSource, Edition, Failure, FailureCode, InstallMode, InstallPhase, InstallState,
    IsoIdentity, StateError, TargetDiscard,
};
use serde_json::{Value, json};

fn iso() -> IsoIdentity {
    IsoIdentity {
        sha256: "cd".repeat(32),
        size_bytes: 7_000_000_000,
    }
}

fn edition() -> Edition {
    Edition {
        index: 2,
        name: "Windows 11 Pro".to_owned(),
    }
}

fn manual() -> InstallState {
    InstallState::prepared_manual(iso(), 1_000).unwrap()
}

fn unattended() -> InstallState {
    InstallState::prepared(nonce(NONCE), iso(), edition(), 1_000).unwrap()
}

fn json_of(state: &InstallState) -> Value {
    serde_json::from_slice(&state.to_json().unwrap()).unwrap()
}

fn parse(value: &Value) -> Result<InstallState, StateError> {
    InstallState::from_json(&serde_json::to_vec(value).unwrap())
}

fn invalid(result: Result<(), StateError>) {
    assert!(
        matches!(result, Err(StateError::InvalidTransition { .. })),
        "{result:?}"
    );
}

#[test]
fn a_manual_state_has_no_nonce_no_edition_and_its_own_keys() {
    let state = manual();
    assert_eq!(state.mode, InstallMode::Manual);
    assert!(state.nonce.is_none() && state.edition.is_none());
    let value = json_of(&state);
    let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "attempt",
            "iso",
            "mode",
            "phase",
            "restarts",
            "schema_version",
            "updated_at"
        ]
    );
    assert_eq!(value["schema_version"], 2);
    assert_eq!(value["mode"], "manual");
    let text = String::from_utf8(state.to_json().unwrap()).unwrap();
    for word in ["nonce", "edition", "password", "user\""] {
        assert!(!text.contains(word), "{word}");
    }
}

#[test]
fn a_manual_installation_is_resumable_and_completes_only_by_the_user() {
    let mut state = manual();
    // No completion before the machine has run, and none by the guest's evidence.
    invalid(state.complete_by_user(1));
    assert!(state.complete(CompletionSource::PayloadMarker, 1).is_err());
    state.begin_attempt(2).unwrap();
    assert_eq!(state.phase, InstallPhase::Installing);
    state.record_restart(3).unwrap();
    state.record_restart(4).unwrap();
    assert_eq!(state.restarts, 2);

    // A stop, a guest shutdown and a dead runner change nothing in the state;
    // the next start resumes: same phase, same attempt, a new run's count.
    state.begin_attempt(10).unwrap();
    assert_eq!(
        (state.phase, state.attempt, state.restarts, state.updated_at),
        (InstallPhase::Installing, 1, 0, 10)
    );

    // There is no `failed`, and the guest's evidence is not completion.
    let before = state.clone();
    assert!(
        state
            .fail(Failure::new(FailureCode::HostStop, ""), 11)
            .is_err()
    );
    for source in [
        CompletionSource::PayloadMarker,
        CompletionSource::Com1Marker,
    ] {
        assert!(state.complete(source, 11).is_err());
    }
    assert_eq!(state, before, "refused transitions change nothing");
    // The reader's rule for a dead runner is for the unattended mode only.
    assert_eq!(state.clone().resolved_for_reader(true, 12), state);

    state.complete_by_user(20).unwrap();
    assert_eq!(state.phase, InstallPhase::Completed);
    assert_eq!(state.completion, Some(CompletionSource::User));
    assert!(!state.completion.unwrap().is_test_source());
    assert_eq!(json_of(&state)["completion"]["source"], "user");
    // Terminal: nothing starts again, and there is no next attempt.
    invalid(state.begin_attempt(21));
    invalid(state.record_restart(21));
    invalid(state.complete_by_user(21));
    assert!(!state.allows_new_attempt());
    assert!(
        state
            .next_attempt_manual(iso(), Some(TargetDiscard::Confirmed), 22)
            .is_err()
    );
}

#[test]
fn a_manual_restart_counter_is_per_run_and_capped() {
    let mut state = manual();
    state.begin_attempt(1).unwrap();
    for _ in 0..32 {
        state.record_restart(2).unwrap();
    }
    assert!(matches!(
        state.record_restart(3),
        Err(StateError::Field("restarts"))
    ));
    state.begin_attempt(4).unwrap();
    assert_eq!(state.restarts, 0);
    state.record_restart(5).unwrap();
}

#[test]
fn start_over_is_allowed_from_prepared_and_installing_and_may_change_the_mode() {
    let prepared = manual();
    let mut installing = manual();
    installing.begin_attempt(2).unwrap();
    for (from, discard) in [
        (&prepared, None),
        (&installing, Some(TargetDiscard::Confirmed)),
    ] {
        let next = from.next_attempt_manual(iso(), discard, 5).unwrap();
        assert_eq!(next.attempt, from.attempt + 1);
        assert_eq!((next.phase, next.restarts), (InstallPhase::Prepared, 0));
        assert_eq!(next.mode, InstallMode::Manual);
    }
    // A new preparation may switch to the unattended mode, and back.
    let next = installing
        .next_attempt(
            nonce(OTHER_NONCE),
            iso(),
            edition(),
            Some(TargetDiscard::Confirmed),
            6,
        )
        .unwrap();
    assert_eq!(next.mode, InstallMode::Unattended);
    assert_eq!(next.nonce, Some(nonce(OTHER_NONCE)));
    let mut failed = unattended();
    failed.begin_attempt(2).unwrap();
    failed
        .fail(Failure::new(FailureCode::HostStop, ""), 3)
        .unwrap();
    let back = failed
        .next_attempt_manual(iso(), Some(TargetDiscard::Confirmed), 4)
        .unwrap();
    assert_eq!((back.mode, back.attempt), (InstallMode::Manual, 2));
    assert!(back.nonce.is_none() && back.edition.is_none());
}

#[test]
fn the_unattended_nonce_of_a_new_attempt_must_be_new() {
    let mut failed = unattended();
    failed.begin_attempt(2).unwrap();
    failed
        .fail(Failure::new(FailureCode::RunnerExited, ""), 3)
        .unwrap();
    assert!(matches!(
        failed.next_attempt(
            nonce(NONCE),
            iso(),
            edition(),
            Some(TargetDiscard::Confirmed),
            4
        ),
        Err(StateError::Field("nonce"))
    ));
    assert!(
        failed
            .next_attempt(
                nonce(OTHER_NONCE),
                iso(),
                edition(),
                Some(TargetDiscard::Confirmed),
                4
            )
            .is_ok()
    );
    // The same holds for a preparation that was never started.
    assert!(
        unattended()
            .next_attempt(
                nonce(NONCE),
                iso(),
                edition(),
                Some(TargetDiscard::Confirmed),
                4
            )
            .is_err()
    );
}

#[test]
fn a_manual_state_round_trips_through_a_file() {
    let dir = TempDir::new("manual-state");
    let path = dir.join("state.json");
    let mut state = manual();
    for step in 0..4 {
        match step {
            1 => state.begin_attempt(1_001).unwrap(),
            2 => state.record_restart(1_002).unwrap(),
            3 => state.complete_by_user(1_003).unwrap(),
            _ => {}
        }
        state.write(&path).unwrap();
        assert_eq!(InstallState::read(&path).unwrap(), state);
    }
}

#[test]
fn the_modes_keep_their_own_keys() {
    let manual = json_of(&manual());
    let unattended = json_of(&unattended());
    let broken = |good: &Value, change: &dyn Fn(&mut Value)| {
        let mut value = good.clone();
        change(&mut value);
        parse(&value).err()
    };
    // A manual state with a nonce, an edition, a failure, or the guest's evidence.
    assert!(matches!(
        broken(&manual, &|v| v["nonce"] = NONCE.into()),
        Some(StateError::Field("nonce"))
    ));
    assert!(matches!(
        broken(&manual, &|v| v["edition"] =
            json!({"index": 1, "name": "x"})),
        Some(StateError::Field("edition"))
    ));
    assert!(matches!(
        broken(&manual, &|v| v["phase"] = "failed".into()),
        Some(StateError::Field(_))
    ));
    assert!(matches!(
        broken(&manual, &|v| {
            v["phase"] = "completed".into();
            v["completion"] = json!({"source": "payload_marker"});
        }),
        Some(StateError::Field("completion.source"))
    ));
    // An unattended state without them, or completed by the user.
    for key in ["nonce", "edition"] {
        assert!(matches!(
            broken(&unattended, &|v| {
                v.as_object_mut().unwrap().remove(key);
            }),
            Some(StateError::Field(name)) if name == key
        ));
    }
    assert!(matches!(
        broken(&unattended, &|v| {
            v["phase"] = "completed".into();
            v["completion"] = json!({"source": "user"});
        }),
        Some(StateError::Field("completion.source"))
    ));
    // `mode` is required in v2 and has two values.
    assert!(matches!(
        broken(&manual, &|v| {
            v.as_object_mut().unwrap().remove("mode");
        }),
        Some(StateError::Field("mode"))
    ));
    assert!(matches!(
        broken(&manual, &|v| v["mode"] = "auto".into()),
        Some(StateError::Field("mode"))
    ));
}

fn v1_file() -> Value {
    json!({
        "schema_version": 1,
        "phase": "installing",
        "attempt": 3,
        "nonce": NONCE,
        "iso": {"sha256": "ab".repeat(32), "size_bytes": 5},
        "edition": {"index": 6, "name": "Windows 11 Pro"},
        "restarts": 4,
        "updated_at": 99,
    })
}

#[test]
fn a_v1_file_reads_as_unattended_and_is_written_as_v2() {
    let state = parse(&v1_file()).unwrap();
    assert_eq!(state.mode, InstallMode::Unattended);
    assert_eq!(state.nonce, Some(nonce(NONCE)));
    assert_eq!(state.edition.as_ref().unwrap().index, 6);
    assert_eq!((state.attempt, state.restarts), (3, 4));
    let written = json_of(&state);
    assert_eq!(written["schema_version"], 2);
    assert_eq!(written["mode"], "unattended");
    assert_eq!(parse(&written).unwrap(), state);

    // v1 knows no `mode`, no manual shape and no user completion.
    let mut with_mode = v1_file();
    with_mode["mode"] = "manual".into();
    assert!(matches!(
        parse(&with_mode),
        Err(StateError::Field("(root)"))
    ));
    let mut no_nonce = v1_file();
    no_nonce.as_object_mut().unwrap().remove("nonce");
    assert!(matches!(parse(&no_nonce), Err(StateError::Field("nonce"))));
    let mut user = v1_file();
    user["phase"] = "completed".into();
    user["completion"] = json!({"source": "user"});
    assert!(matches!(
        parse(&user),
        Err(StateError::Field("completion.source"))
    ));
    // The v1 failure code list is the closed one.
    let mut failed = v1_file();
    failed["phase"] = "failed".into();
    failed["failure"] = json!({"code": "whatever_code", "message": ""});
    assert!(matches!(
        parse(&failed),
        Err(StateError::Field("failure.code"))
    ));
    failed["failure"] = json!({"code": "host_stop", "message": "stopped"});
    assert_eq!(
        parse(&failed).unwrap().failure.unwrap().code,
        FailureCode::HostStop
    );
}

#[test]
fn failure_codes_are_the_closed_list_of_the_adr() {
    let names: Vec<_> = FailureCode::ALL.iter().map(|code| code.as_str()).collect();
    assert_eq!(
        names,
        [
            "host_stop",
            "runner_exited",
            "stop_not_shutdown",
            "budget_exhausted",
            "reset_limit_exhausted",
            "marker_invalid"
        ]
    );
    for code in FailureCode::ALL {
        assert_eq!(FailureCode::parse(code.as_str()), Some(code));
    }
    for bad in [
        "",
        "HOST_STOP",
        "whatever_code",
        "host_stop ",
        "setup_failed",
    ] {
        assert_eq!(FailureCode::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn a_key_given_twice_is_refused_at_any_depth() {
    let good = String::from_utf8(manual().to_json().unwrap()).unwrap();
    assert!(InstallState::from_json(good.as_bytes()).is_ok());
    // The top level.
    let twice = good.replacen(
        "\"phase\": \"prepared\"",
        "\"phase\": \"prepared\", \"phase\": \"installing\"",
        1,
    );
    assert_ne!(twice, good);
    assert!(matches!(
        InstallState::from_json(twice.as_bytes()),
        Err(StateError::Field("(duplicate key)"))
    ));
    // A nested object, and a key written with an escape.
    let nested = good.replacen("\"size_bytes\"", "\"sha256\": \"00\", \"size_bytes\"", 1);
    assert!(matches!(
        InstallState::from_json(nested.as_bytes()),
        Err(StateError::Field("(duplicate key)"))
    ));
    let escaped = good.replacen("\"attempt\": 1", "\"attempt\": 1, \"\\u0061ttempt\": 2", 1);
    assert_ne!(escaped, good);
    assert!(matches!(
        InstallState::from_json(escaped.as_bytes()),
        Err(StateError::Field("(duplicate key)"))
    ));
    // A string value that equals a key is not a key.
    let mut state = unattended();
    state.edition.as_mut().unwrap().name = "attempt".to_owned();
    assert!(InstallState::from_json(&state.to_json().unwrap()).is_ok());
}

#[test]
fn reading_is_bounded_and_refuses_what_is_not_a_regular_file() {
    let dir = TempDir::new("manual-state-read");
    let path = dir.join("state.json");
    // One byte over the limit is refused unparsed, exactly the limit is parsed.
    let good = manual().to_json().unwrap();
    let mut padded = good.clone();
    padded.resize(64 * 1024, b' ');
    std::fs::write(&path, &padded).unwrap();
    assert!(InstallState::read(&path).is_ok());
    padded.push(b' ');
    std::fs::write(&path, &padded).unwrap();
    assert!(matches!(
        InstallState::read(&path),
        Err(StateError::Field("(file size)"))
    ));
    // A directory is not read.
    assert!(InstallState::read(dir.path()).is_err());
}

#[test]
fn erasing_the_target_needs_the_confirmation_of_the_warning() {
    let mut installing = manual();
    installing.begin_attempt(2).unwrap();
    // A manual "start over" out of `installing` erases a system that Setup may
    // have written: no argument, no new attempt.
    assert!(matches!(
        installing.next_attempt_manual(iso(), None, 3),
        Err(StateError::DiscardNotConfirmed(InstallPhase::Installing))
    ));
    assert!(matches!(
        installing.next_attempt(nonce(OTHER_NONCE), iso(), edition(), None, 3),
        Err(StateError::DiscardNotConfirmed(InstallPhase::Installing))
    ));
    // Out of `prepared` the target is untouched: nothing to confirm.
    assert!(manual().next_attempt_manual(iso(), None, 3).is_ok());
    // A failed unattended attempt may follow a runner that had finished.
    let mut failed = unattended();
    failed.begin_attempt(2).unwrap();
    failed
        .fail(Failure::new(FailureCode::HostStop, ""), 3)
        .unwrap();
    assert!(matches!(
        failed.next_attempt_manual(iso(), None, 4),
        Err(StateError::DiscardNotConfirmed(InstallPhase::Failed))
    ));
    // Nothing was changed by the refusals.
    assert_eq!(installing.phase, InstallPhase::Installing);
}

#[test]
fn an_unattended_run_that_the_markers_prove_complete_becomes_completed_from_failed_or_installing() {
    // `prepared` has no run to lose.
    invalid(unattended().complete_lost_run_by_payload(1));
    // The main case: the runner was killed after the guest's `Shutdown`, before
    // `completed` was written, so the file says `installing`.
    let mut state = unattended();
    state.begin_attempt(2).unwrap();
    let mut from_failed = state.clone();
    state.complete_lost_run_by_payload(4).unwrap();
    assert_eq!(state.phase, InstallPhase::Completed);
    assert_eq!(state.completion, Some(CompletionSource::PayloadMarker));
    assert!(state.failure.is_none());
    assert_eq!(state.updated_at, 4);
    assert!(state.validate().is_ok());
    // And from `failed` (the reader's `runner_exited`, or a recorded stop).
    from_failed
        .fail(Failure::new(FailureCode::RunnerExited, "gone"), 3)
        .unwrap();
    from_failed.complete_lost_run_by_payload(4).unwrap();
    assert_eq!(from_failed, state);
    let again = json_of(&state);
    assert_eq!(again["completion"]["source"], "payload_marker");
    assert!(again.get("failure").is_none());
    // Terminal, and not twice.
    invalid(state.complete_lost_run_by_payload(5));
    // A manual state is completed only by the user.
    let mut manual = manual();
    manual.begin_attempt(1).unwrap();
    assert!(matches!(
        manual.complete_lost_run_by_payload(2),
        Err(StateError::Field("completion"))
    ));
    assert_eq!(manual.phase, InstallPhase::Installing);
}

#[test]
fn phase_numbers_are_the_wire_values() {
    let values: Vec<u32> = [
        InstallPhase::Prepared,
        InstallPhase::Installing,
        InstallPhase::Completed,
        InstallPhase::Failed,
    ]
    .into_iter()
    .map(InstallPhase::wire_value)
    .collect();
    assert_eq!(values, [2, 3, 4, 5]);
}

#[test]
fn start_is_decided_by_the_state_and_by_the_target_when_there_is_none() {
    use od_install::start::{StartDecision as D, decide_start};
    let installed = |clean, drop| D::Installed {
        clean_install_dir: clean,
        drop_boot_media: drop,
    };
    // No state: a fresh bundle (pristine target) does not boot; an installed one
    // runs even if the client left `boot_media` in the configuration.
    assert_eq!(
        decide_start(None, true, Some(true)),
        D::NotPrepared { aux0: 0 }
    );
    assert_eq!(
        decide_start(None, true, Some(false)),
        installed(false, true)
    );
    assert_eq!(
        decide_start(None, false, Some(false)),
        installed(false, false)
    );
    assert_eq!(
        decide_start(None, false, Some(true)),
        installed(false, false)
    );
    // The state of the target is unknown (the check failed): with `boot_media` the answer is
    // never "installed, drop the key"; without it the target is not what decides.
    assert_eq!(decide_start(None, true, None), D::TargetUnknown);
    assert_eq!(decide_start(None, false, None), installed(false, false));
    // The state decides, whatever `boot_media` is; the target only matters for `prepared`.
    for boot_media in [false, true] {
        for pristine in [Some(false), Some(true), None] {
            let go = |state: &InstallState| decide_start(Some(state), boot_media, pristine);
            let mut manual_installing = manual();
            manual_installing.begin_attempt(2).unwrap();
            assert_eq!(go(&manual_installing), D::Install { resume: true });
            let mut unattended_installing = unattended();
            unattended_installing.begin_attempt(2).unwrap();
            assert_eq!(go(&unattended_installing), D::NotPrepared { aux0: 3 });
            let mut failed = unattended_installing.clone();
            failed
                .fail(Failure::new(FailureCode::HostStop, ""), 3)
                .unwrap();
            assert_eq!(go(&failed), D::NotPrepared { aux0: 5 });
            let mut completed = manual_installing.clone();
            completed.complete_by_user(3).unwrap();
            assert_eq!(go(&completed), installed(true, boot_media));
            // `prepared`: the same decision the runner's `run` takes (it refuses a target that
            // is no longer pristine, and one it cannot look at).
            for prepared in [manual(), unattended()] {
                assert_eq!(
                    go(&prepared),
                    match pristine {
                        Some(true) => D::Install { resume: false },
                        Some(false) => D::NotPrepared { aux0: 2 },
                        None => D::TargetUnknown,
                    }
                );
            }
        }
    }
}

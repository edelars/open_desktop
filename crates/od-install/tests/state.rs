//! `install/state.json`.

mod common;

use common::{NONCE, OTHER_NONCE, TempDir, nonce};
use od_install::state::{
    CompletionSource, Edition, Failure, FailureCode, InstallPhase, InstallState, IsoIdentity,
    STATE_SCHEMA_VERSION, StateError, TargetDiscard,
};
use std::os::unix::fs::PermissionsExt;

fn iso() -> IsoIdentity {
    IsoIdentity {
        sha256: "ab".repeat(32),
        size_bytes: 5_368_709_120,
    }
}

fn edition() -> Edition {
    Edition {
        index: 6,
        name: "Windows 11 Pro".to_owned(),
    }
}

fn prepared() -> InstallState {
    InstallState::prepared(nonce(NONCE), iso(), edition(), 1_000).unwrap()
}

fn json(state: &InstallState) -> serde_json::Value {
    serde_json::from_slice(&state.to_json().unwrap()).unwrap()
}

fn failed() -> InstallState {
    let mut state = prepared();
    state.begin_attempt(2).unwrap();
    state
        .fail(
            Failure::new(FailureCode::StopNotShutdown, "Setup stopped"),
            3,
        )
        .unwrap();
    state
}

#[test]
fn state_survives_a_round_trip_through_a_file() {
    let dir = TempDir::new("state");
    let path = dir.join("state.json");
    let mut state = prepared();
    state.write(&path).unwrap();
    assert_eq!(InstallState::read(&path).unwrap(), state);

    state.begin_attempt(1_001).unwrap();
    state.record_restart(1_002).unwrap();
    state.write(&path).unwrap();
    let read = InstallState::read(&path).unwrap();
    assert_eq!(read, state);
    assert_eq!(
        (read.attempt, read.restarts, read.updated_at),
        (1, 1, 1_002)
    );

    state
        .complete(CompletionSource::PayloadMarker, 1_003)
        .unwrap();
    state.write(&path).unwrap();
    assert_eq!(InstallState::read(&path).unwrap(), state);
    let value = json(&state);
    assert_eq!(value["completion"]["source"], "payload_marker");
    assert!(value.get("failure").is_none());

    // The replaced file is private and leaves no temporary file.
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["state.json"]);

    let failed = failed();
    failed.write(&path).unwrap();
    assert_eq!(InstallState::read(&path).unwrap(), failed);
    let value = json(&failed);
    assert_eq!(value["failure"]["code"], "stop_not_shutdown");
    assert_eq!(value["mode"], "unattended");
    assert!(value.get("completion").is_none());
}

#[test]
fn the_schema_has_exactly_the_documented_keys() {
    let mut keys: Vec<_> = json(&prepared())
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "attempt",
            "edition",
            "iso",
            "mode",
            "nonce",
            "phase",
            "restarts",
            "schema_version",
            "updated_at"
        ]
    );
    let value = json(&prepared());
    assert_eq!(value["attempt"], 1);
    assert_eq!(value["iso"]["size_bytes"], 5_368_709_120u64);
    assert_eq!(value["edition"]["index"], 6);
    assert_eq!(value["phase"], "prepared");
}

#[test]
fn the_phases_follow_the_state_machine_and_there_is_no_retry() {
    let mut state = prepared();
    assert_eq!(state.phase, InstallPhase::Prepared);
    let refused = |result: Result<(), StateError>| {
        assert!(matches!(result, Err(StateError::InvalidTransition { .. })));
    };
    refused(state.complete(CompletionSource::PayloadMarker, 1));
    refused(state.fail(Failure::new(FailureCode::HostStop, ""), 1));
    refused(state.record_restart(1));

    state.begin_attempt(2).unwrap();
    assert_eq!(state.phase, InstallPhase::Installing);
    // Not twice, and not as a retry of a process that died.
    refused(state.begin_attempt(3));
    state.record_restart(4).unwrap();
    state
        .fail(Failure::new(FailureCode::HostStop, "stopped"), 5)
        .unwrap();
    assert_eq!(state.phase, InstallPhase::Failed);
    refused(state.begin_attempt(6));
    refused(state.record_restart(6));
    refused(state.complete(CompletionSource::PayloadMarker, 6));
    assert_eq!(state.updated_at, 5, "a refused transition changes nothing");

    let mut done = prepared();
    done.begin_attempt(2).unwrap();
    done.complete(CompletionSource::Com1Marker, 3).unwrap();
    assert!(done.completion.unwrap().is_test_source());
    refused(done.begin_attempt(4));
    refused(done.fail(Failure::new(FailureCode::HostStop, ""), 4));
    assert_eq!(done.restarts, 0);
}

#[test]
fn restarts_are_counted_within_the_attempt_and_capped() {
    let mut state = prepared();
    state.begin_attempt(2).unwrap();
    for _ in 0..32 {
        state.record_restart(3).unwrap();
    }
    assert!(matches!(
        state.record_restart(4),
        Err(StateError::Field("restarts"))
    ));
    assert_eq!(state.restarts, 32);
    state
        .fail(Failure::new(FailureCode::BudgetExhausted, ""), 5)
        .unwrap();

    // The next attempt starts again from zero.
    let next = state
        .next_attempt(
            nonce(OTHER_NONCE),
            iso(),
            edition(),
            Some(TargetDiscard::Confirmed),
            6,
        )
        .unwrap();
    assert_eq!((next.attempt, next.restarts), (2, 0));
}

#[test]
fn a_new_attempt_is_a_new_preparation_and_only_after_a_failure() {
    let state = failed();
    let next = state
        .next_attempt(
            nonce(OTHER_NONCE),
            iso(),
            edition(),
            Some(TargetDiscard::Confirmed),
            10,
        )
        .unwrap();
    assert_eq!(next.phase, InstallPhase::Prepared);
    assert_eq!(next.attempt, state.attempt + 1);
    assert_eq!(next.nonce, Some(nonce(OTHER_NONCE)));
    assert_ne!(next.nonce, state.nonce);
    assert!(next.failure.is_none() && next.completion.is_none());
    assert_eq!(next.updated_at, 10);
    // The old state is untouched (a pure function).
    assert_eq!(state.phase, InstallPhase::Failed);

    // A preparation that was never started may be redone; nothing else may.
    assert_eq!(
        prepared()
            .next_attempt(nonce(OTHER_NONCE), iso(), edition(), None, 1)
            .unwrap()
            .attempt,
        2
    );
    let mut installing = prepared();
    installing.begin_attempt(2).unwrap();
    let mut completed = installing.clone();
    completed
        .complete(CompletionSource::PayloadMarker, 3)
        .unwrap();
    for from in [&installing, &completed] {
        assert!(matches!(
            from.next_attempt(
                nonce(OTHER_NONCE),
                iso(),
                edition(),
                Some(TargetDiscard::Confirmed),
                4
            ),
            Err(StateError::InvalidTransition { .. })
        ));
    }

    // The attempt counter cannot wrap.
    let mut last = failed();
    last.attempt = u32::MAX;
    assert!(matches!(
        last.next_attempt(
            nonce(OTHER_NONCE),
            iso(),
            edition(),
            Some(TargetDiscard::Confirmed),
            4
        ),
        Err(StateError::Field("attempt"))
    ));
}

#[test]
fn installing_without_a_lock_holder_reads_as_a_failed_runner() {
    let mut running = prepared();
    running.begin_attempt(2).unwrap();
    // Somebody holds the lock: it is still running.
    assert_eq!(running.clone().resolved_for_reader(false, 9), running);
    let gone = running.clone().resolved_for_reader(true, 9);
    assert_eq!(gone.phase, InstallPhase::Failed);
    assert_eq!(
        gone.failure.as_ref().unwrap().code,
        FailureCode::RunnerExited
    );
    assert_eq!(gone.updated_at, 9);
    assert!(gone.validate().is_ok());
    // It can be written and read back, and it has a next attempt.
    let dir = TempDir::new("state-gone");
    gone.write(&dir.join("state.json")).unwrap();
    assert_eq!(InstallState::read(&dir.join("state.json")).unwrap(), gone);
    assert!(
        gone.next_attempt(
            nonce(OTHER_NONCE),
            iso(),
            edition(),
            Some(TargetDiscard::Confirmed),
            10
        )
        .is_ok()
    );

    // Nothing else changes with a free lock.
    for state in [prepared(), failed()] {
        assert_eq!(state.clone().resolved_for_reader(true, 9), state);
    }
    let mut done = prepared();
    done.begin_attempt(2).unwrap();
    done.complete(CompletionSource::PayloadMarker, 3).unwrap();
    assert_eq!(done.clone().resolved_for_reader(true, 9), done);
}

#[test]
fn states_that_break_the_invariants_are_never_written_or_built() {
    let dir = TempDir::new("state-invalid");
    let path = dir.join("state.json");
    let write = |state: &InstallState| state.write(&path);

    let mut state = prepared();
    state.iso.sha256 = "x".to_owned();
    assert!(matches!(
        write(&state),
        Err(StateError::Field("iso.sha256"))
    ));
    assert!(state.to_json().is_err());

    let mut state = prepared();
    state.edition.as_mut().unwrap().name = "x".repeat(257);
    assert!(matches!(
        write(&state),
        Err(StateError::Field("edition.name"))
    ));
    state.edition.as_mut().unwrap().name = "a\u{7}b".to_owned();
    assert!(matches!(
        write(&state),
        Err(StateError::Field("edition.name"))
    ));

    let mut state = prepared();
    state.attempt = 0;
    assert!(matches!(write(&state), Err(StateError::Field("attempt"))));
    let mut state = prepared();
    state.edition.as_mut().unwrap().index = 0;
    assert!(matches!(
        write(&state),
        Err(StateError::Field("edition.index"))
    ));
    let mut state = prepared();
    state.restarts = 1; // `prepared` has none
    assert!(matches!(write(&state), Err(StateError::Field("restarts"))));
    let mut state = prepared();
    state.completion = Some(CompletionSource::PayloadMarker);
    assert!(matches!(
        write(&state),
        Err(StateError::Field("completion"))
    ));
    let mut state = failed();
    state.failure = None;
    assert!(matches!(write(&state), Err(StateError::Field("failure"))));
    let mut state = failed();
    state.failure = Some(Failure::new(FailureCode::HostStop, &"m".repeat(513)));
    assert!(matches!(
        write(&state),
        Err(StateError::Field("failure.message"))
    ));
    state.failure = Some(Failure::new(FailureCode::HostStop, "line\nbreak"));
    assert!(matches!(
        write(&state),
        Err(StateError::Field("failure.message"))
    ));
    assert!(!path.exists(), "nothing was written");

    // The constructor checks too.
    let mut bad = iso();
    bad.sha256.clear();
    assert!(InstallState::prepared(nonce(NONCE), bad, edition(), 1).is_err());
    let mut running = prepared();
    running.begin_attempt(2).unwrap();
    assert!(
        running
            .fail(Failure::new(FailureCode::HostStop, "a\nb"), 3)
            .is_err_and(|e| matches!(e, StateError::Field("failure.message")))
    );
    assert_eq!(
        running.phase,
        InstallPhase::Installing,
        "a refused failure changes nothing"
    );
}

#[test]
fn an_unknown_version_is_refused_before_anything_else() {
    let mut value = json(&prepared());
    assert_eq!(value["schema_version"], STATE_SCHEMA_VERSION);
    value["schema_version"] = 3.into();
    // Even with a shape the reader does not know.
    value["something_new"] = true.into();
    let bytes = serde_json::to_vec(&value).unwrap();
    assert!(matches!(
        InstallState::from_json(&bytes),
        Err(StateError::UnsupportedVersion(3))
    ));
    assert!(matches!(
        InstallState::from_json(b"{}"),
        Err(StateError::Field("schema_version"))
    ));
    assert!(matches!(
        InstallState::from_json(b"not json"),
        Err(StateError::Json)
    ));
    assert!(matches!(
        InstallState::from_json(b"[]"),
        Err(StateError::Field(_))
    ));
}

#[test]
fn malformed_fields_are_refused() {
    let good = json(&prepared());
    let broken = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut value = good.clone();
        change(&mut value);
        InstallState::from_json(&serde_json::to_vec(&value).unwrap()).err()
    };
    assert!(matches!(
        broken(&|v| v["phase"] = "running".into()),
        Some(StateError::Field("phase"))
    ));
    assert!(matches!(
        broken(&|v| v["phase"] = "interrupted".into()),
        Some(StateError::Field("phase"))
    ));
    assert!(matches!(
        broken(&|v| v["nonce"] = "ABC".into()),
        Some(StateError::Field("nonce"))
    ));
    assert!(matches!(
        broken(&|v| v["iso"]["sha256"] = "00".into()),
        Some(StateError::Field("iso.sha256"))
    ));
    for bad in [serde_json::json!(-1), (1u64 << 40).into(), 0.into()] {
        assert!(matches!(
            broken(&|v| v["attempt"] = bad.clone()),
            Some(StateError::Field("attempt"))
        ));
    }
    assert!(matches!(
        broken(&|v| v["edition"]["name"] = "a\nb".into()),
        Some(StateError::Field("edition.name"))
    ));
    assert!(matches!(
        broken(&|v| v["edition"]["name"] = "x".repeat(300).into()),
        Some(StateError::Field("edition.name"))
    ));
    assert!(matches!(
        broken(&|v| v["restarts"] = 33.into()),
        Some(StateError::Field("restarts"))
    ));
    // Unknown keys at any level are refused, not kept.
    assert!(matches!(
        broken(&|v| v["extra"] = 1.into()),
        Some(StateError::Field("(root)"))
    ));
    assert!(matches!(
        broken(&|v| v["iso"]["extra"] = 1.into()),
        Some(StateError::Field("iso"))
    ));
    // The keys of the earlier draft schema are unknown now.
    assert!(matches!(
        broken(&|v| v["attempts"] = 1.into()),
        Some(StateError::Field("(root)"))
    ));
    assert!(matches!(
        broken(&|v| {
            v.as_object_mut().unwrap().remove("restarts");
        }),
        Some(StateError::Field("restarts"))
    ));
    // `completion` and `failure` belong to their phases only.
    assert!(matches!(
        broken(&|v| v["completion"] = serde_json::json!({"source": "payload_marker"})),
        Some(StateError::Field("completion"))
    ));
    assert!(matches!(
        broken(&|v| v["failure"] = serde_json::json!({"code": "host_stop", "message": ""})),
        Some(StateError::Field("failure"))
    ));
    let mut done = prepared();
    done.begin_attempt(2).unwrap();
    done.complete(CompletionSource::PayloadMarker, 3).unwrap();
    let mut value = json(&done);
    value["completion"]["source"] = "disk".into();
    assert!(matches!(
        InstallState::from_json(&serde_json::to_vec(&value).unwrap()),
        Err(StateError::Field("completion.source"))
    ));
    value["completion"] = serde_json::json!({"source": "com1_marker", "build": 1});
    assert!(matches!(
        InstallState::from_json(&serde_json::to_vec(&value).unwrap()),
        Err(StateError::Field("completion"))
    ));
    value["completion"] = serde_json::Value::Null;
    assert!(InstallState::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn the_file_has_no_secrets_and_no_guest_user() {
    let text = String::from_utf8(prepared().to_json().unwrap()).unwrap();
    for word in ["password", "user", "key"] {
        assert!(!text.to_lowercase().contains(word), "{word}");
    }
    assert!(text.ends_with('\n'));
}

#[test]
fn a_huge_or_missing_file_is_an_error_not_a_panic() {
    let dir = TempDir::new("statebig");
    assert!(matches!(
        InstallState::read(&dir.join("none.json")),
        Err(StateError::Io(_))
    ));
    let big = dir.join("big.json");
    std::fs::write(&big, vec![b' '; 70_000]).unwrap();
    assert!(matches!(
        InstallState::read(&big),
        Err(StateError::Field(_))
    ));
}

#[test]
fn a_fifo_a_link_or_a_directory_is_not_opened_as_a_state_file() {
    use std::process::Command;
    let dir = TempDir::new("statefifo");
    // A FIFO with no writer: opening it for reading would wait forever.
    let fifo = dir.join("state.json");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    // The read returns at once (the test would hang otherwise).
    assert!(matches!(
        InstallState::read(&fifo),
        Err(StateError::Field("(not a regular file)"))
    ));
    // A link to a good file is not followed, a directory is no file.
    let good = dir.join("good.json");
    prepared().write(&good).unwrap();
    let link = dir.join("link.json");
    std::os::unix::fs::symlink(&good, &link).unwrap();
    assert!(matches!(
        InstallState::read(&link),
        Err(StateError::Field("(not a regular file)"))
    ));
    assert!(InstallState::read(&dir.join("")).is_err());
    assert!(InstallState::read(&good).is_ok());
}

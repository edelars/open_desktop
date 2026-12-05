//! The shared `state.json` fixtures (`protocols/control/fixtures/install_state/`):
//! every `valid-*.json` must be read, every `invalid-*.json` refused. The Swift
//! reader of the app has the same test over the same files.

use od_install::state::{InstallMode, InstallPhase, InstallState};
use std::fs;
use std::path::PathBuf;

fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocols/control/fixtures/install_state")
}

fn names() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_directory_has_only_the_agreed_names() {
    let names = names();
    for name in &names {
        assert!(
            name == "README.md"
                || (name.ends_with(".json")
                    && (name.starts_with("valid-") || name.starts_with("invalid-"))),
            "{name}"
        );
    }
    let valid = names.iter().filter(|n| n.starts_with("valid-")).count();
    let invalid = names.iter().filter(|n| n.starts_with("invalid-")).count();
    assert!(
        valid >= 20 && invalid >= 40,
        "{valid} valid, {invalid} invalid"
    );
}

#[test]
fn every_valid_fixture_is_read_and_survives_a_round_trip() {
    for name in names().into_iter().filter(|n| n.starts_with("valid-")) {
        let path = directory().join(&name);
        let state = InstallState::read(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        // What was written is what is read, and the writer's output is itself valid.
        let again = InstallState::from_json(&state.to_json().unwrap())
            .unwrap_or_else(|error| panic!("{name} again: {error}"));
        assert_eq!(state, again, "{name}");
        // The name says what the file is: the fixtures must not drift from it.
        if name.starts_with("valid-v1-") {
            assert_eq!(state.mode, InstallMode::Unattended, "{name}");
        }
        if name.contains("-manual-") {
            assert_eq!(state.mode, InstallMode::Manual, "{name}");
        }
        for (word, phase) in [
            ("prepared", InstallPhase::Prepared),
            ("installing", InstallPhase::Installing),
            ("completed", InstallPhase::Completed),
            ("failed", InstallPhase::Failed),
        ] {
            if name.contains(&format!("-{word}")) {
                assert_eq!(state.phase, phase, "{name}");
            }
        }
    }
}

#[test]
fn every_invalid_fixture_is_refused() {
    for name in names().into_iter().filter(|n| n.starts_with("invalid-")) {
        let path = directory().join(&name);
        assert!(InstallState::read(&path).is_err(), "{name} was accepted");
    }
}

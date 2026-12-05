//! Marker parsing and the completion detectors.

mod common;

use common::{NONCE, OTHER_NONCE, TempDir, nonce, open_checked, payload_like_disk};
use od_install::markers::{
    Completion, DetectError, Evidence, MarkerError, Phase, Status, Verdict, com1_verdict,
    completion, markers_file_verdict, parse_marker_line, payload_disk_verdict,
    payload_image_verdict, verify_markers,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const BUILD: &str = "26100.1234";

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn build_hash() -> String {
    hex(Sha256::digest(BUILD.as_bytes()))
}

fn line(phase: &str, status: &str, value: &str, nonce: &str) -> String {
    format!("OD8 {nonce} {phase} {status} {value}\n")
}

fn first(nonce: &str) -> String {
    line("firstlogon", "ok", &build_hash(), nonce)
}

/// The two markers of a finished installation, as the guest writes them.
fn finished(nonce: &str) -> String {
    let ok = first(nonce);
    let hash = hex(Sha256::digest(ok.as_bytes()));
    format!("{ok}{}", line("shutdown", "ok", &hash, nonce))
}

fn phase(name: &str) -> Phase {
    Phase::parse(name).unwrap()
}

#[test]
fn rust_and_python_agree_on_every_reference_case() {
    let text = std::fs::read_to_string(format!(
        "{}/tests/data/marker_cases.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(cases.len() >= 30);
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let data: Vec<u8> = case["data_hex"]
            .as_str()
            .unwrap()
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        let required: Vec<Phase> = case["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| phase(p.as_str().unwrap()))
            .collect();
        let expected: Vec<&str> = case["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap())
            .collect();
        let actual: Vec<String> = verify_markers(
            &data,
            &nonce(case["nonce"].as_str().unwrap()),
            Some(case["build_hash"].as_str().unwrap()),
            &required,
        )
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(actual, expected, "case {name}");
    }
}

#[test]
fn a_line_is_a_marker_only_when_every_field_matches() {
    let good = format!("OD8 {NONCE} firstlogon ok {}", build_hash());
    let marker = parse_marker_line(good.as_bytes()).unwrap();
    assert_eq!(marker.phase, Phase::FirstLogon);
    assert_eq!(marker.status, Status::Ok);
    assert_eq!(marker.nonce, NONCE);
    assert_eq!(
        parse_marker_line(format!("OD8 {NONCE} app:x1 fail {}", build_hash()).as_bytes())
            .unwrap()
            .phase,
        Phase::App("x1".to_owned())
    );
    for bad in [
        String::new(),
        good.replace("OD8", "OD9"),
        format!("{good} "),
        format!("{good} extra"),
        good.replace(" ok ", " maybe "),
        good.replace(NONCE, &NONCE[1..]),
        good.to_uppercase(),
        format!("OD8 {NONCE} firstlogon ok {}", &build_hash()[1..]),
    ] {
        assert!(parse_marker_line(bad.as_bytes()).is_none(), "{bad:?}");
    }
}

#[test]
fn without_a_known_build_the_hash_of_firstlogon_is_not_judged() {
    let data = line("firstlogon", "ok", &"f".repeat(64), NONCE);
    let errors = verify_markers(data.as_bytes(), &nonce(NONCE), None, &[Phase::FirstLogon]);
    assert!(errors.is_empty());
    let errors = verify_markers(
        data.as_bytes(),
        &nonce(NONCE),
        Some(&build_hash()),
        &[Phase::FirstLogon],
    );
    assert_eq!(errors, [MarkerError::InvalidHash(Phase::FirstLogon)]);
}

#[test]
fn markers_file_verdicts() {
    let n = nonce(NONCE);
    let ok = first(NONCE);
    let both = finished(NONCE);

    assert_eq!(markers_file_verdict(b"", &n, None), Verdict::Pending);
    assert_eq!(
        markers_file_verdict(both.as_bytes(), &n, Some(&build_hash())),
        Verdict::Completed
    );
    assert_eq!(
        markers_file_verdict(both.as_bytes(), &n, None),
        Verdict::Completed
    );
    // A run cut off between the two markers is not finished: `firstlogon`
    // alone was enough before, and no longer is.
    assert_eq!(
        markers_file_verdict(ok.as_bytes(), &n, None),
        Verdict::Rejected(vec![
            MarkerError::PhaseOrder,
            MarkerError::PhaseNotOk(Phase::Shutdown)
        ])
    );
    // `shutdown` without `firstlogon`.
    let hash = hex(Sha256::digest(b""));
    assert!(matches!(
        markers_file_verdict(line("shutdown", "ok", &hash, NONCE).as_bytes(), &n, None),
        Verdict::Rejected(_)
    ));
    // The other order is out of order.
    let hash = hex(Sha256::digest(b""));
    let reversed = format!("{}{ok}", line("shutdown", "ok", &hash, NONCE));
    assert!(matches!(
        markers_file_verdict(reversed.as_bytes(), &n, None),
        Verdict::Rejected(errors) if errors.contains(&MarkerError::PhaseOrder)
    ));
    // Another run's marker on this disk is a finding, not "nothing yet".
    assert_eq!(
        markers_file_verdict(first(OTHER_NONCE).as_bytes(), &n, None),
        Verdict::Rejected(vec![
            MarkerError::ForeignNonce,
            MarkerError::PhaseOrder,
            MarkerError::PhaseNotOk(Phase::FirstLogon),
            MarkerError::PhaseNotOk(Phase::Shutdown)
        ])
    );
    // A cut-off marker.
    assert!(matches!(
        markers_file_verdict(both.trim_end().as_bytes(), &n, None),
        Verdict::Rejected(_)
    ));
    // Twice is not once.
    assert!(matches!(
        markers_file_verdict(format!("{ok}{ok}").as_bytes(), &n, None),
        Verdict::Rejected(errors) if errors.contains(&MarkerError::PhaseOrder)
    ));
    assert!(matches!(
        markers_file_verdict(format!("{both}{ok}").as_bytes(), &n, None),
        Verdict::Rejected(_)
    ));
    // A failed first logon.
    assert!(matches!(
        markers_file_verdict(
            line("firstlogon", "fail", &"0".repeat(64), NONCE).as_bytes(),
            &n,
            None
        ),
        Verdict::Rejected(_)
    ));
    // A shutdown line that does not hash the bytes before it.
    assert!(matches!(
        markers_file_verdict(
            format!("{ok}{}", line("shutdown", "ok", &"0".repeat(64), NONCE)).as_bytes(),
            &n,
            None
        ),
        Verdict::Rejected(errors) if errors.contains(&MarkerError::InvalidHash(Phase::Shutdown))
    ));
    // A wrong build hash is a finding when the build is known.
    assert!(matches!(
        markers_file_verdict(both.as_bytes(), &n, Some(&"1".repeat(64))),
        Verdict::Rejected(errors) if errors == [MarkerError::InvalidHash(Phase::FirstLogon)]
    ));
}

#[test]
fn pending_means_no_marker_of_ours_of_any_phase() {
    let n = nonce(NONCE);
    assert_eq!(markers_file_verdict(b"", &n, None), Verdict::Pending);
    // A marker of ours, of any phase, is already something: `boot ok`
    // without the installation's markers is rejected, not pending.
    let boot = line("boot", "ok", &build_hash(), NONCE);
    assert!(matches!(
        markers_file_verdict(boot.as_bytes(), &n, None),
        Verdict::Rejected(_)
    ));
    let app = line("app:calc", "ok", &"0".repeat(64), NONCE);
    assert!(matches!(
        markers_file_verdict(app.as_bytes(), &n, None),
        Verdict::Rejected(_)
    ));
    // Text that is no marker at all is malformed, never pending.
    assert!(matches!(
        markers_file_verdict(b"garbage\n", &n, None),
        Verdict::Rejected(_)
    ));
}

#[test]
fn com1_verdicts_ignore_noise_and_other_runs() {
    let n = nonce(NONCE);
    let both = finished(NONCE);
    let noisy = format!("boot banner\r\nOD-FW STOP code=0x01\r\n{both}more text\n");
    assert_eq!(com1_verdict(noisy.as_bytes(), &n, None), Verdict::Completed);
    assert_eq!(
        com1_verdict(noisy.trim_end().as_bytes(), &n, None),
        Verdict::Completed
    );
    assert_eq!(com1_verdict(b"", &n, None), Verdict::Pending);
    assert_eq!(com1_verdict(b"only noise\n", &n, None), Verdict::Pending);
    assert_eq!(
        com1_verdict(finished(OTHER_NONCE).as_bytes(), &n, None),
        Verdict::Pending
    );
    // A cut-off marker line is not a marker: the shutdown line is missing.
    assert_eq!(
        com1_verdict(&both.as_bytes()[..both.len() - 10], &n, None),
        Verdict::Rejected(vec![
            MarkerError::PhaseOrder,
            MarkerError::PhaseNotOk(Phase::Shutdown)
        ])
    );
    // `firstlogon` alone is not completion on COM1 either.
    assert!(matches!(
        com1_verdict(first(NONCE).as_bytes(), &n, None),
        Verdict::Rejected(errors) if errors.contains(&MarkerError::PhaseNotOk(Phase::Shutdown))
    ));
    assert!(matches!(
        com1_verdict(format!("{}{both}", first(NONCE)).as_bytes(), &n, None),
        Verdict::Rejected(errors) if errors.contains(&MarkerError::PhaseOrder)
    ));
    assert_eq!(
        com1_verdict(
            format!("{both}{}", line("boot", "fail", &"0".repeat(64), NONCE)).as_bytes(),
            &n,
            None
        ),
        Verdict::Rejected(vec![MarkerError::GuestReportedFailure])
    );
    assert_eq!(
        com1_verdict(both.as_bytes(), &n, Some(&"1".repeat(64))),
        Verdict::Rejected(vec![MarkerError::InvalidHash(Phase::FirstLogon)])
    );
    assert_eq!(
        com1_verdict(both.as_bytes(), &n, Some(&build_hash())),
        Verdict::Completed
    );
    // A shutdown line whose hash is not that of the lines before it.
    let wrong = format!(
        "{}{}",
        first(NONCE),
        line("shutdown", "ok", &"0".repeat(64), NONCE)
    );
    assert!(matches!(
        com1_verdict(wrong.as_bytes(), &n, None),
        Verdict::Rejected(errors) if errors.contains(&MarkerError::InvalidHash(Phase::Shutdown))
    ));
}

#[test]
fn com1_lines_lose_every_trailing_carriage_return() {
    let n = nonce(NONCE);
    let ok = first(NONCE);
    let hash = hex(Sha256::digest(ok.as_bytes()));
    let shutdown = line("shutdown", "ok", &hash, NONCE);
    // A serial console that turns every `\n` into `\r\r\n`.
    let crcrlf = format!("{}\r\r\n{}\r\r\n", ok.trim_end(), shutdown.trim_end());
    assert_eq!(
        com1_verdict(crcrlf.as_bytes(), &n, None),
        Verdict::Completed
    );
    let crlf = format!("{}\r\n{}\r\n", ok.trim_end(), shutdown.trim_end());
    assert_eq!(com1_verdict(crlf.as_bytes(), &n, None), Verdict::Completed);
    // A `\r` inside the line is not trailing: not a marker.
    let inside = format!("OD8 {NONCE} firstlogon ok\r {}\n", build_hash());
    assert_eq!(com1_verdict(inside.as_bytes(), &n, None), Verdict::Pending);
}

#[test]
fn payload_disk_detector_reads_the_markers_through_gpt_and_fat() {
    let dir = TempDir::new("detect");
    let n = nonce(NONCE);
    let both = finished(NONCE);

    let pending = dir.join("pending.raw");
    payload_like_disk(&pending, NONCE, b"");
    assert_eq!(
        payload_image_verdict(&pending, &n, None).unwrap(),
        Verdict::Pending
    );

    let done = dir.join("done.raw");
    payload_like_disk(&done, NONCE, both.as_bytes());
    assert_eq!(
        payload_image_verdict(&done, &n, None).unwrap(),
        Verdict::Completed
    );
    let (source, length) = open_checked(&done);
    assert_eq!(
        payload_disk_verdict(&source, length, &n, Some(&build_hash())).unwrap(),
        Verdict::Completed
    );

    // Interrupted between the two markers.
    let half = dir.join("half.raw");
    payload_like_disk(&half, NONCE, first(NONCE).as_bytes());
    assert!(matches!(
        payload_image_verdict(&half, &n, None).unwrap(),
        Verdict::Rejected(_)
    ));

    // The disk of another run: its nonce.txt differs, so the verdict is an error.
    let stale = dir.join("stale.raw");
    payload_like_disk(&stale, OTHER_NONCE, finished(OTHER_NONCE).as_bytes());
    assert!(matches!(
        payload_image_verdict(&stale, &n, None),
        Err(DetectError::DiskNonceMismatch)
    ));

    // Markers of a foreign nonce on this run's disk are rejected.
    let foreign = dir.join("foreign.raw");
    payload_like_disk(&foreign, NONCE, finished(OTHER_NONCE).as_bytes());
    assert!(matches!(
        payload_image_verdict(&foreign, &n, None).unwrap(),
        Verdict::Rejected(_)
    ));

    // Not a payload disk at all, and not a regular file.
    let junk = dir.join("junk.raw");
    std::fs::write(&junk, vec![0u8; 4096]).unwrap();
    assert!(payload_image_verdict(&junk, &n, None).is_err());
    assert!(matches!(
        payload_image_verdict(dir.path(), &n, None),
        Err(DetectError::Io(_))
    ));
}

#[test]
fn completion_needs_one_detector_and_no_rejection() {
    let rejected = Verdict::Rejected(vec![MarkerError::ForeignNonce]);
    let done = Verdict::Completed;
    assert_eq!(
        completion(Some(&done), None, false),
        Completion::Completed(Evidence::PayloadDisk)
    );
    assert_eq!(
        completion(None, Some(&done), true),
        Completion::Completed(Evidence::Com1)
    );
    assert_eq!(
        completion(Some(&Verdict::Pending), Some(&done), true),
        Completion::Completed(Evidence::Com1)
    );
    assert_eq!(
        completion(Some(&done), Some(&done), true),
        Completion::Completed(Evidence::PayloadDisk)
    );
    assert_eq!(
        completion(Some(&Verdict::Pending), Some(&Verdict::Pending), true),
        Completion::NotYet
    );
    assert_eq!(completion(None, None, true), Completion::NotYet);
    assert_eq!(
        completion(Some(&done), Some(&rejected), true),
        Completion::Rejected(vec![MarkerError::ForeignNonce])
    );
}

#[test]
fn com1_counts_only_when_the_caller_switches_it_on() {
    let rejected = Verdict::Rejected(vec![MarkerError::ForeignNonce]);
    // Off: a COM1 completion is nothing, whatever the payload disk says.
    assert_eq!(
        completion(None, Some(&Verdict::Completed), false),
        Completion::NotYet
    );
    assert_eq!(
        completion(Some(&Verdict::Pending), Some(&Verdict::Completed), false),
        Completion::NotYet
    );
    // Off: not even its rejection decides anything.
    assert_eq!(
        completion(Some(&Verdict::Completed), Some(&rejected), false),
        Completion::Completed(Evidence::PayloadDisk)
    );
    // On: it completes, and says it was the fixture's evidence.
    let on = completion(None, Some(&Verdict::Completed), true);
    assert_eq!(on, Completion::Completed(Evidence::Com1));
    assert!(Evidence::Com1.is_test_source());
    assert!(!Evidence::PayloadDisk.is_test_source());
    assert_eq!(
        od_install::CompletionSource::from(Evidence::Com1),
        od_install::CompletionSource::Com1Marker
    );
    assert_eq!(
        od_install::CompletionSource::from(Evidence::PayloadDisk),
        od_install::CompletionSource::PayloadMarker
    );
}

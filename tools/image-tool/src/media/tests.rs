//! Publication with an observer: progress, cancel, and what is left behind.

use super::*;
use od_storage::testing::memory::MemoryStorage;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "od-image-tool-media-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("temporary directory");
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.0)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> (InstallMedia, CheckedStorage<MemoryStorage>) {
    let bytes = vec![0x42; 3 << 20];
    let source = CheckedStorage::new(MemoryStorage::new_read_only(&bytes)).unwrap();
    let files = [AddedFile {
        path: "data.bin",
        source_offset: 0,
        length: bytes.len() as u64,
    }];
    let plan = InstallMedia::payload_disk(&source, "DATA", 1 << 20, &files).unwrap();
    (plan, source)
}

#[allow(clippy::type_complexity)]
fn publish(
    dir: &Dir,
    cancel_at: Option<u64>,
    discard_failed: bool,
    fail_before_publish: bool,
) -> (Result<Written, Refusal>, Vec<WriteProgress>) {
    let (plan, source) = fixture();
    let mut reports = Vec::new();
    let result = write_and_publish_observed(
        &plan,
        &source,
        &dir.0.join("out.raw"),
        7,
        false,
        |_| {
            if fail_before_publish {
                Err(Refusal::new(Outcome::Io, "before_publish"))
            } else {
                Ok(())
            }
        },
        &mut |report| {
            reports.push(report);
            if cancel_at.is_some_and(|at| report.done >= at) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        },
        discard_failed,
    );
    (result, reports)
}

#[test]
fn a_finished_write_is_published_and_reports_progress() {
    let dir = Dir::new();
    let (result, reports) = publish(&dir, None, true, false);
    assert!(result.is_ok(), "publication failed");
    assert_eq!(dir.names(), ["out.raw"]);
    let (plan, _) = fixture();
    assert_eq!(
        std::fs::metadata(dir.0.join("out.raw")).unwrap().len(),
        plan.disk_bytes()
    );
    assert!(reports.len() >= 8, "{}", reports.len());
}

#[test]
fn a_cancelled_write_leaves_no_file_when_asked_to_discard() {
    for at in [0, 1 << 20, 3 << 20] {
        let dir = Dir::new();
        let (result, _) = publish(&dir, Some(at), true, false);
        let refusal = result.err().expect("cancelled");
        assert_eq!(refusal.reason, "cancelled");
        assert!(!refusal.partial_left);
        assert!(dir.names().is_empty(), "{:?}", dir.names());
    }
}

#[test]
fn a_cancel_during_verification_leaves_no_file_either() {
    let dir = Dir::new();
    let (plan, source) = fixture();
    let mut verify_started = false;
    let result = write_and_publish_observed(
        &plan,
        &source,
        &dir.0.join("out.raw"),
        7,
        false,
        |_| Ok(()),
        &mut |report| {
            verify_started |= report.phase == od_storage::install_media::WritePhase::Verify;
            if verify_started && report.done > 0 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        },
        true,
    );
    assert_eq!(result.err().expect("cancelled").reason, "cancelled");
    assert!(dir.names().is_empty(), "{:?}", dir.names());
}

#[test]
fn a_failure_before_publication_is_discarded_only_when_asked() {
    let dir = Dir::new();
    let (result, _) = publish(&dir, None, true, true);
    let refusal = result.err().expect("refused");
    assert_eq!(refusal.reason, "before_publish");
    assert!(!refusal.partial_left);
    assert!(dir.names().is_empty());

    // The plain function keeps the partial file and says so.
    let dir = Dir::new();
    let (result, _) = publish(&dir, Some(1 << 20), false, false);
    let refusal = result.err().expect("cancelled");
    assert!(refusal.partial_left);
    assert_eq!(dir.names(), ["out.raw.partial"]);
}

#[test]
fn an_existing_target_is_never_replaced_and_the_partial_is_discarded() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("out.raw"), b"mine").unwrap();
    let (result, _) = publish(&dir, None, true, false);
    assert_eq!(result.err().expect("refused").reason, "target_exists");
    assert_eq!(std::fs::read(dir.0.join("out.raw")).unwrap(), b"mine");
    assert_eq!(dir.names(), ["out.raw"]);
}

#[test]
fn a_partial_name_taken_by_someone_else_is_not_touched() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("out.raw.partial"), b"theirs").unwrap();
    let (result, _) = publish(&dir, None, true, false);
    let refusal = result.err().expect("refused");
    assert_eq!(refusal.reason, "partial_exists");
    assert_eq!(
        std::fs::read(dir.0.join("out.raw.partial")).unwrap(),
        b"theirs"
    );
}

#[test]
fn a_partial_swapped_for_another_file_is_never_discarded_as_ours() {
    let dir = Dir::new();
    let (plan, source) = fixture();
    let partial = dir.0.join("out.raw.partial");
    let result = write_and_publish_observed(
        &plan,
        &source,
        &dir.0.join("out.raw"),
        7,
        false,
        |_| {
            // Somebody replaces our partial file after it was written.
            std::fs::remove_file(&partial).unwrap();
            std::fs::write(&partial, b"theirs").unwrap();
            Ok(())
        },
        &mut |_| ControlFlow::Continue(()),
        true,
    );
    let refusal = result.err().expect("refused");
    assert_eq!(refusal.reason, "partial_changed");
    // `discard_failed` removes only what this call created: the new file stays,
    // and the result says it is still there; no target was published.
    assert!(refusal.partial_left);
    assert_eq!(std::fs::read(&partial).unwrap(), b"theirs");
    assert_eq!(dir.names(), ["out.raw.partial"]);
}

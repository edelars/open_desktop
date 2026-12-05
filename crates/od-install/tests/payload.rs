//! The payload disk: contents read back through `od_storage::install_media::list_disk`.

mod common;

use common::{NONCE, TempDir, nonce, open_checked};
use od_install::guest_scripts::FIRSTLOGON_PS1;
use od_install::payload::{PayloadError, PayloadSpec, create_payload_disk, sha256_of_file};
use od_storage::install_media::list_disk;
use sha2::{Digest, Sha256};

/// GPT type Microsoft Basic Data, ebd0a0a2-b9e5-4433-87c0-68b6b72699c7, in on-disk byte order.
const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];

fn spec(nonce_text: &str) -> PayloadSpec {
    let mut spec = PayloadSpec::new(nonce(nonce_text)).unwrap();
    spec.disk_identity = 0x1234_5678_9abc_def0;
    spec
}

/// A small disk, for tests that do not look at the spare space.
fn small_spec(nonce_text: &str) -> PayloadSpec {
    PayloadSpec {
        spare_mib: 1,
        ..spec(nonce_text)
    }
}

#[test]
fn the_disk_holds_the_nonce_an_empty_marker_file_and_the_script() {
    let dir = TempDir::new("payload");
    let path = dir.join("payload.raw");
    let mut spec = spec(NONCE);
    spec.spare_mib = 8;
    let disk = create_payload_disk(&path, &spec).unwrap();

    let (source, length) = open_checked(&path);
    let listing = list_disk(&source, length).unwrap();
    assert_eq!(listing.label, "OD8PAYLOAD");
    assert_eq!(listing.partition_type, BASIC_DATA);
    assert_eq!(listing.directories, ["OD8"]);
    let mut files: Vec<(String, Vec<u8>)> = listing
        .files
        .iter()
        .map(|f| (f.path.clone(), f.read_to_vec(&source).unwrap()))
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            ("OD8/firstlogon.ps1".to_owned(), FIRSTLOGON_PS1.to_vec()),
            ("OD8/markers.txt".to_owned(), Vec::new()),
            ("OD8/nonce.txt".to_owned(), NONCE.as_bytes().to_vec()),
        ]
    );

    // The report is about the published file.
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(disk.size_bytes, bytes.len() as u64);
    assert_eq!(disk.sha256, hex(Sha256::digest(&bytes)));
    assert_eq!(
        sha256_of_file(&path).unwrap(),
        (disk.size_bytes, disk.sha256.clone())
    );
    assert!(disk.size_bytes < 32 * 1024 * 1024 * 1024);
    assert!(
        disk.size_bytes >= 8 * 1024 * 1024,
        "the spare space is part of the disk"
    );
    assert_eq!(disk.path, path);
}

#[test]
fn the_default_spare_space_is_the_one_of_the_s8_24_manifest() {
    assert_eq!(spec(NONCE).spare_mib, 64);
}

#[test]
fn the_same_inputs_make_the_same_disk_and_other_nonces_do_not() {
    let dir = TempDir::new("payload-det");
    let a = create_payload_disk(&dir.join("a.raw"), &small_spec(NONCE)).unwrap();
    let b = create_payload_disk(&dir.join("b.raw"), &small_spec(NONCE)).unwrap();
    assert_eq!(a.sha256, b.sha256);
    let c = create_payload_disk(
        &dir.join("c.raw"),
        &small_spec("ffffffffffffffffffffffffffffffff"),
    )
    .unwrap();
    assert_ne!(a.sha256, c.sha256);
}

#[test]
fn an_existing_file_is_never_replaced_and_no_partial_is_left() {
    let dir = TempDir::new("payload-exist");
    let path = dir.join("payload.raw");
    std::fs::write(&path, b"mine").unwrap();
    assert!(matches!(
        create_payload_disk(&path, &small_spec(NONCE)),
        Err(PayloadError::Io(_))
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"mine");
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["payload.raw"]);

    // A stale partial of an earlier crash is refused too, and left alone.
    let other = dir.join("other.raw");
    std::fs::write(dir.join("other.raw.partial"), b"old").unwrap();
    assert!(create_payload_disk(&other, &small_spec(NONCE)).is_err());
    assert!(!other.exists());
    assert_eq!(
        std::fs::read(dir.join("other.raw.partial")).unwrap(),
        b"old",
        "the partial of another run stays"
    );
}

#[test]
fn spare_space_is_validated() {
    let dir = TempDir::new("payload-spare");
    let mut s = small_spec(NONCE);
    s.spare_mib = 0;
    assert!(matches!(
        create_payload_disk(&dir.join("z.raw"), &s),
        Err(PayloadError::Size)
    ));
    s.spare_mib = u64::MAX;
    assert!(matches!(
        create_payload_disk(&dir.join("y.raw"), &s),
        Err(PayloadError::Size)
    ));
    s.spare_mib = 40 * 1024; // 40 GiB: a disk `od8prep.cmd` would take for the target
    assert!(create_payload_disk(&dir.join("x.raw"), &s).is_err());
    assert!(!dir.join("x.raw").exists() && !dir.join("x.raw.partial").exists());
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn the_payload_disk_is_private_and_hashed_through_the_descriptor_that_wrote_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("payload-mode");
    let path = dir.join("payload.raw");
    let disk = create_payload_disk(&path, &small_spec(NONCE)).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // The reported hash is that of the published file.
    assert_eq!(
        (disk.size_bytes, disk.sha256),
        sha256_of_file(&path).unwrap()
    );
    // A directory is no disk.
    assert!(sha256_of_file(dir.path()).is_err());
}

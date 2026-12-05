//! The NVRAM boundary: the crate writes what a source returns, whole or not at all.

mod common;

use common::TempDir;
use od_install::nvram::{NvramError, SecureBootNvramSource, secure_boot_defaults_nvram};
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;

struct Fixed(Vec<u8>);

impl SecureBootNvramSource for Fixed {
    fn secure_boot_defaults(&self) -> Result<Vec<u8>, String> {
        Ok(self.0.clone())
    }
}

#[test]
fn a_source_snapshot_becomes_a_new_file_with_its_hash() {
    let dir = TempDir::new("nvram");
    let out = dir.join("nvram.bin");
    let snapshot = b"ODNVBANK-fake-snapshot".to_vec();
    let file = secure_boot_defaults_nvram(&Fixed(snapshot.clone()), &out).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), snapshot);
    assert_eq!(file.size_bytes, snapshot.len() as u64);
    let expected: String = Sha256::digest(&snapshot)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(file.sha256, expected);
    // The variable store holds Secure Boot state: owner only.
    assert_eq!(
        std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_closure_is_a_source_and_its_failure_writes_nothing() {
    let dir = TempDir::new("nvram-fail");
    let out = dir.join("nvram.bin");
    let failing = || -> Result<Vec<u8>, String> { Err("no certificate".to_owned()) };
    assert!(matches!(
        secure_boot_defaults_nvram(&failing, &out),
        Err(NvramError::Source(reason)) if reason == "no certificate"
    ));
    assert!(matches!(
        secure_boot_defaults_nvram(&Fixed(Vec::new()), &out),
        Err(NvramError::Empty)
    ));
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[test]
fn an_existing_nvram_is_never_overwritten() {
    let dir = TempDir::new("nvram-exists");
    let out = dir.join("nvram.bin");
    std::fs::write(&out, b"installed system's variables").unwrap();
    assert!(matches!(
        secure_boot_defaults_nvram(&Fixed(vec![1, 2, 3]), &out),
        Err(NvramError::Io(_))
    ));
    assert_eq!(
        std::fs::read(&out).unwrap(),
        b"installed system's variables"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_partial_name_of_somebody_else_is_left_alone() {
    let dir = TempDir::new("nvram-partial");
    let out = dir.join("nvram.bin");
    std::fs::write(dir.join("nvram.bin.partial"), b"another process").unwrap();
    assert!(matches!(
        secure_boot_defaults_nvram(&Fixed(b"x".to_vec()), &out),
        Err(NvramError::Io(_))
    ));
    assert!(!out.exists());
    assert_eq!(
        std::fs::read(dir.join("nvram.bin.partial")).unwrap(),
        b"another process"
    );
}

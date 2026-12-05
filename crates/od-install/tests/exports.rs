//! What other crates and the runner use from `od-install` by its public names.

mod common;

use common::TempDir;
use od_install::secret::{Password, PasswordError, wipe};
use std::os::unix::fs::{MetadataExt, symlink};

#[test]
fn replace_file_is_public_atomic_private_and_replaces_a_link_instead_of_following_it() {
    let dir = TempDir::new("replace-file");
    let path = dir.join("nvram.bin");
    od_install::replace_file(&path, b"first").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"first");
    assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    od_install::replace_file(&path, b"second, longer").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"second, longer");
    // A link at the name is replaced, and what it pointed to is untouched.
    let other = dir.join("other");
    std::fs::write(&other, b"other").unwrap();
    let link = dir.join("link");
    symlink(&other, &link).unwrap();
    od_install::replace_file(&link, b"through").unwrap();
    assert_eq!(std::fs::read(&other).unwrap(), b"other");
    assert_eq!(std::fs::read(&link).unwrap(), b"through");
    assert!(!std::fs::symlink_metadata(&link).unwrap().is_symlink());
    // No temporary file is left, and a name without a parent file fails.
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        names.iter().all(|name| !name.contains(".tmp-")),
        "{names:?}"
    );
    assert!(od_install::replace_file(&dir.join("absent-dir/file"), b"x").is_err());
}

#[test]
fn password_bytes_from_a_pipe_are_taken_exactly_and_the_buffer_can_be_wiped() {
    let password = Password::from_exact_bytes(b"pass word".to_vec()).unwrap();
    drop(password);
    assert_eq!(
        Password::from_exact_bytes(b"pass\n".to_vec()).err(),
        Some(PasswordError::NotSingleLine)
    );
    let mut buffer = b"secret".to_vec();
    wipe(&mut buffer);
    assert!(buffer.iter().all(|&byte| byte == 0));
}

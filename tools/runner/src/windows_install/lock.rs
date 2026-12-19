//! The lock of a bundle (VM_BUNDLE 2.1): `flock` on `<bundle>/lock`, taken in the order the
//! document prescribes, adopted from an inherited descriptor, or only probed.

use super::{EXIT_BUSY_OR_UNSUPPORTED, EXIT_FAILED, EXIT_USAGE, Failure};
use od_install::BundleLayout;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

fn lock_path(layout: &BundleLayout) -> std::path::PathBuf {
    layout.root().join("lock")
}

fn flock(file: &File, operation: i32) -> io::Result<bool> {
    // SAFETY: `flock` on a descriptor this process owns.
    if unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(error)
    }
}

fn same_file(layout: &BundleLayout, file: &File) -> io::Result<bool> {
    let by_path = std::fs::symlink_metadata(lock_path(layout));
    let by_descriptor = file.metadata()?;
    Ok(by_path
        .is_ok_and(|meta| (meta.dev(), meta.ino()) == (by_descriptor.dev(), by_descriptor.ino())))
}

fn busy() -> Failure {
    Failure::new(
        "busy",
        EXIT_BUSY_OR_UNSUPPORTED,
        "the machine bundle is in use by another process",
    )
}

/// Takes the bundle's lock itself: create (`O_EXCL`), else open; `LOCK_EX | LOCK_NB`; the path
/// must still name the locked file. A missing `lock` is created. `busy` is code 4.
pub(crate) fn acquire(layout: &BundleLayout) -> Result<File, Failure> {
    let path = lock_path(layout);
    for attempt in 0..2 {
        let created = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path);
        let file = match created {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                match OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&path)
                {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::NotFound && attempt == 0 => {
                        continue;
                    }
                    Err(error)
                        if matches!(error.raw_os_error(), Some(libc::ELOOP | libc::EISDIR)) =>
                    {
                        return Err(Failure::new(
                            "invalid_bundle",
                            EXIT_USAGE,
                            "the bundle's lock is not a regular file",
                        ));
                    }
                    Err(error) => return Err(Failure::io("bundle lock", &error)),
                }
            }
            Err(error) => return Err(Failure::io("bundle lock", &error)),
        };
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(Failure::new(
                "invalid_bundle",
                EXIT_USAGE,
                "the bundle's lock is not a regular file",
            ));
        }
        match flock(&file, libc::LOCK_EX) {
            Ok(true) => {}
            Ok(false) => return Err(busy()),
            Err(error) => return Err(Failure::io("bundle lock", &error)),
        }
        return match same_file(layout, &file) {
            Ok(true) => Ok(file),
            _ => Err(Failure::new(
                "lock_changed",
                EXIT_FAILED,
                "the bundle's lock file was replaced",
            )),
        };
    }
    Err(Failure::new(
        "lock_changed",
        EXIT_FAILED,
        "the bundle's lock file was replaced",
    ))
}

/// `--lock-fd N`: the descriptor of a lock the caller (VMHost) already holds. It must be a
/// regular file that is the bundle's `lock`.
pub(crate) fn adopt(layout: &BundleLayout, fd: i32) -> Result<File, Failure> {
    // SAFETY: the caller named this descriptor as the lock it hands over; it is open (checked by
    // the option parser) and this process owns it from now on.
    let file = unsafe { File::from_raw_fd(fd) };
    let refuse = |file: File, failure: Failure| {
        // Not ours to close: the descriptor stays with the caller's process image only.
        std::mem::forget(file);
        Err(failure)
    };
    match same_file(layout, &file) {
        Ok(true) if file.metadata().is_ok_and(|meta| meta.is_file()) => {}
        _ => {
            return refuse(
                file,
                Failure::usage("--lock-fd is not the lock file of the bundle"),
            );
        }
    }
    // The descriptor must really hold the lock. `flock(LOCK_EX | LOCK_NB)` on a description that
    // already holds it is a no-op; if somebody else holds the lock the descriptor is not the holder.
    // (A descriptor that held nothing while nobody else did takes the lock here: the caller's
    // promise is kept in the only way a process can keep it.)
    match flock(&file, libc::LOCK_EX) {
        Ok(true) => Ok(file),
        Ok(false) => refuse(file, busy()),
        Err(error) => refuse(file, Failure::io("bundle lock", &error)),
    }
}

/// The bundle's lock: its own or the caller's.
pub(crate) fn take(layout: &BundleLayout, inherited: Option<i32>) -> Result<File, Failure> {
    let file = match inherited {
        Some(fd) => adopt(layout, fd),
        None => acquire(layout),
    }?;
    super::snapshot::ensure_no_pending(layout)?;
    Ok(file)
}

/// Lets a child process inherit the lock descriptor (it is `O_CLOEXEC` when this process opened it),
/// so the lock lasts as long as the last holder: the guest process outlives a killed wrapper for the
/// moment it needs to stop.
pub(crate) fn inherit_across_exec(file: &File) {
    // SAFETY: clears the close-on-exec flag of a descriptor this process owns.
    unsafe {
        libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0);
    }
}

/// What a probe saw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Probe {
    /// No `lock` file or nobody holds it.
    Free,
    /// Another process holds it.
    Held,
}

/// `status`: a snapshot of whether somebody holds the lock; takes and releases a shared lock.
pub(crate) fn probe(layout: &BundleLayout) -> Result<Probe, Failure> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(lock_path(layout))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Probe::Free),
        Err(error) if matches!(error.raw_os_error(), Some(libc::ELOOP | libc::EISDIR)) => {
            return Err(Failure::new(
                "invalid_bundle",
                EXIT_USAGE,
                "the bundle's lock is not a regular file",
            ));
        }
        Err(error) => return Err(Failure::io("bundle lock", &error)),
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(Failure::new(
            "invalid_bundle",
            EXIT_USAGE,
            "the bundle's lock is not a regular file",
        ));
    }
    match flock(&file, libc::LOCK_SH) {
        Ok(true) => {
            let same = same_file(layout, &file).unwrap_or(false);
            let _ = flock(&file, libc::LOCK_UN);
            if same {
                Ok(Probe::Free)
            } else {
                Err(Failure::new(
                    "lock_changed",
                    EXIT_FAILED,
                    "the bundle's lock file was replaced",
                ))
            }
        }
        Ok(false) => Ok(Probe::Held),
        Err(error) => Err(Failure::io("bundle lock", &error)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn bundle(name: &str) -> (PathBuf, BundleLayout) {
        let dir = std::env::temp_dir().join(format!("od-wi-lock-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let layout = BundleLayout::new(&dir);
        (dir, layout)
    }

    #[test]
    fn the_lock_is_exclusive_probed_and_released_with_the_descriptor() {
        let (dir, layout) = bundle("exclusive");
        assert_eq!(probe(&layout).unwrap(), Probe::Free, "no lock file yet");
        let held = acquire(&layout).unwrap();
        assert_eq!(probe(&layout).unwrap(), Probe::Held);
        let refused = acquire(&layout).err().expect("a second holder is refused");
        assert_eq!(
            (refused.code, refused.exit),
            ("busy", EXIT_BUSY_OR_UNSUPPORTED)
        );
        drop(held);
        assert_eq!(probe(&layout).unwrap(), Probe::Free);
        drop(acquire(&layout).unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_inherited_descriptor_must_hold_the_lock() {
        let (dir, layout) = bundle("adopt");
        // A descriptor that holds the lock is adopted (the lock stays held while it lives).
        let holder = acquire(&layout).unwrap();
        // SAFETY: duplicates a descriptor this test owns; the copy shares the description.
        let copy = unsafe { libc::dup(holder.as_raw_fd()) };
        let adopted = adopt(&layout, copy).expect("the holder's own description");
        assert_eq!(probe(&layout).unwrap(), Probe::Held);
        drop(adopted);
        drop(holder);
        assert_eq!(probe(&layout).unwrap(), Probe::Free);
        // A descriptor of the lock file that does not hold it, while another process image does:
        // `busy`, never an adopted lock.
        let holder = acquire(&layout).unwrap();
        let other = File::open(dir.join("lock")).unwrap();
        let fd = other.as_raw_fd();
        let refused = adopt(&layout, fd).err().expect("not the holder");
        assert_eq!(
            (refused.code, refused.exit),
            ("busy", EXIT_BUSY_OR_UNSUPPORTED)
        );
        // The refused descriptor is still the caller's: `adopt` did not close it.
        drop(other);
        drop(holder);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_lock_that_is_not_a_regular_file_is_refused() {
        let (dir, layout) = bundle("symlink");
        std::os::unix::fs::symlink("/dev/null", dir.join("lock")).unwrap();
        assert!(acquire(&layout).is_err());
        assert!(probe(&layout).is_err());
        let _ = fs::remove_dir_all(dir);
    }
}

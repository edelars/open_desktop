//! The little host file access this crate needs: a file as an `od-storage`
//! backend, and publishing a new file without ever exposing a partial one.
//!
//! `od-host` has a richer file backend (leases, identity checks) but it sits in
//! a crate that pulls in the whole machine (`od-machine`, `od-isa`, `od-jit`);
//! a payload disk or a state file needs none of that, so this stays small and
//! unix-only like the host. Files are created for the owner only (`0600`), a
//! name that already exists is never touched, and a cleanup removes only the
//! file this process created (compared by `(st_dev, st_ino)`).

use od_storage::io::{BackendError, StorageBackend, StorageCapabilities};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_LEN: u64 = u64::MAX >> 1;
const HASH_CHUNK: usize = 1024 * 1024;

/// A regular file as a raw disk image.
pub struct FileDisk {
    file: File,
    writable: bool,
}

impl FileDisk {
    /// Opens an existing regular file read-only. A path that is not a regular
    /// file (a FIFO, a device, a directory) is refused before it is opened.
    pub fn open_read_only(path: &Path) -> io::Result<Self> {
        if !fs::metadata(path)?.is_file() {
            return Err(not_regular_file());
        }
        let file = File::open(path)?;
        // The opened object, in case the path changed after the check.
        if !file.metadata()?.is_file() {
            return Err(not_regular_file());
        }
        Ok(Self {
            file,
            writable: false,
        })
    }

    /// Creates a new empty file readable and writable by the owner only; an
    /// existing file (or link) of that name is refused and not touched.
    pub fn create_new(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: create_private(path)?,
            writable: true,
        })
    }

    /// `(st_dev, st_ino)` of the open file.
    pub fn identity(&self) -> io::Result<(u64, u64)> {
        let meta = self.file.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    /// Size and SHA-256 of the whole file, read through this descriptor in
    /// 1 MiB steps (never by path, so it is the file that was written).
    pub fn sha256(&self) -> io::Result<(u64, String)> {
        let size = self.file.metadata()?.len();
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; HASH_CHUNK];
        let mut offset = 0;
        while offset < size {
            let want = buffer.len().min((size - offset) as usize);
            let got = self.file.read_at(&mut buffer[..want], offset)?;
            if got == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "file shrank"));
            }
            hasher.update(&buffer[..got]);
            offset += got as u64;
        }
        Ok((size, crate::hex(hasher.finalize())))
    }
}

fn not_regular_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")
}

/// A new file for the owner only (`0600`); an existing name is refused.
fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn backend_error(error: io::Error) -> BackendError {
    BackendError::Io {
        kind: error.kind(),
        os_error: error.raw_os_error(),
    }
}

impl StorageBackend for FileDisk {
    fn capabilities(&self) -> StorageCapabilities {
        if self.writable {
            StorageCapabilities {
                file_durability: true,
                ..StorageCapabilities::read_write(MAX_LEN)
            }
        } else {
            StorageCapabilities::read_only(MAX_LEN)
        }
    }

    fn size(&self) -> Result<u64, BackendError> {
        self.file
            .metadata()
            .map(|meta| meta.len())
            .map_err(backend_error)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        self.file.read_at(buf, offset).map_err(backend_error)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<usize, BackendError> {
        if !self.writable {
            return Err(BackendError::Unsupported);
        }
        self.file.write_at(buf, offset).map_err(backend_error)
    }

    fn set_len(&mut self, len: u64) -> Result<(), BackendError> {
        if !self.writable {
            return Err(BackendError::Unsupported);
        }
        self.file.set_len(len).map_err(backend_error)
    }

    fn flush_file_durable(&mut self) -> Result<(), BackendError> {
        if !self.writable {
            return Err(BackendError::Unsupported);
        }
        // `sync_all` is `F_FULLFSYNC` on macOS.
        self.file.sync_all().map_err(backend_error)
    }
}

/// A read-only in-memory source: the one object whose ranges the FAT writer
/// copies the payload files from.
pub struct BytesSource(pub Vec<u8>);

impl StorageBackend for BytesSource {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities::read_only(MAX_LEN)
    }

    fn size(&self) -> Result<u64, BackendError> {
        Ok(self.0.len() as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        let Some(rest) = usize::try_from(offset)
            .ok()
            .and_then(|start| self.0.get(start..))
        else {
            return Ok(0);
        };
        let count = rest.len().min(buf.len());
        buf[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }

    fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> Result<usize, BackendError> {
        Err(BackendError::Unsupported)
    }
}

/// `<path>.partial`: the name a new file has until it is published.
pub fn partial_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// Removes `path` only if it still names the file with `identity`, that is
/// the file this process created. Anything else under that name is somebody
/// else's and stays. Returns whether a name was removed.
pub fn remove_if_ours(path: &Path, identity: (u64, u64)) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if (meta.dev(), meta.ino()) == identity => fs::remove_file(path).is_ok(),
        _ => false,
    }
}

/// Gives `partial` (the file with `identity`, which the caller created) the
/// name `target` without replacing anything: the hard link fails when
/// `target` exists, and only then is the partial name unlinked. A partial name
/// that no longer names the caller's file is refused before anything is linked.
pub fn publish_no_replace(partial: &Path, target: &Path, identity: (u64, u64)) -> io::Result<()> {
    let names_ours = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|meta| (meta.dev(), meta.ino()) == identity)
    };
    if !names_ours(partial) {
        return Err(io::Error::other(
            "partial name no longer names the written file",
        ));
    }
    fs::hard_link(partial, target)?;
    if !names_ours(target) {
        // Never remove a name that is not provably ours.
        return Err(io::Error::other(
            "published name does not name the written file",
        ));
    }
    fs::remove_file(partial)
}

/// Creates `target` with exactly `bytes` (owner-only, `0600`); an existing
/// file is refused and not touched. The file appears whole (written and
/// synced under the partial name first). A partial name that already exists
/// is somebody else's: the call fails and leaves it.
pub fn write_new_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = partial_path(target);
    let mut file = create_private(&partial)?;
    let identity = {
        let meta = file.metadata()?;
        (meta.dev(), meta.ino())
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let published = written.and_then(|()| publish_no_replace(&partial, target, identity));
    if published.is_err() {
        remove_if_ours(&partial, identity);
    }
    published?;
    sync_parent(target);
    Ok(())
}

/// `.<name>.tmp-<suffix>` next to `target`.
fn temporary_path(target: &Path, suffix: &str) -> io::Result<PathBuf> {
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut temporary_name = OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(".tmp-{suffix}"));
    Ok(target.with_file_name(temporary_name))
}

/// Atomically replaces `target` (or creates it) with `bytes`: a synced,
/// owner-only (`0600`) temporary file `.<name>.tmp-<pid>-<n>` in the same
/// directory is renamed over it.
pub fn replace_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let mut attempts = 0;
    let (mut file, temporary) = loop {
        let suffix = format!(
            "{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let temporary = temporary_path(target, &suffix)?;
        match create_private(&temporary) {
            Ok(file) => break (file, temporary),
            // A leftover of an earlier process with the same pid: try the next suffix.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempts < 16 => {
                attempts += 1;
            }
            Err(error) => return Err(error),
        }
    };
    let identity = {
        let meta = file.metadata()?;
        (meta.dev(), meta.ino())
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let replaced = written.and_then(|()| fs::rename(&temporary, target));
    if replaced.is_err() {
        remove_if_ours(&temporary, identity);
    }
    replaced?;
    sync_parent(target);
    Ok(())
}

/// `<path>.new`: where [`recreate_target`] builds the replacement disk.
pub fn new_target_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    PathBuf::from(name)
}

/// Gives the disk `path` back its blank state **without ever holding it at the
/// wrong length**: the capacity is read from the file's present `st_size` (the
/// control protocol does not carry it, only the file knows it), a new empty
/// sparse file of that length is built next to it as `<path>.new` (owner-only,
/// `0600`) and synced, `rename`d over `path` atomically, and the directory is
/// synced. At every instant `path` is either the whole old disk or the whole
/// new blank one with the same capacity; a crash leaves, at worst, a stale
/// `<path>.new`, which the next call removes first. (Truncating to zero and
/// back, the first idea, leaves a zero-length disk if it fails in between.)
/// Returns the capacity in bytes.
///
/// `path` must be a regular file (not a link or anything else) and not empty.
/// The caller holds the bundle's lock; nothing here opens `path` for writing,
/// so a runner still attached to the old inode keeps the old (unlinked) disk.
/// On a file system without sparse files (HFS+, exFAT) the new file really
/// takes its whole length and building it writes that many zeros: minutes for
/// 64 GiB (APFS is the recommended file system of the library).
pub fn recreate_target(path: &Path) -> io::Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the target is not a non-empty regular file",
        ));
    }
    let capacity = meta.len();
    let new = new_target_path(path);
    // A leftover of an interrupted attempt: ours by name, and never the disk.
    match fs::symlink_metadata(&new) {
        Ok(left) if left.is_file() => fs::remove_file(&new)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a non-file is in the way of the new target",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let file = create_private(&new)?;
    let identity = {
        let meta = file.metadata()?;
        (meta.dev(), meta.ino())
    };
    let built = file.set_len(capacity).and_then(|()| file.sync_all());
    drop(file);
    let replaced = built.and_then(|()| fs::rename(&new, path));
    if replaced.is_err() {
        remove_if_ours(&new, identity);
    }
    replaced?;
    sync_parent(path);
    Ok(capacity)
}

/// Best effort: makes the directory entry durable too.
fn sync_parent(path: &Path) {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        && let Ok(directory) = File::open(parent)
    {
        let _ = directory.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recreating_the_target_keeps_the_capacity_and_never_leaves_it_empty() {
        let dir = directory("recreate");
        let target = dir.join("system.raw");
        {
            let file = File::create(&target).unwrap();
            file.set_len(3 << 20).unwrap();
            file.write_all_at(&[7; 4096], 1 << 20).unwrap();
        }
        // A leftover of an interrupted attempt is removed first.
        fs::write(new_target_path(&target), b"stale").unwrap();
        assert_eq!(recreate_target(&target).unwrap(), 3 << 20);
        let meta = fs::metadata(&target).unwrap();
        assert_eq!(meta.len(), 3 << 20);
        assert_eq!(meta.mode() & 0o777, 0o600);
        // Blank (reads as zeros everywhere), and no leftover name.
        let mut sample = vec![1u8; 4096];
        File::open(&target)
            .unwrap()
            .read_exact_at(&mut sample, 1 << 20)
            .unwrap();
        assert!(sample.iter().all(|&byte| byte == 0));
        assert!(!new_target_path(&target).exists());
        // Not a regular file, empty, or missing: refused, nothing changed.
        let link = dir.join("link.raw");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(recreate_target(&link).is_err());
        assert_eq!(fs::metadata(&target).unwrap().len(), 3 << 20);
        let empty = dir.join("empty.raw");
        File::create(&empty).unwrap();
        assert!(recreate_target(&empty).is_err());
        assert!(recreate_target(&dir.join("absent.raw")).is_err());
        // A failure to build the replacement leaves the old disk whole: a
        // directory in the way of `<path>.new` stops it before any change.
        let guarded = dir.join("guarded.raw");
        File::create(&guarded).unwrap().set_len(1 << 20).unwrap();
        fs::create_dir(new_target_path(&guarded)).unwrap();
        assert!(recreate_target(&guarded).is_err());
        assert_eq!(fs::metadata(&guarded).unwrap().len(), 1 << 20);
    }

    fn directory(label: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("od-install-files-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn the_temporary_name_is_a_hidden_file_next_to_the_target() {
        assert_eq!(
            temporary_path(Path::new("/b/install/state.json"), "7-1").unwrap(),
            Path::new("/b/install/.state.json.tmp-7-1")
        );
        assert!(temporary_path(Path::new("/"), "x").is_err());
    }

    #[test]
    fn a_replaced_file_is_private_and_a_stale_temporary_is_not_touched() {
        let dir = directory("replace");
        let target = dir.join("state.json");
        // Another process's leftover with a name this process may try.
        let stale = temporary_path(&target, &format!("{}-0", std::process::id())).unwrap();
        fs::write(&stale, b"stale").unwrap();
        replace_file(&target, b"one").unwrap();
        replace_file(&target, b"two").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"two");
        assert_eq!(
            fs::metadata(&target).unwrap().mode() & 0o777,
            0o600,
            "owner only"
        );
        assert_eq!(fs::read(&stale).unwrap(), b"stale");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn removal_and_publication_only_touch_the_callers_own_file() {
        let dir = directory("ours");
        let partial = dir.join("a.partial");
        let disk = FileDisk::create_new(&partial).unwrap();
        let identity = disk.identity().unwrap();
        // The name is replaced by somebody else's file.
        fs::remove_file(&partial).unwrap();
        fs::write(&partial, b"theirs").unwrap();
        assert!(!remove_if_ours(&partial, identity));
        assert!(publish_no_replace(&partial, &dir.join("a"), identity).is_err());
        assert!(!dir.join("a").exists());
        assert_eq!(fs::read(&partial).unwrap(), b"theirs");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disk_is_created_private_and_only_regular_files_open() {
        let dir = directory("kinds");
        let path = dir.join("d.raw");
        drop(FileDisk::create_new(&path).unwrap());
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert!(FileDisk::create_new(&path).is_err(), "never replaced");
        assert!(FileDisk::open_read_only(&path).is_ok());
        assert!(FileDisk::open_read_only(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

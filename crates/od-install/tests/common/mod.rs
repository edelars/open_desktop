//! Helpers shared by the integration tests.
#![allow(dead_code)]

use od_install::Nonce;
use od_storage::install_media::{AddedFile, InstallMedia};
use od_storage::io::{BackendError, CheckedStorage, StorageBackend, StorageCapabilities};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub const NONCE: &str = "0123456789abcdef0123456789abcdef";
pub const OTHER_NONCE: &str = "fedcba9876543210fedcba9876543210";

pub fn nonce(text: &str) -> Nonce {
    Nonce::parse(text).unwrap()
}

/// A unique directory under the system temporary directory, removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "od-install-test-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Read-only bytes as a storage backend.
pub struct Bytes(pub Vec<u8>);

impl StorageBackend for Bytes {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities::read_only(u64::MAX >> 1)
    }
    fn size(&self) -> Result<u64, BackendError> {
        Ok(self.0.len() as u64)
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        let Some(rest) = self.0.get(offset as usize..) else {
            return Ok(0);
        };
        let count = rest.len().min(buf.len());
        buf[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }
    fn write_at(&mut self, _: u64, _: &[u8]) -> Result<usize, BackendError> {
        Err(BackendError::Unsupported)
    }
}

/// A file as a read-write backend that claims file durability.
pub struct DiskFile(pub File);

fn io_error(error: std::io::Error) -> BackendError {
    BackendError::Io {
        kind: error.kind(),
        os_error: error.raw_os_error(),
    }
}

impl StorageBackend for DiskFile {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            file_durability: true,
            ..StorageCapabilities::read_write(u64::MAX >> 1)
        }
    }
    fn size(&self) -> Result<u64, BackendError> {
        self.0.metadata().map(|m| m.len()).map_err(io_error)
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        self.0.read_at(buf, offset).map_err(io_error)
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<usize, BackendError> {
        self.0.write_at(buf, offset).map_err(io_error)
    }
    fn set_len(&mut self, len: u64) -> Result<(), BackendError> {
        self.0.set_len(len).map_err(io_error)
    }
    fn flush_file_durable(&mut self) -> Result<(), BackendError> {
        self.0.sync_all().map_err(io_error)
    }
}

/// Opens a disk file read-only for the `od-storage` reader.
pub fn open_checked(path: &Path) -> (CheckedStorage<DiskFile>, u64) {
    let file = File::open(path).unwrap();
    let length = file.metadata().unwrap().len();
    (CheckedStorage::new(DiskFile(file)).unwrap(), length)
}

/// Writes a payload-shaped disk (`OD8\nonce.txt`, `OD8\markers.txt`) with arbitrary contents,
/// the way the guest leaves it.
pub fn payload_like_disk(path: &Path, nonce_text: &str, markers: &[u8]) {
    let mut source = nonce_text.as_bytes().to_vec();
    let markers_offset = source.len() as u64;
    source.extend_from_slice(markers);
    let source = CheckedStorage::new(Bytes(source)).unwrap();
    let files = [
        AddedFile {
            path: "OD8/nonce.txt",
            source_offset: 0,
            length: nonce_text.len() as u64,
        },
        AddedFile {
            path: "OD8/markers.txt",
            source_offset: markers_offset,
            length: markers.len() as u64,
        },
    ];
    let plan = InstallMedia::payload_disk(&source, "OD8PAYLOAD", 64 * 1024 * 1024, &files).unwrap();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    let mut destination = CheckedStorage::new(DiskFile(file)).unwrap();
    plan.write_and_verify(&source, &mut destination, 7).unwrap();
}

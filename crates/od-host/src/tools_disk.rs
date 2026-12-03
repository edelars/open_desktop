//! Host-only verified, privately owned tools disk. Trust metadata is supplied by
//! the caller and is not publisher authentication.
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

use od_machine::{BackendError as NvmeError, NvmeAttachError, NvmeBackend, NvmeHandle};
use od_storage::install_media::{ImportError, list_disk};
use od_storage::io::{BackendError, CheckedStorage, StorageBackend, StorageCapabilities};
use sha2::{Digest, Sha256};

const LIMIT: usize = 128 * 1024 * 1024;
const PATHS: [&str; 3] = [
    "ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe",
    "ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe",
    "ODTOOLS/WINDOWS/X64/install.ps1",
];
const MANIFEST: &str = "ODTOOLS/manifest.json";
const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];

/// Separately trusted metadata; file entries must use canonical paths.
#[derive(Debug)]
pub struct ReleaseManifest<'a> {
    pub release: String,
    pub files: Vec<(&'a str, [u8; 32])>,
}
#[derive(Debug)]
pub enum VerifyError {
    Media(ImportError),
    Storage,
    InvalidManifest,
    Corrupt(&'static str),
}

/// Checks the full digest and exact GPT/FAT inventory against caller metadata.
/// The caller must keep the storage immutable for the duration of this call.
pub fn verify<B: StorageBackend>(
    storage: &CheckedStorage<B>,
    expected: &[u8; 32],
    manifest: &ReleaseManifest<'_>,
) -> Result<(), VerifyError> {
    if manifest.release.is_empty()
        || manifest.release.len() > 128
        || !manifest
            .release
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || manifest.files.len() != 3
        || PATHS
            .iter()
            .any(|p| manifest.files.iter().filter(|(path, _)| path == p).count() != 1)
    {
        return Err(VerifyError::InvalidManifest);
    }
    let length = storage.size().map_err(|_| VerifyError::Storage)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut offset = 0;
    while offset < length {
        let count = (length - offset).min(buffer.len() as u64) as usize;
        storage
            .read_exact_at(offset, &mut buffer[..count])
            .map_err(|_| VerifyError::Storage)?;
        hash.update(&buffer[..count]);
        offset += count as u64;
    }
    if <[u8; 32]>::from(hash.finalize()) != *expected {
        return Err(VerifyError::Corrupt("image_hash_mismatch"));
    }
    let listing = list_disk(storage, length).map_err(VerifyError::Media)?;
    if listing.label != "ODTOOLS"
        || listing.partition_type != BASIC_DATA
        || listing.files.len() != 4
        || listing.directories.len() != 3
        || !["ODTOOLS", "ODTOOLS/WINDOWS", "ODTOOLS/WINDOWS/X64"]
            .iter()
            .all(|p| listing.directories.iter().filter(|d| *d == p).count() == 1)
    {
        return Err(VerifyError::Corrupt("tools_inventory"));
    }
    let mut metadata = Vec::new();
    for path in PATHS {
        let digest = &manifest
            .files
            .iter()
            .find(|(p, _)| *p == path)
            .expect("validated entries")
            .1;
        let mut matches = listing.files.iter().filter(|file| file.path == path);
        let file = matches
            .next()
            .ok_or(VerifyError::Corrupt("tools_inventory"))?;
        if matches.next().is_some() || file.length == 0 || file.length > 256 * 1024 * 1024 {
            return Err(VerifyError::Corrupt("tools_inventory"));
        }
        let mut hash = Sha256::new();
        let mut offset = 0;
        while offset < file.length {
            let count = (file.length - offset).min(buffer.len() as u64) as usize;
            file.read_exact_at(storage, offset, &mut buffer[..count])
                .map_err(VerifyError::Media)?;
            hash.update(&buffer[..count]);
            offset += count as u64;
        }
        if <[u8; 32]>::from(hash.finalize()) != *digest {
            return Err(VerifyError::Corrupt("tools_hash_mismatch"));
        }
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        metadata.push(serde_json::json!({"path": path, "size": file.length, "sha256": hex}));
    }
    let guest = serde_json::to_vec(&serde_json::json!({"version": 1, "release": manifest.release, "target": "windows-x64", "files": metadata})).map_err(|_| VerifyError::InvalidManifest)?;
    let mut matches = listing.files.iter().filter(|f| f.path == MANIFEST);
    let embedded = matches
        .next()
        .ok_or(VerifyError::Corrupt("tools_inventory"))?;
    if matches.next().is_some()
        || embedded.length != guest.len() as u64
        || embedded.read_to_vec(storage).map_err(VerifyError::Media)? != guest
    {
        return Err(VerifyError::Corrupt("tools_manifest_mismatch"));
    }
    Ok(())
}

struct OwnedBytes(Box<[u8]>);
impl StorageBackend for OwnedBytes {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities::read_only(self.0.len() as u64)
    }
    fn size(&self) -> Result<u64, BackendError> {
        Ok(self.0.len() as u64)
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(self.0.len());
        let count = buf.len().min(self.0.len() - start);
        buf[..count].copy_from_slice(&self.0[start..start + count]);
        Ok(count)
    }
    fn write_at(&mut self, _: u64, _: &[u8]) -> Result<usize, BackendError> {
        Err(BackendError::Unsupported)
    }
}

#[derive(Debug)]
pub enum SnapshotError {
    Io(io::Error),
    TooLarge,
    InvalidSize,
    NotRegularFile,
    NotReadOnly,
    Verify(VerifyError),
}

/// Verified snapshot. No writable aliases or source path are retained.
pub struct ToolsDiskSnapshot {
    bytes: Box<[u8]>,
}
impl ToolsDiskSnapshot {
    pub fn capture(
        path: &Path,
        expected: &[u8; 32],
        manifest: &ReleaseManifest<'_>,
    ) -> Result<Self, SnapshotError> {
        // Avoid opening known devices; the opened descriptor is checked again
        // because the path can be replaced between this check and open.
        if !std::fs::metadata(path)
            .map_err(SnapshotError::Io)?
            .is_file()
        {
            return Err(SnapshotError::NotRegularFile);
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .map_err(SnapshotError::Io)?;
        Self::capture_file(file, expected, manifest)
    }

    /// Consumes an already-open file and verifies a snapshot from offset zero.
    /// No pathname is reopened; reads do not change the descriptor's offset.
    pub fn capture_file(
        file: File,
        expected: &[u8; 32],
        manifest: &ReleaseManifest<'_>,
    ) -> Result<Self, SnapshotError> {
        // F_GETFL describes the actual open file description, not pathname permissions.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags == -1 {
            return Err(SnapshotError::Io(io::Error::last_os_error()));
        }
        if flags & libc::O_ACCMODE != libc::O_RDONLY {
            return Err(SnapshotError::NotReadOnly);
        }
        if !file.metadata().map_err(SnapshotError::Io)?.is_file() {
            return Err(SnapshotError::NotRegularFile);
        }
        struct PositionedFile(File, u64);
        impl Read for PositionedFile {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let count = self.0.read_at(buf, self.1)?;
                self.1 += count as u64;
                Ok(count)
            }
        }
        Self::capture_reader(PositionedFile(file, 0), expected, manifest)
    }
    fn capture_reader(
        mut source: impl Read,
        expected: &[u8; 32],
        manifest: &ReleaseManifest<'_>,
    ) -> Result<Self, SnapshotError> {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 65536];
        loop {
            let count = match source.read(&mut chunk) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(SnapshotError::Io(e)),
                Ok(n) => n,
            };
            if count == 0 {
                break;
            }
            if count > LIMIT - bytes.len() {
                return Err(SnapshotError::TooLarge);
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
        if bytes.is_empty() || !bytes.len().is_multiple_of(512) {
            return Err(SnapshotError::InvalidSize);
        }
        let storage = CheckedStorage::new(OwnedBytes(bytes.into_boxed_slice()))
            .map_err(|_| SnapshotError::InvalidSize)?;
        verify(&storage, expected, manifest).map_err(SnapshotError::Verify)?;
        let bytes = storage
            .into_backend()
            .map_err(|_| SnapshotError::InvalidSize)?
            .0;
        Ok(Self { bytes })
    }
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn registry_test_snapshot() -> Self {
        Self {
            bytes: vec![0; 512].into_boxed_slice(),
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn registry_test_sized_snapshot(size: usize) -> Self {
        Self {
            bytes: vec![0; size].into_boxed_slice(),
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn registry_test_address(&self) -> *const u8 {
        self.bytes.as_ptr()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn byte_len(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// Transfers the snapshot or returns the exact same snapshot on a safe refusal.
    pub fn try_attach(self, handle: &NvmeHandle) -> Result<(), (NvmeAttachError, Self)> {
        handle.try_attach_backend_read_only(self)
    }

    /// Transfers the exact verified bytes to a disabled controller.
    pub fn attach(self, handle: &NvmeHandle) -> Result<(), NvmeAttachError> {
        handle.attach_backend_read_only(Box::new(self))
    }
}
impl NvmeBackend for ToolsDiskSnapshot {
    fn sector_count(&self) -> u64 {
        (self.bytes.len() / 512) as u64
    }
    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), NvmeError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(512) {
            return Err(NvmeError::OutOfRange);
        }
        let start = usize::try_from(lba)
            .ok()
            .and_then(|v| v.checked_mul(512))
            .ok_or(NvmeError::OutOfRange)?;
        let end = start
            .checked_add(buffer.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or(NvmeError::OutOfRange)?;
        buffer.copy_from_slice(&self.bytes[start..end]);
        Ok(())
    }
    fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), NvmeError> {
        Err(NvmeError::Io)
    }
    fn flush(&mut self) -> Result<(), NvmeError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_writable_descriptors_before_capture() {
        let path = std::env::temp_dir().join(format!("od-tools-fd-{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let manifest = ReleaseManifest {
            release: "test".into(),
            files: vec![],
        };
        assert!(matches!(
            ToolsDiskSnapshot::capture_file(file, &[0; 32], &manifest),
            Err(SnapshotError::NotReadOnly)
        ));
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn refuses_input_that_grows_past_the_limit_during_capture() {
        // This stream starts below the limit and continues beyond it, so no
        // metadata size check could establish the bound.
        let source = std::io::repeat(0).take(LIMIT as u64 + 1);
        let manifest = ReleaseManifest {
            release: "test".into(),
            files: vec![],
        };
        assert!(matches!(
            ToolsDiskSnapshot::capture_reader(source, &[0; 32], &manifest),
            Err(SnapshotError::TooLarge)
        ));
    }
    #[test]
    fn attach_obeys_controller_enabled_gate() {
        use od_machine::{AccessWidth, BusDevice, DeviceAccess, IoSpace, NvmeConfig, NvmeDevice};
        let (mut device, handle) = NvmeDevice::new_with_handle(NvmeConfig::default()).unwrap();
        let mut write = |offset, width, value| {
            device
                .write(
                    DeviceAccess {
                        space: IoSpace::Mmio,
                        offset,
                        width,
                    },
                    value,
                )
                .unwrap()
        };
        write(0x24, AccessWidth::Dword, 15 | (15 << 16));
        write(0x28, AccessWidth::Qword, 0x10000);
        write(0x30, AccessWidth::Qword, 0x20000);
        write(0x14, AccessWidth::Dword, 1 | (6 << 16) | (4 << 20));
        let snapshot = ToolsDiskSnapshot {
            bytes: vec![0; 512].into_boxed_slice(),
        };
        let original = snapshot.bytes.as_ptr();
        let (error, snapshot) = snapshot.try_attach(&handle).unwrap_err();
        assert_eq!(error, NvmeAttachError::ControllerEnabled);
        assert_eq!(snapshot.bytes.as_ptr(), original);
        assert_eq!(snapshot.bytes.len(), 512);
        assert!(snapshot.bytes.iter().all(|byte| *byte == 0));
    }
}

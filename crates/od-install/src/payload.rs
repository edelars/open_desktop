//! The payload disk: a small GPT/FAT32 raw disk labelled `OD8PAYLOAD` that
//! carries the run's nonce and the guest's first-logon script in, and the
//! guest's markers out. Same layout as `od-image-tool make-data-disk` with the
//! manifest the S8-24 pipeline uses (`OD8\nonce.txt`, an empty `OD8\markers.txt`,
//! `OD8\firstlogon.ps1`, 64 MiB of spare space), built here by the writer of
//! `od_storage::install_media`.

use crate::files::{BytesSource, FileDisk, partial_path, publish_no_replace, remove_if_ours};
use crate::guest_scripts::FIRSTLOGON_PS1;
use crate::nonce::Nonce;
use crate::unattend::{PAYLOAD_DIR, PAYLOAD_LABEL};
use od_storage::install_media::{AddedFile, ImportError, InstallMedia};
use od_storage::io::{CheckedStorage, StorageError};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Free space left for the guest's markers and diagnostics.
pub const DEFAULT_SPARE_MIB: u64 = 64;
/// `od8prep.cmd` accepts only disks smaller than 32 GiB besides the target.
pub const MAX_PAYLOAD_BYTES: u64 = 32 * 1024 * 1024 * 1024;

pub struct PayloadSpec {
    pub nonce: Nonce,
    pub spare_mib: u64,
    /// Seeds the GPT disk GUID; random unless a test pins it.
    pub disk_identity: u64,
}

impl PayloadSpec {
    pub fn new(nonce: Nonce) -> io::Result<Self> {
        let random = Nonce::generate()?;
        let seed = u64::from_str_radix(&random.as_str()[..16], 16).unwrap_or(1);
        Ok(Self {
            nonce,
            spare_mib: DEFAULT_SPARE_MIB,
            disk_identity: seed.max(1),
        })
    }
}

/// A published payload disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PayloadDisk {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub enum PayloadError {
    /// The writer refused the layout; the reason is a fixed phrase of `od-storage`.
    Storage(&'static str),
    Io(io::Error),
    /// `spare_mib` of 0 or a disk that `od8prep.cmd` would reject (32 GiB or more).
    Size,
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(reason) => write!(f, "payload disk layout refused: {reason}"),
            Self::Io(error) => write!(f, "payload disk I/O: {error}"),
            Self::Size => {
                f.write_str("payload disk spare space is zero or the disk is 32 GiB or larger")
            }
        }
    }
}

impl std::error::Error for PayloadError {}

impl From<io::Error> for PayloadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ImportError> for PayloadError {
    fn from(error: ImportError) -> Self {
        match error {
            ImportError::Corrupt(reason)
            | ImportError::Unsupported(reason)
            | ImportError::Output(reason) => Self::Storage(reason),
            ImportError::Storage(_) => Self::Storage("storage_io"),
        }
    }
}

impl From<StorageError> for PayloadError {
    fn from(_: StorageError) -> Self {
        Self::Storage("storage_io")
    }
}

/// Builds the payload disk at `path` (which must not exist) and publishes it
/// whole: the bytes are written to `<path>.partial` (created exclusively, owner
/// only), read back against a second emission by the writer, hashed through the
/// same descriptor, and only then linked to `path`. An existing `path` or
/// `.partial` is refused and left alone; on any later failure only the partial
/// file this call created is removed.
pub fn create_payload_disk(path: &Path, spec: &PayloadSpec) -> Result<PayloadDisk, PayloadError> {
    if spec.spare_mib == 0 {
        return Err(PayloadError::Size);
    }
    let nonce = spec.nonce.as_str().as_bytes();
    let mut bytes = nonce.to_vec();
    let markers_offset = bytes.len() as u64;
    let script_offset = markers_offset;
    bytes.extend_from_slice(FIRSTLOGON_PS1);
    let source = CheckedStorage::new(BytesSource(bytes))?;

    let nonce_path = format!("{PAYLOAD_DIR}/nonce.txt");
    let markers_path = format!("{PAYLOAD_DIR}/markers.txt");
    let script_path = format!("{PAYLOAD_DIR}/firstlogon.ps1");
    let files = [
        AddedFile {
            path: &nonce_path,
            source_offset: 0,
            length: nonce.len() as u64,
        },
        AddedFile {
            path: &markers_path,
            source_offset: markers_offset,
            length: 0,
        },
        AddedFile {
            path: &script_path,
            source_offset: script_offset,
            length: FIRSTLOGON_PS1.len() as u64,
        },
    ];
    let spare_bytes = spec
        .spare_mib
        .checked_mul(1024 * 1024)
        .ok_or(PayloadError::Size)?;
    let plan = InstallMedia::payload_disk(&source, PAYLOAD_LABEL, spare_bytes, &files)?;
    if plan.disk_bytes() >= MAX_PAYLOAD_BYTES {
        return Err(PayloadError::Size);
    }

    // A name that is taken (the target, or a partial of another run) is
    // refused before anything is created, and is never removed.
    if fs::symlink_metadata(path).is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
    }
    let partial = partial_path(path);
    let disk = FileDisk::create_new(&partial)?;
    // From here on the partial file is ours: it is removed on any failure.
    let identity = disk.identity()?;
    let published = write_and_publish(&plan, &source, disk, &partial, path, identity, spec);
    if published.is_err() {
        remove_if_ours(&partial, identity);
    }
    published
}

/// Writes through `disk`, hashes the same descriptor, and links the name.
fn write_and_publish(
    plan: &InstallMedia,
    source: &CheckedStorage<BytesSource>,
    disk: FileDisk,
    partial: &Path,
    path: &Path,
    identity: (u64, u64),
    spec: &PayloadSpec,
) -> Result<PayloadDisk, PayloadError> {
    let mut destination = CheckedStorage::new(disk)?;
    plan.write_and_verify(source, &mut destination, spec.disk_identity)?;
    let disk = destination
        .into_backend()
        .map_err(|_| PayloadError::Storage("storage_io"))?;
    let (size_bytes, sha256) = disk.sha256()?;
    publish_no_replace(partial, path, identity)?;
    Ok(PayloadDisk {
        path: path.to_owned(),
        size_bytes,
        sha256,
    })
}

/// Size and SHA-256 of a file, read in 1 MiB steps.
pub fn sha256_of_file(path: &Path) -> io::Result<(u64, String)> {
    FileDisk::open_read_only(path)?.sha256()
}

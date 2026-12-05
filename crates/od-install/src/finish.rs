//! The host's check at the end of a manual installation (`FINISH_INSTALL`,
//! [`INSTALL_MESSAGES` section 8][messages]): the target must look like a disk
//! that Setup has written a Windows boot path to. Read-only: nothing on the
//! disk is changed, and nothing is started.
//!
//! The checks, in this order, and the first that fails is the answer
//! ([`FinishCheck::aux0`] is the `aux0` of `ERROR 31 install_incomplete`):
//!
//! 1. a valid primary GPT;
//! 2. a partition of the EFI System Partition type;
//! 3. the ESP is a FAT32 volume that `od-storage` can read (within the parse's
//!    bounds);
//! 4. `EFI/Microsoft/Boot/bootmgfw.efi` exists and is not empty;
//! 5. `EFI/Microsoft/Boot/BCD` exists and is not empty.
//!
//! This proves that Setup wrote the boot manager and the boot configuration to
//! the target. It does **not** prove that the system boots or that OOBE was
//! completed: the check passes **already after the first phase of Setup**
//! (the files are copied, the boot path is written, the first restart is
//! still to come), long before OOBE, so a `finish` that succeeds on an
//! installation stopped at 92 % is possible. The interface must warn the user
//! of exactly that and must not present the success as "Windows is installed
//! and works". Not verified on a real Windows disk yet (the probe X1 of the
//! input plan).
//!
//! The ESP is written by the guest, so it is an untrusted input: only the
//! directory `EFI/Microsoft/Boot` is walked and only the two names are looked
//! up (no tree is built, no file is followed to its contents, a name or a
//! long-name slot elsewhere on the volume does not matter), and the whole parse
//! is bounded by the size of the volume; a volume that exceeds that bound is
//! "not readable" (check 3).
//!
//! [messages]: ../../../protocols/control/INSTALL_MESSAGES.md

use crate::files::FileDisk;
use od_storage::install_media::{EspInspectError, ImportError, find_esp_files};
use od_storage::io::{CheckedStorage, StorageBackend};
use std::fmt;
use std::io;
use std::path::Path;

const BOOT_DIRECTORY: [&str; 3] = ["EFI", "Microsoft", "Boot"];
const BOOT_MANAGER: &str = "bootmgfw.efi";
const BOOT_CONFIGURATION: &str = "BCD";

/// The check that failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinishCheck {
    /// No valid primary GPT.
    Gpt,
    /// The GPT has no EFI System Partition.
    EspMissing,
    /// The ESP is not a readable FAT32 volume.
    EspNotFat,
    /// `EFI/Microsoft/Boot/bootmgfw.efi` is missing or empty.
    BootManager,
    /// `EFI/Microsoft/Boot/BCD` is missing or empty.
    BootConfiguration,
}

impl FinishCheck {
    pub const ALL: [FinishCheck; 5] = [
        Self::Gpt,
        Self::EspMissing,
        Self::EspNotFat,
        Self::BootManager,
        Self::BootConfiguration,
    ];

    /// The `aux0` of `ERROR 31 install_incomplete`: 1 to 5, in check order.
    pub fn aux0(self) -> u32 {
        match self {
            Self::Gpt => 1,
            Self::EspMissing => 2,
            Self::EspNotFat => 3,
            Self::BootManager => 4,
            Self::BootConfiguration => 5,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gpt => "no_gpt",
            Self::EspMissing => "no_esp",
            Self::EspNotFat => "esp_unreadable",
            Self::BootManager => "no_bootmgfw",
            Self::BootConfiguration => "no_bcd",
        }
    }
}

/// Why the finish check has no answer, or a negative one.
#[derive(Debug)]
pub enum FinishError {
    /// The target does not look installed; the check that failed.
    Incomplete(FinishCheck),
    /// The disk could not be read (not a statement about its contents).
    Unreadable(io::Error),
}

impl fmt::Display for FinishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete(check) => {
                write!(f, "the target does not look installed ({})", check.as_str())
            }
            Self::Unreadable(error) => write!(f, "the target could not be read: {error}"),
        }
    }
}

impl std::error::Error for FinishError {}

/// The check on the target file `path` (opened read-only; the caller holds
/// whatever lock keeps the runner away).
pub fn check_manual_install_target(path: &Path) -> Result<(), FinishError> {
    let disk = FileDisk::open_read_only(path).map_err(FinishError::Unreadable)?;
    let length = disk.size().map_err(|_| unreadable("size"))?;
    let source = CheckedStorage::new(disk).map_err(|_| unreadable("storage"))?;
    check_manual_install_disk(&source, length)
}

/// The check on the first `disk_len` bytes of `source`.
pub fn check_manual_install_disk<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
) -> Result<(), FinishError> {
    // The ESP is written by the guest: only `EFI/Microsoft/Boot` is walked and
    // only the two names are looked up; no file is followed to its contents.
    let found = find_esp_files(
        source,
        disk_len,
        &BOOT_DIRECTORY,
        &[BOOT_MANAGER, BOOT_CONFIGURATION],
    )
    .map_err(|error| match error {
        EspInspectError::Gpt(_) => FinishError::Incomplete(FinishCheck::Gpt),
        EspInspectError::NoEsp => FinishError::Incomplete(FinishCheck::EspMissing),
        EspInspectError::EspVolume(ImportError::Storage(_)) | EspInspectError::Storage(_) => {
            unreadable("storage_io")
        }
        EspInspectError::EspVolume(_) => FinishError::Incomplete(FinishCheck::EspNotFat),
    })?;
    // `found[i]` is the length of a non-empty file with a valid first cluster.
    if found[0].is_none() {
        return Err(FinishError::Incomplete(FinishCheck::BootManager));
    }
    if found[1].is_none() {
        return Err(FinishError::Incomplete(FinishCheck::BootConfiguration));
    }
    Ok(())
}

fn unreadable(what: &str) -> FinishError {
    FinishError::Unreadable(io::Error::other(format!("target {what} unreadable")))
}

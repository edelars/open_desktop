//! The input limits of an installation (the same rules as
//! `tests/compat/windows_install.py` and `tools/build/od8prep.cmd`).
//!
//! `od8prep.cmd` runs in WinPE and refuses to partition unless `diskpart`
//! shows exactly three online disks, exactly one of which is the requested
//! size in whole GB (the target), and it knows the other two only as "not
//! the target". So the host must present a target of exactly N GiB and make
//! the installation medium and the payload disk smaller than 32 GiB. This
//! module checks that before anything is started, instead of letting the guest
//! shut itself down.

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const GIB: u64 = 1024 * 1024 * 1024;
/// The smallest target the product offers, and its default.
pub const MIN_TARGET_GIB: u32 = 64;
pub const DEFAULT_TARGET_GIB: u32 = 64;
/// `diskpart` prints disks of 1024 GiB and more in TB, which `od8prep.cmd` does not match.
pub const MAX_TARGET_GIB: u32 = 1023;
/// The medium and the payload disk must be smaller than this, so that they never
/// match a target size the guest looks for.
pub const OTHER_DISK_LIMIT_BYTES: u64 = 32 * GIB;
/// The runner's `--disk` option separates flags with a comma.
pub const FORBIDDEN_PATH_CHAR: char = ',';

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiskRole {
    InstallMedia,
    Target,
    Payload,
    Data,
    /// The UEFI variable store file; not a disk, but it must not be one.
    Nvram,
}

impl fmt::Display for DiskRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InstallMedia => "installation medium",
            Self::Target => "target disk",
            Self::Payload => "payload disk",
            Self::Data => "data disk",
            Self::Nvram => "NVRAM file",
        })
    }
}

#[derive(Debug)]
pub enum LimitError {
    /// The requested target size is outside `MIN_TARGET_GIB..=MAX_TARGET_GIB`.
    TargetSizeRequest {
        gib: u32,
    },
    /// The target file is not exactly the requested number of GiB.
    TargetSizeMismatch {
        expected_gib: u32,
        actual_bytes: u64,
    },
    /// A disk other than the target is 32 GiB or larger.
    DiskTooLarge {
        role: DiskRole,
        bytes: u64,
    },
    /// A path is not a regular file (a directory, a device, a FIFO, a link to one).
    NotRegularFile(DiskRole),
    /// A file with more than one hard link: a second name could change it
    /// behind the installation's back.
    MultipleLinks(DiskRole),
    /// A path is not absolute.
    RelativePath(DiskRole),
    /// Two of the files are the same file.
    SharedFile {
        first: DiskRole,
        second: DiskRole,
    },
    /// The first attempt needs a blank target: the first 34 sectors (protective
    /// MBR, primary GPT) and the last 33 (backup GPT) are all zero, and the file
    /// is at least 67 sectors long.
    TargetNotPristine,
    /// A path the runner cannot take in `--disk path[,ro]`.
    PathHasComma(DiskRole),
    Io {
        role: DiskRole,
        error: io::Error,
    },
}

impl fmt::Display for LimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetSizeRequest { gib } => write!(
                f,
                "target size {gib} GiB is outside {MIN_TARGET_GIB}..={MAX_TARGET_GIB} GiB"
            ),
            Self::TargetSizeMismatch {
                expected_gib,
                actual_bytes,
            } => write!(
                f,
                "target disk must be exactly {expected_gib} GiB, it is {actual_bytes} bytes"
            ),
            Self::DiskTooLarge { role, bytes } => {
                write!(f, "{role} must be smaller than 32 GiB, it is {bytes} bytes")
            }
            Self::NotRegularFile(role) => write!(f, "{role} is not a regular file"),
            Self::MultipleLinks(role) => write!(f, "{role} has more than one hard link"),
            Self::RelativePath(role) => write!(f, "{role} path is not absolute"),
            Self::SharedFile { first, second } => {
                write!(f, "{first} and {second} are the same file")
            }
            Self::TargetNotPristine => {
                f.write_str("target must be the blank file made for this installation")
            }
            Self::PathHasComma(role) => write!(f, "{role} path contains a comma"),
            Self::Io { role, error } => write!(f, "{role}: {error}"),
        }
    }
}

impl std::error::Error for LimitError {}

/// The size of the target the user asked for.
pub fn check_target_request(gib: u32) -> Result<(), LimitError> {
    if (MIN_TARGET_GIB..=MAX_TARGET_GIB).contains(&gib) {
        Ok(())
    } else {
        Err(LimitError::TargetSizeRequest { gib })
    }
}

/// Sizes in bytes of the three disks of an installation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiskSizes {
    pub media: u64,
    pub target: u64,
    pub payload: u64,
}

/// The size rules of `od8prep.cmd` for a target of `target_gib` GiB.
pub fn check_install_disk_sizes(sizes: DiskSizes, target_gib: u32) -> Result<(), LimitError> {
    check_target_request(target_gib)?;
    if sizes.target != u64::from(target_gib) * GIB {
        return Err(LimitError::TargetSizeMismatch {
            expected_gib: target_gib,
            actual_bytes: sizes.target,
        });
    }
    for (role, bytes) in [
        (DiskRole::InstallMedia, sizes.media),
        (DiskRole::Payload, sizes.payload),
    ] {
        if bytes >= OTHER_DISK_LIMIT_BYTES {
            return Err(LimitError::DiskTooLarge { role, bytes });
        }
    }
    Ok(())
}

/// Whether the target may already hold data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetCondition {
    /// The first attempt: a sparse file with no allocated blocks.
    Pristine,
    /// A later attempt or a resumed one.
    Existing,
}

/// The files of one installation, by role.
pub struct InstallFiles<'a> {
    pub media: &'a Path,
    pub target: &'a Path,
    pub payload: &'a Path,
    /// The NVRAM file the runner reads and writes; it must exist, be an
    /// ordinary file of its own and not be any of the disks.
    pub nvram: &'a Path,
}

/// Everything that can be checked about the files before a launch: absolute
/// paths without commas, regular files with one hard link each, sizes,
/// distinct files (the NVRAM is none of the disks), and (first attempt) a
/// blank target.
pub fn check_install_files(
    files: &InstallFiles<'_>,
    target_gib: u32,
    condition: TargetCondition,
) -> Result<(), LimitError> {
    let roles = [
        (DiskRole::InstallMedia, files.media),
        (DiskRole::Target, files.target),
        (DiskRole::Payload, files.payload),
        (DiskRole::Nvram, files.nvram),
    ];
    let mut metadata = Vec::new();
    for (role, path) in roles {
        if !path.is_absolute() {
            return Err(LimitError::RelativePath(role));
        }
        if path.to_string_lossy().contains(FORBIDDEN_PATH_CHAR) {
            return Err(LimitError::PathHasComma(role));
        }
        // A symbolic link is followed: the runner opens what it points to.
        let meta = fs::metadata(path).map_err(|error| LimitError::Io { role, error })?;
        if !meta.is_file() {
            return Err(LimitError::NotRegularFile(role));
        }
        if meta.nlink() != 1 {
            return Err(LimitError::MultipleLinks(role));
        }
        metadata.push((role, meta));
    }
    for (index, (first, a)) in metadata.iter().enumerate() {
        for (second, b) in &metadata[index + 1..] {
            if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                return Err(LimitError::SharedFile {
                    first: *first,
                    second: *second,
                });
            }
        }
    }
    let [(_, media), (_, target), (_, payload), _] = metadata.as_slice() else {
        unreachable!("four roles were listed");
    };
    check_install_disk_sizes(
        DiskSizes {
            media: media.len(),
            target: target.len(),
            payload: payload.len(),
        },
        target_gib,
    )?;
    if condition == TargetCondition::Pristine {
        check_target_blank(files.target)?;
    }
    Ok(())
}

/// The files of one manual installation: there is no payload disk, and the
/// guest does not look for the target by size (`od8prep.cmd` does not run).
pub struct ManualInstallFiles<'a> {
    pub media: &'a Path,
    pub target: &'a Path,
    pub nvram: &'a Path,
}

/// [`check_install_files`] for a manual installation: absolute paths without
/// commas, regular files with one hard link each, distinct files, a target of a
/// whole number of GiB within `MIN_TARGET_GIB..=MAX_TARGET_GIB`, a medium
/// below 32 GiB is **not** required (the user picks the disk in Setup), and
/// (first attempt) a blank target.
pub fn check_manual_install_files(
    files: &ManualInstallFiles<'_>,
    condition: TargetCondition,
) -> Result<(), LimitError> {
    let roles = [
        (DiskRole::InstallMedia, files.media),
        (DiskRole::Target, files.target),
        (DiskRole::Nvram, files.nvram),
    ];
    let mut metadata = Vec::new();
    for (role, path) in roles {
        metadata.push((role, regular_file_metadata(role, path)?));
    }
    for (index, (first, a)) in metadata.iter().enumerate() {
        for (second, b) in &metadata[index + 1..] {
            if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                return Err(LimitError::SharedFile {
                    first: *first,
                    second: *second,
                });
            }
        }
    }
    let target = &metadata[1].1;
    if target.len() % GIB != 0 {
        return Err(LimitError::TargetSizeMismatch {
            expected_gib: u32::try_from(target.len() / GIB).unwrap_or(u32::MAX),
            actual_bytes: target.len(),
        });
    }
    check_target_request(u32::try_from(target.len() / GIB).unwrap_or(u32::MAX))?;
    if condition == TargetCondition::Pristine {
        check_target_blank(files.target)?;
    }
    Ok(())
}

/// Whether `target` is the blank file a first `PREPARE_INSTALL` needs (the
/// protection rule 1 of the installed disk, ADR-0034): an absolute path without
/// a comma, a regular file with one hard link whose **first 34 sectors and last
/// 33 sectors are all zero** (no protective MBR, no primary GPT, no backup GPT:
/// nothing that makes a disk a Windows disk). That does not depend on the file
/// system holding sparse files (`st_blocks` is not looked at). A disk with a
/// partition table, an installed system, is [`LimitError::TargetNotPristine`],
/// and so is a file shorter than 67 sectors (both areas cannot be shown blank);
/// data in the middle of a disk with no table is not noticed (a disk of ours
/// always gets its tables first).
pub fn check_target_pristine(target: &Path) -> Result<(), LimitError> {
    regular_file_metadata(DiskRole::Target, target)?;
    check_target_blank(target)
}

/// The sectors a disk's partition tables occupy before any partition: the
/// protective MBR (LBA 0), the GPT header (LBA 1) and the table (LBA 2..33).
const TABLE_AREA_BYTES: usize = 34 * 512;
/// The backup GPT at the end of the disk: the table (33 sectors counted back
/// from the last, with the header in the last one).
const BACKUP_AREA_BYTES: usize = 33 * 512;

fn check_target_blank(target: &Path) -> Result<(), LimitError> {
    use std::os::unix::fs::FileExt;
    let io_error = |error| LimitError::Io {
        role: DiskRole::Target,
        error,
    };
    let file = fs::File::open(target).map_err(io_error)?;
    let length = file.metadata().map_err(io_error)?.len();
    // A file shorter than both areas is not a disk of ours (ours are at least
    // 64 GiB) and cannot be shown blank: not pristine.
    if length < (TABLE_AREA_BYTES + BACKUP_AREA_BYTES) as u64 {
        return Err(LimitError::TargetNotPristine);
    }
    for (offset, size) in [
        (0, TABLE_AREA_BYTES),
        (length - BACKUP_AREA_BYTES as u64, BACKUP_AREA_BYTES),
    ] {
        let mut area = vec![0u8; size];
        file.read_exact_at(&mut area, offset).map_err(io_error)?;
        if area.iter().any(|&byte| byte != 0) {
            return Err(LimitError::TargetNotPristine);
        }
    }
    Ok(())
}

/// The path rules and the metadata of a regular file (a symbolic link is
/// followed: the runner opens what it points to).
fn regular_file_metadata(role: DiskRole, path: &Path) -> Result<fs::Metadata, LimitError> {
    if !path.is_absolute() {
        return Err(LimitError::RelativePath(role));
    }
    if path.to_string_lossy().contains(FORBIDDEN_PATH_CHAR) {
        return Err(LimitError::PathHasComma(role));
    }
    let meta = fs::metadata(path).map_err(|error| LimitError::Io { role, error })?;
    if !meta.is_file() {
        return Err(LimitError::NotRegularFile(role));
    }
    if meta.nlink() != 1 {
        return Err(LimitError::MultipleLinks(role));
    }
    Ok(meta)
}

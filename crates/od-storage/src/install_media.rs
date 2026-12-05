//! Host-side conversion of an installer image into a GPT disk with one FAT32
//! partition of the Microsoft Basic Data type (an ESP before S7-32 slice V).
//! The ISO-9660 and UDF input subsets are defined by ADR-0012.
//!
//! The same GPT and FAT32 writer also builds a payload disk (a Microsoft Basic
//! Data partition, so that Windows assigns a drive letter) from host files, and
//! extends a converted installation disk by files into a new disk.

use crate::io::{BackendError, CheckedStorage, StorageBackend, StorageCapabilities, StorageError};
use std::ops::ControlFlow;

mod composite;
mod fat32;
mod gpt;
mod iso9660;
mod reader;
mod tree;
mod udf;
mod wim;

pub use composite::CompositeSource;
pub use wim::{Edition, parse_editions_xml};

/// Fixed reasons are safe to put in tool output without exposing image data.
#[derive(Debug)]
pub enum ImportError {
    Corrupt(&'static str),
    Unsupported(&'static str),
    Storage(StorageError),
    Output(&'static str),
}

/// The reason of the [`ImportError::Output`] that a cancelling observer causes.
pub const CANCELLED: &str = "cancelled";

impl ImportError {
    /// Whether the operation stopped because the observer asked it to.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Output(CANCELLED))
    }
}

/// Which pass of [`InstallMedia::write_and_verify_observed`] is running.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WritePhase {
    /// Writing the disk.
    Write,
    /// Reading it back and comparing with a second emission.
    Verify,
}

/// A progress report: `done` of `total` bytes of this phase. `total` is the
/// number of bytes the writer puts (the disk is sparse between them), so it
/// is at most [`InstallMedia::disk_bytes`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteProgress {
    pub phase: WritePhase,
    pub done: u64,
    pub total: u64,
}

/// Reports are made about every this many bytes, and at the start and the end of a phase.
const REPORT_STEP: u64 = 1024 * 1024;

/// Validated source tree and output layout. Planning opens no output.
pub struct InstallMedia {
    volume: fat32::Volume,
    disk_sectors: u32,
    partition: gpt::Partition,
}

/// A file to add to a planned disk. Its bytes are the range
/// `source_offset..source_offset + length` of the source object that is later
/// passed to [`InstallMedia::write_and_verify`].
#[derive(Clone, Copy, Debug)]
pub struct AddedFile<'a> {
    /// Path inside the volume, components separated by `/`.
    pub path: &'a str,
    pub source_offset: u64,
    pub length: u64,
}

const INSTALL_LABEL: [u8; 11] = *b"OD INSTALL ";

impl InstallMedia {
    /// Plans the conversion of the ISO in `source` (the whole object; any
    /// backend works, for example one over a descriptor that the caller opened).
    pub fn from_iso<B: StorageBackend>(source: &CheckedStorage<B>) -> Result<Self, ImportError> {
        let tree = read_iso_tree(source, true)?;
        Self::plan(tree, source.size()?, INSTALL_LABEL, 0, gpt::INSTALL)
    }

    /// Plans the conversion of an ISO together with files to add, in one pass.
    ///
    /// The first `iso_len` bytes of `source` are the ISO and the added files'
    /// bytes are elsewhere in `source` (typically after it; see
    /// [`CompositeSource`]). The parent directory of each file must already be
    /// in the ISO and no file may exist at its path.
    ///
    /// The result is the one that [`from_iso`](Self::from_iso) followed by one
    /// [`from_converted_disk`](Self::from_converted_disk) per file, in the
    /// order given, writes with the same identity, without those intermediate
    /// copies of the disk. That includes the FAT cluster size, which
    /// each step of the chain chooses from the size of its input.
    pub fn from_iso_with_files<B: StorageBackend>(
        source: &CheckedStorage<B>,
        iso_len: u64,
        additions: &[AddedFile<'_>],
    ) -> Result<Self, ImportError> {
        let mut entries = read_iso_tree(&iso_window(source, iso_len)?, true)?;
        let mut plan = Self::plan(entries.clone(), iso_len, INSTALL_LABEL, 0, gpt::INSTALL)?;
        for added in additions {
            tree::insert_file(&mut entries, added.path, added_file(source, added)?, false)?;
            // The chain's next input is the disk just planned plus the file.
            let hint = plan
                .disk_bytes()
                .checked_add(added.length)
                .ok_or(ImportError::Unsupported("fat_capacity"))?;
            plan = Self::plan(entries.clone(), hint, INSTALL_LABEL, 0, gpt::INSTALL)?;
        }
        Ok(plan)
    }

    /// Plans a copy of a disk made by this module with extra files. The first
    /// `disk_len` bytes of `source` are that disk; the added files' bytes are
    /// elsewhere in `source`. The parent directory of each file must already
    /// exist and no file may exist at its path. The copy keeps the partition
    /// type of the disk: Microsoft Basic Data, or ESP for a medium converted
    /// before S7-32 slice V.
    pub fn from_converted_disk<B: StorageBackend>(
        source: &CheckedStorage<B>,
        disk_len: u64,
        additions: &[AddedFile<'_>],
    ) -> Result<Self, ImportError> {
        let disk = reader::read(source, disk_len)?;
        let partition = [gpt::INSTALL, gpt::ESP]
            .into_iter()
            .find(|partition| partition.type_guid() == disk.partition_type)
            .ok_or(ImportError::Unsupported("media_partition_type"))?;
        let mut entries = disk.entries;
        for added in additions {
            tree::insert_file(&mut entries, added.path, added_file(source, added)?, false)?;
        }
        Self::plan(entries, source.size()?, disk.label, 0, partition)
    }

    /// Plans a payload disk: one Microsoft Basic Data partition with a FAT32
    /// volume labelled `label` (1 to 11 characters of A-Z, 0-9, `_`, `-`)
    /// holding `files`, with at least `spare_bytes` of free space after them.
    pub fn payload_disk<B: StorageBackend>(
        source: &CheckedStorage<B>,
        label: &str,
        spare_bytes: u64,
        files: &[AddedFile<'_>],
    ) -> Result<Self, ImportError> {
        Self::payload_disk_with_partition(source, label, spare_bytes, files, gpt::BASIC_DATA)
    }

    /// Plans a Windows guest-tools disk with its own GPT partition name.
    pub fn tools_disk<B: StorageBackend>(
        source: &CheckedStorage<B>,
        label: &str,
        spare_bytes: u64,
        files: &[AddedFile<'_>],
    ) -> Result<Self, ImportError> {
        Self::payload_disk_with_partition(source, label, spare_bytes, files, gpt::TOOLS_DATA)
    }

    fn payload_disk_with_partition<B: StorageBackend>(
        source: &CheckedStorage<B>,
        label: &str,
        spare_bytes: u64,
        files: &[AddedFile<'_>],
        partition: gpt::Partition,
    ) -> Result<Self, ImportError> {
        let label = volume_label(label)?;
        let mut entries = Vec::new();
        for added in files {
            tree::insert_file(&mut entries, added.path, added_file(source, added)?, true)?;
        }
        let size_hint = source
            .size()?
            .checked_add(spare_bytes)
            .ok_or(ImportError::Unsupported("fat_capacity"))?;
        Self::plan(entries, size_hint, label, spare_bytes, partition)
    }

    fn plan(
        entries: Vec<tree::Entry>,
        size_hint: u64,
        label: [u8; 11],
        spare_bytes: u64,
        partition: gpt::Partition,
    ) -> Result<Self, ImportError> {
        let volume = fat32::Volume::plan(entries, size_hint, label, spare_bytes)?;
        let disk_sectors =
            gpt::disk_sectors(volume.sectors()).ok_or(ImportError::Unsupported("fat_capacity"))?;
        Ok(Self {
            volume,
            disk_sectors,
            partition,
        })
    }

    pub fn disk_bytes(&self) -> u64 {
        u64::from(self.disk_sectors) * 512
    }

    pub fn file_count(&self) -> u32 {
        self.volume.files
    }

    /// The source must be the same unchanged object used for planning. Writes to
    /// an empty destination, flushes file contents, and then verifies the bytes
    /// used by the GPT, FAT32 and copied files before the caller publishes it.
    pub fn write_and_verify<S: StorageBackend, D: StorageBackend>(
        &self,
        source: &CheckedStorage<S>,
        destination: &mut CheckedStorage<D>,
        identity: u64,
    ) -> Result<(), ImportError> {
        self.write_and_verify_observed(source, destination, identity, &mut |_| {
            ControlFlow::Continue(())
        })
    }

    /// [`write_and_verify`](Self::write_and_verify) with an observer.
    ///
    /// `observer` is called at the start and the end of each [`WritePhase`] and
    /// about every MiB in between, always after a block has been written or
    /// compared. Returning `ControlFlow::Break(())` cancels: nothing more is
    /// read or written and the result is `ImportError::Output(CANCELLED)`
    /// (see [`ImportError::is_cancelled`]). What is in `destination` then is
    /// incomplete and the caller discards it; this crate creates no files.
    /// The observer runs on the calling thread.
    pub fn write_and_verify_observed<S: StorageBackend, D: StorageBackend>(
        &self,
        source: &CheckedStorage<S>,
        destination: &mut CheckedStorage<D>,
        identity: u64,
        observer: &mut dyn FnMut(WriteProgress) -> ControlFlow<()>,
    ) -> Result<(), ImportError> {
        if destination.size()? != 0 {
            return Err(ImportError::Output("target_not_empty"));
        }
        if !destination.capabilities().file_durability {
            return Err(ImportError::Output("durability_unavailable"));
        }
        let total = self.emitted_bytes();
        destination.set_len(self.disk_bytes())?;
        let mut progress = Progress::new(WritePhase::Write, total, observer);
        progress.start()?;
        self.emit(source, identity, |offset, bytes| {
            destination.write_all_at(offset, bytes)?;
            progress.advance(bytes.len() as u64)
        })?;
        progress.finish()?;
        destination.flush_file_durable()?;

        let mut check = Vec::new();
        let mut progress = Progress::new(WritePhase::Verify, total, observer);
        progress.start()?;
        self.emit(source, identity, |offset, bytes| {
            check.resize(bytes.len(), 0);
            destination.read_exact_at(offset, &mut check)?;
            if check != bytes {
                return Err(ImportError::Output("verification_failed"));
            }
            progress.advance(bytes.len() as u64)
        })?;
        progress.finish()
    }

    /// Bytes the writer puts into the disk (`disk_bytes` less the zero gaps).
    fn emitted_bytes(&self) -> u64 {
        gpt::emitted_bytes() + self.volume.emitted_bytes()
    }

    fn emit<B: StorageBackend>(
        &self,
        source: &CheckedStorage<B>,
        identity: u64,
        mut put: impl FnMut(u64, &[u8]) -> Result<(), ImportError>,
    ) -> Result<(), ImportError> {
        gpt::emit(self.disk_sectors, identity, self.partition, &mut put)?;
        self.volume.emit(source, identity, put)
    }
}

/// Counts the bytes of one phase and calls the observer.
struct Progress<'a> {
    phase: WritePhase,
    total: u64,
    done: u64,
    reported: u64,
    observer: &'a mut dyn FnMut(WriteProgress) -> ControlFlow<()>,
}

impl<'a> Progress<'a> {
    fn new(
        phase: WritePhase,
        total: u64,
        observer: &'a mut dyn FnMut(WriteProgress) -> ControlFlow<()>,
    ) -> Self {
        Self {
            phase,
            total,
            done: 0,
            reported: 0,
            observer,
        }
    }

    fn report(&mut self) -> Result<(), ImportError> {
        self.reported = self.done;
        let report = WriteProgress {
            phase: self.phase,
            done: self.done,
            total: self.total,
        };
        match (self.observer)(report) {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(()) => Err(ImportError::Output(CANCELLED)),
        }
    }

    fn start(&mut self) -> Result<(), ImportError> {
        self.report()
    }

    fn advance(&mut self, bytes: u64) -> Result<(), ImportError> {
        self.done += bytes;
        if self.done - self.reported >= REPORT_STEP {
            self.report()?;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), ImportError> {
        if self.done != self.reported || self.done == 0 {
            self.report()?;
        }
        Ok(())
    }
}

/// The tree of the ISO in `source`; the install image is split into SWM parts
/// when `split` is set (that is what [`InstallMedia::from_iso`] writes).
fn read_iso_tree<B: StorageBackend>(
    source: &CheckedStorage<B>,
    split: bool,
) -> Result<Vec<tree::Entry>, ImportError> {
    let mut tree = if udf::recognize(source)? {
        udf::read(source)?
    } else {
        iso9660::read(source)?
    };
    if split {
        wim::split_install_wim(source, &mut tree)?;
    }
    Ok(tree)
}

/// The first `len` bytes of `source` as an object of its own, so that the
/// ISO readers (which size the volume by the object) do not see the files
/// appended behind it.
struct Window<'a, B: StorageBackend> {
    source: &'a CheckedStorage<B>,
    len: u64,
}

impl<B: StorageBackend> StorageBackend for Window<'_, B> {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities::read_only(self.len)
    }

    fn size(&self) -> Result<u64, BackendError> {
        Ok(self.len)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        if offset >= self.len {
            return Ok(0);
        }
        let count = buf.len().min((self.len - offset) as usize);
        self.source
            .read_exact_at(offset, &mut buf[..count])
            // The typed I/O error of the source passes through (kind and
            // `errno`); any other refusal is a plain `Other`.
            .map_err(|error| match error {
                StorageError::Io { kind, os_error, .. } => BackendError::Io { kind, os_error },
                _ => BackendError::Io {
                    kind: std::io::ErrorKind::Other,
                    os_error: None,
                },
            })?;
        Ok(count)
    }

    fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> Result<usize, BackendError> {
        Err(BackendError::Unsupported)
    }
}

fn iso_window<B: StorageBackend>(
    source: &CheckedStorage<B>,
    len: u64,
) -> Result<CheckedStorage<Window<'_, B>>, ImportError> {
    if len > source.size()? {
        return Err(ImportError::Corrupt("media_read_bounds"));
    }
    Ok(CheckedStorage::new(Window { source, len })?)
}

/// The editions of the Windows installation image in an ISO, by image index.
///
/// Reads `sources/install.wim` of the ISO in `source` without unpacking: only
/// the header and the XML metadata resource are read. Typed errors, never a
/// panic: `Unsupported("install_esd")` when the ISO has only `install.esd`,
/// `Unsupported("install_image_missing")` when it has neither, `Corrupt(..)`
/// for a damaged header, resource or image count.
pub fn install_editions<B: StorageBackend>(
    source: &CheckedStorage<B>,
) -> Result<Vec<Edition>, ImportError> {
    let tree = read_iso_tree(source, false)?;
    wim::editions(source, &tree)
}

fn added_file<B: StorageBackend>(
    source: &CheckedStorage<B>,
    added: &AddedFile<'_>,
) -> Result<tree::File, ImportError> {
    let end = added
        .source_offset
        .checked_add(added.length)
        .ok_or(ImportError::Corrupt("media_read_bounds"))?;
    if end > source.size()? {
        return Err(ImportError::Corrupt("media_read_bounds"));
    }
    let extents = if added.length == 0 {
        Vec::new()
    } else {
        vec![tree::Extent {
            offset: added.source_offset,
            length: added.length,
        }]
    };
    tree::File::new(added.length, extents)
}

fn volume_label(label: &str) -> Result<[u8; 11], ImportError> {
    if label.is_empty()
        || label.len() > 11
        || !label
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
    {
        return Err(ImportError::Unsupported("volume_label"));
    }
    let mut out = [b' '; 11];
    out[..label.len()].copy_from_slice(label.as_bytes());
    Ok(out)
}

/// One file of a disk read back with [`list_disk`].
pub struct ListedFile {
    /// Path inside the volume, components separated by `/`.
    pub path: String,
    pub length: u64,
    file: tree::File,
}

impl ListedFile {
    /// The whole file; for files up to 256 MiB.
    pub fn read_to_vec<B: StorageBackend>(
        &self,
        source: &CheckedStorage<B>,
    ) -> Result<Vec<u8>, ImportError> {
        if self.length > 256 * 1024 * 1024 {
            return Err(ImportError::Unsupported("media_read_size"));
        }
        let mut bytes = vec![0; self.length as usize];
        self.read_exact_at(source, 0, &mut bytes)?;
        Ok(bytes)
    }

    /// Read a bounded range of this file through its validated FAT extents.
    pub fn read_exact_at<B: StorageBackend>(
        &self,
        source: &CheckedStorage<B>,
        offset: u64,
        output: &mut [u8],
    ) -> Result<(), ImportError> {
        if offset
            .checked_add(output.len() as u64)
            .is_none_or(|end| end > self.length)
        {
            return Err(ImportError::Corrupt("media_extent_length"));
        }
        let mut done = 0;
        while done < output.len() {
            let (physical, available) = self
                .file
                .locate(offset + done as u64)
                .ok_or(ImportError::Corrupt("media_extent_length"))?;
            let count = (output.len() - done).min(available.min(1 << 20) as usize);
            source.read_exact_at(physical, &mut output[done..done + count])?;
            done += count;
        }
        Ok(())
    }
}

/// Contents of a disk made by this module.
pub struct DiskListing {
    /// FAT volume label without trailing spaces.
    pub label: String,
    /// GPT partition type of the only partition, in on-disk byte order.
    pub partition_type: [u8; 16],
    pub directories: Vec<String>,
    pub files: Vec<ListedFile>,
}

/// Reads back a disk made by this module (the first `disk_len` bytes of
/// `source`) through the GPT and FAT32 structures only.
pub fn list_disk<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
) -> Result<DiskListing, ImportError> {
    let disk = reader::read(source, disk_len)?;
    let mut listing = DiskListing {
        label: String::from_utf8_lossy(&disk.label)
            .trim_end_matches(' ')
            .to_owned(),
        partition_type: disk.partition_type,
        directories: Vec::new(),
        files: Vec::new(),
    };
    flatten(disk.entries, "", &mut listing);
    Ok(listing)
}

pub use reader::EspInspectError;

/// The files `names` in `directory` (components below the root) of the EFI
/// System Partition of a GPT disk of any layout (for example an installed
/// Windows with its recovery, ESP, MSR and system partitions), as their
/// lengths. The primary GPT is checked, the first partition of the ESP type is
/// read as FAT32 through its structures only, and each name is looked up in its
/// directory: **nothing else of the volume is read**, no tree is built and no
/// file's cluster chain is followed. `None` for a name that is missing, is a
/// directory, is empty, or whose first cluster is outside the volume.
///
/// The ESP is written by the guest, so the parse is bounded (its work and
/// memory by the volume's size; a volume that cross-links its chains is refused
/// with `EspVolume(Unsupported("media_budget"))`) and tolerant of damage
/// outside the directory looked at. Read-only; the backup GPT is not examined.
pub fn find_esp_files<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
    directory: &[&str],
    names: &[&str],
) -> Result<Vec<Option<u64>>, EspInspectError> {
    Ok(reader::find_in_esp(source, disk_len, directory, names)?
        .into_iter()
        .map(|found| found.map(|(length, _)| length))
        .collect())
}

/// The files `wanted` (name, and the longest length that is resolved) in
/// `directory` of a disk this module writes (a payload disk), by name; the
/// tree is not built and only the named files' chains are followed. Bounded
/// like [`find_esp_files`] (the payload disk is written by the guest too). A
/// file longer than its limit is `Unsupported("media_read_size")`.
pub fn find_disk_files<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
    directory: &[&str],
    wanted: &[(&str, u64)],
) -> Result<Vec<Option<ListedFile>>, ImportError> {
    Ok(reader::find_in_disk(source, disk_len, directory, wanted)?
        .into_iter()
        .zip(wanted)
        .map(|(found, (name, _))| {
            let (length, file) = found?;
            let path = directory
                .iter()
                .copied()
                .chain([*name])
                .collect::<Vec<_>>()
                .join("/");
            Some(ListedFile {
                path,
                length,
                file: file.expect("a file with a limit is resolved"),
            })
        })
        .collect())
}

fn flatten(entries: Vec<tree::Entry>, prefix: &str, listing: &mut DiskListing) {
    for entry in entries {
        let path = format!("{prefix}{}", entry.name.display());
        match entry.contents {
            tree::Contents::Directory(children) => {
                listing.directories.push(path.clone());
                flatten(children, &format!("{path}/"), listing);
            }
            tree::Contents::File(tree::FileData::Source(file)) => listing.files.push(ListedFile {
                path,
                length: file.length,
                file,
            }),
            tree::Contents::File(tree::FileData::SplitWim(_)) => {}
        }
    }
}

impl From<StorageError> for ImportError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

#[cfg(test)]
mod tests;

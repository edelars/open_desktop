//! Reads back the GPT and FAT32 layout that this module writes (ESP or Microsoft
//! Basic Data partition), to extend a converted installation disk by files and
//! to check a written disk. It accepts only that layout: one partition at the fixed start, 512-byte
//! sectors, FAT32 with two FATs and no deleted-entry recovery.

use std::collections::HashSet;

use crate::crc32::crc32;
use crate::io::{CheckedStorage, StorageBackend};

use super::ImportError;
use super::fat32::MAX_FAT_BYTES;
use super::gpt::{self, PARTITION_START};
use super::tree::{Contents, Entry, Extent, File, FileData, Name};

const SECTOR: u64 = 512;
const MAX_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 1 << 20;
const FAT_END: u32 = 0x0fff_fff8;

pub(super) struct Disk {
    pub(super) label: [u8; 11],
    pub(super) partition_type: [u8; 16],
    pub(super) entries: Vec<Entry>,
}

fn corrupt(reason: &'static str) -> ImportError {
    ImportError::Corrupt(reason)
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    let mut raw = [0; 8];
    raw.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(raw)
}

/// More chain steps than a sane volume has clusters: a valid FAT chain belongs
/// to one object, so all the chains of a parse together take at most
/// `cluster_count` steps. Every directory of a parse is read once (a lookup
/// finds all the names it is asked for in one pass over the directory), so a
/// large directory costs its own clusters and no more; the few spare steps are
/// only a margin for a volume whose count is rounded down.
const CHAIN_STEP_SLACK: u64 = 16;

/// Where [`Volume::chain`] stops following a chain, checked **at every step**
/// so that a hostile chain of millions of clusters never builds its whole
/// extent list first.
#[derive(Clone, Copy)]
enum Stop {
    /// A file: enough clusters to hold this many bytes; the rest of the chain
    /// is not followed (the bytes beyond the length are not read).
    EnoughFor(u64),
    /// A directory: the whole chain up to its end, but no more than this many
    /// bytes (more is `media_directory_size`).
    AtMost(u64),
}

struct Volume<'a, B: StorageBackend> {
    source: &'a CheckedStorage<B>,
    data_base: u64,
    cluster_bytes: u64,
    cluster_count: u32,
    fat: Vec<u32>,
    /// What is left of the chain-step budget of this parse (see
    /// [`CHAIN_STEP_SLACK`]). Every step of every chain, of directories and
    /// files alike, is paid from it; a hostile volume (guest-written) that
    /// cross-links chains, repeats a long chain in many entries or loops runs
    /// out of it and is refused with `Unsupported("media_budget")`, in time
    /// and memory bounded by the size of the volume.
    steps_left: std::cell::Cell<u64>,
}

/// Why the ESP of a disk could not be read ([`read_esp`]).
#[derive(Debug)]
pub enum EspInspectError {
    /// There is no usable primary GPT (the reason names what is wrong).
    Gpt(&'static str),
    /// The GPT has no partition of the EFI System Partition type.
    NoEsp,
    /// The ESP is not a FAT32 volume this reader understands (or reading it failed).
    EspVolume(ImportError),
    /// Reading the GPT failed.
    Storage(crate::io::StorageError),
}

impl From<crate::io::StorageError> for EspInspectError {
    fn from(error: crate::io::StorageError) -> Self {
        Self::Storage(error)
    }
}

/// The first `disk_len` bytes of `source` as a GPT disk of **any** layout (an
/// installed Windows has several partitions): the primary GPT is checked (header
/// and table CRCs), and the first partition of the ESP type is returned as
/// `(first LBA, sectors, type)`. Read-only; the backup GPT is not looked at.
fn esp_partition<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
) -> Result<(u64, u64, [u8; 16]), EspInspectError> {
    if disk_len < 34 * SECTOR || !disk_len.is_multiple_of(SECTOR) {
        return Err(EspInspectError::Gpt("disk_size"));
    }
    let mut header = [0; 512];
    source.read_exact_at(SECTOR, &mut header)?;
    if &header[..8] != b"EFI PART" || le32(&header, 12) != 92 || le64(&header, 24) != 1 {
        return Err(EspInspectError::Gpt("header"));
    }
    let stored_crc = le32(&header, 16);
    let mut checked = header;
    checked[16..20].fill(0);
    if crc32(&checked[..92]) != stored_crc {
        return Err(EspInspectError::Gpt("header_crc"));
    }
    let table_lba = le64(&header, 72);
    let count = le32(&header, 80);
    if table_lba < 2 || count == 0 || count > 128 || le32(&header, 84) != 128 {
        return Err(EspInspectError::Gpt("table"));
    }
    let table_bytes = u64::from(count) * 128;
    let table_end = table_lba
        .checked_mul(SECTOR)
        .and_then(|start| start.checked_add(table_bytes));
    if table_end.is_none_or(|end| end > disk_len) {
        return Err(EspInspectError::Gpt("table"));
    }
    let mut table = vec![0; table_bytes as usize];
    source.read_exact_at(table_lba * SECTOR, &mut table)?;
    if crc32(&table) != le32(&header, 88) {
        return Err(EspInspectError::Gpt("table_crc"));
    }
    let esp = table
        .as_chunks::<128>()
        .0
        .iter()
        .find(|entry| entry[..16] == gpt::ESP.type_guid())
        .ok_or(EspInspectError::NoEsp)?;
    let first = le64(esp, 32);
    let last = le64(esp, 40);
    let end = last
        .checked_add(1)
        .and_then(|sectors| sectors.checked_mul(SECTOR));
    if first < 34 || last < first || end.is_none_or(|end| end > disk_len) {
        return Err(EspInspectError::Gpt("esp_bounds"));
    }
    let mut partition_type = [0; 16];
    partition_type.copy_from_slice(&esp[..16]);
    Ok((first, last - first + 1, partition_type))
}

/// What [`find_in_esp`] and [`find_in_disk`] give for a name: the length and,
/// when asked for, the extents.
pub(super) type FoundFile = Option<(u64, Option<File>)>;

/// The files `names` in `directory` of the ESP of a GPT disk of any layout, by
/// name, without building the directory tree or following any file's chain.
/// All the work is bounded by the size of the volume (see [`Volume`]'s budget).
pub(super) fn find_in_esp<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
    directory: &[&str],
    names: &[&str],
) -> Result<Vec<FoundFile>, EspInspectError> {
    let (first, sectors, _) = esp_partition(source, disk_len)?;
    let (volume, _) = open_volume(source, first, sectors).map_err(EspInspectError::EspVolume)?;
    let names: Vec<(&str, Option<u64>)> = names.iter().map(|name| (*name, None)).collect();
    volume
        .find_files(directory, &names)
        .map_err(EspInspectError::EspVolume)
}

/// The files `wanted` (name and the longest length whose extents are resolved)
/// in `directory` of a disk this module writes (one partition), without
/// building the tree. Bounded like [`find_in_esp`].
pub(super) fn find_in_disk<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
    directory: &[&str],
    wanted: &[(&str, u64)],
) -> Result<Vec<FoundFile>, ImportError> {
    let (first, sectors) = single_partition(source, disk_len)?;
    let (volume, _) = open_volume(source, first, sectors)?;
    let wanted: Vec<(&str, Option<u64>)> = wanted
        .iter()
        .map(|(name, limit)| (*name, Some(*limit)))
        .collect();
    volume.find_files(directory, &wanted)
}

/// The first `disk_len` bytes of `source` must be the disk.
pub(super) fn read<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
) -> Result<Disk, ImportError> {
    let (first, partition_sectors, partition_type) = single_partition_type(source, disk_len)?;
    read_volume(source, first, partition_sectors, partition_type)
}

/// The partition of a disk this module writes, as `(first LBA, sectors)`.
fn single_partition<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
) -> Result<(u64, u64), ImportError> {
    single_partition_type(source, disk_len).map(|(first, sectors, _)| (first, sectors))
}

fn single_partition_type<B: StorageBackend>(
    source: &CheckedStorage<B>,
    disk_len: u64,
) -> Result<(u64, u64, [u8; 16]), ImportError> {
    if disk_len < (u64::from(PARTITION_START) + 1) * SECTOR || !disk_len.is_multiple_of(SECTOR) {
        return Err(corrupt("media_disk_size"));
    }
    let mut header = [0; 512];
    source.read_exact_at(SECTOR, &mut header)?;
    if &header[..8] != b"EFI PART" || le32(&header, 12) != 92 {
        return Err(corrupt("media_gpt_header"));
    }
    let stored_crc = le32(&header, 16);
    let mut checked = header;
    checked[16..20].fill(0);
    if crc32(&checked[..92]) != stored_crc {
        return Err(corrupt("media_gpt_crc"));
    }
    if le64(&header, 72) != 2 || le32(&header, 80) == 0 || le32(&header, 84) != 128 {
        return Err(corrupt("media_gpt_table"));
    }
    if le32(&header, 80) > 128 {
        return Err(ImportError::Unsupported("media_gpt_table"));
    }
    let mut table = vec![0; (le32(&header, 80) * 128) as usize];
    source.read_exact_at(2 * SECTOR, &mut table)?;
    if crc32(&table) != le32(&header, 88) {
        return Err(corrupt("media_gpt_crc"));
    }
    let entry = &table[..128];
    let first = le64(entry, 32);
    let last = le64(entry, 40);
    // Both values come from the disk: a hostile last LBA must not overflow.
    let partition_end = last
        .checked_add(1)
        .and_then(|sectors| sectors.checked_mul(SECTOR));
    if first != u64::from(PARTITION_START)
        || last < first
        || partition_end.is_none_or(|end| end > disk_len)
    {
        return Err(ImportError::Unsupported("media_partition_layout"));
    }
    // Now first <= last < disk_len / SECTOR, so these cannot overflow.
    let partition_sectors = last - first + 1;
    if table[128..].iter().any(|&byte| byte != 0) {
        return Err(ImportError::Unsupported("media_partition_layout"));
    }
    let mut partition_type = [0; 16];
    partition_type.copy_from_slice(&entry[..16]);
    if partition_type != gpt::ESP.type_guid() && partition_type != gpt::BASIC_DATA.type_guid() {
        return Err(ImportError::Unsupported("media_partition_type"));
    }
    Ok((first, partition_sectors, partition_type))
}

/// The FAT32 volume in the partition that starts at LBA `first` and has
/// `partition_sectors` sectors, both already checked against the disk's size.
fn read_volume<B: StorageBackend>(
    source: &CheckedStorage<B>,
    first: u64,
    partition_sectors: u64,
    partition_type: [u8; 16],
) -> Result<Disk, ImportError> {
    let (volume, label) = open_volume(source, first, partition_sectors)?;
    let mut seen = 0;
    let mut visited = HashSet::new();
    let entries = volume.directory(2, 0, &mut seen, &mut visited)?;
    Ok(Disk {
        label,
        partition_type,
        entries,
    })
}

/// Checks the boot sector and reads the FAT of the volume in the partition
/// (see [`read_volume`]); no directory is read yet.
fn open_volume<B: StorageBackend>(
    source: &CheckedStorage<B>,
    first: u64,
    partition_sectors: u64,
) -> Result<(Volume<'_, B>, [u8; 11]), ImportError> {
    let base = first * SECTOR;
    let mut boot = [0; 512];
    source.read_exact_at(base, &mut boot)?;
    if boot[510..] != [0x55, 0xaa] || &boot[82..90] != b"FAT32   " {
        return Err(corrupt("media_fat_boot"));
    }
    let cluster_sectors = u64::from(boot[13]);
    let reserved = u64::from(le16(&boot, 14));
    let fats = u64::from(boot[16]);
    let total = u64::from(le32(&boot, 32));
    let fat_sectors = u64::from(le32(&boot, 36));
    if le16(&boot, 11) != 512
        || cluster_sectors == 0
        || !cluster_sectors.is_power_of_two()
        || fats != 2
        || reserved == 0
        || fat_sectors == 0
        || le32(&boot, 44) != 2
        || u64::from(le32(&boot, 28)) != first
        || le16(&boot, 17) != 0
        || le16(&boot, 19) != 0
        || total > partition_sectors
    {
        return Err(ImportError::Unsupported("media_fat_layout"));
    }
    let overhead = fats
        .checked_mul(fat_sectors)
        .and_then(|fat_area| fat_area.checked_add(reserved))
        .ok_or(ImportError::Unsupported("media_fat_layout"))?;
    let fat_bytes_len = fat_sectors
        .checked_mul(SECTOR)
        .ok_or(ImportError::Unsupported("media_fat_layout"))?;
    if total <= overhead || fat_bytes_len > MAX_FAT_BYTES {
        return Err(ImportError::Unsupported("media_fat_layout"));
    }
    let cluster_count = u32::try_from((total - overhead) / cluster_sectors)
        .map_err(|_| ImportError::Unsupported("media_fat_layout"))?;
    if u64::from(cluster_count) + 2 > fat_bytes_len / 4 {
        return Err(corrupt("media_fat_size"));
    }
    // overhead < total <= partition_sectors, so the FATs and the data area lie
    // inside the partition that was checked against disk_len above.
    // Only the entries of clusters that exist: the FAT is usually larger.
    let mut fat_bytes = vec![0; (u64::from(cluster_count) as usize + 2) * 4];
    source.read_exact_at(base + reserved * SECTOR, &mut fat_bytes)?;
    let fat = fat_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word) & 0x0fff_ffff)
        .collect();
    let volume = Volume {
        source,
        data_base: base + overhead * SECTOR,
        cluster_bytes: cluster_sectors * SECTOR,
        cluster_count,
        fat,
        steps_left: std::cell::Cell::new(u64::from(cluster_count) + CHAIN_STEP_SLACK),
    };
    let mut label = [0; 11];
    label.copy_from_slice(&boot[71..82]);
    Ok((volume, label))
}

impl<B: StorageBackend> Volume<'_, B> {
    /// Extents of the cluster chain starting at `first` and the bytes they hold,
    /// as far as `stop` says (see [`Stop`]).
    fn chain(&self, first: u32, stop: Stop) -> Result<(Vec<Extent>, u64), ImportError> {
        let mut extents: Vec<Extent> = Vec::new();
        let mut cluster = first;
        let mut capacity = 0;
        for _ in 0..self.cluster_count {
            let left = self.steps_left.get();
            if left == 0 {
                return Err(ImportError::Unsupported("media_budget"));
            }
            self.steps_left.set(left - 1);
            if cluster < 2 || cluster >= self.cluster_count + 2 {
                return Err(corrupt("media_fat_chain"));
            }
            let offset = u64::from(cluster - 2)
                .checked_mul(self.cluster_bytes)
                .and_then(|inside| inside.checked_add(self.data_base))
                .ok_or(corrupt("media_fat_chain"))?;
            match extents.last_mut() {
                Some(last) if last.offset.checked_add(last.length) == Some(offset) => {
                    last.length += self.cluster_bytes;
                }
                _ => extents.push(Extent {
                    offset,
                    length: self.cluster_bytes,
                }),
            }
            capacity += self.cluster_bytes;
            match stop {
                Stop::EnoughFor(needed) if capacity >= needed => return Ok((extents, capacity)),
                Stop::AtMost(most) if capacity > most => {
                    return Err(ImportError::Unsupported("media_directory_size"));
                }
                _ => {}
            }
            let next = self.fat[cluster as usize];
            if next >= FAT_END {
                return Ok((extents, capacity));
            }
            cluster = next;
        }
        Err(corrupt("media_fat_loop"))
    }

    fn file(&self, first: u32, length: u32) -> Result<File, ImportError> {
        if length == 0 {
            return File::new(0, Vec::new());
        }
        if first == 0 {
            return Err(corrupt("media_fat_chain"));
        }
        let length = u64::from(length);
        let (mut extents, capacity) = self.chain(first, Stop::EnoughFor(length))?;
        if capacity < length {
            return Err(corrupt("media_fat_chain"));
        }
        let mut excess = capacity - length;
        while excess != 0 {
            let last = extents.last_mut().ok_or(corrupt("media_fat_chain"))?;
            let cut = excess.min(last.length);
            last.length -= cut;
            excess -= cut;
            if last.length == 0 {
                extents.pop();
            }
        }
        File::new(length, extents)
    }

    /// The raw bytes of the directory whose chain starts at `first`.
    fn directory_bytes(&self, first: u32) -> Result<Vec<u8>, ImportError> {
        let (extents, capacity) = self.chain(first, Stop::AtMost(MAX_DIRECTORY_BYTES))?;
        let mut bytes = Vec::with_capacity(capacity as usize);
        for extent in &extents {
            let start = bytes.len();
            bytes.resize(start + extent.length as usize, 0);
            self.source
                .read_exact_at(extent.offset, &mut bytes[start..])?;
        }
        Ok(bytes)
    }

    /// The entries called `wanted` (compared without regard to case) in the
    /// directory at `first`, all found by walking its rows **once**: nothing is
    /// built and no chain of a file is followed. The result has one slot per
    /// wanted name (the first entry of that name, `None` for none). The scan is
    /// lenient about the other entries: one whose long name cannot be read (a
    /// character beyond ASCII, an orphaned or damaged long-name slot) is tried
    /// by its short name only and otherwise skipped, so unrelated damage never
    /// hides the entry looked for.
    fn lookup_all(&self, first: u32, wanted: &[&str]) -> Result<Vec<Option<Found>>, ImportError> {
        let bytes = self.directory_bytes(first)?;
        let mut results: Vec<Option<Found>> = wanted.iter().map(|_| None).collect();
        let mut missing = wanted.len();
        let mut long: Option<LongName> = None;
        let mut damaged = false;
        for row in bytes.as_chunks::<32>().0 {
            if missing == 0 || row[0] == 0 {
                break;
            }
            if row[0] == 0xe5 {
                long = None;
                damaged = false;
                continue;
            }
            let attributes = row[11];
            if attributes & 0x3f == 0x0f {
                if long
                    .get_or_insert_with(LongName::default)
                    .push(row)
                    .is_err()
                {
                    long = None;
                    damaged = true;
                }
                continue;
            }
            let pending = long.take();
            let damaged = std::mem::take(&mut damaged);
            if attributes & 0x08 != 0 || row[..2] == *b". " || row[..3] == *b".. " {
                continue;
            }
            let mut short = [0; 11];
            short.copy_from_slice(&row[..11]);
            let long_name = match pending {
                Some(long) if !damaged => long.finish(&short).ok().map(Name::Long),
                _ => None,
            };
            let name = long_name.unwrap_or(Name::Short(short));
            for (slot, wanted) in results.iter_mut().zip(wanted) {
                if slot.is_none() && name.eq_ignore_ascii_case(wanted) {
                    *slot = Some(Found {
                        directory: attributes & 0x10 != 0,
                        cluster: (u32::from(le16(row, 20)) << 16) | u32::from(le16(row, 26)),
                        length: le32(row, 28),
                    });
                    missing -= 1;
                }
            }
        }
        Ok(results)
    }

    /// One name of [`lookup_all`](Self::lookup_all).
    fn lookup(&self, first: u32, wanted: &str) -> Result<Option<Found>, ImportError> {
        Ok(self.lookup_all(first, &[wanted])?.pop().flatten())
    }

    /// The first cluster of the directory `path` below the root (empty path:
    /// the root), or `None` if a component is missing or is not a directory.
    fn directory_at(&self, path: &[&str]) -> Result<Option<u32>, ImportError> {
        let mut cluster = 2;
        for name in path {
            match self.lookup(cluster, name)? {
                Some(found) if found.directory && self.is_cluster(found.cluster) => {
                    cluster = found.cluster;
                }
                _ => return Ok(None),
            }
        }
        Ok(Some(cluster))
    }

    fn is_cluster(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster < self.cluster_count + 2
    }

    /// The files `names` of the directory `directory`, found by name in one
    /// pass over it (see [`lookup_all`](Self::lookup_all)). `None` for a missing name, for a
    /// directory, and for a file whose first cluster is outside the volume (and,
    /// when only lengths are asked for, for an empty file). With a limit in `names` the chain of that file is resolved
    /// (`media_read_size` above the limit); without one only the length is given.
    fn find_files(
        &self,
        directory: &[&str],
        names: &[(&str, Option<u64>)],
    ) -> Result<Vec<FoundFile>, ImportError> {
        let Some(dir) = self.directory_at(directory)? else {
            return Ok(names.iter().map(|_| None).collect());
        };
        let wanted: Vec<&str> = names.iter().map(|(name, _)| *name).collect();
        let entries = self.lookup_all(dir, &wanted)?;
        let mut found = Vec::new();
        for ((_, limit), entry) in names.iter().zip(entries) {
            let entry = entry.filter(|entry| {
                // An empty file has no cluster; a caller that reads the file
                // (a limit) may ask for one, a caller of lengths only may not.
                !entry.directory
                    && if limit.is_some() {
                        entry.length == 0 || self.is_cluster(entry.cluster)
                    } else {
                        entry.length > 0 && self.is_cluster(entry.cluster)
                    }
            });
            found.push(match (entry, limit) {
                (None, _) => None,
                (Some(entry), None) => Some((u64::from(entry.length), None)),
                (Some(entry), Some(limit)) => {
                    if u64::from(entry.length) > *limit {
                        return Err(ImportError::Unsupported("media_read_size"));
                    }
                    let file = self.file(entry.cluster, entry.length)?;
                    Some((u64::from(entry.length), Some(file)))
                }
            });
        }
        Ok(found)
    }

    fn directory(
        &self,
        first: u32,
        depth: usize,
        seen: &mut usize,
        visited: &mut HashSet<u32>,
    ) -> Result<Vec<Entry>, ImportError> {
        if depth > MAX_DEPTH {
            return Err(ImportError::Unsupported("media_directory_depth"));
        }
        // A directory entry that points at an ancestor (or at a directory read
        // before) would be followed again and again.
        if !visited.insert(first) {
            return Err(corrupt("media_directory_cycle"));
        }
        let bytes = self.directory_bytes(first)?;
        let mut entries = Vec::new();
        let mut long: Option<LongName> = None;
        for row in bytes.as_chunks::<32>().0 {
            if row[0] == 0 {
                break;
            }
            if row[0] == 0xe5 {
                long = None;
                continue;
            }
            let attributes = row[11];
            if attributes & 0x3f == 0x0f {
                long.get_or_insert_with(LongName::default).push(row)?;
                continue;
            }
            let pending = long.take();
            if attributes & 0x08 != 0 || row[..2] == *b". " || row[..3] == *b".. " {
                continue;
            }
            *seen += 1;
            if *seen > MAX_ENTRIES {
                return Err(ImportError::Unsupported("media_entry_count"));
            }
            let mut short = [0; 11];
            short.copy_from_slice(&row[..11]);
            let name = match pending {
                Some(long) => Name::Long(long.finish(&short)?),
                None => Name::Short(short),
            };
            let cluster = (u32::from(le16(row, 20)) << 16) | u32::from(le16(row, 26));
            let contents = if attributes & 0x10 != 0 {
                if cluster < 2 {
                    return Err(corrupt("media_fat_chain"));
                }
                Contents::Directory(self.directory(cluster, depth + 1, seen, visited)?)
            } else {
                Contents::File(FileData::Source(self.file(cluster, le32(row, 28))?))
            };
            entries.push(Entry { name, contents });
        }
        Ok(entries)
    }
}

/// A directory entry found by name.
struct Found {
    directory: bool,
    cluster: u32,
    length: u32,
}

/// Long-name slots in the order they appear on disk (last part first).
#[derive(Default)]
struct LongName {
    slots: Vec<(u8, [u16; 13])>,
    checksum: u8,
    total: usize,
}

impl LongName {
    fn push(&mut self, row: &[u8]) -> Result<(), ImportError> {
        const OFFSETS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        let order = row[0] & 0x3f;
        if row[0] & 0x40 != 0 {
            if !self.slots.is_empty() || order == 0 || order > 20 {
                return Err(corrupt("media_fat_lfn"));
            }
            self.total = usize::from(order);
            self.checksum = row[13];
        } else if self.slots.is_empty()
            || self.checksum != row[13]
            || order + 1 != self.slots[self.slots.len() - 1].0
        {
            return Err(corrupt("media_fat_lfn"));
        }
        let mut units = [0; 13];
        for (unit, offset) in units.iter_mut().zip(OFFSETS) {
            *unit = le16(row, offset);
        }
        self.slots.push((order, units));
        Ok(())
    }

    fn finish(self, short: &[u8; 11]) -> Result<String, ImportError> {
        let sum = short
            .iter()
            .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte));
        if self.slots.len() != self.total
            || self.slots[self.slots.len() - 1].0 != 1
            || sum != self.checksum
        {
            return Err(corrupt("media_fat_lfn"));
        }
        let mut name = String::new();
        'slots: for (_, units) in self.slots.iter().rev() {
            for &unit in units {
                match unit {
                    0 => break 'slots,
                    0x20..=0x7e => name.push(char::from(unit as u8)),
                    _ => return Err(ImportError::Unsupported("media_name_charset")),
                }
            }
        }
        if name.is_empty() {
            return Err(corrupt("media_fat_lfn"));
        }
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install_media::{AddedFile, InstallMedia, list_disk};
    use crate::io::StorageCapabilities;
    use crate::testing::memory::MemoryStorage;

    const DISK_START: usize = PARTITION_START as usize * SECTOR as usize;

    /// A written payload disk with the file `sub/a.txt`.
    fn sample_disk() -> Vec<u8> {
        let source = CheckedStorage::new(MemoryStorage::new_read_only(b"hello")).unwrap();
        let files = [AddedFile {
            path: "sub/a.txt",
            source_offset: 0,
            length: 5,
        }];
        let media = InstallMedia::payload_disk(&source, "DATA", 1 << 20, &files).unwrap();
        write(&media, &source)
    }

    /// Writes a planned disk to memory and returns its bytes.
    fn write(media: &InstallMedia, source: &CheckedStorage<MemoryStorage>) -> Vec<u8> {
        let mut capabilities = StorageCapabilities::read_write(64 << 20);
        capabilities.file_durability = true;
        let mut backend = MemoryStorage::with_capabilities(&[], capabilities);
        backend.set_flush_file_ok();
        let mut target = CheckedStorage::new(backend).unwrap();
        media.write_and_verify(source, &mut target, 7).unwrap();
        target.into_backend().ok().unwrap().bytes().to_vec()
    }

    fn list(bytes: &[u8]) -> Result<crate::install_media::DiskListing, ImportError> {
        let source = CheckedStorage::new(MemoryStorage::new_read_only(bytes)).unwrap();
        list_disk(&source, bytes.len() as u64)
    }

    /// Recomputes the table and header CRCs after the test changed them.
    fn fix_crcs(disk: &mut [u8]) {
        let count = le32(&disk[512..], 80) as usize;
        let table = crc32(&disk[1024..1024 + count * 128]);
        disk[512 + 88..512 + 92].copy_from_slice(&table.to_le_bytes());
        disk[512 + 16..512 + 20].fill(0);
        let header = crc32(&disk[512..512 + 92]);
        disk[512 + 16..512 + 20].copy_from_slice(&header.to_le_bytes());
    }

    fn set_partition_last(disk: &mut [u8], last: u64) {
        disk[1024 + 40..1024 + 48].copy_from_slice(&last.to_le_bytes());
        fix_crcs(disk);
    }

    fn data_base(disk: &[u8]) -> usize {
        let boot = &disk[DISK_START..DISK_START + 512];
        let reserved = le16(boot, 14) as usize;
        let fat_sectors = le32(boot, 36) as usize;
        DISK_START + (reserved + 2 * fat_sectors) * 512
    }

    fn cluster_offset(disk: &[u8], cluster: u32) -> usize {
        let cluster_bytes = disk[DISK_START + 13] as usize * 512;
        data_base(disk) + (cluster as usize - 2) * cluster_bytes
    }

    /// Offset of the first short entry with these attributes in a directory.
    fn find_row(disk: &[u8], directory: usize, attributes: u8) -> usize {
        (0..16)
            .map(|row| directory + row * 32)
            .find(|&at| disk[at] != 0 && disk[at + 11] != 0x0f && disk[at + 11] == attributes)
            .unwrap()
    }

    fn point_to(disk: &mut [u8], row: usize, cluster: u32) {
        disk[row + 11] = 0x10;
        disk[row + 20..row + 22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        disk[row + 26..row + 28].copy_from_slice(&(cluster as u16).to_le_bytes());
    }

    /// A disk with the Windows boot files in `EFI/Microsoft/Boot`.
    fn boot_files_disk(names: &[&str]) -> Vec<u8> {
        let source = CheckedStorage::new(MemoryStorage::new_read_only(b"hello")).unwrap();
        let files: Vec<AddedFile<'_>> = names
            .iter()
            .map(|path| AddedFile {
                path,
                source_offset: 0,
                length: 5,
            })
            .collect();
        let media = InstallMedia::payload_disk(&source, "SYSTEM", 1 << 20, &files).unwrap();
        write(&media, &source)
    }

    /// Makes the volume the **second** partition of a table that also has a
    /// Microsoft Reserved partition before it, as an installed Windows does,
    /// with `volume_type` as the volume's partition type.
    fn behind_a_reserved_partition(mut disk: Vec<u8>, volume_type: [u8; 16]) -> Vec<u8> {
        const RESERVED: [u8; 16] = [
            0x16, 0xe3, 0xc9, 0xe3, 0x5c, 0x0b, 0xb8, 0x4d, 0x81, 0x7d, 0xf9, 0x2d, 0xf0, 0x02,
            0x15, 0xae,
        ];
        let volume: [u8; 128] = disk[1024..1152].try_into().unwrap();
        disk[1024..1152].fill(0);
        disk[1024..1040].copy_from_slice(&RESERVED);
        disk[1024 + 16..1024 + 32].fill(0x11);
        disk[1024 + 32..1024 + 40].copy_from_slice(&64u64.to_le_bytes());
        disk[1024 + 40..1024 + 48].copy_from_slice(&2047u64.to_le_bytes());
        disk[1152..1280].copy_from_slice(&volume);
        disk[1152..1168].copy_from_slice(&volume_type);
        fix_crcs(&mut disk);
        disk
    }

    const BOOT_DIR: [&str; 3] = ["EFI", "Microsoft", "Boot"];

    fn esp_find(bytes: &[u8]) -> Result<Vec<Option<u64>>, EspInspectError> {
        let source = CheckedStorage::new(MemoryStorage::new_read_only(bytes)).unwrap();
        crate::install_media::find_esp_files(
            &source,
            bytes.len() as u64,
            &BOOT_DIR,
            &["bootmgfw.efi", "BCD"],
        )
    }

    #[test]
    fn the_esp_is_found_behind_other_partitions() {
        let names = ["EFI/Microsoft/Boot/bootmgfw.efi", "EFI/Microsoft/Boot/BCD"];
        let disk = behind_a_reserved_partition(boot_files_disk(&names), gpt::ESP.type_guid());
        // The one-partition reader refuses this layout, `find_esp_files` reads it.
        assert!(list(&disk).is_err());
        assert_eq!(esp_find(&disk).unwrap(), [Some(5), Some(5)]);
        // The converted medium itself (one ESP-typed partition) reads the same way.
        let mut one = boot_files_disk(&names);
        one[1024..1040].copy_from_slice(&gpt::ESP.type_guid());
        fix_crcs(&mut one);
        assert_eq!(esp_find(&one).unwrap(), [Some(5), Some(5)]);
        // Names are looked up without regard to case, in their own directory only.
        let other = boot_files_disk(&["EFI/Boot/bootmgfw.efi", "EFI/Microsoft/Boot/bcd"]);
        let mut other = behind_a_reserved_partition(other, gpt::ESP.type_guid());
        assert_eq!(esp_find(&other).unwrap(), [None, Some(5)]);
        // No such directory: nothing found, and it is not an error.
        other = behind_a_reserved_partition(boot_files_disk(&["EFI/x.bin"]), gpt::ESP.type_guid());
        assert_eq!(esp_find(&other).unwrap(), [None, None]);
    }

    #[test]
    fn find_esp_files_says_which_part_is_wrong() {
        let names = ["EFI/Microsoft/Boot/bootmgfw.efi"];
        let good = behind_a_reserved_partition(boot_files_disk(&names), gpt::ESP.type_guid());
        assert_eq!(esp_find(&good).unwrap(), [Some(5), None]);
        // No GPT at all.
        let zeros = vec![0; good.len()];
        assert!(matches!(
            esp_find(&zeros),
            Err(EspInspectError::Gpt("header"))
        ));
        // A damaged header or table.
        let mut bad = good.clone();
        bad[512 + 40] ^= 1;
        assert!(matches!(
            esp_find(&bad),
            Err(EspInspectError::Gpt("header_crc"))
        ));
        let mut bad = good.clone();
        bad[1024 + 16] ^= 1;
        assert!(matches!(
            esp_find(&bad),
            Err(EspInspectError::Gpt("table_crc"))
        ));
        // No partition of the ESP type: the volume is Microsoft Basic Data.
        let basic = behind_a_reserved_partition(boot_files_disk(&names), gpt::INSTALL.type_guid());
        assert!(matches!(esp_find(&basic), Err(EspInspectError::NoEsp)));
        // An ESP whose boot sector is not FAT32.
        let mut bad = good.clone();
        bad[DISK_START + 510] = 0;
        assert!(matches!(
            esp_find(&bad),
            Err(EspInspectError::EspVolume(ImportError::Corrupt(
                "media_fat_boot"
            )))
        ));
        // A partition that ends beyond the disk.
        let mut bad = good.clone();
        bad[1152 + 40..1152 + 48].copy_from_slice(&u64::MAX.to_le_bytes());
        fix_crcs(&mut bad);
        assert!(matches!(
            esp_find(&bad),
            Err(EspInspectError::Gpt("esp_bounds"))
        ));
        // Too short to hold a GPT.
        assert!(matches!(
            esp_find(&good[..4096]),
            Err(EspInspectError::Gpt("disk_size"))
        ));
    }

    /// A backend over bytes that counts what is read from it.
    struct Counting {
        bytes: Vec<u8>,
        reads: std::sync::atomic::AtomicU64,
        read_bytes: std::sync::atomic::AtomicU64,
    }

    impl Counting {
        fn new(bytes: &[u8]) -> Self {
            Self {
                bytes: bytes.to_vec(),
                reads: Default::default(),
                read_bytes: Default::default(),
            }
        }
    }

    impl StorageBackend for Counting {
        fn capabilities(&self) -> StorageCapabilities {
            StorageCapabilities::read_only(self.bytes.len() as u64)
        }
        fn size(&self) -> Result<u64, crate::io::BackendError> {
            Ok(self.bytes.len() as u64)
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, crate::io::BackendError> {
            use std::sync::atomic::Ordering::Relaxed;
            let Some(rest) = self.bytes.get(offset as usize..) else {
                return Ok(0);
            };
            let count = rest.len().min(buf.len());
            buf[..count].copy_from_slice(&rest[..count]);
            self.reads.fetch_add(1, Relaxed);
            self.read_bytes.fetch_add(count as u64, Relaxed);
            Ok(count)
        }
        fn write_at(&mut self, _: u64, _: &[u8]) -> Result<usize, crate::io::BackendError> {
            Err(crate::io::BackendError::Unsupported)
        }
    }

    /// `find_esp_files` on `bytes`, with the number of reads and bytes read.
    fn counted_find(bytes: &[u8]) -> (Result<Vec<Option<u64>>, EspInspectError>, u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        let source = CheckedStorage::new(Counting::new(bytes)).unwrap();
        let found = crate::install_media::find_esp_files(
            &source,
            bytes.len() as u64,
            &BOOT_DIR,
            &["bootmgfw.efi", "BCD"],
        );
        let backend = source.into_backend().ok().unwrap();
        (
            found,
            backend.reads.load(Relaxed),
            backend.read_bytes.load(Relaxed),
        )
    }

    /// Offsets of the directory rows of the files that `boot_files_disk` made
    /// out of five-byte sources.
    fn file_rows(disk: &[u8]) -> Vec<usize> {
        (data_base(disk)..disk.len() - 32)
            .step_by(32)
            .filter(|&at| {
                disk[at] != 0
                    && disk[at] != 0xe5
                    && disk[at + 11] == 0x20
                    && le32(&disk[at..], 28) == 5
            })
            .collect()
    }

    fn fat_offset(disk: &[u8]) -> usize {
        DISK_START + le16(&disk[DISK_START..], 14) as usize * 512
    }

    fn row_cluster(disk: &[u8], row: usize) -> u32 {
        u32::from(le16(&disk[row..], 26)) | u32::from(le16(&disk[row..], 20)) << 16
    }

    /// Chains all the clusters of the `files` one after another and makes
    /// every one of them start that chain with its whole length: N files
    /// that each cost N chain steps.
    fn cross_link(disk: &mut [u8], rows: &[usize]) {
        let clusters: Vec<u32> = rows.iter().map(|&row| row_cluster(disk, row)).collect();
        let fat = fat_offset(disk);
        for pair in clusters.windows(2) {
            let at = fat + pair[0] as usize * 4;
            disk[at..at + 4].copy_from_slice(&pair[1].to_le_bytes());
        }
        let last = fat + *clusters.last().unwrap() as usize * 4;
        disk[last..last + 4].copy_from_slice(&0x0fff_ffffu32.to_le_bytes());
        let cluster_bytes = disk[DISK_START + 13] as u32 * 512;
        for &row in rows {
            disk[row + 28..row + 32]
                .copy_from_slice(&(clusters.len() as u32 * cluster_bytes).to_le_bytes());
            let first = clusters[0];
            disk[row + 20..row + 22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
            disk[row + 26..row + 28].copy_from_slice(&(first as u16).to_le_bytes());
        }
    }

    /// Undoes `behind_a_reserved_partition`: the volume is the only partition
    /// again, as the one-partition reader (`list_disk`) wants it.
    fn one_partition(disk: &[u8]) -> Vec<u8> {
        let mut one = disk.to_vec();
        one[1024..1152].copy_from_slice(&disk[1152..1280]);
        one[1152..1280].fill(0);
        fix_crcs(&mut one);
        one
    }

    fn many_files_disk(count: usize) -> Vec<u8> {
        let mut names: Vec<String> = (0..count)
            .map(|index| format!("EFI/Microsoft/Boot/file{index}.bin"))
            .collect();
        names.push("EFI/Microsoft/Boot/bootmgfw.efi".to_owned());
        names.push("EFI/Microsoft/Boot/BCD".to_owned());
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        behind_a_reserved_partition(boot_files_disk(&refs), gpt::ESP.type_guid())
    }

    #[test]
    fn a_volume_whose_files_share_one_long_chain_is_refused_by_the_tree_parse_and_cheap_to_look_in()
    {
        let mut disk = many_files_disk(400);
        let rows = file_rows(&disk);
        assert_eq!(rows.len(), 402);
        cross_link(&mut disk, &rows);
        // The tree parse would follow 402 chains of 402 clusters: the budget
        // (about the number of clusters) stops it long before.
        let tree = list(&one_partition(&disk));
        assert!(
            matches!(tree, Err(ImportError::Unsupported("media_budget"))),
            "{:?}",
            tree.err()
        );
        // The lookup follows no chain at all: it reads the FAT and three
        // small directories, and the answer is what the entries say.
        let (found, reads, bytes) = counted_find(&disk);
        assert_eq!(found.unwrap().len(), 2);
        assert!(reads <= 64, "{reads} reads");
        // The FAT (4 bytes a cluster) is most of it.
        assert!(bytes <= 1 << 20, "{bytes} bytes read");
    }

    /// A volume over `disk` (the one `boot_files_disk` and friends make), for
    /// tests that look at the volume's own accounting.
    fn with_volume<R>(disk: &[u8], check: impl FnOnce(&Volume<'_, MemoryStorage>) -> R) -> R {
        let source = CheckedStorage::new(MemoryStorage::new_read_only(disk)).unwrap();
        let first = (DISK_START / 512) as u64;
        let sectors = (disk.len() / 512) as u64 - first;
        let (volume, _) = open_volume(&source, first, sectors).unwrap();
        check(&volume)
    }

    #[test]
    fn a_chain_stops_at_its_bound_step_by_step_and_not_after_the_whole_chain() {
        let mut disk = many_files_disk(1);
        // A chain of 40 clusters, none next to the previous one in the extent
        // sense: 2 -> 4 -> 6 -> ... (the extent list would grow by one a step).
        let fat = fat_offset(&disk);
        let clusters: Vec<u32> = (0..40).map(|index| 2 + 2 * index).collect();
        for pair in clusters.windows(2) {
            let at = fat + pair[0] as usize * 4;
            disk[at..at + 4].copy_from_slice(&pair[1].to_le_bytes());
        }
        let last = fat + *clusters.last().unwrap() as usize * 4;
        disk[last..last + 4].copy_from_slice(&0x0fff_ffffu32.to_le_bytes());
        with_volume(&disk, |volume| {
            let cluster_bytes = volume.cluster_bytes;
            let start = volume.steps_left.get();
            // A directory: the fourth cluster is the first beyond three, and
            // no step after it is taken.
            let result = volume.chain(2, Stop::AtMost(3 * cluster_bytes));
            assert!(matches!(
                result,
                Err(ImportError::Unsupported("media_directory_size"))
            ));
            assert_eq!(start - volume.steps_left.get(), 4);
            // A file: enough clusters for its length, the rest is not followed.
            let start = volume.steps_left.get();
            let (extents, capacity) = volume
                .chain(2, Stop::EnoughFor(2 * cluster_bytes + 1))
                .unwrap();
            assert_eq!((extents.len(), capacity), (3, 3 * cluster_bytes));
            assert_eq!(start - volume.steps_left.get(), 3);
            // The whole chain, when the bound allows it.
            let (extents, _) = volume.chain(2, Stop::AtMost(u64::MAX)).unwrap();
            assert_eq!(extents.len(), 40);
        });
    }

    #[test]
    fn all_the_names_of_a_directory_are_found_in_one_pass_over_it() {
        let disk = many_files_disk(3000);
        let steps = |names: &[(&str, Option<u64>)]| {
            with_volume(&disk, |volume| {
                let start = volume.steps_left.get();
                let found = volume.find_files(&BOOT_DIR, names).unwrap();
                assert!(found.iter().all(Option::is_some));
                start - volume.steps_left.get()
            })
        };
        let one = steps(&[("BCD", None)]);
        let two = steps(&[("bootmgfw.efi", None), ("BCD", None)]);
        let three = steps(&[("bootmgfw.efi", None), ("BCD", None), ("file7.bin", None)]);
        assert!(one > 3, "{one}: the directory must span clusters");
        assert_eq!((one, one), (two, three));
    }

    #[test]
    fn a_chain_that_loops_on_itself_ends_with_an_error_and_reads_nothing_more() {
        let mut disk = many_files_disk(1);
        // The root directory's cluster points at itself.
        let fat = fat_offset(&disk);
        disk[fat + 2 * 4..fat + 2 * 4 + 4].copy_from_slice(&2u32.to_le_bytes());
        let (found, reads, bytes) = counted_find(&disk);
        assert!(
            matches!(found, Err(EspInspectError::EspVolume(_))),
            "{found:?}"
        );
        assert!(reads <= 64 && bytes <= 1 << 20, "{reads} {bytes}");
    }

    #[test]
    fn a_big_boot_directory_is_one_linear_read() {
        let disk = many_files_disk(3000);
        let (found, reads, bytes) = counted_find(&disk);
        assert_eq!(found.unwrap(), [Some(5), Some(5)]);
        // The directory rows (a few hundred KiB at most), the FAT, the GPT.
        assert!(reads <= 128, "{reads} reads");
        assert!(bytes <= disk.len() as u64 / 4, "{bytes} bytes read");
    }

    #[test]
    fn deep_nesting_is_refused_by_the_tree_parse_and_never_walked_by_the_lookup() {
        let path = (0..40)
            .map(|level| format!("d{level}"))
            .collect::<Vec<_>>()
            .join("/");
        let disk = boot_files_disk(&[&format!("{path}/f.bin")]);
        assert!(matches!(
            list(&disk),
            Err(ImportError::Unsupported("media_directory_depth"))
        ));
        // A lookup of a directory that is not there stops at the first level.
        let mut esp = disk.clone();
        esp[1024..1040].copy_from_slice(&gpt::ESP.type_guid());
        fix_crcs(&mut esp);
        let (found, reads, _) = counted_find(&esp);
        assert_eq!(found.unwrap(), [None, None]);
        assert!(reads <= 32, "{reads} reads");
    }

    #[test]
    fn damage_elsewhere_in_the_esp_does_not_hide_the_boot_files() {
        let names = ["EFI/Microsoft/Boot/bootmgfw.efi", "EFI/Microsoft/Boot/BCD"];
        let mut disk = behind_a_reserved_partition(boot_files_disk(&names), gpt::ESP.type_guid());
        // In the root directory, after the real entries: a long-name slot with
        // a character beyond ASCII, then the short entry that it names.
        let root = cluster_offset(&disk, 2);
        let free = (0..16)
            .map(|row| root + row * 32)
            .find(|&at| disk[at] == 0)
            .unwrap();
        disk[free] = 0x41;
        disk[free + 1..free + 3].copy_from_slice(&0x00c4u16.to_le_bytes());
        disk[free + 11] = 0x0f;
        disk[free + 13] = 0x99;
        disk[free + 32..free + 32 + 11].copy_from_slice(b"ODD        ");
        disk[free + 32 + 11] = 0x20;
        // And an orphaned slot with no short entry after it, in the Boot directory
        // would be as harmless; the root is enough here.
        assert!(
            list(&one_partition(&disk)).is_err(),
            "the tree parse is strict about such a name"
        );
        assert_eq!(esp_find(&disk).unwrap(), [Some(5), Some(5)]);
    }

    #[test]
    fn sample_disk_is_listed() {
        let listing = list(&sample_disk()).unwrap();
        assert_eq!(listing.directories, ["sub"]);
        assert_eq!(listing.files.len(), 1);
        assert_eq!(listing.files[0].path, "sub/a.txt");
    }

    /// S7-32 slice V: a copy with an added file keeps the partition type of its
    /// disk, Microsoft Basic Data as `from_iso` writes since the slice or ESP as
    /// on media converted before it. A disk of another type (here Microsoft
    /// Reserved) is refused.
    #[test]
    fn s7_32_v_an_extended_disk_keeps_its_partition_type() {
        const RESERVED: [u8; 16] = [
            0x16, 0xe3, 0xc9, 0xe3, 0x5c, 0x0b, 0xb8, 0x4d, 0x81, 0x7d, 0xf9, 0x2d, 0xf0, 0x02,
            0x15, 0xae,
        ];
        for kind in [gpt::INSTALL.type_guid(), gpt::ESP.type_guid(), RESERVED] {
            let mut bytes = sample_disk();
            bytes[1024..1040].copy_from_slice(&kind);
            fix_crcs(&mut bytes);
            let disk_len = bytes.len() as u64;
            bytes.extend_from_slice(b"added");
            let source = CheckedStorage::new(MemoryStorage::new_read_only(&bytes)).unwrap();
            let added = [AddedFile {
                path: "sub/b.txt",
                source_offset: disk_len,
                length: 5,
            }];
            let planned = InstallMedia::from_converted_disk(&source, disk_len, &added);
            if kind == RESERVED {
                assert!(matches!(
                    planned,
                    Err(ImportError::Unsupported("media_partition_type"))
                ));
                continue;
            }
            let listing = list(&write(&planned.unwrap(), &source)).unwrap();
            assert_eq!(listing.partition_type, kind);
            assert_eq!(listing.label, "DATA");
            let paths: Vec<&str> = listing
                .files
                .iter()
                .map(|file| file.path.as_str())
                .collect();
            assert_eq!(paths, ["sub/a.txt", "sub/b.txt"]);
        }
    }

    #[test]
    fn partition_last_lba_at_the_u64_limit_is_an_error_not_a_panic() {
        for last in [u64::MAX, u64::MAX - 1, u64::MAX / SECTOR, 1 << 55] {
            let mut disk = sample_disk();
            set_partition_last(&mut disk, last);
            assert!(
                matches!(
                    list(&disk),
                    Err(ImportError::Unsupported("media_partition_layout"))
                ),
                "last = {last:#x}"
            );
        }
    }

    #[test]
    fn partition_that_ends_past_the_disk_is_refused() {
        let mut disk = sample_disk();
        let sectors = disk.len() as u64 / SECTOR;
        set_partition_last(&mut disk, sectors);
        assert!(matches!(
            list(&disk),
            Err(ImportError::Unsupported("media_partition_layout"))
        ));
        set_partition_last(&mut disk, sectors - 1);
        assert!(list(&disk).is_ok());
    }

    #[test]
    fn partition_that_ends_before_it_starts_is_refused() {
        let mut disk = sample_disk();
        set_partition_last(&mut disk, u64::from(PARTITION_START) - 1);
        assert!(matches!(
            list(&disk),
            Err(ImportError::Unsupported("media_partition_layout"))
        ));
    }

    #[test]
    fn second_overlapping_partition_entry_is_refused() {
        let mut disk = sample_disk();
        let (head, tail) = disk[1024..].split_at_mut(128);
        tail[..128].copy_from_slice(head);
        fix_crcs(&mut disk);
        assert!(matches!(
            list(&disk),
            Err(ImportError::Unsupported("media_partition_layout"))
        ));
    }

    #[test]
    fn wrong_gpt_crc_is_refused() {
        let mut table = sample_disk();
        table[1024 + 40] ^= 1;
        assert!(matches!(
            list(&table),
            Err(ImportError::Corrupt("media_gpt_crc"))
        ));
        let mut header = sample_disk();
        header[512 + 40] ^= 1;
        assert!(matches!(
            list(&header),
            Err(ImportError::Corrupt("media_gpt_crc"))
        ));
    }

    #[test]
    fn fat_volume_larger_than_the_partition_is_refused() {
        let mut disk = sample_disk();
        disk[DISK_START + 32..DISK_START + 36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            list(&disk),
            Err(ImportError::Unsupported("media_fat_layout"))
        ));
    }

    #[test]
    fn oversized_fat_is_refused_before_it_is_read() {
        let mut disk = sample_disk();
        disk[DISK_START + 36..DISK_START + 40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            list(&disk),
            Err(ImportError::Unsupported("media_fat_layout"))
        ));
    }

    /// A disk of `total` sectors in the partition whose FAT has `fat_sectors`
    /// sectors; the length, the partition and the volume all fit together, so
    /// only the size of the FAT can be the reason for a refusal.
    fn disk_with_fat_sectors(fat_sectors: u32, total: u32) -> Vec<u8> {
        let mut disk = sample_disk();
        disk.resize(
            (PARTITION_START as usize + total as usize + 1) * SECTOR as usize,
            0,
        );
        set_partition_last(&mut disk, u64::from(PARTITION_START) + u64::from(total) - 1);
        disk[DISK_START + 32..DISK_START + 36].copy_from_slice(&total.to_le_bytes());
        disk[DISK_START + 36..DISK_START + 40].copy_from_slice(&fat_sectors.to_le_bytes());
        disk
    }

    #[test]
    fn fat_above_the_limit_is_refused_by_its_size_alone() {
        let limit = (MAX_FAT_BYTES / SECTOR) as u32;
        let total = 2 * limit + 100_000;
        // One sector over the limit: the volume is larger than its FAT area
        // and fits the partition, so only `fat_bytes_len > MAX_FAT_BYTES`
        // refuses it, and the FAT (64 MiB) is not read to find out.
        let over = disk_with_fat_sectors(limit + 1, total);
        assert!(u64::from(total) > u64::from(32 + 2 * (limit + 1)));
        assert!(matches!(
            list(&over),
            Err(ImportError::Unsupported("media_fat_layout"))
        ));
        // Exactly at the limit the same disk passes that check, and the 64 MiB
        // FAT is read (the root directory it finds there is empty).
        let at = disk_with_fat_sectors(limit, total);
        assert!(list(&at).is_ok());
    }

    #[test]
    fn directory_that_points_at_itself_is_a_cycle() {
        let mut disk = sample_disk();
        let root = cluster_offset(&disk, 2);
        let sub_row = find_row(&disk, root, 0x10);
        let sub =
            u32::from(le16(&disk[sub_row..], 26)) | u32::from(le16(&disk[sub_row..], 20)) << 16;
        let sub_dir = cluster_offset(&disk, sub);
        let file_row = find_row(&disk, sub_dir, 0x20);
        point_to(&mut disk, file_row, sub);
        assert!(matches!(
            list(&disk),
            Err(ImportError::Corrupt("media_directory_cycle"))
        ));
    }

    #[test]
    fn directory_that_points_at_its_ancestor_is_a_cycle() {
        let mut disk = sample_disk();
        let root = cluster_offset(&disk, 2);
        let sub_row = find_row(&disk, root, 0x10);
        let sub =
            u32::from(le16(&disk[sub_row..], 26)) | u32::from(le16(&disk[sub_row..], 20)) << 16;
        let sub_dir = cluster_offset(&disk, sub);
        let file_row = find_row(&disk, sub_dir, 0x20);
        point_to(&mut disk, file_row, 2);
        assert!(matches!(
            list(&disk),
            Err(ImportError::Corrupt("media_directory_cycle"))
        ));
    }
}

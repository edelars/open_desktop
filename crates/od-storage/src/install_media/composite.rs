//! A read-only concatenation of backends and in-memory pieces: the one source
//! object whose byte ranges the FAT writer copies from. An installation
//! medium is built from the ISO followed by the files to add, so the writer
//! can take everything from a single `CheckedStorage` (see
//! [`InstallMedia::from_iso_with_files`](super::InstallMedia::from_iso_with_files)).

use crate::io::{BackendError, StorageBackend, StorageCapabilities};

enum Segment<'a, B> {
    Backend(B),
    Bytes(Vec<u8>),
    Slice(&'a [u8]),
}

/// Pieces laid end to end; each [`push_backend`](Self::push_backend),
/// [`push_bytes`](Self::push_bytes) or [`push_slice`](Self::push_slice)
/// returns the offset of the piece. A slice is borrowed, not copied: use it
/// for bytes that must not be duplicated (a secret that wipes itself on drop).
///
/// `B` is whatever the host layer reads files with (typically a read-only
/// file backend over an already opened descriptor); this crate opens no files.
pub struct CompositeSource<'a, B: StorageBackend> {
    parts: Vec<(u64, u64, Segment<'a, B>)>,
    size: u64,
}

impl<B: StorageBackend> Default for CompositeSource<'_, B> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a, B: StorageBackend> CompositeSource<'a, B> {
    pub fn new() -> Self {
        Self {
            parts: Vec::new(),
            size: 0,
        }
    }

    /// Total length of all pieces so far.
    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Appends the first `length` bytes of `backend` and returns the offset.
    pub fn push_backend(&mut self, backend: B, length: u64) -> u64 {
        self.push(length, Segment::Backend(backend))
    }

    /// Appends in-memory bytes and returns the offset.
    pub fn push_bytes(&mut self, bytes: Vec<u8>) -> u64 {
        self.push(bytes.len() as u64, Segment::Bytes(bytes))
    }

    /// Appends borrowed bytes and returns the offset.
    pub fn push_slice(&mut self, bytes: &'a [u8]) -> u64 {
        self.push(bytes.len() as u64, Segment::Slice(bytes))
    }

    fn push(&mut self, length: u64, segment: Segment<'a, B>) -> u64 {
        let offset = self.size;
        self.size += length;
        if length != 0 {
            self.parts.push((offset, length, segment));
        }
        offset
    }
}

impl<B: StorageBackend> StorageBackend for CompositeSource<'_, B> {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities::read_only(u64::MAX >> 1)
    }

    fn size(&self) -> Result<u64, BackendError> {
        Ok(self.size)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        let index = self.parts.partition_point(|(start, _, _)| *start <= offset);
        let Some((start, length, segment)) = index.checked_sub(1).map(|i| &self.parts[i]) else {
            return Ok(0);
        };
        let inside = offset - start;
        if inside >= *length {
            return Ok(0);
        }
        let count = buf.len().min((length - inside) as usize);
        match segment {
            Segment::Backend(backend) => backend.read_at(inside, &mut buf[..count]),
            Segment::Bytes(bytes) => {
                buf[..count].copy_from_slice(&bytes[inside as usize..inside as usize + count]);
                Ok(count)
            }
            Segment::Slice(bytes) => {
                buf[..count].copy_from_slice(&bytes[inside as usize..inside as usize + count]);
                Ok(count)
            }
        }
    }

    fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> Result<usize, BackendError> {
        Err(BackendError::Unsupported)
    }
}

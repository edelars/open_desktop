//! Internal candidate for a fixed-slot restore journal. It does not establish
//! namespace durability, operation success, or a production on-disk format.
use crate::crc32::crc32;
use crate::io::{CheckedStorage, StorageBackend, StorageError};
use std::collections::BTreeMap;

const LEN: usize = 80;
const MAGIC: &[u8; 8] = b"ODOPREC1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    vm: [u8; 16],
    id: [u8; 16],
    target: u64,
    sequence: u64,
    // Restore only: validated, lease acquired, generations published,
    // activating, activated, checkpoint consumed.
    phase: u8,
}

#[derive(Debug, PartialEq, Eq)]
enum Error {
    Storage(StorageError),
    Unsupported,
    Invalid,
    Conflict,
    Full,
    Poisoned,
}
impl From<StorageError> for Error {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

impl Record {
    fn encode(self) -> [u8; LEN] {
        let mut b = [0; LEN];
        b[..8].copy_from_slice(MAGIC);
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&(LEN as u16).to_le_bytes());
        b[12] = 1; // restore
        b[13] = self.phase;
        b[16..32].copy_from_slice(&self.vm);
        b[32..48].copy_from_slice(&self.id);
        b[48..56].copy_from_slice(&self.target.to_le_bytes());
        b[56..64].copy_from_slice(&self.sequence.to_le_bytes());
        let sum = crc32(&b[..76]);
        b[76..].copy_from_slice(&sum.to_le_bytes());
        b
    }
    fn decode(b: &[u8; LEN]) -> Result<Self, Error> {
        if &b[..8] != MAGIC
            || b[8..10] != 1u16.to_le_bytes()
            || b[10..12] != (LEN as u16).to_le_bytes()
            || b[12] != 1
            || !(1..=6).contains(&b[13])
            || b[14..16] != [0; 2]
            || b[64..76] != [0; 12]
            || crc32(&b[..76]) != u32::from_le_bytes(b[76..80].try_into().unwrap())
        {
            return Err(Error::Invalid);
        }
        let record = Self {
            vm: b[16..32].try_into().unwrap(),
            id: b[32..48].try_into().unwrap(),
            target: u64::from_le_bytes(b[48..56].try_into().unwrap()),
            sequence: u64::from_le_bytes(b[56..64].try_into().unwrap()),
            phase: b[13],
        };
        if record.vm == [0; 16]
            || record.id == [0; 16]
            || record.target == 0
            || record.sequence == 0
        {
            return Err(Error::Invalid);
        }
        Ok(record)
    }
}

struct Journal<B: StorageBackend> {
    storage: CheckedStorage<B>,
    vm: [u8; 16],
    records: BTreeMap<[u8; 16], Record>,
    next: u64,
    capacity: u64,
    poisoned: bool,
}
impl<B: StorageBackend> Journal<B> {
    fn open(storage: CheckedStorage<B>, vm: [u8; 16]) -> Result<Self, Error> {
        let caps = storage.capabilities();
        if !caps.writable || !caps.file_durability || !caps.exclusive_lock {
            return Err(Error::Unsupported);
        }
        let size = storage.size()?;
        if vm == [0; 16] || size == 0 || size % LEN as u64 != 0 {
            return Err(Error::Invalid);
        }
        let mut journal = Self {
            storage,
            vm,
            records: BTreeMap::new(),
            next: 0,
            capacity: size / LEN as u64,
            poisoned: false,
        };
        let mut empty = false;
        for slot in 0..journal.capacity {
            let mut b = [0; LEN];
            journal.storage.read_exact_at(slot * LEN as u64, &mut b)?;
            if b == [0; LEN] {
                empty = true;
                continue;
            }
            if empty {
                return Err(Error::Invalid);
            }
            let record = Record::decode(&b)?;
            if record.vm != vm || record.sequence != slot + 1 {
                return Err(Error::Invalid);
            }
            match journal.records.get(&record.id) {
                None if record.phase != 1 => return Err(Error::Invalid),
                Some(previous)
                    if previous.target != record.target
                        || previous.phase.checked_add(1) != Some(record.phase) =>
                {
                    return Err(Error::Invalid);
                }
                _ => {}
            }
            journal.records.insert(record.id, record);
            journal.next += 1;
        }
        Ok(journal)
    }
    // A repeated request is only a status query. Advancing phases is separate.
    fn begin(&mut self, id: [u8; 16], target: u64) -> Result<Record, Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if id == [0; 16] || target == 0 {
            return Err(Error::Invalid);
        }
        if let Some(record) = self.records.get(&id) {
            return if record.target == target {
                Ok(*record)
            } else {
                Err(Error::Conflict)
            };
        }
        self.append(id, target, 1)
    }
    fn advance(&mut self, id: [u8; 16], phase: u8) -> Result<Record, Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let previous = self.records.get(&id).ok_or(Error::Invalid)?;
        if previous.phase.checked_add(1) != Some(phase) || phase > 6 {
            return Err(Error::Invalid);
        }
        self.append(id, previous.target, phase)
    }
    fn append(&mut self, id: [u8; 16], target: u64, phase: u8) -> Result<Record, Error> {
        if self.next == self.capacity {
            return Err(Error::Full);
        }
        let record = Record {
            vm: self.vm,
            id,
            target,
            sequence: self.next + 1,
            phase,
        };
        // A failed write or flush may have changed bytes. Refuse all further
        // access through this instance, including duplicate status queries.
        if let Err(e) = self
            .storage
            .write_all_at(self.next * LEN as u64, &record.encode())
        {
            self.poisoned = true;
            return Err(e.into());
        }
        if let Err(e) = self.storage.flush_file_durable() {
            self.poisoned = true;
            return Err(e.into());
        }
        self.next += 1;
        self.records.insert(id, record);
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::{BackendError, StorageCapabilities};
    use std::io::ErrorKind;
    #[derive(Clone)]
    struct Fake {
        bytes: Vec<u8>,
        writes: usize,
        short: bool,
        fail_flush: bool,
        durable: bool,
    }
    impl StorageBackend for Fake {
        fn capabilities(&self) -> StorageCapabilities {
            let mut c =
                StorageCapabilities::read_write(self.bytes.len() as u64).with_exclusive_lock();
            c.file_durability = self.durable;
            c
        }
        fn size(&self) -> Result<u64, BackendError> {
            Ok(self.bytes.len() as u64)
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
            buf.copy_from_slice(&self.bytes[offset as usize..offset as usize + buf.len()]);
            Ok(buf.len())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<usize, BackendError> {
            self.writes += 1;
            if self.short && self.writes > 1 {
                return Ok(0);
            }
            let n = if self.short { 5 } else { buf.len() };
            self.bytes[offset as usize..offset as usize + n].copy_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush_file_durable(&mut self) -> Result<(), BackendError> {
            if self.fail_flush {
                Err(BackendError::Io {
                    kind: ErrorKind::Other,
                    os_error: None,
                })
            } else {
                Ok(())
            }
        }
    }
    fn fake() -> Fake {
        Fake {
            bytes: vec![0; LEN * 4],
            writes: 0,
            short: false,
            fail_flush: false,
            durable: true,
        }
    }
    fn open(f: Fake) -> Journal<Fake> {
        Journal::open(CheckedStorage::new(f).unwrap(), [1; 16])
            .ok()
            .unwrap()
    }
    #[test]
    fn codec_golden_and_validation() {
        let r = Record {
            vm: [1; 16],
            id: [2; 16],
            target: 3,
            sequence: 1,
            phase: 1,
        };
        let bytes = r.encode();
        assert_eq!(&bytes[..16], b"ODOPREC1\x01\x00\x50\x00\x01\x01\x00\x00");
        // Independently checked with Python's zlib.crc32.
        assert_eq!(&bytes[76..], &0xe149f26eu32.to_le_bytes());
        assert_eq!(Record::decode(&bytes), Ok(r));
        for i in [0, 8, 10, 12, 13, 14, 64, 76] {
            let mut bad = bytes;
            bad[i] ^= 0x80;
            assert_eq!(Record::decode(&bad), Err(Error::Invalid));
        }
        for i in [8, 10, 12, 13, 14, 64] {
            let mut bad = bytes;
            bad[i] ^= 0x80;
            let checksum = crc32(&bad[..76]);
            bad[76..].copy_from_slice(&checksum.to_le_bytes());
            assert_eq!(Record::decode(&bad), Err(Error::Invalid));
        }
    }
    #[test]
    fn replay_status_conflict_and_sequence() {
        let mut j = open(fake());
        let first = j.begin([2; 16], 3).unwrap();
        assert_eq!(j.begin([2; 16], 3), Ok(first));
        assert_eq!(j.begin([2; 16], 4), Err(Error::Conflict));
        assert_eq!(j.advance([2; 16], 3), Err(Error::Invalid));
        let backend = j.storage.into_backend().ok().unwrap();
        assert_eq!(backend.writes, 1);
        let mut j = open(backend);
        let second = j.advance([2; 16], 2).unwrap();
        let j = open(j.storage.into_backend().ok().unwrap());
        assert_eq!(j.records.get(&[2; 16]), Some(&second));
    }
    #[test]
    fn refuses_bad_tail_and_unsupported() {
        let mut f = fake();
        f.bytes[LEN + 1] = 1;
        assert!(matches!(
            Journal::open(CheckedStorage::new(f).unwrap(), [1; 16]),
            Err(Error::Invalid)
        ));
        let mut f = fake();
        let r = Record {
            vm: [1; 16],
            id: [2; 16],
            target: 3,
            sequence: 1,
            phase: 2,
        };
        f.bytes[..LEN].copy_from_slice(&r.encode());
        assert!(matches!(
            Journal::open(CheckedStorage::new(f).unwrap(), [1; 16]),
            Err(Error::Invalid)
        ));
        let mut f = fake();
        f.durable = false;
        assert!(matches!(
            Journal::open(CheckedStorage::new(f).unwrap(), [1; 16]),
            Err(Error::Unsupported)
        ));
        let mut f = fake();
        f.bytes.pop();
        assert!(matches!(
            Journal::open(CheckedStorage::new(f).unwrap(), [1; 16]),
            Err(Error::Invalid)
        ));
    }
    #[test]
    fn failures_poison_instance() {
        for short in [true, false] {
            let mut f = fake();
            f.short = short;
            f.fail_flush = !short;
            let mut j = open(f);
            assert!(matches!(j.begin([2; 16], 3), Err(Error::Storage(_))));
            assert_eq!(j.begin([2; 16], 3), Err(Error::Poisoned));
        }
    }
}

//! USB Mass Storage Bulk-Only Transport, USB-IF BOT 1.0 and SCSI block commands.
//! Media is read-only by default; writable media requires explicit opt-in.
//! Disk access is delegated to a nonblocking backend. No host I/O runs on the device thread.
use super::device::{ControlResponse, InterruptStatus, UsbBulk, UsbDevice};

/// Largest single read or write admitted to the backend.
pub const USB_STORAGE_MAX_READ: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsbStorageError {
    Io,
    Unavailable,
}
#[derive(Debug)]
pub struct UsbStorageRead {
    pub generation: u64,
    pub data: Result<Vec<u8>, UsbStorageError>,
}
/// All methods return immediately, including reset and eject. A backend owns no device locks.
pub trait UsbStorageBackend: Send {
    /// `Ok(false)` means the bounded request queue is full; retry without side effects.
    fn request_read(
        &mut self,
        generation: u64,
        offset: u64,
        len: usize,
    ) -> Result<bool, UsbStorageError>;
    fn request_write(
        &mut self,
        _generation: u64,
        _offset: u64,
        _data: &[u8],
    ) -> Result<bool, UsbStorageError> {
        Err(UsbStorageError::Unavailable)
    }
    fn request_flush(&mut self, _generation: u64) -> Result<bool, UsbStorageError> {
        Err(UsbStorageError::Unavailable)
    }
    fn poll_read(&mut self) -> Option<UsbStorageRead>;
    fn reset(&mut self, generation: u64);
    fn eject(&mut self);
}

#[derive(Debug)]
enum Phase {
    Command,
    DataIn {
        data: Vec<u8>,
        at: usize,
        zlp: bool,
    },
    Read {
        offset: u64,
        len: usize,
        submitted: bool,
    },
    DataOut {
        remaining: u32,
        offset: u64,
        data: Vec<u8>,
        writable: bool,
    },
    Write {
        offset: u64,
        data: Vec<u8>,
        submitted: bool,
    },
    Flush {
        submitted: bool,
    },
    Status {
        bytes: [u8; 13],
        at: usize,
    },
    Recovery,
}

/// One removable LUN. The backend receives only validated, in-bounds reads and writes.
pub struct UsbMassStorage {
    backend: Box<dyn UsbStorageBackend>,
    blocks: u64,
    block_size: u32,
    writable: bool,
    address: u8,
    configured: bool,
    halted_in: bool,
    halted_out: bool,
    phase: Phase,
    generation: u64,
    tag: u32,
    transfer_len: u32,
    residue: u32,
    status: u8,
    sense: (u8, u8, u8),
    ejected: bool,
    eject_pending: bool,
}
impl UsbMassStorage {
    pub fn new(
        backend: Box<dyn UsbStorageBackend>,
        bytes: u64,
        block_size: u32,
    ) -> Result<Self, UsbStorageError> {
        if !matches!(block_size, 512 | 4096) || bytes == 0 || bytes % u64::from(block_size) != 0 {
            return Err(UsbStorageError::Unavailable);
        }
        Ok(Self {
            backend,
            blocks: bytes / u64::from(block_size),
            block_size,
            writable: false,
            address: 0,
            configured: false,
            halted_in: false,
            halted_out: false,
            phase: Phase::Command,
            generation: 0,
            tag: 0,
            transfer_len: 0,
            residue: 0,
            status: 0,
            sense: (0, 0, 0),
            ejected: false,
            eject_pending: false,
        })
    }
    pub fn new_writable(
        backend: Box<dyn UsbStorageBackend>,
        bytes: u64,
        block_size: u32,
    ) -> Result<Self, UsbStorageError> {
        let mut device = Self::new(backend, bytes, block_size)?;
        device.writable = true;
        Ok(device)
    }
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.backend.reset(self.generation);
        self.eject_pending = false;
        self.phase = Phase::Command;
    }
    fn fail(&mut self, key: u8, asc: u8, ascq: u8) {
        self.sense = (key, asc, ascq);
        self.status = 1;
    }
    fn status(&mut self) {
        let mut bytes = [0; 13];
        bytes[..4].copy_from_slice(b"USBS");
        bytes[4..8].copy_from_slice(&self.tag.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.residue.to_le_bytes());
        bytes[12] = self.status;
        self.phase = Phase::Status { bytes, at: 0 };
    }
    fn phase_error(&mut self, in_direction: bool) {
        self.status = 2;
        if in_direction {
            self.halted_in = true;
        } else {
            self.halted_out = true;
        }
        self.status();
    }
    fn input(&mut self, mut data: Vec<u8>, host_in: bool) {
        if self.transfer_len == 0 {
            if !data.is_empty() {
                self.status = 2;
            }
            self.status();
            return;
        }
        if !host_in {
            self.phase_error(false);
            return;
        }
        let wanted = self.transfer_len as usize;
        if wanted < data.len() {
            data.truncate(wanted);
            self.status = 2;
        }
        let zlp = wanted > data.len() && data.len() % 512 == 0;
        self.phase = Phase::DataIn { data, at: 0, zlp };
    }
    fn no_data(&mut self, host_in: bool) {
        if self.transfer_len != 0 {
            if host_in {
                self.halted_in = true;
            } else {
                self.halted_out = true;
            }
        }
        self.status();
    }
    fn read(&mut self, lba: u64, count: u64, host_in: bool) {
        let Some(bytes) = count.checked_mul(u64::from(self.block_size)) else {
            self.fail(5, 0x21, 0);
            self.no_data(host_in);
            return;
        };
        if lba.checked_add(count).is_none_or(|end| end > self.blocks)
            || bytes > USB_STORAGE_MAX_READ as u64
        {
            self.fail(5, 0x21, 0);
            self.no_data(host_in);
            return;
        }
        if bytes == 0 {
            self.no_data(host_in);
            return;
        }
        if self.transfer_len == 0 {
            self.status = 2;
            self.status();
            return;
        }
        if !host_in {
            self.phase_error(false);
            return;
        }
        let len = (self.transfer_len as u64).min(bytes) as usize;
        if (self.transfer_len as u64) < bytes {
            self.status = 2;
        }
        self.phase = Phase::Read {
            offset: lba * u64::from(self.block_size),
            len,
            submitted: false,
        };
    }
    fn command(&mut self, cbw: &[u8]) {
        self.tag = u32::from_le_bytes(cbw[4..8].try_into().unwrap());
        self.transfer_len = u32::from_le_bytes(cbw[8..12].try_into().unwrap());
        self.residue = self.transfer_len;
        self.status = 0;
        let host_in = cbw[12] & 0x80 != 0;
        let c = &cbw[15..31];
        let cdb_len = usize::from(cbw[14]);
        let required = match c[0] {
            0x00 | 0x03 | 0x12 | 0x1a | 0x1b | 0x1e => 6,
            0x23 | 0x25 | 0x28 | 0x2a | 0x35 | 0x5a => 10,
            0x88 | 0x8a | 0x9e => 16,
            0xa0 => 12,
            _ => 1,
        };
        if cdb_len < required {
            self.fail(5, 0x24, 0);
            self.no_data(host_in);
            return;
        }
        if self.ejected && !matches!(c[0], 0x03 | 0x12) {
            self.fail(2, 0x3a, 0);
            self.no_data(host_in);
            return;
        }
        match c[0] {
            0x00 | 0x1e => self.no_data(host_in),
            0x35 => {
                if self.transfer_len != 0 {
                    self.no_data(host_in);
                } else if self.writable {
                    self.phase = Phase::Flush { submitted: false };
                } else {
                    self.status();
                }
            }
            0x03 => {
                let mut d = vec![0u8; 18];
                d[0] = 0x70;
                d[2] = self.sense.0;
                d[7] = 10;
                d[12] = self.sense.1;
                d[13] = self.sense.2;
                self.sense = (0, 0, 0);
                d.truncate(usize::from(c[4]).min(d.len()));
                self.input(d, host_in);
            }
            0x12 => {
                let mut d = if c[1] & 1 == 0 {
                    let mut d = vec![0u8; 36];
                    d[0] = 0;
                    d[1] = 0x80;
                    d[2] = 6;
                    d[3] = 2;
                    d[4] = 31;
                    d[8..16].copy_from_slice(b"OPEN    ");
                    d[16..32].copy_from_slice(b"VIRTUAL DISK    ");
                    d[32..36].copy_from_slice(b"0001");
                    d
                } else {
                    match c[2] {
                        0 => vec![0, 0, 0, 3, 0, 0x80, 0x83],
                        0x80 => {
                            let mut d = vec![0, 0x80, 0, 12];
                            d.extend_from_slice(b"ODUSB0000001");
                            d
                        }
                        0x83 => vec![0, 0x83, 0, 0],
                        _ => {
                            self.fail(5, 0x24, 0);
                            self.no_data(host_in);
                            return;
                        }
                    }
                };
                d.truncate(usize::from(c[4]).min(d.len()));
                self.input(d, host_in);
            }
            0x1a => {
                let mut d = vec![3, 0, if self.writable { 0 } else { 0x80 }, 0];
                d.truncate(usize::from(c[4]).min(d.len()));
                self.input(d, host_in);
            }
            0x5a => {
                let mut d = vec![0, 6, 0, if self.writable { 0 } else { 0x80 }, 0, 0, 0, 0];
                d.truncate(usize::from(u16::from_be_bytes([c[7], c[8]])).min(d.len()));
                self.input(d, host_in);
            }
            0x1b => {
                if c[4] & 3 == 2 {
                    self.eject_pending = true;
                }
                if self.eject_pending && self.writable && self.transfer_len == 0 {
                    self.phase = Phase::Flush { submitted: false };
                } else {
                    self.no_data(host_in);
                }
            }
            0x23 => {
                let mut d = vec![0, 0, 0, 8];
                d.extend_from_slice(&(self.blocks.min(u32::MAX as u64) as u32).to_be_bytes());
                d.push(2);
                d.extend_from_slice(&self.block_size.to_be_bytes()[1..]);
                d.truncate(usize::from(u16::from_be_bytes([c[7], c[8]])).min(d.len()));
                self.input(d, host_in);
            }
            0x25 => {
                let mut d = Vec::with_capacity(8);
                d.extend_from_slice(&((self.blocks - 1).min(u32::MAX as u64) as u32).to_be_bytes());
                d.extend_from_slice(&self.block_size.to_be_bytes());
                self.input(d, host_in);
            }
            0x9e if c[1] & 0x1f == 0x10 => {
                let mut d = vec![0u8; 32];
                d[..8].copy_from_slice(&(self.blocks - 1).to_be_bytes());
                d[8..12].copy_from_slice(&self.block_size.to_be_bytes());
                let n = u32::from_be_bytes(c[10..14].try_into().unwrap()) as usize;
                d.truncate(n.min(d.len()));
                self.input(d, host_in);
            }
            0xa0 => {
                let mut d = vec![0u8; 16];
                d[3] = 8;
                let n = u32::from_be_bytes(c[6..10].try_into().unwrap()) as usize;
                d.truncate(n.min(d.len()));
                self.input(d, host_in);
            }
            0x28 => self.read(
                u64::from(u32::from_be_bytes(c[2..6].try_into().unwrap())),
                u64::from(u16::from_be_bytes([c[7], c[8]])),
                host_in,
            ),
            0x88 => self.read(
                u64::from_be_bytes(c[2..10].try_into().unwrap()),
                u64::from(u32::from_be_bytes(c[10..14].try_into().unwrap())),
                host_in,
            ),
            0x2a | 0x8a => {
                let (lba, blocks) = if c[0] == 0x2a {
                    (
                        u64::from(u32::from_be_bytes(c[2..6].try_into().unwrap())),
                        u64::from(u16::from_be_bytes([c[7], c[8]])),
                    )
                } else {
                    (
                        u64::from_be_bytes(c[2..10].try_into().unwrap()),
                        u64::from(u32::from_be_bytes(c[10..14].try_into().unwrap())),
                    )
                };
                let bytes = blocks.checked_mul(u64::from(self.block_size));
                if lba.checked_add(blocks).is_none_or(|end| end > self.blocks)
                    || bytes.is_none_or(|n| n > USB_STORAGE_MAX_READ as u64)
                {
                    self.fail(5, 0x21, 0);
                    self.no_data(host_in);
                } else if bytes == Some(0) {
                    self.no_data(host_in);
                } else if self.transfer_len == 0 {
                    self.status = 2;
                    self.status();
                } else if host_in {
                    self.phase_error(true);
                } else if bytes != Some(u64::from(self.transfer_len)) {
                    self.phase_error(false);
                } else {
                    if !self.writable {
                        self.fail(7, 0x27, 0);
                    }
                    self.phase = Phase::DataOut {
                        remaining: self.transfer_len,
                        offset: lba * u64::from(self.block_size),
                        data: Vec::new(),
                        writable: self.writable,
                    };
                }
            }
            _ => {
                self.fail(5, 0x20, 0);
                self.no_data(host_in);
            }
        }
    }
}
impl UsbDevice for UsbMassStorage {
    fn address(&self) -> u8 {
        self.address
    }
    fn set_address(&mut self, address: u8) {
        self.address = address;
    }
    fn reset(&mut self) {
        self.invalidate();
        self.address = 0;
        self.configured = false;
        self.halted_in = false;
        self.halted_out = false;
    }
    fn control(&mut self, setup: &[u8; 8], out: &[u8]) -> ControlResponse {
        let value = u16::from_le_bytes([setup[2], setup[3]]);
        let index = u16::from_le_bytes([setup[4], setup[5]]);
        let length = u16::from_le_bytes([setup[6], setup[7]]);
        if !out.is_empty() {
            return ControlResponse::Stall;
        }
        match (setup[0], setup[1], value, index, length) {
            (0x80, 6, 0x0100, 0, _) => ControlResponse::Data(vec![
                18, 1, 0, 2, 0, 0, 0, 64, 0xd0, 0x1d, 0x05, 0x00, 0, 1, 0, 0, 0, 1,
            ]),
            (0x80, 6, 0x0200, 0, _) => ControlResponse::Data(vec![
                9, 2, 32, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 2, 8, 6, 0x50, 0, 7, 5, 0x01, 2, 0, 2,
                0, 7, 5, 0x82, 2, 0, 2, 0,
            ]),
            (0x80, 6, 0x0300, _, _) => ControlResponse::Data(vec![4, 3, 9, 4]),
            (0x80, 6, 0x0600, 0, _) => ControlResponse::Data(vec![10, 6, 0, 2, 0, 0, 0, 64, 1, 0]),
            (0x80, 6, 0x0700, 0, _) => ControlResponse::Data(vec![
                9, 7, 32, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 2, 8, 6, 0x50, 0, 7, 5, 0x01, 2, 64, 0,
                0, 7, 5, 0x82, 2, 64, 0, 0,
            ]),
            (0x80, 0, 0, 0, 2) => ControlResponse::Data(vec![0, 0]),
            (0x81, 0, 0, 0, 2) if self.configured => ControlResponse::Data(vec![0, 0]),
            (0x82, 0, 0, 0x01, 2) if self.configured => {
                ControlResponse::Data(vec![u8::from(self.halted_out), 0])
            }
            (0x82, 0, 0, 0x82, 2) if self.configured => {
                ControlResponse::Data(vec![u8::from(self.halted_in), 0])
            }
            (0x02, 1, 0, 0x01, 0) if self.configured => {
                self.halted_out = false;
                ControlResponse::Ack
            }
            (0x02, 1, 0, 0x82, 0) if self.configured => {
                self.halted_in = false;
                ControlResponse::Ack
            }
            (0x02, 3, 0, 0x01, 0) if self.configured => {
                self.halted_out = true;
                ControlResponse::Ack
            }
            (0x02, 3, 0, 0x82, 0) if self.configured => {
                self.halted_in = true;
                ControlResponse::Ack
            }
            (0x80, 8, 0, 0, 1) => ControlResponse::Data(vec![u8::from(self.configured)]),
            (0x00, 9, v, 0, 0) if v <= 1 && self.address != 0 => {
                self.invalidate();
                self.configured = v == 1;
                self.halted_in = false;
                self.halted_out = false;
                ControlResponse::Ack
            }
            (0x81, 10, 0, 0, 1) if self.configured => ControlResponse::Data(vec![0]),
            (0x01, 11, 0, 0, 0) if self.configured => ControlResponse::Ack,
            (0xa1, 0xfe, 0, 0, 1) if self.configured => ControlResponse::Data(vec![0]),
            (0x21, 0xff, 0, 0, 0) if self.configured => {
                self.invalidate();
                ControlResponse::Ack
            }
            _ => ControlResponse::Stall,
        }
    }
    fn interrupt_in(&mut self) -> InterruptStatus {
        InterruptStatus::Nak
    }
    fn take_interrupt_report(&mut self) -> Vec<u8> {
        Vec::new()
    }
    fn bulk_out(&mut self, data: &[u8]) -> UsbBulk {
        if !self.configured || self.halted_out {
            return UsbBulk::Stall;
        }
        let phase = std::mem::replace(&mut self.phase, Phase::Recovery);
        match phase {
            Phase::Command => {
                if data.len() != 31
                    || &data[..4] != b"USBC"
                    || data[12] & 0x7f != 0
                    || data[13] != 0
                    || data[14] == 0
                    || data[14] > 16
                {
                    self.phase = Phase::Recovery;
                    self.halted_in = true;
                    self.halted_out = true;
                    return UsbBulk::Stall;
                }
                self.command(data);
                UsbBulk::Complete(Vec::new())
            }
            Phase::DataOut {
                remaining,
                offset,
                data: mut collected,
                writable,
            } => {
                if data.len() > remaining as usize {
                    self.phase_error(false);
                    return UsbBulk::Stall;
                }
                let left = remaining - data.len() as u32;
                if writable {
                    collected.extend_from_slice(data);
                }
                if left == 0 {
                    if writable {
                        self.phase = Phase::Write {
                            offset,
                            data: collected,
                            submitted: false,
                        };
                    } else {
                        self.status();
                    }
                } else {
                    self.phase = Phase::DataOut {
                        remaining: left,
                        offset,
                        data: collected,
                        writable,
                    };
                }
                UsbBulk::Complete(Vec::new())
            }
            other => {
                self.phase = other;
                self.halted_out = true;
                UsbBulk::Stall
            }
        }
    }
    fn bulk_in(&mut self, max_len: usize) -> UsbBulk {
        if !self.configured || self.halted_in {
            return UsbBulk::Stall;
        }
        if max_len == 0 {
            return UsbBulk::Complete(Vec::new());
        }
        let phase = std::mem::replace(&mut self.phase, Phase::Recovery);
        match phase {
            Phase::Read {
                offset,
                len,
                mut submitted,
            } => {
                if !submitted {
                    match self.backend.request_read(self.generation, offset, len) {
                        Ok(true) => submitted = true,
                        Ok(false) => {
                            self.phase = Phase::Read {
                                offset,
                                len,
                                submitted,
                            };
                            return UsbBulk::Pending;
                        }
                        Err(_) => {
                            self.fail(3, 0x11, 0);
                            self.halted_in = true;
                            self.status();
                            return UsbBulk::Stall;
                        }
                    }
                }
                for _ in 0..16 {
                    match self.backend.poll_read() {
                        None => {
                            self.phase = Phase::Read {
                                offset,
                                len,
                                submitted,
                            };
                            return UsbBulk::Pending;
                        }
                        Some(reply) if reply.generation != self.generation => continue,
                        Some(reply) => match reply.data {
                            Ok(data) if data.len() == len => {
                                let zlp = (self.transfer_len as usize) > len && len % 512 == 0;
                                self.phase = Phase::DataIn { data, at: 0, zlp };
                                return self.bulk_in(max_len);
                            }
                            _ => {
                                self.fail(3, 0x11, 0);
                                self.halted_in = true;
                                self.status();
                                return UsbBulk::Stall;
                            }
                        },
                    }
                }
                self.phase = Phase::Read {
                    offset,
                    len,
                    submitted,
                };
                UsbBulk::Pending
            }
            Phase::Write {
                offset,
                data,
                mut submitted,
            } => {
                if !submitted {
                    match self.backend.request_write(self.generation, offset, &data) {
                        Ok(true) => submitted = true,
                        Ok(false) => {
                            self.phase = Phase::Write {
                                offset,
                                data,
                                submitted,
                            };
                            return UsbBulk::Pending;
                        }
                        Err(_) => {
                            self.fail(3, 0x0c, 2);
                            self.status();
                            return self.bulk_in(max_len);
                        }
                    }
                }
                for _ in 0..16 {
                    match self.backend.poll_read() {
                        None => {
                            self.phase = Phase::Write {
                                offset,
                                data,
                                submitted,
                            };
                            return UsbBulk::Pending;
                        }
                        Some(reply) if reply.generation != self.generation => continue,
                        Some(reply) => {
                            if reply.data.is_ok() {
                                self.residue = 0;
                            } else {
                                self.fail(3, 0x0c, 2);
                            }
                            self.status();
                            return self.bulk_in(max_len);
                        }
                    }
                }
                self.phase = Phase::Write {
                    offset,
                    data,
                    submitted,
                };
                UsbBulk::Pending
            }
            Phase::Flush { mut submitted } => {
                if !submitted {
                    match self.backend.request_flush(self.generation) {
                        Ok(true) => submitted = true,
                        Ok(false) => {
                            self.phase = Phase::Flush { submitted };
                            return UsbBulk::Pending;
                        }
                        Err(_) => {
                            self.fail(3, 0x0c, 2);
                            self.status();
                            return self.bulk_in(max_len);
                        }
                    }
                }
                for _ in 0..16 {
                    match self.backend.poll_read() {
                        None => {
                            self.phase = Phase::Flush { submitted };
                            return UsbBulk::Pending;
                        }
                        Some(reply) if reply.generation != self.generation => continue,
                        Some(reply) => {
                            if reply.data.is_err() {
                                self.fail(3, 0x0c, 2);
                            }
                            self.status();
                            return self.bulk_in(max_len);
                        }
                    }
                }
                self.phase = Phase::Flush { submitted };
                UsbBulk::Pending
            }
            Phase::DataIn { data, at, zlp } => {
                let end = (at + max_len.min(data.len() - at)).min(data.len());
                let result = data[at..end].to_vec();
                self.residue = self.residue.saturating_sub(result.len() as u32);
                if end == data.len() {
                    if zlp && result.len() == max_len && !result.is_empty() {
                        self.phase = Phase::DataIn {
                            data: Vec::new(),
                            at: 0,
                            zlp: false,
                        };
                    } else {
                        self.status();
                    }
                } else {
                    self.phase = Phase::DataIn { data, at: end, zlp };
                }
                UsbBulk::Complete(result)
            }
            Phase::Status { bytes, at } => {
                let end = (at + max_len.min(bytes.len() - at)).min(bytes.len());
                let result = bytes[at..end].to_vec();
                if end == bytes.len() {
                    self.phase = Phase::Command;
                    if self.eject_pending && self.status == 0 {
                        self.eject_pending = false;
                        self.ejected = true;
                        self.backend.eject();
                    }
                } else {
                    self.phase = Phase::Status { bytes, at: end };
                }
                UsbBulk::Complete(result)
            }
            other => {
                self.phase = other;
                self.halted_in = true;
                UsbBulk::Stall
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Memory {
        data: Vec<u8>,
        pending: Option<UsbStorageRead>,
    }
    impl UsbStorageBackend for Memory {
        fn request_read(
            &mut self,
            generation: u64,
            offset: u64,
            len: usize,
        ) -> Result<bool, UsbStorageError> {
            self.pending = Some(UsbStorageRead {
                generation,
                data: Ok(self.data[offset as usize..offset as usize + len].to_vec()),
            });
            Ok(true)
        }
        fn poll_read(&mut self) -> Option<UsbStorageRead> {
            self.pending.take()
        }
        fn reset(&mut self, _: u64) {}
        fn eject(&mut self) {}
    }
    fn disk() -> UsbMassStorage {
        let backend = Box::new(Memory {
            data: (0..4096).map(|i| (i % 251) as u8).collect(),
            pending: None,
        });
        let mut disk = UsbMassStorage::new(backend, 4096, 512).unwrap();
        disk.set_address(1);
        assert_eq!(
            disk.control(&[0, 9, 1, 0, 0, 0, 0, 0], &[]),
            ControlResponse::Ack
        );
        disk
    }
    fn cbw(op: u8, len: u32, direction: u8) -> [u8; 31] {
        let mut c = [0; 31];
        c[..4].copy_from_slice(b"USBC");
        c[4..8].copy_from_slice(&123u32.to_le_bytes());
        c[8..12].copy_from_slice(&len.to_le_bytes());
        c[12] = direction;
        c[14] = 10;
        c[15] = op;
        c
    }
    fn get(d: &mut UsbMassStorage, n: usize) -> Vec<u8> {
        match d.bulk_in(n) {
            UsbBulk::Complete(v) => v,
            x => panic!("unexpected {x:?}"),
        }
    }
    #[test]
    fn inquiry_capacity_read_and_protected_write() {
        let mut d = disk();
        let mut c = cbw(0x12, 36, 0x80);
        c[14] = 6;
        c[19] = 36;
        assert_eq!(d.bulk_out(&c), UsbBulk::Complete(vec![]));
        assert_eq!(get(&mut d, 36)[1], 0x80);
        assert_eq!(get(&mut d, 13)[12], 0);
        assert_eq!(d.bulk_out(&cbw(0x25, 8, 0x80)), UsbBulk::Complete(vec![]));
        let cap = get(&mut d, 8);
        assert_eq!(u32::from_be_bytes(cap[..4].try_into().unwrap()), 7);
        get(&mut d, 13);
        let mut c = cbw(0x28, 512, 0x80);
        c[23] = 1;
        d.bulk_out(&c);
        let data = get(&mut d, 512);
        assert_eq!(data[250], 250);
        assert_eq!(data[251], 0);
        assert_eq!(get(&mut d, 13)[12], 0);
        let mut c = cbw(0x2a, 512, 0);
        c[23] = 1;
        d.bulk_out(&c);
        assert_eq!(d.bulk_out(&vec![0; 512]), UsbBulk::Complete(vec![]));
        let csw = get(&mut d, 13);
        assert_eq!(csw[12], 1);
        assert_eq!(u32::from_le_bytes(csw[8..12].try_into().unwrap()), 512);
    }
    struct Writable {
        data: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        pending: Option<UsbStorageRead>,
    }
    impl UsbStorageBackend for Writable {
        fn request_read(
            &mut self,
            generation: u64,
            offset: u64,
            len: usize,
        ) -> Result<bool, UsbStorageError> {
            let bytes = self.data.lock().unwrap()[offset as usize..offset as usize + len].to_vec();
            self.pending = Some(UsbStorageRead {
                generation,
                data: Ok(bytes),
            });
            Ok(true)
        }
        fn request_write(
            &mut self,
            generation: u64,
            offset: u64,
            data: &[u8],
        ) -> Result<bool, UsbStorageError> {
            self.data.lock().unwrap()[offset as usize..offset as usize + data.len()]
                .copy_from_slice(data);
            self.pending = Some(UsbStorageRead {
                generation,
                data: Ok(Vec::new()),
            });
            Ok(true)
        }
        fn request_flush(&mut self, generation: u64) -> Result<bool, UsbStorageError> {
            self.pending = Some(UsbStorageRead {
                generation,
                data: Ok(Vec::new()),
            });
            Ok(true)
        }
        fn poll_read(&mut self) -> Option<UsbStorageRead> {
            self.pending.take()
        }
        fn reset(&mut self, _: u64) {}
        fn eject(&mut self) {}
    }
    #[test]
    fn writable_commands_commit_before_csw_and_reject_length_mismatch() {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(vec![0; 4096]));
        let backend = Box::new(Writable {
            data: bytes.clone(),
            pending: None,
        });
        let mut d = UsbMassStorage::new_writable(backend, 4096, 512).unwrap();
        d.set_address(1);
        d.control(&[0, 9, 1, 0, 0, 0, 0, 0], &[]);
        let mut c = cbw(0x2a, 512, 0);
        c[23] = 1;
        assert_eq!(d.bulk_out(&c), UsbBulk::Complete(vec![]));
        assert_eq!(d.bulk_out(&vec![7; 512]), UsbBulk::Complete(vec![]));
        assert_eq!(get(&mut d, 13)[12], 0);
        assert_eq!(&bytes.lock().unwrap()[..512], &[7; 512]);
        let mut mismatch = cbw(0x2a, 256, 0);
        mismatch[23] = 1;
        d.bulk_out(&mismatch);
        assert_eq!(d.bulk_out(&[9; 256]), UsbBulk::Stall);
        assert_eq!(&bytes.lock().unwrap()[..512], &[7; 512]);
    }

    #[test]
    fn report_luns_accepts_twelve_byte_cdb() {
        let mut d = disk();
        let mut c = cbw(0xa0, 16, 0x80);
        c[14] = 12;
        c[24] = 16;
        assert_eq!(d.bulk_out(&c), UsbBulk::Complete(vec![]));
        let data = get(&mut d, 16);
        assert_eq!(data[3], 8);
        assert_eq!(get(&mut d, 13)[12], 0);
    }

    #[test]
    fn invalid_cbw_requires_reset_recovery() {
        let mut d = disk();
        assert_eq!(d.bulk_out(&[0; 31]), UsbBulk::Stall);
        assert_eq!(d.bulk_in(13), UsbBulk::Stall);
        assert_eq!(
            d.control(&[0x21, 0xff, 0, 0, 0, 0, 0, 0], &[]),
            ControlResponse::Ack
        );
        assert_eq!(d.bulk_in(13), UsbBulk::Stall);
        assert_eq!(
            d.control(&[2, 1, 0, 0, 0x82, 0, 0, 0], &[]),
            ControlResponse::Ack
        );
        assert_eq!(
            d.control(&[2, 1, 0, 0, 1, 0, 0, 0], &[]),
            ControlResponse::Ack
        );
        assert_eq!(d.bulk_out(&cbw(0, 0, 0)), UsbBulk::Complete(vec![]));
        assert_eq!(get(&mut d, 13)[12], 0);
    }
}

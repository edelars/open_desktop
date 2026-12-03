//! Output stream descriptor 0: its registers, the cached Buffer Descriptor List and the position
//! as a function of virtual time (AUDIO_DEVICE.md section 4.2; HDA 1.0a sections 3.3.35-3.3.43,
//! 3.6.2, 3.6.3, 4.5).
//!
//! Positions are absolute byte counts since the stream reset; the guest sees them modulo CBL.
//! While the stream progresses, the link position runs at 48 000 frames (192 000 bytes) a second
//! of virtual time from the moment of activation. The DMA engine fetches whole 1 920-byte blocks
//! (10 ms) when the link position reaches the first byte of a block, so the fetched position is
//! always ahead of the link position by at most one block. The link position the guest reads is
//! clamped to the fetched position: it never passes data that has not been read from guest RAM.

use super::regs::*;
use crate::audio_sink::AUDIO_BLOCK_BYTES;
use crate::nvme::GuestDma;

/// At most 256 entries in a BDL (section 3.6.2).
pub(super) const BDL_MAX_ENTRIES: usize = 256;
/// Largest cyclic buffer the model accepts (AUDIO_DEVICE.md section 4.2).
pub(super) const CBL_MAX: u32 = 4 * 1024 * 1024;
/// Bytes of a BDL entry.
const BDL_ENTRY_BYTES: usize = 16;
const BLOCK_BYTES: u64 = AUDIO_BLOCK_BYTES as u64;
const FRAME_BYTES: u64 = 4;
const FRAMES_PER_SECOND: u128 = 48_000;
const NANOS_PER_SECOND: u128 = 1_000_000_000;
/// SDnFIFOS: the most the engine fetches ahead of the link, one block.
pub(super) const FIFOS_VALUE: u16 = AUDIO_BLOCK_BYTES as u16;
/// Blocks one `service` call reads at most. Virtual time that ran further ahead (a long
/// quantum) is skipped without reading: the guest position stays exact, the sink loses audio
/// it could not have played in time anyway.
pub(super) const MAX_BLOCKS_PER_SERVICE: u64 = 16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct BdlEntry {
    address: u64,
    length: u32,
    ioc: bool,
    /// Offset in the cyclic buffer just past the entry.
    end: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Engine {
    /// RUN is 0.
    Stopped,
    /// RUN was set; the BDL is read and checked at the next `service`.
    Pending,
    Running,
    /// RUN was set with a format other than 48 kHz/16 bit/stereo: the stream reads nothing and
    /// its position does not move (AUDIO_DEVICE.md section 4.2).
    Rejected,
}

/// Why the engine stopped with DESE (AUDIO_DEVICE.md section 4.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DescriptorError;

/// What one `service` of the stream did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct StreamService {
    pub(super) blocks_fetched: u64,
    pub(super) blocks_skipped: u64,
    pub(super) descriptor_error: bool,
}

pub(super) struct Stream {
    pub(super) ctl: u32,
    /// The RW1C bits of SDnSTS (FIFORDY is computed).
    pub(super) sts: u8,
    pub(super) cbl: u32,
    pub(super) lvi: u16,
    pub(super) fmt: u16,
    pub(super) bdl: u64,
    pub(super) engine: Engine,
    /// SSYNC bit of the stream: data is held back while it is set.
    pub(super) sync_blocked: bool,
    entries: Box<[BdlEntry; BDL_MAX_ENTRIES]>,
    entry_count: usize,
    /// Link position at the last activation, and the virtual time of it while the stream
    /// progresses (`None`: the position is frozen at `origin`).
    origin: u64,
    active_since_ns: Option<u64>,
    /// Absolute bytes fetched from guest RAM (a multiple of the block size).
    fetched: u64,
    /// Link position up to which buffer completions were checked.
    completions_checked: u64,
}

impl Stream {
    pub(super) fn new() -> Self {
        Self {
            ctl: 0,
            sts: 0,
            cbl: 0,
            lvi: 0,
            fmt: 0,
            bdl: 0,
            engine: Engine::Stopped,
            sync_blocked: false,
            entries: Box::new([BdlEntry::default(); BDL_MAX_ENTRIES]),
            entry_count: 0,
            origin: 0,
            active_since_ns: None,
            fetched: 0,
            completions_checked: 0,
        }
    }

    /// Stream reset (SRST, section 3.3.35) and controller reset: every register to 0, the
    /// positions to 0. The BDL buffer is reused.
    pub(super) fn reset(&mut self) {
        self.ctl = 0;
        self.sts = 0;
        self.cbl = 0;
        self.lvi = 0;
        self.fmt = 0;
        self.bdl = 0;
        self.engine = Engine::Stopped;
        self.entry_count = 0;
        self.origin = 0;
        self.active_since_ns = None;
        self.fetched = 0;
        self.completions_checked = 0;
    }

    /// The registers that configure the buffer are writable only while RUN is 0 (they "should
    /// not be modified except when the RUN bit is 0"); the model ignores them otherwise, so that
    /// the cached BDL always matches CBL and LVI.
    pub(super) fn configurable(&self) -> bool {
        self.engine == Engine::Stopped
    }

    pub(super) fn stream_tag(&self) -> u8 {
        ((self.ctl >> SDCTL_STRM_SHIFT) & 0xF) as u8
    }

    fn progressing(&self) -> bool {
        self.engine == Engine::Running && !self.sync_blocked
    }

    /// RUN 0 -> 1 at `now`. Returns `false` when the format is rejected.
    pub(super) fn start(&mut self, now: u64) -> bool {
        if self.fmt != SDFMT_48K_16BIT_STEREO {
            self.engine = Engine::Rejected;
            return false;
        }
        self.engine = Engine::Pending;
        self.active_since_ns = (!self.sync_blocked).then_some(now);
        true
    }

    /// RUN 1 -> 0 at `now`: the position stops where the guest last could see it; a resumed
    /// stream continues from there (section 4.5.5).
    pub(super) fn stop(&mut self, now: u64) {
        self.freeze(now);
        self.engine = Engine::Stopped;
    }

    /// The SSYNC bit of the stream changed at `now`.
    pub(super) fn set_sync_blocked(&mut self, blocked: bool, now: u64) {
        if blocked == self.sync_blocked {
            return;
        }
        if blocked {
            self.freeze(now);
        }
        self.sync_blocked = blocked;
        if !blocked && matches!(self.engine, Engine::Pending | Engine::Running) {
            self.active_since_ns = Some(now);
        }
    }

    /// Stops the position where the guest last could see it. Buffers the position completed
    /// since the last `service` are reported now (BCIS), so a later run does not report them.
    fn freeze(&mut self, now: u64) {
        let visible = self.visible_position(now);
        if self.engine == Engine::Running {
            if self.completed_ioc(self.completions_checked, visible) {
                self.sts |= SDSTS_BCIS;
            }
            self.completions_checked = self.completions_checked.max(visible);
        }
        self.origin = visible;
        self.active_since_ns = None;
    }

    /// The link position at `now` by virtual time alone.
    fn link_position(&self, now: u64) -> u64 {
        match self.active_since_ns {
            Some(since) => {
                let elapsed = u128::from(now.saturating_sub(since));
                let frames = elapsed * FRAMES_PER_SECOND / NANOS_PER_SECOND;
                let bytes = u64::try_from(frames).unwrap_or(u64::MAX / 8) * FRAME_BYTES;
                self.origin.saturating_add(bytes)
            }
            None => self.origin,
        }
    }

    /// The position the guest sees (LPIB, the DMA position buffer): the link position, never
    /// past what was fetched; frozen while the stream does not progress.
    fn visible_position(&self, now: u64) -> u64 {
        if self.engine == Engine::Running {
            self.link_position(now).min(self.fetched)
        } else {
            self.origin
        }
    }

    /// SDnLPIB at `now`.
    pub(super) fn lpib(&self, now: u64) -> u32 {
        if self.cbl == 0 {
            return 0;
        }
        (self.visible_position(now) % u64::from(self.cbl)) as u32
    }

    /// SDnSTS as read: the RW1C bits and FIFORDY while the engine has data to send.
    pub(super) fn status(&self) -> u8 {
        let ready = if self.engine == Engine::Running {
            SDSTS_FIFORDY
        } else {
            0
        };
        self.sts | ready
    }

    /// The stream's interrupt condition (SIS of its bit, section 3.5): a status bit with its
    /// enable.
    pub(super) fn interrupt_status(&self) -> bool {
        (self.sts & SDSTS_BCIS != 0 && self.ctl & SDCTL_IOCE != 0)
            || (self.sts & SDSTS_FIFOE != 0 && self.ctl & SDCTL_FEIE != 0)
            || (self.sts & SDSTS_DESE != 0 && self.ctl & SDCTL_DEIE != 0)
    }

    fn descriptor_error(&mut self, now: u64) {
        self.sts |= SDSTS_DESE;
        self.ctl &= !SDCTL_RUN;
        self.stop(now);
    }

    /// Reads and checks the BDL (AUDIO_DEVICE.md section 4.2): LVI at least 1 (two entries,
    /// section 3.3.39), CBL non-zero, a multiple of 4 and at most 4 MiB, no entry of length 0 and
    /// the entries adding up to CBL exactly.
    fn load_bdl(&mut self, dma: &mut dyn GuestDma) -> Result<(), DescriptorError> {
        let count = usize::from(self.lvi & 0xFF) + 1;
        if count < 2 || self.cbl == 0 || self.cbl > CBL_MAX || !self.cbl.is_multiple_of(4) {
            return Err(DescriptorError);
        }
        let mut raw = [0u8; BDL_ENTRY_BYTES * BDL_MAX_ENTRIES];
        let raw = &mut raw[..count * BDL_ENTRY_BYTES];
        dma.read(self.bdl, raw).map_err(|_| DescriptorError)?;
        let mut end = 0u64;
        let (entries, _) = raw.as_chunks::<BDL_ENTRY_BYTES>();
        for (index, bytes) in entries.iter().enumerate() {
            let address = u64::from_le_bytes(bytes[0..8].try_into().expect("8 bytes"));
            let length = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes"));
            let flags = u32::from_le_bytes(bytes[12..16].try_into().expect("4 bytes"));
            end += u64::from(length);
            if length == 0 || end > u64::from(self.cbl) {
                return Err(DescriptorError);
            }
            self.entries[index] = BdlEntry {
                address,
                length,
                ioc: flags & 1 != 0,
                end: end as u32,
            };
        }
        if end != u64::from(self.cbl) {
            return Err(DescriptorError);
        }
        self.entry_count = count;
        Ok(())
    }

    /// Advances the engine to `now`: loads the BDL of a new run, fetches the blocks the link
    /// position has reached into `block` and hands each to `deliver`, and sets BCIS for every
    /// IOC entry the link position has completed.
    pub(super) fn service(
        &mut self,
        now: u64,
        dma: &mut dyn GuestDma,
        block: &mut [u8; AUDIO_BLOCK_BYTES],
        mut deliver: impl FnMut(&[u8; AUDIO_BLOCK_BYTES]),
    ) -> StreamService {
        let mut report = StreamService::default();
        if self.engine == Engine::Pending {
            if self.load_bdl(dma).is_err() {
                self.descriptor_error(now);
                report.descriptor_error = true;
                return report;
            }
            self.engine = Engine::Running;
        }
        if !self.progressing() {
            return report;
        }
        let link = self.link_position(now);
        if self.fetched <= link {
            let due = (link - self.fetched) / BLOCK_BYTES + 1;
            if due > MAX_BLOCKS_PER_SERVICE {
                let skipped = due - MAX_BLOCKS_PER_SERVICE;
                self.fetched += skipped * BLOCK_BYTES;
                report.blocks_skipped = skipped;
            }
            while self.fetched <= link {
                if self.read_block(dma, block).is_err() {
                    // The position stops at the block that failed (DESE).
                    self.descriptor_error(now);
                    report.descriptor_error = true;
                    return report;
                }
                deliver(block);
                self.fetched += BLOCK_BYTES;
                report.blocks_fetched += 1;
            }
        }
        if self.completed_ioc(self.completions_checked, link) {
            self.sts |= SDSTS_BCIS;
        }
        self.completions_checked = link;
        report
    }

    /// Reads the block at the fetched position, walking the BDL entries (with wrap-around at
    /// CBL; a small buffer is read several times over).
    fn read_block(
        &self,
        dma: &mut dyn GuestDma,
        block: &mut [u8; AUDIO_BLOCK_BYTES],
    ) -> Result<(), DescriptorError> {
        let cbl = u64::from(self.cbl);
        let mut offset = self.fetched % cbl;
        let mut filled = 0usize;
        let mut index = self.entry_index(offset);
        while filled < AUDIO_BLOCK_BYTES {
            let entry = self.entries[index];
            let start = u64::from(entry.end - entry.length);
            let within = offset - start;
            let available = u64::from(entry.length) - within;
            let take = available.min((AUDIO_BLOCK_BYTES - filled) as u64) as usize;
            let address = entry.address.checked_add(within).ok_or(DescriptorError)?;
            dma.read(address, &mut block[filled..filled + take])
                .map_err(|_| DescriptorError)?;
            filled += take;
            offset += take as u64;
            if offset == u64::from(entry.end) {
                index += 1;
                if index == self.entry_count {
                    index = 0;
                    offset = 0;
                }
            }
        }
        Ok(())
    }

    /// The entry holding `offset` (`offset < CBL`).
    fn entry_index(&self, offset: u64) -> usize {
        self.entries[..self.entry_count].partition_point(|entry| u64::from(entry.end) <= offset)
    }

    /// Whether the link position, moving from `from` to `to`, completed an entry with IOC.
    fn completed_ioc(&self, from: u64, to: u64) -> bool {
        self.next_ioc_end(from).is_some_and(|end| end <= to)
    }

    /// The first absolute position after `after` at which an IOC entry completes.
    fn next_ioc_end(&self, after: u64) -> Option<u64> {
        let cbl = u64::from(self.cbl);
        let base = after - after % cbl;
        self.entries[..self.entry_count]
            .iter()
            .filter(|entry| entry.ioc)
            .map(|entry| {
                let end = base + u64::from(entry.end);
                if end <= after { end + cbl } else { end }
            })
            .min()
    }

    /// Virtual time at which the link position reaches `position`.
    fn time_of(&self, position: u64) -> Option<u64> {
        let since = self.active_since_ns?;
        let frames = u128::from(position.saturating_sub(self.origin).div_ceil(FRAME_BYTES));
        let elapsed = (frames * NANOS_PER_SECOND).div_ceil(FRAMES_PER_SECOND);
        u64::try_from(elapsed).ok()?.checked_add(since)
    }

    /// The next moment the engine has work: a block to fetch or an IOC entry to complete
    /// (`None` while the stream does not progress). It can lie at or before `now` when the last
    /// `service` was earlier; the caller rounds it up.
    pub(super) fn next_event_ns(&self) -> Option<u64> {
        match self.engine {
            Engine::Pending => self.active_since_ns,
            Engine::Running if self.progressing() => {
                let fetch = self.time_of(self.fetched);
                let ioc = self
                    .next_ioc_end(self.completions_checked)
                    .and_then(|end| self.time_of(end));
                match (fetch, ioc) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }
            }
            _ => None,
        }
    }

    /// The next moment an IOC entry completes (`None` while the stream does not progress).
    pub(super) fn next_completion_ns(&self) -> Option<u64> {
        if !self.progressing() {
            return None;
        }
        self.next_ioc_end(self.completions_checked)
            .and_then(|end| self.time_of(end))
    }
}

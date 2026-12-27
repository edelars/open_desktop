//! The executor side of the frame channel (`protocols/control/EXECUTOR_CHANNELS_V1.md`, section 3):
//! `od-runner boot-firmware --frame-shm-fd N`.
//!
//! VMHost creates a shared-memory object (`ODEF` header, two slots) and passes the descriptor. The
//! runner is the only writer: at the safe points between the quanta of the guest (the quantum hook
//! of the interleaved loop, the frame observer of the parallel loop) it copies the guest's
//! framebuffer into the slot that is not the current one, under the seqlock of section 3.2, when
//! the frame changed and at most once per `frame_min_interval` of real time. The last publication
//! before the end of a board is forced. The mode epoch it publishes is the shared published epoch
//! (`published_epoch`), the same domain the input channel uses.

use crate::published_epoch::SharedEpoch;
use od_machine::{DISPLAY_FORMAT_BGRX8888, DisplayHandle, MachineBus};
use serde_json::{Value, json};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

/// The page of the object layout (Apple Silicon `vm_page_size`; the same on every platform).
pub const PAGE: usize = 16384;
pub const HEADER_BYTES: usize = 128;
/// The largest slot capacity: `4096 x 2304 x 4`, the limit of FRAME_TRANSPORT_V1.
pub const MAX_CAPACITY: u64 = 37_748_736;
/// The shortest real time between two looks at the display (30 frames per second; hypothesis).
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(33);

// Object header offsets.
const OFF_GENERATION: usize = 32;
const OFF_CURRENT_SLOT: usize = 40;
const OFF_WRITER_STATE: usize = 44;
const OFF_OVERSIZE: usize = 48;
// Slot header offsets.
const SLOT_SEQ: usize = 0;
const SLOT_GENERATION: usize = 8;
const SLOT_EPOCH: usize = 16;
const SLOT_WIDTH: usize = 24;
const SLOT_HEIGHT: usize = 28;
const SLOT_STRIDE: usize = 32;
const SLOT_FLAGS: usize = 36;
const SLOT_BOARD_GENERATION: usize = 40;
const FLAG_ACTIVE: u32 = 1;

/// What the display shows at a look.
struct LookInput {
    active: bool,
    has_frame: bool,
    format: u32,
    frame_bytes: u64,
    board_epoch: u64,
    generation: u64,
    framebuffer_generation: u64,
}

/// The action a look asks for ([`FrameChannel::classify`]).
#[derive(Debug, PartialEq, Eq)]
enum Look {
    Nothing,
    Unchanged,
    UnsupportedFormat(Key),
    Oversize(Key),
    PublishFrame { bytes: usize },
    PublishNoMode(Key),
}

/// Checks the object header VMHost wrote; returns `slot_capacity`.
pub fn header_is_valid(header: &[u8; HEADER_BYTES]) -> Result<u64, &'static str> {
    let u16_at = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4 bytes"));
    let u64_at = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().expect("8 bytes"));
    if &header[0..4] != b"ODEF" {
        return Err("frame channel header: wrong magic");
    }
    if u16_at(4) != 1 {
        return Err("frame channel header: unsupported version");
    }
    if usize::from(u16_at(6)) != HEADER_BYTES {
        return Err("frame channel header: wrong header size");
    }
    if u32_at(8) != 2 {
        return Err("frame channel header: slot count must be 2");
    }
    if u32_at(12) != DISPLAY_FORMAT_BGRX8888 {
        return Err("frame channel header: pixel format must be BGRX8888");
    }
    let capacity = u64_at(16);
    if capacity == 0 || capacity % PAGE as u64 != 0 || capacity > MAX_CAPACITY {
        return Err(
            "frame channel header: slot capacity must be a page multiple of at most 37748736",
        );
    }
    if u64_at(24) != PAGE as u64 + capacity {
        return Err("frame channel header: wrong slot stride");
    }
    if u64_at(OFF_GENERATION) != 0
        || u32_at(OFF_CURRENT_SLOT) != 0
        || u32_at(OFF_WRITER_STATE) != 0
        || u64_at(OFF_OVERSIZE) != 0
    {
        return Err("frame channel header: the executor's fields must start at 0");
    }
    if header[56..].iter().any(|byte| *byte != 0) {
        return Err("frame channel header: reserved must be 0");
    }
    Ok(capacity)
}

/// What one successful copy of the display tells about the frame.
struct Meta {
    width: u32,
    height: u32,
    board_generation: u64,
    mode_change_count: u64,
}

/// What was last published (or found unpublishable) for the current board, to skip unchanged looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    board: u64,
    active: bool,
    epoch: u64,
    generation: u64,
    framebuffer_generation: u64,
}

pub struct FrameChannel {
    base: *mut u8,
    len: usize,
    capacity: usize,
    slot_stride: usize,
    _fd: OwnedFd,
    epoch: SharedEpoch,
    advance_inactive_epoch: bool,
    interval: Duration,
    last_look: Option<Instant>,
    skip_every: u32,
    skip_left: u32,
    generation: u64,
    framebuffer_generation: u64,
    current_slot: usize,
    last_key: Option<Key>,
    board: u64,
    published: u64,
    skipped_unchanged: u64,
    oversize: u64,
    aborted: u64,
    unsupported_format: u64,
    second_source: Option<(u64, bool, u64, u64)>,
}

// SAFETY: the mapping is owned by the channel and written only through `&mut self`.
unsafe impl Send for FrameChannel {}

impl FrameChannel {
    /// Takes over the inherited descriptor `fd`: checks the header and the size of the object and
    /// maps it. Any failure is a refusal before the guest starts.
    pub fn open(fd: i32, epoch: SharedEpoch, interval: Duration) -> Result<Self, String> {
        // SAFETY: `fcntl(F_GETFD)` only inspects the descriptor.
        if fd <= 2 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
            return Err(format!(
                "--frame-shm-fd {fd} is not an open descriptor above 2"
            ));
        }
        // SAFETY: the descriptor is open and, by contract of the option, handed to us.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // Never inherited by a process this one starts.
        // SAFETY: sets the close-on-exec flag of the descriptor taken over above.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        // A POSIX shared memory descriptor (macOS) cannot be read with `pread`: the header is read
        // through a short read-only mapping of the first page.
        // SAFETY: a zeroed `stat` is a valid output buffer.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `fstat` on the open descriptor into `stat`.
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) } < 0 {
            return Err("frame channel: cannot stat the object".to_owned());
        }
        let size = u64::try_from(stat.st_size).unwrap_or(0);
        if size < PAGE as u64 {
            return Err("frame channel header: cannot read the object".to_owned());
        }
        let mut header = [0u8; HEADER_BYTES];
        // SAFETY: maps one page of an object that is at least one page long; the result is checked.
        let first = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                PAGE,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if first == libc::MAP_FAILED {
            return Err("frame channel header: cannot read the object".to_owned());
        }
        // SAFETY: the mapping holds at least `HEADER_BYTES` readable bytes; it is released at once.
        unsafe {
            std::ptr::copy_nonoverlapping(first.cast::<u8>(), header.as_mut_ptr(), HEADER_BYTES);
            libc::munmap(first, PAGE);
        }
        let capacity = header_is_valid(&header).map_err(str::to_owned)?;
        let slot_stride = PAGE as u64 + capacity;
        let total = PAGE as u64 + 2 * slot_stride;
        if size != total {
            return Err(format!("frame channel: the object must be {total} bytes"));
        }
        let len =
            usize::try_from(total).map_err(|_| "frame channel: object too large".to_owned())?;
        // SAFETY: maps the whole object shared; the result is checked.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err("frame channel: cannot map the object".to_owned());
        }
        // Between publications both slots' `seq` are even (section 3.2): an odd one is an object
        // some writer left in the middle of a publication, which a reader would wait on forever.
        for slot in 0..2 {
            // SAFETY: both slots lie inside the mapping; `seq` is the first, 8-aligned word of a slot.
            let seq = unsafe {
                &*base
                    .cast::<u8>()
                    .add(PAGE + slot * slot_stride as usize + SLOT_SEQ)
                    .cast::<AtomicU64>()
            };
            if seq.load(Ordering::Acquire) % 2 != 0 {
                // SAFETY: unmaps the mapping made above, which nothing refers to yet.
                unsafe { libc::munmap(base, len) };
                return Err("frame channel: a slot has an odd sequence number".to_owned());
            }
        }
        let channel = Self {
            base: base.cast(),
            len,
            capacity: capacity as usize,
            slot_stride: slot_stride as usize,
            _fd: fd,
            epoch,
            advance_inactive_epoch: false,
            interval,
            last_look: None,
            skip_every: 0,
            skip_left: 0,
            generation: 0,
            framebuffer_generation: 0,
            current_slot: 0,
            last_key: None,
            board: 0,
            published: 0,
            skipped_unchanged: 0,
            oversize: 0,
            aborted: 0,
            unsupported_format: 0,
            second_source: None,
        };
        channel
            .object_u32(OFF_WRITER_STATE)
            .store(1, Ordering::Release);
        Ok(channel)
    }

    pub fn open_second(fd: i32, epoch: SharedEpoch, interval: Duration) -> Result<Self, String> {
        let mut channel = Self::open(fd, epoch, interval)?;
        channel.advance_inactive_epoch = true;
        Ok(channel)
    }

    fn object_u32(&self, offset: usize) -> &AtomicU32 {
        // SAFETY: inside the mapping, 4-aligned (page aligned base, offsets multiples of 4).
        unsafe { &*self.base.add(offset).cast::<AtomicU32>() }
    }

    fn object_u64(&self, offset: usize) -> &AtomicU64 {
        // SAFETY: inside the mapping, 8-aligned.
        unsafe { &*self.base.add(offset).cast::<AtomicU64>() }
    }

    fn slot_base(&self, slot: usize) -> *mut u8 {
        // SAFETY: `slot` is 0 or 1; both slots lie inside the mapping.
        unsafe { self.base.add(PAGE + slot * self.slot_stride) }
    }

    /// A new board starts: the next look publishes it whatever was published before.
    pub fn new_board(&mut self) {
        self.board += 1;
        self.last_key = None;
        self.last_look = None;
    }

    /// The interleaved loop asks at every quantum: only every `every`-th call looks at the clock.
    pub fn set_quantum_skip(&mut self, every: u32) {
        self.skip_every = every;
        self.skip_left = 0;
    }

    /// The safe point asks whether a look at the display is due: at most once per interval of real
    /// time. Cheap (a counter, then the clock): the caller fetches the board's bus and display
    /// only when this says yes.
    pub fn due(&mut self) -> bool {
        if self.skip_left > 0 {
            self.skip_left -= 1;
            return false;
        }
        self.skip_left = self.skip_every;
        let now = Instant::now();
        if self
            .last_look
            .is_some_and(|last| now.duration_since(last) < self.interval)
        {
            return false;
        }
        self.last_look = Some(now);
        true
    }

    /// The safe point: looks at the display when [`due`](Self::due).
    pub fn step(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        if self.due() {
            self.look(bus, display);
        }
    }

    /// The look itself, after a `due() == true`.
    pub fn look_now(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        self.look(bus, display);
    }

    /// The board is about to end: the last frame is published at once (section 3.2).
    pub fn finish_board(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        self.look(bus, display);
    }

    pub fn step_second(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        if self.due() {
            self.look_second(bus, display);
        }
    }

    pub fn finish_board_second(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        self.look_second(bus, display);
    }

    pub fn look_now_second(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        self.look_second(bus, display);
    }

    fn look_second(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        let Some(state) = display.second_screen_state() else {
            return;
        };
        let active = !state.disabled && state.mode.is_active();
        let has_frame =
            active && state.generation > 0 && state.frame_mode_epoch == state.mode_change_count;
        if active && has_frame && bus.take_framebuffer_dirty(1).unwrap_or(false) {
            self.framebuffer_generation = self.framebuffer_generation.saturating_add(1);
        }
        let mode_epoch = self.map_second_mode_epoch(active, state.mode_change_count);
        let input = LookInput {
            active,
            has_frame,
            format: state.mode.format,
            frame_bytes: if active { state.mode.frame_bytes() } else { 0 },
            board_epoch: mode_epoch,
            generation: state.generation,
            framebuffer_generation: self.framebuffer_generation,
        };
        self.look_with(input, state.generation, mode_epoch, |buffer| {
            display
                .read_second_frame_into(bus, buffer)
                .map(|info| Meta {
                    width: info.mode.width,
                    height: info.mode.height,
                    board_generation: info.generation,
                    mode_change_count: mode_epoch,
                })
                .map_err(|_| ())
        });
    }

    fn map_second_mode_epoch(&mut self, active: bool, source_epoch: u64) -> u64 {
        let mapped = match self.second_source {
            None => source_epoch,
            Some((board, previous_active, previous_source, previous_mapped)) => {
                if board == self.board
                    && previous_active == active
                    && previous_source == source_epoch
                {
                    previous_mapped
                } else {
                    previous_mapped.saturating_add(1).max(source_epoch)
                }
            }
        };
        self.second_source = Some((self.board, active, source_epoch, mapped));
        mapped
    }

    fn look_with(
        &mut self,
        input: LookInput,
        inactive_generation: u64,
        inactive_mode_epoch: u64,
        read_frame: impl FnOnce(&mut [u8]) -> Result<Meta, ()>,
    ) {
        match self.classify(&input) {
            Look::Nothing => {}
            Look::Unchanged => self.skipped_unchanged += 1,
            Look::UnsupportedFormat(key) => {
                self.unsupported_format += 1;
                self.last_key = Some(key);
            }
            Look::Oversize(key) => {
                self.note_oversize();
                self.last_key = Some(key);
            }
            Look::PublishFrame { bytes } => {
                let published = self.publish(true, bytes, read_frame);
                if let Some(meta) = published {
                    self.last_key = Some(Key {
                        board: self.board,
                        active: true,
                        epoch: meta.mode_change_count,
                        generation: meta.board_generation,
                        framebuffer_generation: input.framebuffer_generation,
                    });
                }
            }
            Look::PublishNoMode(key) => {
                if self
                    .publish(false, 0, |_| {
                        Ok(Meta {
                            width: 0,
                            height: 0,
                            board_generation: inactive_generation,
                            mode_change_count: inactive_mode_epoch,
                        })
                    })
                    .is_some()
                {
                    self.last_key = Some(key);
                }
            }
        }
    }

    fn look(&mut self, bus: &MachineBus, display: &DisplayHandle) {
        let mode = display.current_mode();
        let board_epoch = display.mode_change_count();
        let generation = display.frame_generation();
        let has_frame = display.has_current_frame();
        if mode.is_active() && has_frame && bus.take_framebuffer_dirty(0).unwrap_or(false) {
            self.framebuffer_generation = self.framebuffer_generation.saturating_add(1);
        }
        let input = LookInput {
            active: mode.is_active(),
            has_frame,
            format: mode.format,
            frame_bytes: if mode.is_active() {
                mode.frame_bytes()
            } else {
                0
            },
            board_epoch,
            generation,
            framebuffer_generation: self.framebuffer_generation,
        };
        self.look_with(input, generation, 0, |buffer| {
            display
                .read_frame_into(bus, buffer)
                .map(|info| Meta {
                    width: info.mode.width,
                    height: info.mode.height,
                    board_generation: info.generation,
                    mode_change_count: info.mode_change_count,
                })
                .map_err(|_| ())
        });
    }

    /// What a look at the display asks for, from what the display shows and what was published
    /// before (no effect: [`look`](Self::look) acts on the answer).
    fn classify(&self, input: &LookInput) -> Look {
        if input.active {
            if !input.has_frame {
                return Look::Nothing;
            }
            let key = Key {
                board: self.board,
                active: true,
                epoch: input.board_epoch,
                generation: input.generation,
                framebuffer_generation: input.framebuffer_generation,
            };
            if self.last_key == Some(key) {
                return Look::Unchanged;
            }
            if input.format != DISPLAY_FORMAT_BGRX8888 {
                return Look::UnsupportedFormat(key);
            }
            if input.frame_bytes > self.capacity as u64 {
                return Look::Oversize(key);
            }
            Look::PublishFrame {
                bytes: input.frame_bytes as usize,
            }
        } else {
            if self.generation == 0 {
                return Look::Nothing;
            }
            let key = Key {
                board: self.board,
                active: false,
                epoch: input.board_epoch,
                generation: 0,
                framebuffer_generation: 0,
            };
            if self.last_key == Some(key) {
                return Look::Unchanged;
            }
            Look::PublishNoMode(key)
        }
    }

    fn note_oversize(&mut self) {
        self.oversize += 1;
        self.object_u64(OFF_OVERSIZE)
            .fetch_add(1, Ordering::Relaxed);
    }

    /// One publication (section 3.2). `copy` fills exactly `pixels` bytes of the slot and says what
    /// it copied; `None` when it could not (the slot is closed again and nothing is published).
    fn publish(
        &mut self,
        active: bool,
        pixels: usize,
        copy: impl FnOnce(&mut [u8]) -> Result<Meta, ()>,
    ) -> Option<Meta> {
        let slot = if self.generation == 0 {
            0
        } else {
            1 - self.current_slot
        };
        let base = self.slot_base(slot);
        // SAFETY: the slot header lies inside the mapping and is 8-aligned.
        let seq = unsafe { &*base.add(SLOT_SEQ).cast::<AtomicU64>() };
        let before = seq.load(Ordering::Relaxed);
        // Step 2: an odd `seq` with a relaxed store, then a release fence; a release store alone
        // would not keep the pixel stores behind it.
        seq.store(before + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        // SAFETY: `pixels <= capacity`, the pixel area of the slot follows its header page.
        let buffer = unsafe { std::slice::from_raw_parts_mut(base.add(PAGE), pixels) };
        let Ok(meta) = copy(buffer) else {
            seq.store(before + 2, Ordering::Release);
            self.aborted += 1;
            return None;
        };
        let epoch = {
            if active || self.advance_inactive_epoch {
                self.epoch.observe(meta.mode_change_count, true)
            } else {
                self.epoch.max()
            }
        };
        let (stride, flags) = if active {
            (meta.width * 4, FLAG_ACTIVE)
        } else {
            (0, 0)
        };
        // SAFETY: the header fields lie inside the slot's header page, naturally aligned.
        unsafe {
            base.add(SLOT_GENERATION)
                .cast::<u64>()
                .write(self.generation + 1);
            base.add(SLOT_EPOCH).cast::<u64>().write(epoch);
            base.add(SLOT_WIDTH).cast::<u32>().write(meta.width);
            base.add(SLOT_HEIGHT).cast::<u32>().write(meta.height);
            base.add(SLOT_STRIDE).cast::<u32>().write(stride);
            base.add(SLOT_FLAGS).cast::<u32>().write(flags);
            base.add(SLOT_BOARD_GENERATION)
                .cast::<u64>()
                .write(meta.board_generation);
            base.add(48).cast::<u64>().write(0);
            base.add(56).cast::<u64>().write(0);
        }
        // Step 4: the even `seq` with a release store keeps the pixels and the header before it.
        seq.store(before + 2, Ordering::Release);
        // Step 5: `current_slot` relaxed, then `generation` with release, last.
        self.generation += 1;
        self.current_slot = slot;
        self.object_u32(OFF_CURRENT_SLOT)
            .store(slot as u32, Ordering::Relaxed);
        self.object_u64(OFF_GENERATION)
            .store(self.generation, Ordering::Release);
        self.published += 1;
        Some(meta)
    }

    /// The `frame` object of `runner-report.json`.
    pub fn report(&self) -> Value {
        json!({
            "published": self.published,
            "skipped_unchanged": self.skipped_unchanged,
            "oversize": self.oversize,
            "aborted": self.aborted,
            "unsupported_format": self.unsupported_format,
            "generation": self.generation,
            "slot_capacity": self.capacity,
            "boards": self.board,
            "interval_ms": self.interval.as_millis() as u64,
        })
    }
}

impl Drop for FrameChannel {
    fn drop(&mut self) {
        // The last frame was published by `finish_board`; the writer says it is gone.
        self.object_u32(OFF_WRITER_STATE)
            .store(2, Ordering::Release);
        // SAFETY: unmaps exactly the mapping made in `open`.
        unsafe {
            libc::munmap(self.base.cast(), self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::IntoRawFd;

    pub(super) fn header(capacity: u64) -> [u8; HEADER_BYTES] {
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[0..4].copy_from_slice(b"ODEF");
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[6..8].copy_from_slice(&128u16.to_le_bytes());
        bytes[8..12].copy_from_slice(&2u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes[16..24].copy_from_slice(&capacity.to_le_bytes());
        bytes[24..32].copy_from_slice(&(PAGE as u64 + capacity).to_le_bytes());
        bytes
    }

    /// An object in an unlinked temporary file; the second value is the reader's view of it.
    fn object(capacity: u64) -> (FrameChannel, Reader) {
        object_with(capacity, false)
    }

    fn second_object(capacity: u64) -> (FrameChannel, Reader) {
        object_with(capacity, true)
    }

    fn object_with(capacity: u64, second: bool) -> (FrameChannel, Reader) {
        let path = std::env::temp_dir().join(format!(
            "od-frame-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("object");
        std::fs::remove_file(&path).expect("unlink");
        let total = PAGE as u64 + 2 * (PAGE as u64 + capacity);
        file.set_len(total).expect("size");
        file.write_all(&header(capacity)).expect("header");
        let reader_fd = file.try_clone().expect("dup");
        // SAFETY: maps the reader's read-only view of the same object.
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                total as usize,
                libc::PROT_READ,
                libc::MAP_SHARED,
                reader_fd.as_raw_fd(),
                0,
            )
        };
        assert_ne!(view, libc::MAP_FAILED);
        let fd = file.into_raw_fd();
        let epoch = crate::published_epoch::shared();
        let channel = if second {
            FrameChannel::open_second(fd, epoch, Duration::ZERO)
        } else {
            FrameChannel::open(fd, epoch, Duration::ZERO)
        }
        .expect("open");
        (
            channel,
            Reader {
                base: view.cast(),
                capacity: capacity as usize,
                _file: reader_fd,
            },
        )
    }

    /// The read protocol of section 3.3.
    struct Reader {
        base: *const u8,
        capacity: usize,
        _file: File,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Read {
        generation: u64,
        epoch: u64,
        width: u32,
        height: u32,
        active: bool,
        pixels: Vec<u8>,
    }

    impl Reader {
        fn object_u64(&self, offset: usize) -> &AtomicU64 {
            // SAFETY: inside the mapping, aligned.
            unsafe { &*self.base.add(offset).cast::<AtomicU64>() }
        }
        fn object_u32(&self, offset: usize) -> &AtomicU32 {
            // SAFETY: inside the mapping, aligned.
            unsafe { &*self.base.add(offset).cast::<AtomicU32>() }
        }
        fn oversize(&self) -> u64 {
            self.object_u64(OFF_OVERSIZE).load(Ordering::Relaxed)
        }
        fn writer_state(&self) -> u32 {
            self.object_u32(OFF_WRITER_STATE).load(Ordering::Acquire)
        }
        fn read(&self) -> Option<Read> {
            if self.object_u64(OFF_GENERATION).load(Ordering::Acquire) == 0 {
                return None;
            }
            for _ in 0..8 {
                let slot = self.object_u32(OFF_CURRENT_SLOT).load(Ordering::Relaxed) as usize;
                // SAFETY: inside the mapping.
                let base = unsafe { self.base.add(PAGE + slot * (PAGE + self.capacity)) };
                // SAFETY: aligned header word.
                let seq = unsafe { &*base.cast::<AtomicU64>() };
                let first = seq.load(Ordering::Acquire);
                if first % 2 == 1 {
                    continue;
                }
                // SAFETY: header fields inside the slot's header page.
                let (generation, epoch, width, height, stride, flags) = unsafe {
                    (
                        base.add(SLOT_GENERATION).cast::<u64>().read(),
                        base.add(SLOT_EPOCH).cast::<u64>().read(),
                        base.add(SLOT_WIDTH).cast::<u32>().read(),
                        base.add(SLOT_HEIGHT).cast::<u32>().read(),
                        base.add(SLOT_STRIDE).cast::<u32>().read(),
                        base.add(SLOT_FLAGS).cast::<u32>().read(),
                    )
                };
                let size = u64::from(stride) * u64::from(height);
                assert!(size <= self.capacity as u64);
                let mut pixels = vec![0u8; size as usize];
                // SAFETY: the pixel area follows the header page.
                unsafe {
                    std::ptr::copy_nonoverlapping(base.add(PAGE), pixels.as_mut_ptr(), pixels.len())
                };
                fence(Ordering::Acquire);
                if seq.load(Ordering::Relaxed) != first {
                    continue;
                }
                return Some(Read {
                    generation,
                    epoch,
                    width,
                    height,
                    active: flags & FLAG_ACTIVE != 0,
                    pixels,
                });
            }
            None
        }
    }

    fn fill(
        width: u32,
        height: u32,
        value: u8,
        board_generation: u64,
        count: u64,
    ) -> impl FnOnce(&mut [u8]) -> Result<Meta, ()> {
        move |buffer| {
            assert_eq!(buffer.len(), (width * height * 4) as usize);
            buffer.fill(value);
            Ok(Meta {
                width,
                height,
                board_generation,
                mode_change_count: count,
            })
        }
    }

    #[test]
    fn the_header_is_checked_field_by_field() {
        let good = header(PAGE as u64 * 4);
        assert_eq!(header_is_valid(&good), Ok(PAGE as u64 * 4));
        let mut cases: Vec<(usize, u8)> = vec![
            (0, b'X'),
            (4, 2),
            (6, 0),
            (8, 1),
            (12, 2),
            (16, 1),
            (24, 1),
            (32, 1),
            (40, 1),
            (44, 1),
            (48, 1),
            (56, 1),
            (127, 1),
        ];
        cases.push((23, 0x80)); // capacity beyond the limit
        for (at, value) in cases {
            let mut bytes = good;
            bytes[at] = value;
            assert!(header_is_valid(&bytes).is_err(), "byte {at}");
        }
        // The largest capacity is the limit itself.
        assert_eq!(header_is_valid(&header(MAX_CAPACITY)), Ok(MAX_CAPACITY));
        assert!(header_is_valid(&header(MAX_CAPACITY + PAGE as u64)).is_err());
    }

    #[test]
    fn publications_alternate_slots_and_raise_the_generation() {
        let (mut channel, reader) = object(PAGE as u64 * 8);
        assert_eq!(reader.writer_state(), 1);
        assert!(reader.read().is_none());
        for step in 1..=5u64 {
            channel
                .publish(true, 16 * 4 * 4, fill(16, 4, step as u8, step, step))
                .expect("published");
            let read = reader.read().expect("a frame");
            assert_eq!(read.generation, step);
            assert_eq!((read.width, read.height, read.active), (16, 4, true));
            assert_eq!(read.epoch, step);
            assert!(read.pixels.iter().all(|byte| *byte == step as u8));
            assert_eq!(
                reader.object_u32(OFF_CURRENT_SLOT).load(Ordering::Relaxed) as u64,
                (step - 1) % 2
            );
            // Both slots' sequence numbers are even between publications.
            for slot in 0..2 {
                let seq = unsafe {
                    &*reader
                        .base
                        .add(PAGE + slot * (PAGE + reader.capacity))
                        .cast::<AtomicU64>()
                };
                assert_eq!(seq.load(Ordering::Relaxed) % 2, 0);
            }
        }
        drop(channel);
        assert_eq!(reader.writer_state(), 2);
    }

    #[test]
    fn an_aborted_copy_publishes_nothing_and_leaves_the_slot_closed() {
        let (mut channel, reader) = object(PAGE as u64 * 8);
        channel
            .publish(true, 64, fill(4, 4, 7, 1, 1))
            .expect("published");
        assert!(channel.publish(true, 64, |_| Err(())).is_none());
        let read = reader.read().expect("the old frame");
        assert_eq!((read.generation, read.pixels[0]), (1, 7));
        assert_eq!(channel.report()["aborted"], 1);
        // The next publication goes to the same (other) slot and succeeds.
        channel
            .publish(true, 64, fill(4, 4, 9, 2, 1))
            .expect("published");
        assert_eq!(reader.read().expect("new").generation, 2);
    }

    #[test]
    fn a_slot_without_a_mode_carries_the_largest_published_epoch() {
        let (mut channel, reader) = object(PAGE as u64 * 8);
        channel
            .publish(true, 64, fill(4, 4, 1, 1, 3))
            .expect("published");
        channel
            .publish(false, 0, |_| {
                Ok(Meta {
                    width: 0,
                    height: 0,
                    board_generation: 5,
                    mode_change_count: 0,
                })
            })
            .expect("published");
        let read = reader.read().expect("no signal");
        assert_eq!(
            (
                read.active,
                read.width,
                read.height,
                read.pixels.len(),
                read.epoch,
                read.generation
            ),
            (false, 0, 0, 0, 3, 2)
        );
    }

    #[test]
    fn a_frame_larger_than_the_slot_is_counted_not_published() {
        let (mut channel, reader) = object(PAGE as u64);
        // 64x64x4 = 16384 fits exactly; 65x64x4 does not.
        assert!(PAGE >= 64 * 64 * 4);
        let input = |width: u64, height: u64| LookInput {
            active: true,
            has_frame: true,
            format: DISPLAY_FORMAT_BGRX8888,
            frame_bytes: width * height * 4,
            board_epoch: 1,
            generation: 1,
            framebuffer_generation: 0,
        };
        assert_eq!(reader.oversize(), 0);
        // The path `look` takes: the decision, then its effect (the display itself needs a board).
        assert_eq!(
            channel.classify(&input(64, 64)),
            Look::PublishFrame { bytes: 16384 }
        );
        let Look::Oversize(key) = channel.classify(&input(65, 64)) else {
            panic!("a frame of 16640 bytes does not fit a slot of 16384");
        };
        channel.note_oversize();
        channel.last_key = Some(key);
        assert_eq!(reader.oversize(), 1);
        assert_eq!(channel.report()["oversize"], 1);
        assert!(reader.read().is_none(), "nothing was published");
        // The same frame again is not counted again.
        assert_eq!(channel.classify(&input(65, 64)), Look::Unchanged);
        // Another format is refused on its own count; nothing to show is not published either.
        let mut other = input(8, 8);
        other.generation = 2;
        other.format = DISPLAY_FORMAT_BGRX8888 + 1;
        assert!(matches!(
            channel.classify(&other),
            Look::UnsupportedFormat(_)
        ));
        let mut idle = input(8, 8);
        idle.active = false;
        assert_eq!(
            channel.classify(&idle),
            Look::Nothing,
            "no frame was ever published"
        );
    }

    #[test]
    fn direct_framebuffer_write_invalidates_an_unchanged_doorbell_key() {
        let (mut channel, _) = object(PAGE as u64 * 8);
        let input = LookInput {
            active: true,
            has_frame: true,
            format: DISPLAY_FORMAT_BGRX8888,
            frame_bytes: 64 * 64 * 4,
            board_epoch: 1,
            generation: 1,
            framebuffer_generation: 0,
        };
        assert_eq!(
            channel.classify(&input),
            Look::PublishFrame { bytes: 16384 }
        );
        channel.last_key = Some(Key {
            board: channel.board,
            active: true,
            epoch: input.board_epoch,
            generation: input.generation,
            framebuffer_generation: input.framebuffer_generation,
        });
        assert_eq!(channel.classify(&input), Look::Unchanged);
        let changed = LookInput {
            framebuffer_generation: 1,
            ..input
        };
        assert_eq!(
            channel.classify(&changed),
            Look::PublishFrame { bytes: 16384 },
            "a direct GOP framebuffer write invalidates an unchanged doorbell key"
        );
    }

    #[test]
    fn open_refuses_a_slot_left_in_the_middle_of_a_publication() {
        let object_of = |seq_of_slot_1: u64| {
            let path = std::env::temp_dir().join(format!(
                "od-frame-test-odd-{}-{seq_of_slot_1}",
                std::process::id()
            ));
            let mut file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .expect("file");
            std::fs::remove_file(&path).expect("unlink");
            let capacity = PAGE as u64;
            file.set_len(PAGE as u64 + 2 * (PAGE as u64 + capacity))
                .expect("size");
            file.write_all(&header(capacity)).expect("header");
            use std::os::unix::fs::FileExt;
            file.write_all_at(&seq_of_slot_1.to_le_bytes(), 2 * PAGE as u64 + capacity)
                .expect("seq");
            FrameChannel::open(
                file.into_raw_fd(),
                crate::published_epoch::shared(),
                Duration::ZERO,
            )
        };
        assert!(object_of(4).is_ok());
        let error = object_of(5).err().expect("odd seq");
        assert!(error.contains("odd sequence"), "{error}");
    }

    #[test]
    fn second_channel_rejects_a_duplicate_of_the_first_odef_object() {
        let (first, reader) = object(PAGE as u64);
        let alias = reader._file.try_clone().expect("duplicate").into_raw_fd();
        let error = match FrameChannel::open_second(
            alias,
            crate::published_epoch::shared(),
            Duration::ZERO,
        ) {
            Ok(_) => panic!("same ODEF mapping accepted twice"),
            Err(error) => error,
        };
        assert!(
            error.contains("executor's fields must start at 0"),
            "{error}"
        );
        assert_eq!(reader.writer_state(), 1);
        drop(first);
    }

    #[cfg(unix)]
    #[test]
    fn second_channel_rejects_a_duplicate_posix_shm_object() {
        use std::ffi::CString;
        let name = CString::new(format!("/odf-{}", std::process::id())).unwrap();
        // SAFETY: a unique POSIX shm name and valid flags/mode are provided.
        let raw = unsafe {
            libc::shm_open(
                name.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
                0o600,
            )
        };
        assert!(raw >= 0, "shm_open: {}", std::io::Error::last_os_error());
        // SAFETY: unlink now so every later assertion leaves no named object behind.
        assert_eq!(unsafe { libc::shm_unlink(name.as_ptr()) }, 0);
        let capacity = PAGE as u64;
        let total = PAGE as u64 + 2 * (PAGE as u64 + capacity);
        // SAFETY: raw is open and total fits in off_t on supported hosts.
        assert_eq!(unsafe { libc::ftruncate(raw, total as libc::off_t) }, 0);
        let bytes = header(capacity);
        // SAFETY: maps the newly sized object for the header initialization.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                total as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                raw,
                0,
            )
        };
        assert_ne!(base, libc::MAP_FAILED);
        // SAFETY: the mapping contains at least HEADER_BYTES and is then unmapped.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.cast::<u8>(), HEADER_BYTES);
            libc::munmap(base, total as usize);
        }
        // SAFETY: raw remains open; dup returns another descriptor for the same shm object.
        let alias = unsafe { libc::dup(raw) };
        assert!(alias >= 0);
        let first = FrameChannel::open(raw, crate::published_epoch::shared(), Duration::ZERO)
            .expect("first ODEF writer");
        // SAFETY: alias is the open duplicate just created above and is transferred to open_second.
        let error = match FrameChannel::open_second(
            alias,
            crate::published_epoch::shared(),
            Duration::ZERO,
        ) {
            Ok(_) => panic!("same POSIX shm ODEF accepted twice"),
            Err(error) => error,
        };
        assert!(
            error.contains("executor's fields must start at 0"),
            "{error}"
        );
        drop(first);
    }

    #[test]
    fn second_mode_epoch_stays_zero_until_active_then_advances_on_reset_and_disable() {
        let (mut channel, _reader) = second_object(PAGE as u64);
        assert_eq!(channel.map_second_mode_epoch(false, 0), 0);
        assert_eq!(channel.map_second_mode_epoch(false, 0), 0);
        assert_eq!(channel.map_second_mode_epoch(true, 1), 1);
        assert_eq!(channel.map_second_mode_epoch(true, 1), 1);
        assert_eq!(channel.map_second_mode_epoch(false, 0), 2);
        assert_eq!(channel.map_second_mode_epoch(true, 1), 3);
        channel.new_board();
        assert_eq!(channel.map_second_mode_epoch(false, 0), 4);
        assert_eq!(channel.map_second_mode_epoch(true, 1), 5);
    }

    #[test]
    fn screen_one_channel_observes_direct_writes_without_doorbell_and_ignores_screen_zero() {
        use od_machine::{
            AccessWidth, DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES,
            DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES, DISPLAY_SECOND_FRAMEBUFFER_BASE,
            DisplayDevice, GuestPhysicalAddress, GuestPhysicalRange, MachineBus, MachineMemoryMap,
            MemoryRegionKind, MemoryRegionSpec, MmioBinding, RamLimits,
        };

        const RAM: u64 = 0x0010_0000;
        fn range(start: u64, len: u64) -> GuestPhysicalRange {
            GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap()
        }
        fn write(bus: &mut MachineBus, address: u64, value: u64) {
            bus.write_physical(
                GuestPhysicalAddress::new(address),
                AccessWidth::Dword,
                value,
                |_| {},
            )
            .unwrap();
        }

        let (device, display) = DisplayDevice::new_two_screens_with_handle();
        let regions = vec![
            MemoryRegionSpec::new(range(0, RAM), MemoryRegionKind::Ram),
            MemoryRegionSpec::new(
                range(DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
                MemoryRegionKind::Framebuffer,
            ),
            MemoryRegionSpec::new(
                range(DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
                MemoryRegionKind::Framebuffer,
            ),
            MemoryRegionSpec::new(
                range(DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES),
                MemoryRegionKind::Mmio,
            ),
        ];
        let mut bus = MachineBus::new(
            MachineMemoryMap::new(36, regions).unwrap(),
            RamLimits::new(RAM),
            vec![Box::new(device)],
            vec![MmioBinding {
                region_start: GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE),
                device_index: 0,
            }],
            vec![],
        )
        .unwrap();
        let (mut primary, primary_reader) = object(PAGE as u64);
        let (mut second, second_reader) = second_object(PAGE as u64);
        let reg = |offset: u64| DISPLAY_REGISTERS_BASE + offset;

        for (offset, value) in [(0x340, 2), (0x344, 1), (0x348, 1), (0x34c, 1)] {
            write(&mut bus, reg(offset), value);
        }
        write(&mut bus, DISPLAY_SECOND_FRAMEBUFFER_BASE, 0x0403_0201);
        second.look_now_second(&bus, &display);
        assert!(
            second_reader.read().is_none(),
            "frame published without its doorbell"
        );
        write(&mut bus, reg(0x380), 0);
        second.look_now_second(&bus, &display);
        let screen_one = second_reader.read().expect("screen 1 frame");
        assert_eq!(&screen_one.pixels[..4], &0x0403_0201u32.to_le_bytes());
        assert_eq!(&screen_one.pixels[4..], &[0, 0, 0, 0]);
        assert!(
            primary_reader.read().is_none(),
            "screen 1 changed screen 0's channel"
        );
        write(&mut bus, DISPLAY_SECOND_FRAMEBUFFER_BASE + 4, 0x0807_0605);
        second.look_now_second(&bus, &display);
        let screen_one_direct_write = second_reader.read().expect("direct screen 1 write");
        assert!(screen_one_direct_write.generation > screen_one.generation);
        assert_eq!(
            &screen_one_direct_write.pixels[4..8],
            &0x0807_0605u32.to_le_bytes()
        );

        for (offset, value) in [(0x40, 2), (0x44, 1), (0x48, 1), (0x4c, 1)] {
            write(&mut bus, reg(offset), value);
        }
        write(&mut bus, DISPLAY_FRAMEBUFFER_BASE, 0x0807_0605);
        write(&mut bus, reg(0x80), 0);
        primary.look_now(&bus, &display);
        second.look_now_second(&bus, &display);
        assert_eq!(
            &primary_reader.read().unwrap().pixels[..4],
            &0x0807_0605u32.to_le_bytes()
        );
        assert_eq!(second_reader.read().unwrap(), screen_one_direct_write);

        write(&mut bus, reg(0x34c), 2);
        second.look_now_second(&bus, &display);
        let inactive = second_reader.read().unwrap();
        assert!(!inactive.active);
        assert!(inactive.epoch > screen_one_direct_write.epoch);
        write(&mut bus, reg(0x34c), 1);
        write(&mut bus, reg(0x380), 0);
        second.look_now_second(&bus, &display);
        let restored = second_reader.read().unwrap();
        assert!(restored.active);
        assert!(restored.epoch > inactive.epoch);
    }

    #[test]
    fn open_refuses_a_wrong_size_or_header() {
        let path = std::env::temp_dir().join(format!("od-frame-test-bad-{}", std::process::id()));
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("file");
        std::fs::remove_file(&path).expect("unlink");
        file.set_len(PAGE as u64 * 3).expect("size");
        file.write_all(&header(PAGE as u64)).expect("header");
        let result = FrameChannel::open(
            file.into_raw_fd(),
            crate::published_epoch::shared(),
            Duration::ZERO,
        );
        assert!(result.is_err_and(|error| error.contains("bytes")));
        assert!(FrameChannel::open(2, crate::published_epoch::shared(), Duration::ZERO).is_err());
        assert!(FrameChannel::open(900, crate::published_epoch::shared(), Duration::ZERO).is_err());
    }
}

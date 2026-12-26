//! The executor side of the input channel (`protocols/control/EXECUTOR_CHANNELS_V1.md`, section 2):
//! `od-runner boot-firmware --xhci --input-fd N`.
//!
//! VMHost writes the `ODEI` header and then 64-byte `od_input_event_v1` records into a pipe. This
//! module reads the pipe without blocking at the safe points between the quanta of the guest,
//! keeps what a short `read` leaves of a record, checks each record with the adapter's decoder
//! and hands it to the [`InputAdapter`] of `od-host`, which turns it into xHCI input events.
//! One [`InputChannel`] lives for the whole run: at a guest reset the board is replaced, the
//! channel is not ([`InputChannel::attach`] rebinds the adapter to the new controller).
//!
//! Policy (section 2.2): records are dropped while the guest has not started its USB driver (no
//! HID backlog may build up), a read paused by back pressure for longer than
//! [`STALE_AFTER`] throws the backlog of the pipe away and releases everything held, and EOF
//! releases everything held once and does not stop the guest.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use imp::*;
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub use stub::*;

/// The size of the channel header and of one record.
pub const HEADER_BYTES: usize = 16;
pub const RECORD_BYTES: usize = 64;
/// The shortest real time between two reads of the pipe (hypothesis, measured in slice I-3).
pub const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);
/// A read paused by back pressure this long drops the backlog when it resumes (hypothesis).
pub const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

/// The header the executor accepts: magic `ODEI`, version 1 or 2, record size 64, flags and reserved 0.
pub fn header_is_valid(header: &[u8; HEADER_BYTES]) -> Result<(), &'static str> {
    if &header[0..4] != b"ODEI" {
        return Err("input channel header: wrong magic");
    }
    if !matches!(u16::from_le_bytes([header[4], header[5]]), 1 | 2) {
        return Err("input channel header: unsupported version");
    }
    if u16::from_le_bytes([header[6], header[7]]) as usize != RECORD_BYTES {
        return Err("input channel header: wrong record size");
    }
    if header[8..16].iter().any(|byte| *byte != 0) {
        return Err("input channel header: flags and reserved must be 0");
    }
    Ok(())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
mod stub {
    use serde_json::Value;

    /// This host cannot run the channel (the adapter lives in `od-host`, which the runner links
    /// on macOS arm64 only); `--input-fd` is refused at parse time.
    pub struct InputChannel;

    impl InputChannel {
        pub fn open(_fd: i32, _epoch: crate::published_epoch::SharedEpoch) -> Result<Self, String> {
            Err("--input-fd needs macOS on arm64".to_owned())
        }
        pub fn attach(&mut self, _board: &od_machine::LoadedFirmwareBoard) {}
        pub fn detach(&mut self) {}
        pub fn step(&mut self) {}
        pub fn report(&self) -> Value {
            Value::Null
        }
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod imp {
    use super::{HEADER_BYTES, POLL_INTERVAL, RECORD_BYTES, STALE_AFTER, header_is_valid};
    use crate::published_epoch::SharedEpoch;
    use od_host::input_adapter::{
        FirmwareInputError, FirmwareInputRecord, InputAdapter, parse_input_record,
    };
    use od_machine::{
        DisplayHandle, DisplayMode, DisplayRequestError, HidDevices, LoadedFirmwareBoard,
        XhciHandle,
    };
    use serde_json::{Value, json};
    use std::fs::File;
    use std::io::{ErrorKind, Read};
    use std::os::fd::FromRawFd;
    use std::os::unix::io::AsRawFd;
    use std::time::{Duration, Instant};

    /// Records the adapter's logical queue holds at most (256); the channel stops reading a few
    /// short of it so that a record it has read always fits.
    const QUEUE_LIMIT: usize = 250;
    /// The longest wait for the header (VMHost writes it before it starts the executor).
    const HEADER_TIMEOUT_MS: i32 = 5000;
    /// `USBCMD.RS`: the guest's xHCI driver has started the controller.
    /// The most 4096-byte reads one call spends on throwing the pipe's backlog away.
    const DISCARD_READS_PER_CALL: usize = 64;
    /// A continuously writing v2 peer cannot keep one runner step busy forever.
    const RECORDS_PER_READ_LIMIT: u64 = 64;

    /// The guest's HID Interrupt IN endpoint runs (the driver is ready for input). One atomic
    /// load; the single place that says "ready", to replace if the controller's signal changes.
    fn guest_driver_ready(bound: &Bound) -> bool {
        bound.xhci.hid_endpoints_configured()
    }

    /// A record that lets go of something: a key-up, a button-up, the loss of focus.
    fn is_release(record: &FirmwareInputRecord) -> bool {
        matches!(
            record,
            FirmwareInputRecord::Key { pressed: false, .. }
                | FirmwareInputRecord::Button { pressed: false, .. }
                | FirmwareInputRecord::FocusLost
        )
    }

    /// ODEI v2's display request occupies the first 16 bytes of a 64-byte record.
    fn parse_mode_request(bytes: &[u8]) -> Option<(u32, u32)> {
        if bytes.len() != RECORD_BYTES
            || &bytes[0..4] != b"ODMR"
            || u16::from_le_bytes([bytes[4], bytes[5]]) != 1
            || u16::from_le_bytes([bytes[6], bytes[7]]) != 0
            || bytes[16..].iter().any(|byte| *byte != 0)
        {
            return None;
        }
        let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
        let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
        ((1..=4096).contains(&width) && (1..=2304).contains(&height)).then_some((width, height))
    }

    fn is_mode_request_prefix(bytes: &[u8]) -> bool {
        !bytes.is_empty()
            && (bytes.starts_with(b"ODMR") || (bytes.len() < 4 && b"ODMR".starts_with(bytes)))
    }

    fn post_pending_mode_request(
        display: &DisplayHandle,
        pending: &mut Option<(u32, u32)>,
        invalid: &mut u64,
    ) {
        let Some((width, height)) = *pending else {
            return;
        };
        match display.post_mode_request(width, height, 1) {
            Ok(_) => *pending = None,
            Err(DisplayRequestError::NoDriver | DisplayRequestError::QueueFull) => {}
            Err(_) => {
                *pending = None;
                *invalid += 1;
            }
        }
    }

    struct Bound {
        xhci: XhciHandle,
        display: DisplayHandle,
        hid: Option<HidDevices>,
    }

    pub struct InputChannel {
        file: File,
        version: u16,
        adapter: InputAdapter,
        /// The start of a record a short `read` left (fewer than 64 bytes).
        partial: Vec<u8>,
        /// A decoded record the adapter refused for a full queue: retried first, in order.
        held: Option<FirmwareInputRecord>,
        pending_mode_request: Option<(u32, u32)>,
        discard_mode_requests_until_empty: bool,
        discard_partial_mode_request: bool,
        discard_partial: Vec<u8>,
        focus_lost_pending: bool,
        /// The previous read saw the guest's HID endpoints configured.
        was_ready: bool,
        /// Looks at the pipe and the display are skipped for this many calls while nothing is
        /// queued (the interleaved loop calls `step` every quantum).
        skip_every: u32,
        skip_left: u32,
        /// A discard of the pipe's backlog that hit its per-call limit and goes on at the next read.
        discarding: bool,
        discarded_bytes: u64,
        released_on_unready: u64,
        eof: bool,
        poll_interval: Duration,
        stale_after: Duration,
        last_read: Option<Instant>,
        blocked_since: Option<Instant>,
        bound: Option<Bound>,
        boards: u32,
        /// The published epoch (section 4), shared with the frame channel.
        epoch: SharedEpoch,
        records_read: u64,
        invalid: u64,
        /// Records the adapter refused as unsupported or invalid: counted in `invalid` (section 2.2),
        /// and taken out of `dropped`, where the adapter has put them.
        refused_by_adapter: u64,
        dropped_not_ready: u64,
        dropped_backlog: u64,
        backlog_discards: u64,
        focus_lost_synthesized: u64,
        /// Device-side numbers of the boards that are gone (the adapter keeps its own).
        carried_coalesced: u64,
        carried_dropped: u64,
    }

    impl InputChannel {
        /// Takes over the inherited read end `fd`, checks the header (VMHost wrote it before the
        /// executor started) and makes the descriptor non-blocking. Any failure is a refusal
        /// before the guest starts.
        pub fn open(fd: i32, epoch: SharedEpoch) -> Result<Self, String> {
            // SAFETY: `fcntl(F_GETFD)` only inspects the descriptor.
            if fd <= 2 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
                return Err(format!("--input-fd {fd} is not an open descriptor above 2"));
            }
            // `O_NONBLOCK` is a property of the open file description: only a pipe whose read end
            // is ours may get it (a terminal or a shared file would change for others too).
            // SAFETY: a zeroed `stat` is a valid output buffer; `fstat` on the open descriptor.
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstat(fd, &mut stat) } < 0
                || stat.st_mode & libc::S_IFMT != libc::S_IFIFO
            {
                return Err(format!("--input-fd {fd} is not a pipe"));
            }
            // Never inherited by a process this one starts.
            // SAFETY: sets the close-on-exec flag of an open descriptor.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
            // SAFETY: the descriptor is open and, by contract of the option, handed to us.
            let mut file = unsafe { File::from_raw_fd(fd) };
            let mut header = [0u8; HEADER_BYTES];
            let mut filled = 0;
            while filled < HEADER_BYTES {
                let mut poll = libc::pollfd {
                    fd: file.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid `pollfd`.
                let ready = unsafe { libc::poll(&mut poll, 1, HEADER_TIMEOUT_MS) };
                if ready == 0 {
                    return Err("input channel header: timed out".to_owned());
                }
                if ready < 0 {
                    if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    return Err("input channel header: poll failed".to_owned());
                }
                match file.read(&mut header[filled..]) {
                    Ok(0) => return Err("input channel header: truncated (EOF)".to_owned()),
                    Ok(count) => filled += count,
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                    Err(error) => return Err(format!("input channel header: {:?}", error.kind())),
                }
            }
            header_is_valid(&header).map_err(str::to_owned)?;
            let version = u16::from_le_bytes([header[4], header[5]]);
            // SAFETY: `fcntl` on the open descriptor; the flag is per open file description of the
            // read end, the writer's end is not touched.
            unsafe {
                let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
                if flags < 0
                    || libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0
                {
                    return Err("cannot make the input channel non-blocking".to_owned());
                }
            }
            Ok(Self::with_file_version(
                file,
                POLL_INTERVAL,
                STALE_AFTER,
                epoch,
                version,
            ))
        }

        /// A real ODEI v2 pipe for runner integration tests. The only test override is a zero
        /// polling interval so quantum-boundary delivery does not depend on wall-clock timing.
        #[cfg(all(test, feature = "s8-20-nvme-fixture"))]
        pub(crate) fn test_odei_v2_pipe(epoch: SharedEpoch) -> (Self, File) {
            use std::io::Write;
            use std::os::fd::{IntoRawFd, OwnedFd};

            let (reader, writer) = std::io::pipe().expect("create ODEI test pipe");
            let reader: File = OwnedFd::from(reader).into();
            let mut writer: File = OwnedFd::from(writer).into();
            let mut header = [0u8; HEADER_BYTES];
            header[..4].copy_from_slice(b"ODEI");
            header[4..6].copy_from_slice(&2u16.to_le_bytes());
            header[6..8].copy_from_slice(&(RECORD_BYTES as u16).to_le_bytes());
            writer.write_all(&header).expect("write ODEI v2 header");
            let mut channel =
                Self::open(reader.into_raw_fd(), epoch).expect("open ODEI v2 input channel");
            channel.poll_interval = Duration::ZERO;
            (channel, writer)
        }

        fn with_file_version(
            file: File,
            poll_interval: Duration,
            stale_after: Duration,
            epoch: SharedEpoch,
            version: u16,
        ) -> Self {
            Self {
                file,
                version,
                adapter: InputAdapter::default(),
                partial: Vec::with_capacity(RECORD_BYTES),
                held: None,
                pending_mode_request: None,
                discard_mode_requests_until_empty: false,
                discard_partial_mode_request: false,
                discard_partial: Vec::with_capacity(RECORD_BYTES),
                focus_lost_pending: false,
                was_ready: false,
                skip_every: 0,
                skip_left: 0,
                discarding: false,
                discarded_bytes: 0,
                released_on_unready: 0,
                eof: false,
                poll_interval,
                stale_after,
                last_read: None,
                blocked_since: None,
                bound: None,
                boards: 0,
                epoch,
                records_read: 0,
                invalid: 0,
                refused_by_adapter: 0,
                dropped_not_ready: 0,
                dropped_backlog: 0,
                backlog_discards: 0,
                focus_lost_synthesized: 0,
                carried_coalesced: 0,
                carried_dropped: 0,
            }
        }

        /// Binds the channel to a new board (the first one, or after a guest reset). The adapter
        /// is rebound: what was queued for the old board is dropped (counted) and nothing is held
        /// down in the new one. The runner has already told the shared epoch about the board.
        pub fn attach(&mut self, board: &LoadedFirmwareBoard) {
            self.detach();
            if self.boards > 0 {
                self.adapter.rebind();
                self.forget_the_old_board();
                self.discard_mode_requests_until_empty = true;
            }
            self.boards += 1;
            self.bound = board.xhci().map(|xhci| Bound {
                xhci,
                display: board.display(),
                hid: board.hid_devices(),
            });
        }

        /// What was decoded for the old board (a record waiting for queue room, a release owed to it)
        /// belongs to it: a key press of the old board must not reach the new one (section 2.3), and
        /// the new board has seen no driver yet. The bytes of a record the pipe has only half
        /// delivered stay: they are the stream's framing, not the board's.
        fn forget_the_old_board(&mut self) {
            if self.held.take().is_some() {
                self.dropped_backlog += 1;
            }
            self.focus_lost_pending = false;
            self.was_ready = false;
            self.blocked_since = None;
            self.pending_mode_request = None;
        }

        /// The board is done: its device-side counters are carried into the totals.
        pub fn detach(&mut self) {
            if let Some(Bound { hid: Some(hid), .. }) = self.bound.take() {
                let with = self.adapter.counters(Some(&hid));
                let without = self.adapter.counters(None);
                self.carried_coalesced += with.coalesced - without.coalesced;
                self.carried_dropped += with.dropped - without.dropped;
            }
        }

        /// The interleaved loop calls [`step`](Self::step) at every quantum: while nothing is queued
        /// only every `every`-th call looks at anything (the pipe is read every 10 ms of real time
        /// anyway, a quantum is a fraction of a millisecond).
        pub fn set_quantum_skip(&mut self, every: u32) {
            self.skip_every = every;
            self.skip_left = 0;
        }

        /// The safe point: moves queued records into the controller and, at most once per poll
        /// interval of real time, reads the pipe.
        pub fn step(&mut self) {
            if self.skip_left > 0
                && self.adapter.pending() == 0
                && self.held.is_none()
                && !self.focus_lost_pending
            {
                self.skip_left -= 1;
                return;
            }
            self.skip_left = self.skip_every;
            let (active, epoch, ready) = {
                let Some(bound) = &self.bound else {
                    return;
                };
                let active = bound.display.current_mode() != DisplayMode::NONE;
                let epoch = self
                    .epoch
                    .observe(bound.display.mode_change_count(), active);
                self.adapter.service(&bound.xhci, active, epoch);
                (active, epoch, guest_driver_ready(bound))
            };
            let now = Instant::now();
            if self
                .last_read
                .is_some_and(|last| now.duration_since(last) < self.poll_interval)
            {
                return;
            }
            self.last_read = Some(now);
            self.read(now, active, epoch, ready);
            if let Some(bound) = &self.bound {
                post_pending_mode_request(
                    &bound.display,
                    &mut self.pending_mode_request,
                    &mut self.invalid,
                );
            }
        }

        fn read(&mut self, now: Instant, active: bool, epoch: u64, ready: bool) {
            let mut mode_records_processed = 0;
            // The guest's driver went away (a controller reset, a port reset, the OS took over):
            // what the guest was told is down is released, and the endpoints may be gone before a
            // key-up arrives.
            if self.was_ready && !ready {
                self.released_on_unready += 1;
                self.release_all();
            }
            self.was_ready = ready;
            if self.discarding {
                self.discard_backlog_step();
                if self.discarding || self.eof {
                    return;
                }
            }
            // Work the earlier refusals off first, in order: the held record, then the release.
            // The held record is forgotten only once the adapter has taken it.
            if let Some(record) = self.held {
                if !self.admit(record, active, epoch) {
                    self.blocked_since.get_or_insert(now);
                    return;
                }
                self.held = None;
            }
            if self.focus_lost_pending {
                if self.adapter.enqueue_focus_lost().is_err() {
                    self.blocked_since.get_or_insert(now);
                    return;
                }
                self.focus_lost_pending = false;
            }
            if self.eof {
                return;
            }
            if self.adapter.pending() >= QUEUE_LIMIT {
                self.blocked_since.get_or_insert(now);
                return;
            }
            if let Some(since) = self.blocked_since.take()
                && now.duration_since(since) > self.stale_after
            {
                self.discard_backlog();
                if self.eof || self.discarding {
                    return;
                }
            }
            self.process(ready, active, epoch, &mut mode_records_processed);
            if mode_records_processed >= RECORDS_PER_READ_LIMIT {
                return;
            }
            let mut chunk = [0u8; RECORD_BYTES * 16];
            loop {
                if mode_records_processed >= RECORDS_PER_READ_LIMIT {
                    return;
                }
                let room = QUEUE_LIMIT.saturating_sub(self.adapter.pending());
                if room == 0 || self.held.is_some() {
                    self.blocked_since.get_or_insert(now);
                    return;
                }
                let want = (room * RECORD_BYTES)
                    .saturating_sub(self.partial.len())
                    .min(chunk.len());
                if want == 0 {
                    // A read of no bytes would look like the end of the input.
                    self.blocked_since.get_or_insert(now);
                    return;
                }
                match self.file.read(&mut chunk[..want]) {
                    Ok(0) => {
                        self.end_of_input();
                        return;
                    }
                    Ok(count) => {
                        self.partial.extend_from_slice(&chunk[..count]);
                        self.process(ready, active, epoch, &mut mode_records_processed);
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        if self.discard_mode_requests_until_empty
                            && is_mode_request_prefix(&self.partial)
                        {
                            self.discard_partial_mode_request = true;
                        }
                        self.discard_mode_requests_until_empty = false;
                        return;
                    }
                    // A broken pipe is the end of the input like EOF.
                    Err(_) => {
                        self.end_of_input();
                        return;
                    }
                }
            }
        }

        /// Decodes the complete records of `partial`; a record the adapter refuses for a full
        /// queue stays as `held` and the rest waits in `partial`.
        fn process(
            &mut self,
            ready: bool,
            active: bool,
            epoch: u64,
            mode_records_processed: &mut u64,
        ) {
            let mut used = 0;
            while self.partial.len() - used >= RECORD_BYTES && self.held.is_none() {
                let bytes = &self.partial[used..used + RECORD_BYTES];
                used += RECORD_BYTES;
                self.records_read += 1;
                if self.version == 2 && bytes.starts_with(b"ODMR") {
                    *mode_records_processed += 1;
                    let discard_this =
                        self.discard_mode_requests_until_empty || self.discard_partial_mode_request;
                    self.discard_partial_mode_request = false;
                    match parse_mode_request(bytes) {
                        Some((width, height)) if !discard_this => {
                            self.pending_mode_request = Some((width, height));
                        }
                        Some(_) => self.dropped_backlog += 1,
                        None => self.invalid += 1,
                    }
                    if *mode_records_processed >= RECORDS_PER_READ_LIMIT {
                        break;
                    }
                    continue;
                }
                match parse_input_record(bytes) {
                    Err(_) => self.invalid += 1,
                    // Presses and motion wait for a driver; releases and the loss of focus never
                    // do (a key the guest saw go down must come up, see `was_ready`).
                    Ok(record) if !ready && !is_release(&record) => self.dropped_not_ready += 1,
                    Ok(record) => {
                        if !self.admit(record, active, epoch) {
                            self.held = Some(record);
                        }
                    }
                }
            }
            self.partial.drain(..used);
        }

        /// Gives a record to the adapter; `false` when its queue is full (retry the same record).
        /// The other refusals are counted here (invalid) and by the adapter.
        fn admit(&mut self, record: FirmwareInputRecord, active: bool, epoch: u64) -> bool {
            match self.adapter.enqueue(record, active, epoch) {
                Err(FirmwareInputError::QueueFull) => false,
                // A field value the model has no key or button for: an invalid record (the contract
                // counts it in `invalid`); the adapter has put it in its `dropped`, the report takes it out.
                Err(FirmwareInputError::UnsupportedEvent | FirmwareInputError::InvalidArgument) => {
                    self.invalid += 1;
                    self.refused_by_adapter += 1;
                    true
                }
                _ => true,
            }
        }

        /// The pipe was paused too long: throw away what it holds and the record in hand, then
        /// release everything the guest was told is down. The work per call is bounded (a writer
        /// faster than the reader would never let it end); the rest goes on at the next read.
        fn discard_backlog(&mut self) {
            self.backlog_discards += 1;
            if self.held.take().is_some() {
                self.dropped_backlog += 1;
            }
            self.discarded_bytes = self.partial.len() as u64;
            self.discard_partial.clear();
            self.discard_partial.extend_from_slice(&self.partial);
            self.partial.clear();
            self.discarding = true;
            self.discard_backlog_step();
        }

        fn discard_backlog_step(&mut self) {
            let mut buffer = [0u8; 4096];
            for _ in 0..DISCARD_READS_PER_CALL {
                match self.file.read(&mut buffer) {
                    Ok(0) => {
                        self.finish_discard();
                        self.end_of_input();
                        return;
                    }
                    Ok(count) => {
                        self.discarded_bytes += count as u64;
                        self.discard_partial.extend_from_slice(&buffer[..count]);
                        while self.discard_partial.len() >= RECORD_BYTES {
                            if self.version == 2 && self.discard_partial.starts_with(b"ODMR") {
                                let discard_this = self.discard_mode_requests_until_empty
                                    || self.discard_partial_mode_request;
                                self.discard_partial_mode_request = false;
                                if !discard_this
                                    && let Some(request) =
                                        parse_mode_request(&self.discard_partial[..RECORD_BYTES])
                                {
                                    self.pending_mode_request = Some(request);
                                }
                            }
                            self.discard_partial.drain(..RECORD_BYTES);
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        self.finish_discard();
                        self.release_all();
                        return;
                    }
                    Err(_) => {
                        self.finish_discard();
                        self.end_of_input();
                        return;
                    }
                }
            }
        }

        fn finish_discard(&mut self) {
            self.dropped_backlog += self.discarded_bytes / RECORD_BYTES as u64;
            self.discarded_bytes = 0;
            self.discarding = false;
            if self.discard_mode_requests_until_empty
                && is_mode_request_prefix(&self.discard_partial)
            {
                self.discard_partial_mode_request = true;
            }
            self.discard_mode_requests_until_empty = false;
            self.partial = std::mem::take(&mut self.discard_partial);
        }

        /// EOF: the records already read stay queued, the tail shorter than a record is dropped,
        /// everything held down is released once, and the channel is read no more.
        fn end_of_input(&mut self) {
            self.eof = true;
            self.partial.clear();
            self.release_all();
        }

        fn release_all(&mut self) {
            self.focus_lost_synthesized += 1;
            if self.held.is_some() || self.adapter.enqueue_focus_lost().is_err() {
                // Behind the held record, in order: the next safe point retries both.
                self.focus_lost_pending = true;
            }
        }

        #[cfg(test)]
        fn for_test(stale_after: Duration) -> (Self, File) {
            Self::for_test_version(stale_after, 1)
        }

        #[cfg(test)]
        fn for_test_version(stale_after: Duration, version: u16) -> (Self, File) {
            let (reader, writer) = std::io::pipe().expect("pipe");
            let reader: File = std::os::fd::OwnedFd::from(reader).into();
            // SAFETY: `fcntl` on the open read end.
            unsafe {
                let flags = libc::fcntl(reader.as_raw_fd(), libc::F_GETFL);
                libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            let writer: File = std::os::fd::OwnedFd::from(writer).into();
            (
                Self::with_file_version(
                    reader,
                    Duration::ZERO,
                    stale_after,
                    crate::published_epoch::shared(),
                    version,
                ),
                writer,
            )
        }

        /// The `input` object of `runner-report.json`.
        pub fn report(&self) -> Value {
            let counters = match &self.bound {
                Some(Bound { hid: Some(hid), .. }) => self.adapter.counters(Some(hid)),
                _ => self.adapter.counters(None),
            };
            json!({
                "records_read": self.records_read,
                "accepted": counters.accepted,
                "queue_full_retries": counters.queue_full_retries,
                "stale": counters.stale,
                "coalesced": counters.coalesced + self.carried_coalesced,
                "dropped": (counters.dropped + self.carried_dropped)
                    .saturating_sub(self.refused_by_adapter)
                    + self.dropped_not_ready
                    + self.dropped_backlog,
                "invalid": self.invalid,
                "eof": self.eof,
                "dropped_not_ready": self.dropped_not_ready,
                "dropped_backlog": self.dropped_backlog,
                "backlog_discards": self.backlog_discards,
                "focus_lost_synthesized": self.focus_lost_synthesized,
                "released_on_unready": self.released_on_unready,
                "hid_queued_reports": match &self.bound {
                    Some(Bound { hid: Some(hid), .. }) => hid.keyboard.queued_reports(),
                    _ => 0,
                },
                "pending": self.adapter.pending(),
                "boards": self.boards,
                "published_epoch": self.epoch.max(),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Seek, SeekFrom, Write};

        fn record(kind: u32, usage_page: u16, usage: u16, value: u32) -> [u8; RECORD_BYTES] {
            let mut bytes = [0u8; RECORD_BYTES];
            bytes[0..4].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            bytes[4..8].copy_from_slice(&64u32.to_le_bytes());
            bytes[8..12].copy_from_slice(&kind.to_le_bytes());
            bytes[24..26].copy_from_slice(&usage_page.to_le_bytes());
            bytes[26..28].copy_from_slice(&usage.to_le_bytes());
            bytes[28..32].copy_from_slice(&value.to_le_bytes());
            bytes
        }

        fn key(usage: u16, down: bool) -> [u8; RECORD_BYTES] {
            record(1, 7, usage, u32::from(down))
        }

        fn mode_request(width: u32, height: u32) -> [u8; RECORD_BYTES] {
            let mut bytes = [0u8; RECORD_BYTES];
            bytes[..4].copy_from_slice(b"ODMR");
            bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
            bytes[8..12].copy_from_slice(&width.to_le_bytes());
            bytes[12..16].copy_from_slice(&height.to_le_bytes());
            bytes
        }

        fn counters(channel: &InputChannel) -> Value {
            channel.report()
        }

        #[test]
        fn a_short_read_keeps_the_start_of_a_record_and_a_bad_record_keeps_the_stream_aligned() {
            let (mut channel, mut writer) = InputChannel::for_test(STALE_AFTER);
            let first = key(0x04, true);
            let bad = {
                let mut bytes = key(0x05, true);
                bytes[0] = 9; // wrong ABI version
                bytes
            };
            let last = key(0x04, false);
            let now = Instant::now();
            // 40 bytes, then the rest of the first record and the start of the second.
            writer.write_all(&first[..40]).unwrap();
            channel.read(now, true, 1, true);
            assert_eq!(counters(&channel)["records_read"], 0);
            writer.write_all(&first[40..]).unwrap();
            writer.write_all(&bad[..10]).unwrap();
            channel.read(now, true, 1, true);
            assert_eq!(counters(&channel)["records_read"], 1);
            writer.write_all(&bad[10..]).unwrap();
            writer.write_all(&last).unwrap();
            channel.read(now, true, 1, true);
            let report = counters(&channel);
            assert_eq!(report["records_read"], 3);
            assert_eq!(report["invalid"], 1);
            assert_eq!(report["accepted"], 2);
            assert_eq!(report["pending"], 2);
        }

        #[test]
        fn a_record_the_model_has_no_key_for_is_invalid_not_dropped() {
            let (mut channel, mut writer) = InputChannel::for_test(STALE_AFTER);
            writer.write_all(&key(0x04, true)).unwrap();
            // A usage the ABI admits but the modeled keyboard does not have (`0xB0`, the adapter refuses it
            // as unsupported).
            writer.write_all(&key(0xb0, true)).unwrap();
            channel.read(Instant::now(), true, 1, true);
            let report = counters(&channel);
            assert_eq!(report["records_read"], 2);
            assert_eq!(report["accepted"], 1);
            assert_eq!(report["invalid"], 1, "{report}");
            assert_eq!(report["dropped"], 0, "{report}");
        }

        #[test]
        fn a_reset_forgets_what_was_decoded_for_the_old_board() {
            let (mut channel, _writer) = InputChannel::for_test(STALE_AFTER);
            channel.held = Some(FirmwareInputRecord::Key {
                usage: 4,
                pressed: true,
            });
            channel.focus_lost_pending = true;
            channel.was_ready = true;
            channel.partial.extend_from_slice(&[1, 2, 3]);
            channel.forget_the_old_board();
            assert!(channel.held.is_none() && !channel.focus_lost_pending && !channel.was_ready);
            assert_eq!(channel.partial, [1, 2, 3], "the stream's framing stays");
            let report = counters(&channel);
            assert_eq!(report["dropped_backlog"], 1);
            assert_eq!(report["dropped"], 1);
        }

        #[test]
        fn more_bytes_in_hand_than_the_queue_has_room_for_is_not_the_end_of_the_input() {
            let (mut channel, _writer) = InputChannel::for_test(STALE_AFTER);
            channel.partial = vec![0u8; QUEUE_LIMIT * RECORD_BYTES + 1];
            channel.read(Instant::now(), true, 1, true);
            assert!(!channel.eof, "a read of no bytes is not an EOF");
        }

        #[test]
        fn records_are_dropped_until_the_guest_driver_runs() {
            let (mut channel, mut writer) = InputChannel::for_test(STALE_AFTER);
            for _ in 0..3 {
                writer.write_all(&key(0x04, true)).unwrap();
            }
            let now = Instant::now();
            channel.read(now, true, 1, false);
            let report = counters(&channel);
            assert_eq!(report["records_read"], 3);
            assert_eq!(report["dropped_not_ready"], 3);
            assert_eq!(report["dropped"], 3);
            assert_eq!(report["accepted"], 0);
            writer.write_all(&key(0x04, true)).unwrap();
            channel.read(now, true, 1, true);
            assert_eq!(counters(&channel)["accepted"], 1);
        }

        #[test]
        fn eof_drops_the_tail_releases_once_and_stops_reading() {
            let (mut channel, mut writer) = InputChannel::for_test(STALE_AFTER);
            let now = Instant::now();
            writer.write_all(&key(0x04, true)).unwrap();
            writer.write_all(&key(0x05, true)[..30]).unwrap();
            drop(writer);
            channel.read(now, true, 1, true);
            let report = counters(&channel);
            assert_eq!(report["eof"], true);
            assert_eq!(report["records_read"], 1);
            assert_eq!(report["focus_lost_synthesized"], 1);
            // The key and the release of everything held are queued, in this order.
            assert_eq!(report["pending"], 2);
            channel.read(now, true, 1, true);
            assert_eq!(counters(&channel)["focus_lost_synthesized"], 1);
            assert_eq!(counters(&channel)["pending"], 2);
        }

        #[test]
        fn releases_are_not_dropped_while_the_driver_is_not_ready() {
            let (mut channel, mut writer) = InputChannel::for_test(STALE_AFTER);
            let now = Instant::now();
            writer.write_all(&key(0x04, true)).unwrap();
            channel.read(now, true, 1, true);
            assert_eq!(counters(&channel)["accepted"], 1);
            // The driver is gone before the key comes up: the key-up and a button-up and a
            // loss of focus still reach the adapter, a press does not.
            writer.write_all(&key(0x04, false)).unwrap();
            writer.write_all(&key(0x05, true)).unwrap();
            writer.write_all(&record(4, 0, 0, 0)).unwrap();
            channel.read(now, true, 1, false);
            let report = counters(&channel);
            assert_eq!(report["dropped_not_ready"], 1, "{report}");
            assert_eq!(report["accepted"], 3, "{report}");
        }

        #[test]
        fn the_end_of_the_driver_releases_what_the_guest_was_told_is_down() {
            let (mut channel, mut writer) = InputChannel::for_test(STALE_AFTER);
            let now = Instant::now();
            writer.write_all(&key(0x04, true)).unwrap();
            channel.read(now, true, 1, true);
            assert_eq!(counters(&channel)["pending"], 1);
            channel.read(now, true, 1, false);
            let report = counters(&channel);
            assert_eq!(report["released_on_unready"], 1, "{report}");
            // The key press and the release queued behind it.
            assert_eq!(report["pending"], 2, "{report}");
            // Once only: still not ready is no new transition.
            channel.read(now, true, 1, false);
            assert_eq!(counters(&channel)["released_on_unready"], 1);
        }

        #[test]
        fn discarding_the_backlog_is_bounded_and_makes_progress_without_a_writer_thread() {
            let path = std::env::temp_dir().join(format!(
                "od-input-discard-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            std::fs::remove_file(&path).unwrap();
            let block = [0u8; 4096];
            for _ in 0..=DISCARD_READS_PER_CALL {
                file.write_all(&block).unwrap();
            }
            file.seek(SeekFrom::Start(0)).unwrap();
            let mut channel = InputChannel::with_file_version(
                file,
                Duration::ZERO,
                STALE_AFTER,
                crate::published_epoch::shared(),
                1,
            );
            channel.discarding = true;
            channel.discard_backlog_step();
            assert!(channel.discarding);
            assert_eq!(
                channel.discarded_bytes,
                (DISCARD_READS_PER_CALL * 4096) as u64
            );
            channel.discard_backlog_step();
            assert!(!channel.discarding);
            assert!(channel.eof);
            assert_eq!(channel.discarded_bytes, 0);
        }

        #[test]
        fn back_pressure_stops_reading_and_a_long_pause_drops_the_backlog() {
            let (mut channel, mut writer) = InputChannel::for_test(Duration::from_millis(50));
            // Nothing drains the adapter here: the queue fills and the channel stops reading. The
            // writer never blocks (a pipe holds what the platform lets it): `sent` is what fitted, and
            // a record of 64 bytes is written whole or not at all (below `PIPE_BUF`).
            // SAFETY: `fcntl` on the open write end.
            unsafe {
                let flags = libc::fcntl(writer.as_raw_fd(), libc::F_GETFL);
                libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            let mut sent = 0;
            for index in 0..600u32 {
                match writer.write_all(&key(0x04 + (index % 20) as u16, index % 2 == 0)) {
                    Ok(()) => sent += 1,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) => panic!("{error}"),
                }
            }
            assert!(
                sent > QUEUE_LIMIT as u64 + 20,
                "this platform's pipe holds only {sent} records: too few to fill the queue"
            );
            let start = Instant::now();
            channel.read(start, true, 1, true);
            let report = counters(&channel);
            let read = report["records_read"].as_u64().unwrap();
            assert!(read >= 250 && read < sent, "{report}");
            assert!(report["pending"].as_u64().unwrap() >= 250 - 1, "{report}");
            // Still blocked before the threshold: nothing is thrown away.
            channel.read(start + Duration::from_millis(10), true, 1, true);
            assert_eq!(counters(&channel)["backlog_discards"], 0);
            // The adapter is cleared (a board that went away) and the read resumes after the
            // pause longer than `stale_after`: the pipe's backlog is dropped.
            channel.adapter.clear();
            channel.read(start + Duration::from_millis(200), true, 1, true);
            let report = counters(&channel);
            assert_eq!(report["backlog_discards"], 1, "{report}");
            assert!(report["dropped_backlog"].as_u64().unwrap() > 0, "{report}");
            let dropped = report["dropped_backlog"].as_u64().unwrap();
            // Every record sent is either read before the pause or dropped from the backlog
            // (the record in hand was read and dropped: counted twice).
            let missing = sent - read;
            assert!(dropped >= missing && dropped <= missing + 1, "{report}");
        }

        #[test]
        fn odei_v2_decodes_only_a_bounded_primary_display_request() {
            let mut record = [0u8; RECORD_BYTES];
            record[..4].copy_from_slice(b"ODMR");
            record[4..6].copy_from_slice(&1u16.to_le_bytes());
            record[8..12].copy_from_slice(&1280u32.to_le_bytes());
            record[12..16].copy_from_slice(&720u32.to_le_bytes());
            assert_eq!(parse_mode_request(&record), Some((1280, 720)));
            record[6..8].copy_from_slice(&1u16.to_le_bytes());
            assert_eq!(
                parse_mode_request(&record),
                None,
                "screen 1 is outside the v2 host resize path"
            );
            record[6..8].copy_from_slice(&0u16.to_le_bytes());
            record[63] = 1;
            assert_eq!(
                parse_mode_request(&record),
                None,
                "reserved bytes are strict"
            );
        }

        #[test]
        fn v2_pipe_posts_the_latest_request_to_the_real_display_device_without_windows() {
            let (mut device, display) = od_machine::DisplayDevice::new_with_handle();
            od_machine::BusDevice::write(
                &mut device,
                od_machine::DeviceAccess {
                    space: od_machine::IoSpace::Mmio,
                    offset: 0x104,
                    width: od_machine::AccessWidth::Dword,
                },
                1,
            )
            .unwrap();
            let (mut channel, mut writer) = InputChannel::for_test_version(STALE_AFTER, 2);
            let first = mode_request(1280, 720);
            writer.write_all(&first[..9]).unwrap();
            channel.read(Instant::now(), true, 1, true);
            assert_eq!(
                channel.pending_mode_request, None,
                "partial input is not decoded early"
            );
            writer.write_all(&first[9..]).unwrap();
            writer.write_all(&mode_request(1600, 900)).unwrap();
            channel.read(Instant::now(), true, 1, true);
            post_pending_mode_request(
                &display,
                &mut channel.pending_mode_request,
                &mut channel.invalid,
            );
            let state = display.mode_request_state().unwrap();
            assert_eq!((state.width, state.height, state.format), (1600, 900, 1));
            assert_eq!(channel.pending_mode_request, None);
        }

        #[test]
        fn stale_hid_discard_keeps_the_latest_complete_or_partial_mode_request() {
            let (mut device, display) = od_machine::DisplayDevice::new_with_handle();
            od_machine::BusDevice::write(
                &mut device,
                od_machine::DeviceAccess {
                    space: od_machine::IoSpace::Mmio,
                    offset: 0x104,
                    width: od_machine::AccessWidth::Dword,
                },
                1,
            )
            .unwrap();
            let (mut channel, mut writer) = InputChannel::for_test_version(STALE_AFTER, 2);
            let partial = mode_request(1280, 720);
            channel.partial.extend_from_slice(&partial[..7]);
            writer.write_all(&partial[7..]).unwrap();
            writer.write_all(&key(0x04, true)).unwrap();
            writer.write_all(&mode_request(1920, 1080)).unwrap();
            channel.discard_backlog();
            post_pending_mode_request(
                &display,
                &mut channel.pending_mode_request,
                &mut channel.invalid,
            );
            let state = display.mode_request_state().unwrap();
            assert_eq!((state.width, state.height), (1920, 1080));
            assert_eq!(channel.pending_mode_request, None);
        }

        #[test]
        fn reset_discards_one_partial_mode_record_without_shifting_following_hid_or_new_mode() {
            let (mut device, display) = od_machine::DisplayDevice::new_with_handle();
            od_machine::BusDevice::write(
                &mut device,
                od_machine::DeviceAccess {
                    space: od_machine::IoSpace::Mmio,
                    offset: 0x104,
                    width: od_machine::AccessWidth::Dword,
                },
                1,
            )
            .unwrap();
            let (mut channel, mut writer) = InputChannel::for_test_version(STALE_AFTER, 2);
            let old_mode = mode_request(1280, 720);
            writer.write_all(&old_mode[..7]).unwrap();
            channel.read(Instant::now(), true, 1, true);
            channel.forget_the_old_board();
            channel.discard_mode_requests_until_empty = true;
            channel.read(Instant::now(), true, 1, true);
            assert_eq!(channel.partial.as_slice(), &old_mode[..7]);
            assert!(channel.discard_partial_mode_request);
            writer.write_all(&old_mode[7..]).unwrap();
            writer.write_all(&key(0x04, true)).unwrap();
            channel.read(Instant::now(), true, 1, true);
            assert_eq!(channel.pending_mode_request, None);
            assert_eq!(
                channel.partial.len(),
                0,
                "the stale ODMR record ended on its own 64-byte boundary"
            );
            assert_eq!(
                channel.adapter.pending(),
                1,
                "the following HID press remains aligned"
            );

            writer.write_all(&mode_request(1600, 900)).unwrap();
            channel.read(Instant::now(), true, 1, true);
            post_pending_mode_request(
                &display,
                &mut channel.pending_mode_request,
                &mut channel.invalid,
            );
            let state = display.mode_request_state().unwrap();
            assert_eq!((state.width, state.height), (1600, 900));
        }

        #[test]
        fn reset_mid_bounded_discard_drops_old_mode_records_from_later_chunks() {
            let path = std::env::temp_dir().join(format!(
                "od-input-reset-discard-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            std::fs::remove_file(&path).unwrap();
            let block = [0u8; 4096];
            for _ in 0..DISCARD_READS_PER_CALL {
                file.write_all(&block).unwrap();
            }
            let old_mode = mode_request(1280, 720);
            file.write_all(&old_mode[7..]).unwrap();
            file.write_all(&key(0x04, true)).unwrap();
            file.write_all(&mode_request(1920, 1080)).unwrap();
            file.seek(SeekFrom::Start(0)).unwrap();
            let mut channel = InputChannel::with_file_version(
                file,
                Duration::ZERO,
                STALE_AFTER,
                crate::published_epoch::shared(),
                2,
            );
            channel.discarding = true;
            channel.discard_backlog_step();
            assert!(channel.discarding, "the first discard call is bounded");
            channel.discard_partial.extend_from_slice(&old_mode[..7]);
            channel.pending_mode_request = Some((800, 600));
            channel.forget_the_old_board();
            assert_eq!(
                channel.discard_partial,
                old_mode[..7],
                "reset keeps the record framing fragment"
            );
            channel.discard_mode_requests_until_empty = true;
            channel.discard_backlog_step();
            assert!(channel.eof);
            assert_eq!(
                channel.pending_mode_request, None,
                "the later old ODMR record did not cross reset"
            );
            assert!(channel.discard_partial.is_empty());
        }

        #[test]
        fn reset_forgets_a_pending_mode_request_for_the_old_board() {
            let (mut channel, _writer) = InputChannel::for_test_version(STALE_AFTER, 2);
            channel.pending_mode_request = Some((1280, 720));
            channel.forget_the_old_board();
            assert_eq!(channel.pending_mode_request, None);
        }

        #[test]
        fn a_real_display_handle_keeps_a_request_until_the_guest_enables_the_driver_protocol() {
            let (_device, display) = od_machine::DisplayDevice::new_with_handle();
            let mut pending = Some((1280, 720));
            let mut invalid = 0;
            post_pending_mode_request(&display, &mut pending, &mut invalid);
            assert_eq!(
                pending,
                Some((1280, 720)),
                "NoDriver is retryable and does not lose the latest request"
            );
            assert_eq!(invalid, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_is_checked_field_by_field() {
        let mut header = [0u8; HEADER_BYTES];
        header[0..4].copy_from_slice(b"ODEI");
        header[4..6].copy_from_slice(&1u16.to_le_bytes());
        header[6..8].copy_from_slice(&64u16.to_le_bytes());
        assert!(header_is_valid(&header).is_ok());
        header[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert!(
            header_is_valid(&header).is_ok(),
            "v2 retains the fixed 64-byte record header"
        );
        header[4..6].copy_from_slice(&1u16.to_le_bytes());
        for (offset, value) in [(0, b'X'), (4, 3), (6, 32), (8, 1), (12, 1), (15, 9)] {
            let mut bad = header;
            bad[offset] = value;
            assert!(header_is_valid(&bad).is_err(), "byte {offset}");
        }
    }
}

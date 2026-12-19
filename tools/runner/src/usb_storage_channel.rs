//! ODUS v1 session stream and media worker. Media is read-only unless write access is explicitly
//! requested. No disk I/O runs under an xHCI lock.
use od_machine::{
    USB_STORAGE_MAX_READ, UsbMassStorage, UsbStorageBackend, UsbStorageError, UsbStorageRead,
    XhciHandle,
};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

struct Request {
    generation: u64,
    offset: u64,
    op: Operation,
}
enum Operation {
    Read(usize),
    Write(Vec<u8>),
    Flush,
}
#[derive(Default)]
struct Slot {
    request: Option<Request>,
    reply: Option<UsbStorageRead>,
}
struct Shared {
    slot: Mutex<Slot>,
    generation: AtomicU64,
    stop: AtomicBool,
    eject: AtomicBool,
    failed: AtomicBool,
    retry: AtomicBool,
}
struct Endpoint {
    shared: Arc<Shared>,
    worker: Thread,
}
impl UsbStorageBackend for Endpoint {
    fn request_read(
        &mut self,
        generation: u64,
        offset: u64,
        len: usize,
    ) -> Result<bool, UsbStorageError> {
        if self.shared.stop.load(Ordering::Acquire) || self.shared.failed.load(Ordering::Acquire) {
            return Err(UsbStorageError::Unavailable);
        }
        if len > USB_STORAGE_MAX_READ {
            return Err(UsbStorageError::Io);
        }
        let Ok(mut slot) = self.shared.slot.try_lock() else {
            self.shared.retry.store(true, Ordering::Release);
            self.worker.unpark();
            return Ok(false);
        };
        if slot
            .reply
            .as_ref()
            .is_some_and(|r| r.generation != generation)
        {
            slot.reply = None;
        }
        if slot.request.is_some() || slot.reply.is_some() {
            self.shared.retry.store(true, Ordering::Release);
            self.worker.unpark();
            return Ok(false);
        }
        slot.request = Some(Request {
            generation,
            offset,
            op: Operation::Read(len),
        });
        drop(slot);
        self.worker.unpark();
        Ok(true)
    }
    fn request_write(
        &mut self,
        generation: u64,
        offset: u64,
        data: &[u8],
    ) -> Result<bool, UsbStorageError> {
        if self.shared.stop.load(Ordering::Acquire) || self.shared.failed.load(Ordering::Acquire) {
            return Err(UsbStorageError::Unavailable);
        }
        if data.len() > USB_STORAGE_MAX_READ {
            return Err(UsbStorageError::Io);
        }
        let Ok(mut slot) = self.shared.slot.try_lock() else {
            self.shared.retry.store(true, Ordering::Release);
            self.worker.unpark();
            return Ok(false);
        };
        if slot
            .reply
            .as_ref()
            .is_some_and(|r| r.generation != generation)
        {
            slot.reply = None;
        }
        if slot.request.is_some() || slot.reply.is_some() {
            self.shared.retry.store(true, Ordering::Release);
            self.worker.unpark();
            return Ok(false);
        }
        slot.request = Some(Request {
            generation,
            offset,
            op: Operation::Write(data.to_vec()),
        });
        drop(slot);
        self.worker.unpark();
        Ok(true)
    }
    fn request_flush(&mut self, generation: u64) -> Result<bool, UsbStorageError> {
        if self.shared.stop.load(Ordering::Acquire) || self.shared.failed.load(Ordering::Acquire) {
            return Err(UsbStorageError::Unavailable);
        }
        let Ok(mut slot) = self.shared.slot.try_lock() else {
            self.shared.retry.store(true, Ordering::Release);
            self.worker.unpark();
            return Ok(false);
        };
        if slot
            .reply
            .as_ref()
            .is_some_and(|r| r.generation != generation)
        {
            slot.reply = None;
        }
        if slot.request.is_some() || slot.reply.is_some() {
            self.shared.retry.store(true, Ordering::Release);
            self.worker.unpark();
            return Ok(false);
        }
        slot.request = Some(Request {
            generation,
            offset: 0,
            op: Operation::Flush,
        });
        drop(slot);
        self.worker.unpark();
        Ok(true)
    }
    fn poll_read(&mut self) -> Option<UsbStorageRead> {
        match self.shared.slot.try_lock() {
            Ok(mut slot) => slot.reply.take(),
            Err(_) => {
                self.shared.retry.store(true, Ordering::Release);
                self.worker.unpark();
                None
            }
        }
    }
    fn reset(&mut self, generation: u64) {
        self.shared.generation.store(generation, Ordering::Release);
        self.worker.unpark();
    }
    fn eject(&mut self) {
        self.shared.eject.store(true, Ordering::Release);
        self.worker.unpark();
    }
}
struct Medium {
    shared: Arc<Shared>,
    worker: JoinHandle<io::Result<()>>,
    token: u64,
    writable: bool,
}
impl Medium {
    fn close(self) -> bool {
        self.shared.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
        self.worker.join().is_ok_and(|result| result.is_ok())
            && !self.shared.failed.load(Ordering::Acquire)
    }
}
fn flush(file: &File, physical: bool) -> io::Result<()> {
    if physical {
        // Darwin SDK sys/disk.h: DKIOCSYNCHRONIZECACHE = _IO('d', 22).
        const DKIOCSYNCHRONIZECACHE: libc::c_ulong = 0x20006416;
        // SAFETY: ioctl takes no argument for this command and the file owns the descriptor.
        if unsafe { libc::ioctl(file.as_raw_fd(), DKIOCSYNCHRONIZECACHE) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    } else {
        file.sync_all()
    }
}
fn discard_stale(
    request_generation: u64,
    current_generation: u64,
    retry: &AtomicBool,
    notify: impl FnOnce(),
) -> bool {
    if request_generation == current_generation {
        return false;
    }
    retry.store(false, Ordering::Release);
    notify();
    true
}
fn start_medium(
    file: File,
    token: u64,
    size: u64,
    sector: u32,
    writable: bool,
    physical: bool,
    xhci: &XhciHandle,
) -> io::Result<Medium> {
    if writable && physical {
        flush(&file, true)?;
    }
    let shared = Arc::new(Shared {
        slot: Mutex::new(Slot::default()),
        generation: AtomicU64::new(0),
        stop: AtomicBool::new(false),
        eject: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        retry: AtomicBool::new(false),
    });
    let state = shared.clone();
    let wake = xhci.clone();
    let worker = thread::Builder::new()
        .name("od-usb-read".into())
        .spawn(move || {
            loop {
                let request = state
                    .slot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .request
                    .take();
                if let Some(request) = request {
                    if discard_stale(
                        request.generation,
                        state.generation.load(Ordering::Acquire),
                        &state.retry,
                        || wake.notify_storage(),
                    ) {
                        continue;
                    }
                    let requested_len = match &request.op {
                        Operation::Read(n) => *n,
                        Operation::Write(data) => data.len(),
                        Operation::Flush => 0,
                    };
                    let in_bounds = request
                        .offset
                        .checked_add(requested_len as u64)
                        .is_some_and(|end| end <= size);
                    let unchanged_size =
                        physical || file.metadata().is_ok_and(|meta| meta.len() == size);
                    let result = if !in_bounds || !unchanged_size {
                        Err(UsbStorageError::Io)
                    } else {
                        match request.op {
                            Operation::Read(len) => {
                                let mut data = vec![0; len];
                                let mut used = 0;
                                while used < len {
                                    match file
                                        .read_at(&mut data[used..], request.offset + used as u64)
                                    {
                                        Ok(0) => break,
                                        Ok(n) => used += n,
                                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                                            continue;
                                        }
                                        Err(_) => break,
                                    }
                                }
                                if used == len {
                                    Ok(data)
                                } else {
                                    Err(UsbStorageError::Io)
                                }
                            }
                            Operation::Write(data) if writable => {
                                let mut used = 0;
                                while used < data.len() {
                                    match file.write_at(&data[used..], request.offset + used as u64)
                                    {
                                        Ok(0) => break,
                                        Ok(n) => used += n,
                                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                                            continue;
                                        }
                                        Err(_) => break,
                                    }
                                }
                                if used == data.len() && flush(&file, physical).is_ok() {
                                    Ok(Vec::new())
                                } else {
                                    Err(UsbStorageError::Io)
                                }
                            }
                            Operation::Flush if writable => flush(&file, physical)
                                .map(|_| Vec::new())
                                .map_err(|_| UsbStorageError::Io),
                            _ => Err(UsbStorageError::Unavailable),
                        }
                    };
                    if result.is_err() {
                        state.failed.store(true, Ordering::Release);
                    }
                    if request.generation != state.generation.load(Ordering::Acquire)
                        || state.stop.load(Ordering::Acquire)
                    {
                        if !state.stop.load(Ordering::Acquire) {
                            state.retry.store(false, Ordering::Release);
                            wake.notify_storage();
                        }
                        continue;
                    }
                    state.slot.lock().unwrap_or_else(|e| e.into_inner()).reply =
                        Some(UsbStorageRead {
                            generation: request.generation,
                            data: result,
                        });
                    wake.notify_storage();
                } else if state.stop.load(Ordering::Acquire) {
                    break;
                } else {
                    if state.retry.swap(false, Ordering::AcqRel) {
                        wake.notify_storage();
                    }
                    thread::park_timeout(Duration::from_millis(10));
                }
            }
            // The descriptor closes only after the final flush and before join completes.
            if writable {
                flush(&file, physical)?;
            }
            Ok(())
        })?;
    let endpoint = Endpoint {
        shared: shared.clone(),
        worker: worker.thread().clone(),
    };
    let model_result = if writable {
        UsbMassStorage::new_writable(Box::new(endpoint), size, sector)
    } else {
        UsbMassStorage::new(Box::new(endpoint), size, sector)
    };
    let model = match model_result {
        Ok(v) => v,
        Err(_) => {
            shared.stop.store(true, Ordering::Release);
            worker.thread().unpark();
            let _ = worker.join();
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid geometry",
            ));
        }
    };
    if xhci.connect_storage(Box::new(model)).is_err() {
        shared.stop.store(true, Ordering::Release);
        worker.thread().unpark();
        let _ = worker.join();
        return Err(io::Error::other("storage port busy"));
    }
    Ok(Medium {
        shared,
        worker,
        token,
        writable,
    })
}

fn geometry(fd: &OwnedFd, sector: u16, writable: bool) -> io::Result<(u64, bool)> {
    if !matches!(sector, 512 | 4096) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sector",
        ));
    }
    let raw = fd.as_raw_fd();
    // SAFETY: fcntl only reads descriptor flags.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
    if flags < 0
        || (writable && flags & libc::O_APPEND != 0)
        || flags & libc::O_ACCMODE
            != if writable {
                libc::O_RDWR
            } else {
                libc::O_RDONLY
            }
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "media descriptor mode is invalid",
        ));
    }
    let file = File::from(fd.try_clone()?);
    let meta = file.metadata()?;
    let physical = meta.file_type().is_char_device();
    let bytes = if meta.file_type().is_file() {
        meta.len()
    } else if meta.file_type().is_char_device() {
        let mut path = [0i8; libc::PATH_MAX as usize];
        // SAFETY: buffer is PATH_MAX bytes and ioctl output pointers have the declared sizes.
        if unsafe { libc::fcntl(raw, libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let path = unsafe { std::ffi::CStr::from_ptr(path.as_ptr()) }.to_bytes();
        let suffix = path
            .strip_prefix(b"/dev/rdisk")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a raw whole disk"))?;
        if suffix.is_empty() || !suffix.iter().all(u8::is_ascii_digit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a raw whole disk",
            ));
        }
        let mut block_size: u32 = 0;
        let mut blocks: u64 = 0;
        const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x40046418;
        const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x40086419;
        if unsafe { libc::ioctl(raw, DKIOCGETBLOCKSIZE, &mut block_size) } < 0
            || unsafe { libc::ioctl(raw, DKIOCGETBLOCKCOUNT, &mut blocks) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        if block_size != u32::from(sector) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sector mismatch",
            ));
        }
        blocks
            .checked_mul(u64::from(block_size))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "media too large"))?
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported media",
        ));
    };
    if bytes == 0 || bytes % u64::from(sector) != 0 || bytes > i64::MAX as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid media size",
        ));
    }
    Ok((bytes, physical))
}

struct Record {
    bytes: [u8; 16],
    len: usize,
    fds: Vec<OwnedFd>,
}
impl Record {
    fn new() -> Self {
        Self {
            bytes: [0; 16],
            len: 0,
            fds: Vec::new(),
        }
    }
    fn receive(&mut self, socket: RawFd) -> io::Result<Option<([u8; 16], Vec<OwnedFd>)>> {
        let mut iov = libc::iovec {
            iov_base: self.bytes[self.len..].as_mut_ptr().cast(),
            iov_len: 16 - self.len,
        };
        // Aligned ancillary buffer for a bounded number of descriptors.
        let mut control = [0usize; 32];
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = std::mem::size_of_val(&control) as _;
        // SAFETY: iovec and control buffers remain valid and writable throughout recvmsg.
        let received = unsafe { libc::recvmsg(socket, &mut msg, libc::MSG_DONTWAIT) };
        if received < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::WouldBlock {
                Ok(None)
            } else {
                Err(e)
            };
        }
        if received == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "USB control EOF",
            ));
        }
        let mut extra = Vec::new();
        let mut invalid = msg.msg_flags & libc::MSG_CTRUNC != 0;
        let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
        while !cmsg.is_null() {
            // SAFETY: CMSG_FIRSTHDR/NXTHDR traverse the bounded kernel-filled control buffer.
            unsafe {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET
                    && (*cmsg).cmsg_type == libc::SCM_RIGHTS
                    && (*cmsg).cmsg_len >= libc::CMSG_LEN(0) as _
                {
                    let bytes = (*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                    invalid |= bytes % std::mem::size_of::<RawFd>() != 0;
                    let ptr = libc::CMSG_DATA(cmsg).cast::<RawFd>();
                    for i in 0..bytes / std::mem::size_of::<RawFd>() {
                        extra.push(OwnedFd::from_raw_fd(ptr.add(i).read_unaligned()));
                    }
                } else {
                    invalid = true;
                }
                cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
            }
        }
        if invalid || (self.len != 0 && !extra.is_empty()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or misplaced ancillary data",
            ));
        }
        self.fds.extend(extra);
        self.len += received as usize;
        if self.len == 16 {
            let bytes = self.bytes;
            let fds = std::mem::take(&mut self.fds);
            self.len = 0;
            Ok(Some((bytes, fds)))
        } else {
            Ok(None)
        }
    }
}
fn response(op: u8, token: u64) -> [u8; 16] {
    let mut out = [0; 16];
    out[..4].copy_from_slice(b"ODUS");
    out[4] = 1;
    out[5] = op;
    out[8..].copy_from_slice(&token.to_le_bytes());
    out
}

/// Ready carries a nonzero boot token with zero low bits; increasing low bits identify attachments.
struct SessionTokens {
    ready: u64,
    last: u16,
}
impl SessionTokens {
    fn random() -> io::Result<Self> {
        let mut entropy = File::open("/dev/urandom")?;
        loop {
            let mut bytes = [0u8; 8];
            entropy.read_exact(&mut bytes)?;
            let ready = u64::from_le_bytes(bytes) & !0xffff;
            if ready != 0 {
                return Ok(Self { ready, last: 0 });
            }
        }
    }
    fn accept(&mut self, token: u64) -> bool {
        let sequence = token as u16;
        if token & !0xffff != self.ready || sequence == 0 || sequence <= self.last {
            return false;
        }
        self.last = sequence;
        true
    }
}

const STOP_RUNNING: u8 = 0;
const STOP_CLEAN: u8 = 1;
const STOP_UNSAFE: u8 = 2;
const FINAL_SEND_TIMEOUT: Duration = Duration::from_millis(100);

fn terminal_response(clean: bool, failed: bool, unexpected_exit: bool, closed: bool) -> u8 {
    if clean && !failed && !unexpected_exit && closed {
        0x82
    } else {
        0xff
    }
}

/// Finish previously queued responses and the terminal response without unbounded waiting.
fn finish_replies(
    stream: &mut UnixStream,
    replies: &mut std::collections::VecDeque<[u8; 16]>,
    written: &mut usize,
) -> io::Result<()> {
    let deadline = Instant::now() + FINAL_SEND_TIMEOUT;
    while let Some(front) = replies.front() {
        match stream.write(&front[*written..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "USB response stream closed",
                ));
            }
            Ok(n) => {
                *written += n;
                if *written == 16 {
                    replies.pop_front();
                    *written = 0;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::park_timeout(Duration::from_millis(1))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "USB terminal response blocked",
                ));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A boot owns one controller; it must be stopped outside every xHCI lock before the next boot.
pub struct UsbStorageChannel {
    stop: Arc<AtomicU8>,
    thread: Option<JoinHandle<io::Result<()>>>,
}
impl UsbStorageChannel {
    pub fn start(fd: RawFd, xhci: XhciHandle) -> io::Result<Self> {
        // SAFETY: dup creates a new owned descriptor; the inherited original stays open for restarts.
        let copy = unsafe { libc::dup(fd) };
        if copy < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut stream = unsafe { UnixStream::from_raw_fd(copy) };
        stream.set_nonblocking(true)?;
        let mut kind = 0i32;
        let mut len = std::mem::size_of::<i32>() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                copy,
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&mut kind as *mut i32).cast(),
                &mut len,
            )
        } < 0
            || kind != libc::SOCK_STREAM
            || stream.peer_addr().is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "USB channel must be a connected Unix stream",
            ));
        }
        let one: i32 = 1;
        if unsafe {
            libc::setsockopt(
                copy,
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&one as *const i32).cast(),
                std::mem::size_of_val(&one) as _,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut tokens = SessionTokens::random()?;
        xhci.enable_storage_port();
        let stop = Arc::new(AtomicU8::new(STOP_RUNNING));
        let stopping = stop.clone();
        let thread = thread::Builder::new()
            .name("od-usb-control".into())
            .spawn(move || {
                let mut reader = Record::new();
                let mut active: Option<Medium> = None;
                // Discard every currently available old fragment and its rights before Ready.
                loop {
                    let before = reader.len;
                    match reader.receive(copy) {
                        Ok(Some(_)) => {}
                        Ok(None) if reader.len > before => continue,
                        _ => break,
                    }
                }
                if reader.len != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "partial stale USB record",
                    ));
                }
                reader = Record::new();
                let mut replies = std::collections::VecDeque::from([response(0x80, tokens.ready)]);
                let mut written = 0usize;
                while stopping.load(Ordering::Acquire) == STOP_RUNNING {
                    while let Some(front) = replies.front() {
                        match stream.write(&front[written..]) {
                            Ok(0) => break,
                            Ok(n) => {
                                written += n;
                                if written == 16 {
                                    replies.pop_front();
                                    written = 0;
                                }
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                stopping.store(STOP_UNSAFE, Ordering::Release);
                                break;
                            }
                        }
                    }
                    if replies.len() >= 16 {
                        stopping.store(STOP_UNSAFE, Ordering::Release);
                        break;
                    }
                    if active.as_ref().is_some_and(|m| {
                        m.shared.eject.load(Ordering::Acquire)
                            || m.shared.failed.load(Ordering::Acquire)
                            || m.worker.is_finished()
                    }) {
                        let m = active.take().unwrap();
                        let token = m.token;
                        let failed = m.shared.failed.load(Ordering::Acquire);
                        let unexpected = m.worker.is_finished();
                        let closed = m.close();
                        xhci.disconnect_storage();
                        replies.push_back(response(
                            terminal_response(true, failed, unexpected, closed),
                            token,
                        ));
                    }
                    match reader.receive(copy) {
                        Ok(Some((bytes, mut fds))) => {
                            if &bytes[..4] != b"ODUS" || bytes[4] != 1 {
                                stopping.store(STOP_UNSAFE, Ordering::Release);
                                break;
                            }
                            let sector = u16::from_le_bytes([bytes[6], bytes[7]]);
                            let token = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
                            // Stale or replayed Attach may carry an FD: dropping it here closes it.
                            if matches!(bytes[5], 1 | 3) && !tokens.accept(token) {
                                continue;
                            }
                            match bytes[5] {
                                1 | 3 if token != 0 && fds.len() == 1 => {
                                    let writable = bytes[5] == 3;
                                    if active.as_ref().is_some_and(|m| m.token == token) {
                                        continue;
                                    }
                                    if active.is_some() {
                                        replies.push_back(response(0xff, token));
                                        continue;
                                    }
                                    let fd = fds.pop().unwrap();
                                    let result = geometry(&fd, sector, writable).and_then(
                                        |(size, physical)| {
                                            start_medium(
                                                File::from(fd),
                                                token,
                                                size,
                                                u32::from(sector),
                                                writable,
                                                physical,
                                                &xhci,
                                            )
                                        },
                                    );
                                    match result {
                                        Ok(m) => {
                                            active = Some(m);
                                            replies.push_back(response(0x81, token));
                                        }
                                        Err(_) => replies.push_back(response(0xff, token)),
                                    }
                                }
                                2 if token != 0 && sector == 0 && fds.is_empty() => {
                                    // RW is detached only by guest eject or stopping the VM.
                                    if active
                                        .as_ref()
                                        .is_some_and(|m| m.token == token && !m.writable)
                                    {
                                        let m = active.take().unwrap();
                                        let closed = m.close();
                                        xhci.disconnect_storage();
                                        replies.push_back(response(
                                            if closed { 0x82 } else { 0xff },
                                            token,
                                        ));
                                    }
                                }
                                _ => {
                                    stopping.store(STOP_UNSAFE, Ordering::Release);
                                    break;
                                }
                            }
                        }
                        Ok(None) => thread::park_timeout(Duration::from_millis(10)),
                        Err(_) => {
                            stopping.store(STOP_UNSAFE, Ordering::Release);
                            break;
                        }
                    }
                }
                if let Some(m) = active {
                    let token = m.token;
                    let failed = m.shared.failed.load(Ordering::Acquire);
                    let unexpected = m.worker.is_finished();
                    let closed = m.close();
                    xhci.disconnect_storage();
                    let clean = stopping.load(Ordering::Acquire) == STOP_CLEAN;
                    replies.push_back(response(
                        terminal_response(clean, failed, unexpected, closed),
                        token,
                    ));
                }
                // A partial queued reply must precede the terminal response. Never wait forever.
                if let Err(error) = finish_replies(&mut stream, &mut replies, &mut written) {
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    return Err(error);
                }
                Ok(())
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
    /// `clean` is reserved for an observed guest shutdown, not host stop, reset or an error.
    pub fn stop(&mut self, clean: bool) -> io::Result<()> {
        let wanted = if clean { STOP_CLEAN } else { STOP_UNSAFE };
        let _ =
            self.stop
                .compare_exchange(STOP_RUNNING, wanted, Ordering::AcqRel, Ordering::Acquire);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            thread
                .join()
                .map_err(|_| io::Error::other("USB storage worker panicked"))?
        } else {
            Ok(())
        }
    }
}
impl Drop for UsbStorageChannel {
    fn drop(&mut self) {
        let _ = self.stop(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn send_attach(stream: &UnixStream, token: u64, file: &File) {
        let mut record = response(1, token);
        record[6..8].copy_from_slice(&512u16.to_le_bytes());
        let mut iov = libc::iovec {
            iov_base: record.as_mut_ptr().cast(),
            iov_len: record.len(),
        };
        let mut control = [0usize; 8];
        // SAFETY: the buffers outlive sendmsg; CMSG macros address the aligned ancillary buffer.
        let sent = unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as _) as _;
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as _) as _;
            libc::CMSG_DATA(cmsg)
                .cast::<RawFd>()
                .write_unaligned(file.as_raw_fd());
            libc::sendmsg(stream.as_raw_fd(), &msg, 0)
        };
        assert_eq!(sent, 16);
    }
    fn shutdown_with_attached_image(clean: bool) -> u8 {
        use std::fs::OpenOptions;
        let path = std::env::temp_dir().join(format!(
            "od-usb-shutdown-{}-{:?}-{clean}",
            std::process::id(),
            thread::current().id()
        ));
        let image = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        image.set_len(4096).unwrap();
        drop(image);
        let image = File::open(&path).unwrap();
        let (runner, mut ui) = UnixStream::pair().unwrap();
        ui.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let (_device, xhci, _pci) = od_machine::XhciDevice::new_pci(
            od_machine::XhciConfig::default(),
            od_machine::VirtualClockHandle::new(1_000_000_000).unwrap(),
        );
        let mut channel = UsbStorageChannel::start(runner.as_raw_fd(), xhci).unwrap();
        let mut wire = [0u8; 16];
        ui.read_exact(&mut wire).unwrap();
        assert_eq!(wire[5], 0x80);
        let token = u64::from_le_bytes(wire[8..].try_into().unwrap()) | 1;
        send_attach(&ui, token, &image);
        ui.read_exact(&mut wire).unwrap();
        assert_eq!(wire[5], 0x81);
        channel.stop(clean).unwrap();
        ui.read_exact(&mut wire).unwrap();
        assert_eq!(u64::from_le_bytes(wire[8..].try_into().unwrap()), token);
        let result = wire[5];
        drop(image);
        std::fs::remove_file(path).unwrap();
        result
    }
    #[test]
    fn shutdown_emits_terminal_only_after_the_medium_closes() {
        assert_eq!(shutdown_with_attached_image(true), 0x82);
        assert_eq!(shutdown_with_attached_image(false), 0xff);
    }

    #[test]
    fn terminal_response_distinguishes_clean_shutdown_and_worker_failure() {
        assert_eq!(terminal_response(true, false, false, true), 0x82);
        assert_eq!(terminal_response(false, false, false, true), 0xff);
        assert_eq!(terminal_response(true, true, false, true), 0xff);
        assert_eq!(terminal_response(true, false, true, true), 0xff);
        assert_eq!(terminal_response(true, false, false, false), 0xff);
    }

    #[test]
    fn final_response_follows_a_partially_written_reply() {
        let (mut output, mut input) = UnixStream::pair().unwrap();
        output.set_nonblocking(true).unwrap();
        let attached = response(0x81, 77);
        output.write_all(&attached[..5]).unwrap();
        let mut pending = std::collections::VecDeque::from([attached, response(0x82, 77)]);
        let mut written = 5;
        finish_replies(&mut output, &mut pending, &mut written).unwrap();
        let mut wire = [0u8; 32];
        input.read_exact(&mut wire).unwrap();
        assert_eq!(&wire[..16], &attached);
        assert_eq!(&wire[16..], &response(0x82, 77));
        assert!(pending.is_empty());
        assert_eq!(written, 0);
    }

    #[test]
    fn attach_tokens_are_scoped_to_ready_and_strictly_increasing() {
        let mut tokens = SessionTokens {
            ready: 0x1234_5678_9abc_0000,
            last: 0,
        };
        assert!(!tokens.accept(0x1111_2222_3333_0001));
        assert!(!tokens.accept(tokens.ready));
        assert!(tokens.accept(0x1234_5678_9abc_0001));
        assert!(!tokens.accept(0x1234_5678_9abc_0001));
        assert!(tokens.accept(0x1234_5678_9abc_ffff));
        assert!(!tokens.accept(0x1234_5678_9abc_0002));
        let generated = SessionTokens::random().unwrap();
        assert_ne!(generated.ready, 0);
        assert_eq!(generated.ready & 0xffff, 0);
    }

    #[test]
    fn reset_while_old_request_is_queued_retries_and_notifies() {
        let shared = Arc::new(Shared {
            slot: Mutex::new(Slot::default()),
            generation: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            eject: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            retry: AtomicBool::new(false),
        });
        let mut endpoint = Endpoint {
            shared: shared.clone(),
            worker: thread::current(),
        };
        assert_eq!(endpoint.request_read(0, 0, 512), Ok(true));
        endpoint.reset(1);
        assert_eq!(endpoint.request_read(1, 512, 512), Ok(false));
        assert!(shared.retry.load(Ordering::Acquire));
        let old = shared.slot.lock().unwrap().request.take().unwrap();
        let notified = std::cell::Cell::new(false);
        assert!(discard_stale(
            old.generation,
            shared.generation.load(Ordering::Acquire),
            &shared.retry,
            || notified.set(true)
        ));
        assert!(notified.get());
        assert_eq!(endpoint.request_read(1, 512, 512), Ok(true));
    }
    fn take_reply(medium: &Medium, op: Operation, offset: u64) -> UsbStorageRead {
        let generation = medium.shared.generation.load(Ordering::Acquire);
        medium.shared.slot.lock().unwrap().request = Some(Request {
            generation,
            offset,
            op,
        });
        medium.worker.thread().unpark();
        let until = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(reply) = medium.shared.slot.lock().unwrap().reply.take() {
                return reply;
            }
            assert!(std::time::Instant::now() < until, "media worker timeout");
            thread::yield_now();
        }
    }
    #[test]
    fn temporary_raw_media_enforces_modes_bounds_and_flushes_writes() {
        use std::fs::OpenOptions;
        let path = std::env::temp_dir().join(format!(
            "od-usb-raw-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.set_len(4096).unwrap();
        let read_only: OwnedFd = File::open(&path).unwrap().into();
        assert_eq!(geometry(&read_only, 512, false).unwrap(), (4096, false));
        assert!(geometry(&read_only, 512, true).is_err());
        let read_write: OwnedFd = file.try_clone().unwrap().into();
        assert_eq!(geometry(&read_write, 4096, true).unwrap(), (4096, false));
        assert!(geometry(&read_write, 512, false).is_err());
        let (_device, xhci, _pci) = od_machine::XhciDevice::new_pci(
            od_machine::XhciConfig::default(),
            od_machine::VirtualClockHandle::new(1_000_000_000).unwrap(),
        );
        xhci.enable_storage_port();
        let medium = start_medium(file, 1, 4096, 512, true, false, &xhci).unwrap();
        assert!(
            take_reply(&medium, Operation::Write(vec![0x5a; 512]), 512)
                .data
                .is_ok()
        );
        assert!(take_reply(&medium, Operation::Flush, 0).data.is_ok());
        assert_eq!(
            take_reply(&medium, Operation::Read(512), 512).data.unwrap(),
            vec![0x5a; 512]
        );
        assert!(
            take_reply(&medium, Operation::Write(vec![1; 512]), 4096)
                .data
                .is_err()
        );
        assert!(!medium.close());
        xhci.disconnect_storage();
        let saved = std::fs::read(&path).unwrap();
        assert_eq!(&saved[512..1024], &[0x5a; 512]);
        let ro_file = File::open(&path).unwrap();
        let medium = start_medium(ro_file, 2, 4096, 512, false, false, &xhci).unwrap();
        assert!(
            take_reply(&medium, Operation::Write(vec![9; 512]), 0)
                .data
                .is_err()
        );
        assert!(!medium.close());
        xhci.disconnect_storage();
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::fs::remove_file(path).unwrap();
    }
}

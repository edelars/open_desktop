//! S11-31e: throughput and latency of the NAT backend on the host loopback (preliminary).
//!
//! A generator of our own builds the guest's Ethernet frames in place and plays a minimal guest
//! (TCP sender and receiver, UDP and ICMP echo client); the host side is real sockets on
//! `127.0.0.1` in threads of this process. There is no NIC model and no guest: the generator calls
//! `transmit`, `run_at` and `poll_receive` itself from one thread, so the numbers include the cost
//! of the generator and describe the backend only, not a network path of a machine.
//!
//! The module is test-only (`cfg(test)`): the guest may reach the host loopback only with the test
//! policy (NETWORK.md section 14, item 4), and a product build must not carry that switch. The
//! measurement is the ignored test [`nat_loopback_bench`]; `tools/bench/nat_loopback_bench.py` runs
//! it under `nice`, adds the fingerprint and the statistics and writes the evidence. The test
//! [`every_scenario_completes_on_small_inputs`] keeps the scenarios working in the ordinary run.

use std::hint::black_box;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use od_machine::{NET_MAX_FRAME, NetBackend, NetCounters};
use serde_json::{Value, json};

use super::NatBackend;
use super::flow::FlowProto;
use super::frame::{
    ETHERTYPE_IPV4, GATEWAY_MAC, GUEST_IP, PROTO_ICMP, PROTO_TCP, PROTO_UDP, Policy,
    internet_checksum, l4_checksum,
};
use super::test_frames::GUEST_MAC;

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const ETH: usize = 14;
const IP_HEADER: usize = 20;
const L4_AT: usize = ETH + IP_HEADER;
const MSS: usize = 1460;
const UDP_DATA: usize = 1472;
const ECHO_DATA: usize = 56;

const SYN: u8 = 0x02;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;
const MSS_OPTION: [u8; 4] = [2, 4, (MSS >> 8) as u8, (MSS & 0xFF) as u8];
const GUEST_WINDOW: u16 = 65_535;
const ICMP_ECHO_REQUEST: u8 = 8;
const ICMP_ECHO_REPLY: u8 = 0;
const ECHO_IDENT: u16 = 0x4F44;

/// No scenario may take longer than this; a stall is a failure of the run, not a number.
const RUN_DEADLINE: Duration = Duration::from_secs(60);
/// The guest sends again from the oldest unacknowledged byte after this long without progress.
const GUEST_RTO: Duration = Duration::from_millis(300);

fn backend() -> NatBackend {
    NatBackend::with_policy(
        Policy::new(GUEST_MAC)
            .expect("the bench MAC is valid")
            .allow_loopback_for_tests(),
    )
}

/// CPU time of the calling thread (generator and backend together).
fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec for the duration of the call.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(rc, 0, "clock_gettime(CLOCK_THREAD_CPUTIME_ID)");
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn niceness() -> i32 {
    // SAFETY: getpriority takes no pointers.
    unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }
}

fn set_recv_buffer(socket: &UdpSocket, bytes: i32) -> i32 {
    let fd = socket.as_raw_fd();
    // SAFETY: `fd` is an open socket owned by `socket`; the option value points to a live i32 of
    // the given length, and getsockopt writes at most `len` bytes into `got`.
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&bytes as *const i32).cast(),
            size_of::<i32>() as libc::socklen_t,
        );
        let mut got: i32 = 0;
        let mut len = size_of::<i32>() as libc::socklen_t;
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&mut got as *mut i32).cast(),
            &mut len,
        );
        got
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + 3) as u8).collect()
}

// ---- The generator: guest frames built in place ----------------------------------------------

/// Builds guest frames to `127.0.0.1` in one reusable buffer: one copy of the data and the
/// checksums, as a guest's network stack would do before the NIC takes the frame.
struct Gen {
    buf: Box<[u8; NET_MAX_FRAME]>,
    ip_id: u16,
}

impl Gen {
    fn new() -> Self {
        let mut buf = Box::new([0u8; NET_MAX_FRAME]);
        buf[0..6].copy_from_slice(&GATEWAY_MAC);
        buf[6..12].copy_from_slice(&GUEST_MAC);
        buf[12..14].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        Self { buf, ip_id: 0 }
    }

    /// Writes the IPv4 header for `l4_len` bytes already at `L4_AT` and returns the frame.
    fn finish(&mut self, protocol: u8, l4_len: usize) -> &[u8] {
        self.ip_id = self.ip_id.wrapping_add(1);
        let total = IP_HEADER + l4_len;
        let h = &mut self.buf[ETH..L4_AT];
        h[0] = 0x45;
        h[1] = 0;
        h[2..4].copy_from_slice(&(total as u16).to_be_bytes());
        h[4..6].copy_from_slice(&self.ip_id.to_be_bytes());
        h[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
        h[8] = 64;
        h[9] = protocol;
        h[10..12].copy_from_slice(&[0, 0]);
        h[12..16].copy_from_slice(&GUEST_IP.octets());
        h[16..20].copy_from_slice(&LOOPBACK.octets());
        let sum = internet_checksum(h);
        h[10..12].copy_from_slice(&sum.to_be_bytes());
        &self.buf[..ETH + total]
    }

    fn tcp(&mut self, c: &Conn, seq: u32, flags: u8, data: &[u8]) -> &[u8] {
        let options: &[u8] = if flags & SYN != 0 { &MSS_OPTION } else { &[] };
        let header = 20 + options.len();
        let l4_len = header + data.len();
        let s = &mut self.buf[L4_AT..L4_AT + l4_len];
        s[0..2].copy_from_slice(&c.guest_port.to_be_bytes());
        s[2..4].copy_from_slice(&c.host_port.to_be_bytes());
        s[4..8].copy_from_slice(&seq.to_be_bytes());
        s[8..12].copy_from_slice(&(if flags & ACK != 0 { c.rcv_nxt } else { 0 }).to_be_bytes());
        s[12] = ((header / 4) as u8) << 4;
        s[13] = flags;
        s[14..16].copy_from_slice(&GUEST_WINDOW.to_be_bytes());
        s[16..20].copy_from_slice(&[0, 0, 0, 0]);
        s[20..header].copy_from_slice(options);
        s[header..].copy_from_slice(data);
        let sum = l4_checksum(GUEST_IP, LOOPBACK, PROTO_TCP, s);
        s[16..18].copy_from_slice(&sum.to_be_bytes());
        self.finish(PROTO_TCP, l4_len)
    }

    fn udp(&mut self, guest_port: u16, host_port: u16, data: &[u8]) -> &[u8] {
        let l4_len = 8 + data.len();
        let s = &mut self.buf[L4_AT..L4_AT + l4_len];
        s[0..2].copy_from_slice(&guest_port.to_be_bytes());
        s[2..4].copy_from_slice(&host_port.to_be_bytes());
        s[4..6].copy_from_slice(&(l4_len as u16).to_be_bytes());
        s[6..8].copy_from_slice(&[0, 0]);
        s[8..].copy_from_slice(data);
        let sum = match l4_checksum(GUEST_IP, LOOPBACK, PROTO_UDP, s) {
            0 => 0xFFFF,
            sum => sum,
        };
        s[6..8].copy_from_slice(&sum.to_be_bytes());
        self.finish(PROTO_UDP, l4_len)
    }

    fn echo(&mut self, seq: u16, data: &[u8]) -> &[u8] {
        let l4_len = 8 + data.len();
        let s = &mut self.buf[L4_AT..L4_AT + l4_len];
        s[0] = ICMP_ECHO_REQUEST;
        s[1] = 0;
        s[2..4].copy_from_slice(&[0, 0]);
        s[4..6].copy_from_slice(&ECHO_IDENT.to_be_bytes());
        s[6..8].copy_from_slice(&seq.to_be_bytes());
        s[8..].copy_from_slice(data);
        let sum = internet_checksum(s);
        s[2..4].copy_from_slice(&sum.to_be_bytes());
        self.finish(PROTO_ICMP, l4_len)
    }
}

// ---- What the guest receives -----------------------------------------------------------------

struct TcpIn {
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    data_len: usize,
}

enum Rx {
    Tcp(TcpIn),
    Udp { dst_port: u16, data_len: usize },
    EchoReply { ident: u16, seq: u16 },
    Other,
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Splits a frame of the backend (well formed by contract; the tests of the handlers check it).
fn parse(f: &[u8]) -> Rx {
    if f.len() < L4_AT || be16(f, 12) != ETHERTYPE_IPV4 || f[0..6] != GUEST_MAC {
        return Rx::Other;
    }
    let ihl = usize::from(f[ETH] & 0x0F) * 4;
    let total = usize::from(be16(f, ETH + 2));
    let l4 = &f[ETH + ihl..ETH + total];
    match f[ETH + 9] {
        PROTO_TCP if l4.len() >= 20 => {
            let header = usize::from(l4[12] >> 4) * 4;
            Rx::Tcp(TcpIn {
                dst_port: be16(l4, 2),
                seq: be32(l4, 4),
                ack: be32(l4, 8),
                flags: l4[13],
                window: be16(l4, 14),
                data_len: l4.len() - header,
            })
        }
        PROTO_UDP if l4.len() >= 8 => Rx::Udp {
            dst_port: be16(l4, 2),
            data_len: l4.len() - 8,
        },
        PROTO_ICMP if l4.len() >= 8 && l4[0] == ICMP_ECHO_REPLY => Rx::EchoReply {
            ident: be16(l4, 4),
            seq: be16(l4, 6),
        },
        _ => Rx::Other,
    }
}

/// Takes every frame for the guest; returns how many there were.
fn drain(b: &mut NatBackend, buf: &mut [u8], mut each: impl FnMut(Rx)) -> usize {
    let mut n = 0;
    while let Some(len) = b.poll_receive(buf) {
        n += 1;
        each(parse(&buf[..len]));
    }
    n
}

fn seq_after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

// ---- A guest TCP connection ------------------------------------------------------------------

struct Conn {
    guest_port: u16,
    host_port: u16,
    /// The first sequence number after the SYN.
    data_start: u32,
    snd_nxt: u32,
    snd_una: u32,
    /// The window of the backend, relative to `snd_una`.
    wnd: u32,
    rcv_nxt: u32,
}

const GUEST_ISS: u32 = 7_000;

/// The three-way handshake with the backend; the host connect happens inside.
fn open(b: &mut NatBackend, g: &mut Gen, rx: &mut [u8], guest_port: u16, host_port: u16) -> Conn {
    let mut c = Conn {
        guest_port,
        host_port,
        data_start: GUEST_ISS + 1,
        snd_nxt: GUEST_ISS + 1,
        snd_una: GUEST_ISS + 1,
        wnd: 0,
        rcv_nxt: 0,
    };
    b.transmit(g.tcp(&c, GUEST_ISS, SYN, &[]))
        .expect("SYN accepted");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut synack = None;
    while synack.is_none() {
        assert!(
            Instant::now() < deadline,
            "no SYN-ACK for port {guest_port}"
        );
        b.run_at(Instant::now());
        drain(b, rx, |r| {
            if let Rx::Tcp(t) = r
                && t.dst_port == guest_port
                && t.flags & (SYN | ACK) == SYN | ACK
            {
                synack = Some((t.seq, t.window));
            }
        });
    }
    let (seq, window) = synack.unwrap();
    c.rcv_nxt = seq.wrapping_add(1);
    c.wnd = u32::from(window);
    b.transmit(g.tcp(&c, c.snd_nxt, ACK, &[]))
        .expect("ACK accepted");
    b.run_at(Instant::now());
    c
}

fn counters_delta(after: &NetCounters, before: &NetCounters) -> Value {
    json!({
        "tx_frames": after.tx_frames - before.tx_frames,
        "rx_frames": after.rx_frames - before.rx_frames,
        "drop_tx_queue_full": after.drop_tx_queue_full - before.drop_tx_queue_full,
        "drop_rx_queue_full": after.drop_rx_queue_full - before.drop_rx_queue_full,
        "drop_host_resource": after.drop_host_resource - before.drop_host_resource,
        "tcp_zero_window": after.tcp_zero_window - before.tcp_zero_window,
        "tcp_retransmits": after.tcp_retransmits - before.tcp_retransmits,
        "udp_forwarded": after.udp_forwarded - before.udp_forwarded,
        "icmp_echo_forwarded": after.icmp_echo_forwarded - before.icmp_echo_forwarded,
    })
}

/// One run of a scenario: the value of the series and what explains it.
struct Run {
    value: f64,
    extra: Value,
}

fn mb_per_s(bytes: usize, wall: Duration) -> f64 {
    bytes as f64 / wall.as_secs_f64() / 1e6
}

fn pause(period: Option<Duration>) {
    if let Some(p) = period {
        thread::sleep(p);
    }
}

// ---- TCP throughput --------------------------------------------------------------------------

/// How the guest's sender sizes its segments.
#[derive(Clone, Copy, PartialEq)]
enum Sender {
    /// Fills the usable window: a segment shorter than the MSS when that is all the window allows.
    /// Assumption, not checked against a real guest: a Linux sender behaves so when nothing else
    /// (Nagle, cork) holds it back.
    FillWindow,
    /// Sends only full segments (sender SWS avoidance, RFC 9293 section 3.8.6.2.1) and relies on
    /// its override timer ([`GUEST_RTO`]) when the usable window stays below the MSS.
    FullSegments,
}

/// The guest sends `total` bytes to a host server that reads and discards them. The run ends
/// when the server has read the last byte.
fn tcp_guest_to_host(total: usize, period: Option<Duration>, sender: Sender) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (done_tx, done_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = vec![0u8; 256 * 1024];
        let mut got = 0usize;
        loop {
            let n = s.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            let before = got;
            got += n;
            if before < total && got >= total {
                done_tx.send(Instant::now()).unwrap();
            }
        }
        got
    });
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let mut c = open(&mut b, &mut g, &mut rx, 40_000, port);
    let data = pattern(MSS);
    let before = b.counters();
    let (mut turns, mut stalls, mut max_rx_per_turn) = (0u64, 0u64, 0usize);
    let mut short_segments = 0u64;
    let start = Instant::now();
    let cpu_start = thread_cpu();
    let mut last_progress = start;
    let done_at = loop {
        let mut force = false;
        let now = Instant::now();
        if now.duration_since(last_progress) > GUEST_RTO {
            c.snd_nxt = c.snd_una;
            stalls += 1;
            force = true;
            last_progress = now;
        }
        loop {
            let sent = c.snd_nxt.wrapping_sub(c.data_start) as usize;
            if sent >= total {
                break;
            }
            let mut len = MSS.min(total - sent);
            let in_flight = c.snd_nxt.wrapping_sub(c.snd_una) as usize;
            let usable = (c.wnd as usize).saturating_sub(in_flight);
            if !force && len > usable {
                if sender == Sender::FullSegments || usable == 0 {
                    break;
                }
                len = usable;
                short_segments += 1;
            }
            force = false;
            if b.transmit(g.tcp(&c, c.snd_nxt, ACK | PSH, &data[..len]))
                .is_err()
            {
                break;
            }
            c.snd_nxt = c.snd_nxt.wrapping_add(len as u32);
        }
        b.run_at(Instant::now());
        turns += 1;
        let n = drain(&mut b, &mut rx, |r| {
            if let Rx::Tcp(t) = r
                && t.dst_port == c.guest_port
                && t.flags & ACK != 0
                && !seq_after(t.ack, c.snd_nxt)
                && !seq_after(c.snd_una, t.ack)
            {
                if seq_after(t.ack, c.snd_una) {
                    last_progress = Instant::now();
                }
                c.snd_una = t.ack;
                c.wnd = u32::from(t.window);
            }
        });
        max_rx_per_turn = max_rx_per_turn.max(n);
        if let Ok(at) = done_rx.try_recv() {
            break at;
        }
        assert!(start.elapsed() < RUN_DEADLINE, "TCP guest-to-host stalled");
        pause(period);
    };
    let cpu = thread_cpu() - cpu_start;
    let wall = done_at.duration_since(start);
    let after = b.counters();
    drop(b);
    assert!(server.join().unwrap() >= total);
    Run {
        value: mb_per_s(total, wall),
        extra: json!({
            "bytes": total,
            "wall_s": wall.as_secs_f64(),
            "loop_thread_cpu_s": cpu.as_secs_f64(),
            "run_at_calls": turns,
            "mean_turn_us": wall.as_secs_f64() * 1e6 / turns as f64,
            "bytes_per_run_at": total as f64 / turns as f64,
            "max_frames_to_guest_per_turn": max_rx_per_turn,
            "guest_sender": match sender {
                Sender::FillWindow => "fill_window",
                Sender::FullSegments => "full_segments",
            },
            "guest_stalls_300ms": stalls,
            "guest_short_segments": short_segments,
            "counters": counters_delta(&after, &before),
        }),
    }
}

/// A host server writes `total` bytes; the guest receives them and acknowledges once per turn.
/// The run starts when the handshake is complete and ends when the guest has the last byte.
fn tcp_host_to_guest(total: usize, period: Option<Duration>) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let chunk = pattern(256 * 1024);
        let mut left = total;
        while left > 0 {
            let n = chunk.len().min(left);
            if s.write_all(&chunk[..n]).is_err() {
                break;
            }
            left -= n;
        }
        // Keep the stream open until the guest side closes, so no FIN races the data.
        let mut sink = [0u8; 64];
        while matches!(s.read(&mut sink), Ok(n) if n > 0) {}
    });
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let mut c = open(&mut b, &mut g, &mut rx, 40_001, port);
    let before = b.counters();
    let (mut turns, mut out_of_order, mut max_rx_per_turn) = (0u64, 0u64, 0usize);
    let mut received = 0usize;
    let mut ack_pending = false;
    let start = Instant::now();
    let cpu_start = thread_cpu();
    let done_at = loop {
        b.run_at(Instant::now());
        turns += 1;
        let n = drain(&mut b, &mut rx, |r| {
            if let Rx::Tcp(t) = r
                && t.dst_port == c.guest_port
                && t.data_len > 0
            {
                if t.seq == c.rcv_nxt {
                    c.rcv_nxt = c.rcv_nxt.wrapping_add(t.data_len as u32);
                    received += t.data_len;
                    ack_pending = true;
                } else {
                    out_of_order += 1;
                    ack_pending = true;
                }
            }
        });
        max_rx_per_turn = max_rx_per_turn.max(n);
        if received >= total {
            break Instant::now();
        }
        if ack_pending && b.transmit(g.tcp(&c, c.snd_nxt, ACK, &[])).is_ok() {
            ack_pending = false;
        }
        assert!(start.elapsed() < RUN_DEADLINE, "TCP host-to-guest stalled");
        pause(period);
    };
    let cpu = thread_cpu() - cpu_start;
    let wall = done_at.duration_since(start);
    let after = b.counters();
    drop(b);
    server.join().unwrap();
    Run {
        value: mb_per_s(received, wall),
        extra: json!({
            "bytes": received,
            "wall_s": wall.as_secs_f64(),
            "loop_thread_cpu_s": cpu.as_secs_f64(),
            "run_at_calls": turns,
            "mean_turn_us": wall.as_secs_f64() * 1e6 / turns as f64,
            "bytes_per_run_at": received as f64 / turns as f64,
            "max_frames_to_guest_per_turn": max_rx_per_turn,
            "segments_out_of_order": out_of_order,
            "counters": counters_delta(&after, &before),
        }),
    }
}

// ---- UDP throughput --------------------------------------------------------------------------

/// The receiving buffer the bench asks for on its own UDP server sockets, to make losses at the
/// host server less likely (the backend's flow socket keeps the system default). Where datagrams
/// are lost is not assumed: every UDP run records [`udp_full_buffer_drops`] before and after.
const SERVER_RCVBUF: i32 = 4 * 1024 * 1024;

/// The system-wide count "dropped due to full socket buffers" of `netstat -s -p udp` (macOS);
/// `None` where the command or the line is missing. Other traffic of the host adds to it.
fn udp_full_buffer_drops() -> Option<u64> {
    let out = std::process::Command::new("netstat")
        .args(["-s", "-p", "udp"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find(|l| l.contains("dropped due to full socket buffers"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn drops_delta(before: Option<u64>) -> Value {
    match (before, udp_full_buffer_drops()) {
        (Some(b), Some(a)) => json!(a.saturating_sub(b)),
        _ => Value::Null,
    }
}

/// The guest sends `count` datagrams of 1472 bytes, up to `batch` per turn, to a host server that
/// counts them. The value is the delivered rate (server side); the offered rate is in the extras.
fn udp_guest_to_host(count: usize, batch: usize) -> Run {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let rcvbuf = set_recv_buffer(&server, SERVER_RCVBUF);
    let port = server.local_addr().unwrap().port();
    server
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let (sent_tx, sent_rx) = mpsc::channel::<()>();
    let thread = thread::spawn(move || {
        let mut buf = [0u8; 2048];
        let (mut got, mut last) = (0usize, None);
        let started = Instant::now();
        let mut sending_done_at = None;
        loop {
            match server.recv(&mut buf) {
                Ok(_) => {
                    got += 1;
                    last = Some(Instant::now());
                    if got == count {
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => panic!("{e}"),
            }
            // The guest has finished sending (or is gone): wait 300 ms for stragglers, then stop,
            // even if nothing arrived. The shared deadline bounds the wait in any case.
            if sending_done_at.is_none()
                && !matches!(sent_rx.try_recv(), Err(mpsc::TryRecvError::Empty))
            {
                sending_done_at = Some(Instant::now());
            }
            let quiet_since = match (last, sending_done_at) {
                (Some(l), Some(d)) => Some(l.max(d)),
                (None, d) => d,
                (Some(_), None) => None,
            };
            if quiet_since.is_some_and(|t| t.elapsed() > Duration::from_millis(300))
                || started.elapsed() > RUN_DEADLINE
            {
                break;
            }
        }
        (got, last)
    });
    let netstat_before = udp_full_buffer_drops();
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let data = pattern(UDP_DATA);
    let before = b.counters();
    let (mut sent, mut turns, mut refused) = (0usize, 0u64, 0u64);
    let start = Instant::now();
    let cpu_start = thread_cpu();
    while sent < count {
        for _ in 0..batch.min(count - sent) {
            if b.transmit(g.udp(41_000, port, &data)).is_err() {
                refused += 1;
                break;
            }
            sent += 1;
        }
        b.run_at(Instant::now());
        turns += 1;
        drain(&mut b, &mut rx, |_| {});
        assert!(start.elapsed() < RUN_DEADLINE, "UDP guest-to-host stalled");
    }
    let offered_wall = start.elapsed();
    let cpu = thread_cpu() - cpu_start;
    drop(sent_tx);
    let (got, last) = thread.join().unwrap();
    let after = b.counters();
    let wall = last.map_or(offered_wall, |t| t.duration_since(start));
    Run {
        value: mb_per_s(got * UDP_DATA, wall),
        extra: json!({
            "datagrams_sent": sent,
            "datagrams_delivered": got,
            "delivered_fraction": got as f64 / sent as f64,
            "offered_mb_per_s": mb_per_s(sent * UDP_DATA, offered_wall),
            "wall_s": wall.as_secs_f64(),
            "loop_thread_cpu_s": cpu.as_secs_f64(),
            "run_at_calls": turns,
            "batch_per_turn": batch,
            "transmit_refused": refused,
            "server_rcvbuf_bytes": rcvbuf,
            "system_udp_full_socket_buffer_drops": drops_delta(netstat_before),
            "counters": counters_delta(&after, &before),
        }),
    }
}

/// A host server learns the flow from one datagram of the guest and sends `count` datagrams of
/// 1472 bytes back as fast as it can; the guest takes what arrives. The value is the delivered
/// rate from the server's first send to the guest's last datagram.
///
/// `paced`: the server sends that many datagrams and then sleeps 1 ms, instead of sending without
/// a pause.
fn udp_host_to_guest(count: usize, period: Option<Duration>, paced: Option<usize>) -> Run {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (info_tx, info_rx) = mpsc::channel();
    let thread = thread::spawn(move || {
        let mut buf = [0u8; 64];
        let (_, peer) = server
            .recv_from(&mut buf)
            .expect("the guest's first datagram within 5 s");
        let data = pattern(UDP_DATA);
        let mut send_errors = 0u64;
        let start = Instant::now();
        let mut sent = 0;
        while sent < count {
            match server.send_to(&data, peer) {
                Ok(_) => {
                    sent += 1;
                    if let Some(burst) = paced
                        && sent % burst == 0
                    {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(_) => {
                    send_errors += 1;
                    thread::yield_now();
                }
            }
        }
        info_tx.send((start, Instant::now(), send_errors)).unwrap();
    });
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let before = b.counters();
    let netstat_before = udp_full_buffer_drops();
    let guest_port = 41_001;
    b.transmit(g.udp(guest_port, port, b"go")).unwrap();
    let (mut got, mut turns, mut max_rx_per_turn) = (0usize, 0u64, 0usize);
    let mut last_rx = None;
    let mut server_info = None;
    let started = Instant::now();
    let cpu_start = thread_cpu();
    loop {
        b.run_at(Instant::now());
        turns += 1;
        let n = drain(&mut b, &mut rx, |r| {
            if let Rx::Udp { dst_port, data_len } = r
                && dst_port == guest_port
                && data_len == UDP_DATA
            {
                got += 1;
            }
        });
        if n > 0 {
            last_rx = Some(Instant::now());
        }
        max_rx_per_turn = max_rx_per_turn.max(n);
        if server_info.is_none() {
            server_info = info_rx.try_recv().ok();
        }
        if got == count {
            break;
        }
        // The server is done and nothing more has come for a while: the rest was lost.
        if let (Some(_), Some(t)) = (server_info, last_rx)
            && t.elapsed() > Duration::from_millis(200)
        {
            break;
        }
        assert!(
            started.elapsed() < RUN_DEADLINE,
            "UDP host-to-guest stalled"
        );
        pause(period);
    }
    let cpu = thread_cpu() - cpu_start;
    thread.join().unwrap();
    let (server_start, server_end, send_errors) =
        server_info.unwrap_or_else(|| info_rx.recv().unwrap());
    let after = b.counters();
    let wall = last_rx.unwrap().duration_since(server_start);
    Run {
        value: mb_per_s(got * UDP_DATA, wall),
        extra: json!({
            "datagrams_sent_by_server": count,
            "datagrams_delivered": got,
            "delivered_fraction": got as f64 / count as f64,
            "server_send_s": server_end.duration_since(server_start).as_secs_f64(),
            "server_send_errors": send_errors,
            "server_offered_mb_per_s": mb_per_s(count * UDP_DATA, server_end.duration_since(server_start)),
            "server_paced_burst_per_1ms_sleep": paced,
            "system_udp_full_socket_buffer_drops": drops_delta(netstat_before),
            "wall_s": wall.as_secs_f64(),
            "loop_thread_cpu_s": cpu.as_secs_f64(),
            "run_at_calls": turns,
            "mean_turn_us": started.elapsed().as_secs_f64() * 1e6 / turns as f64,
            "max_frames_to_guest_per_turn": max_rx_per_turn,
            "counters": counters_delta(&after, &before),
        }),
    }
}

// ---- Latency ---------------------------------------------------------------------------------

/// Median, 99th percentile and extremes of round trips in microseconds.
fn latency_run(mut rtts: Vec<f64>, extra: Value) -> Run {
    rtts.sort_by(f64::total_cmp);
    let at = |q: f64| rtts[((rtts.len() - 1) as f64 * q).round() as usize];
    let mut extra = extra;
    extra["round_trips"] = json!(rtts.len());
    extra["min_us"] = json!(rtts[0]);
    extra["p99_us"] = json!(at(0.99));
    extra["max_us"] = json!(rtts[rtts.len() - 1]);
    Run {
        value: at(0.5),
        extra,
    }
}

/// One byte from the guest, echoed by a host server, `n` times on one connection.
fn tcp_round_trip(n: usize) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_nodelay(true).unwrap();
        let mut byte = [0u8; 1];
        while matches!(s.read(&mut byte), Ok(1)) {
            if s.write_all(&byte).is_err() {
                break;
            }
        }
    });
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let mut c = open(&mut b, &mut g, &mut rx, 40_002, port);
    let mut rtts = Vec::with_capacity(n);
    let started = Instant::now();
    for i in 0..n {
        let t0 = Instant::now();
        b.transmit(g.tcp(&c, c.snd_nxt, ACK | PSH, &[i as u8]))
            .unwrap();
        c.snd_nxt = c.snd_nxt.wrapping_add(1);
        let mut answered = false;
        while !answered {
            b.run_at(Instant::now());
            drain(&mut b, &mut rx, |r| {
                if let Rx::Tcp(t) = r
                    && t.dst_port == c.guest_port
                    && t.data_len == 1
                    && t.seq == c.rcv_nxt
                {
                    c.rcv_nxt = c.rcv_nxt.wrapping_add(1);
                    answered = true;
                }
            });
            assert!(started.elapsed() < RUN_DEADLINE, "TCP round trip stalled");
        }
        rtts.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    drop(b);
    server.join().unwrap();
    latency_run(rtts, json!({"request_bytes": 1}))
}

/// A 64-byte datagram from the guest, echoed by a host server, `n` times on one flow.
fn udp_round_trip(n: usize) -> Run {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let thread = thread::spawn(move || {
        let mut buf = [0u8; 2048];
        for _ in 0..n {
            let (len, peer) = server.recv_from(&mut buf).unwrap();
            server.send_to(&buf[..len], peer).unwrap();
        }
    });
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let data = pattern(64);
    let guest_port = 41_002;
    let mut rtts = Vec::with_capacity(n);
    let started = Instant::now();
    for _ in 0..n {
        let t0 = Instant::now();
        b.transmit(g.udp(guest_port, port, &data)).unwrap();
        let mut answered = false;
        while !answered {
            b.run_at(Instant::now());
            drain(&mut b, &mut rx, |r| {
                if let Rx::Udp { dst_port, .. } = r
                    && dst_port == guest_port
                {
                    answered = true;
                }
            });
            assert!(started.elapsed() < RUN_DEADLINE, "UDP round trip stalled");
        }
        rtts.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    thread.join().unwrap();
    latency_run(rtts, json!({"request_bytes": 64}))
}

/// Echo requests with 56 data bytes to `127.0.0.1`, one at a time; the backend opens an
/// unprivileged ICMP socket per request. An error means the host gave no reply within 2 s.
fn icmp_echo_round_trip(n: usize) -> Result<Run, String> {
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    let data = pattern(ECHO_DATA);
    let mut rtts = Vec::with_capacity(n);
    let before = b.counters();
    for i in 0..n {
        let seq = i as u16;
        let t0 = Instant::now();
        b.transmit(g.echo(seq, &data)).unwrap();
        let mut answered = false;
        while !answered {
            b.run_at(Instant::now());
            drain(&mut b, &mut rx, |r| {
                if let Rx::EchoReply { ident, seq: s } = r
                    && ident == ECHO_IDENT
                    && s == seq
                {
                    answered = true;
                }
            });
            if !answered && t0.elapsed() > Duration::from_secs(2) {
                let c = b.counters();
                return Err(format!(
                    "no echo reply to request {i} within 2 s (icmp_echo_forwarded {}, drop_host_resource {})",
                    c.icmp_echo_forwarded - before.icmp_echo_forwarded,
                    c.drop_host_resource - before.drop_host_resource
                ));
            }
        }
        rtts.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let after = b.counters();
    Ok(latency_run(
        rtts,
        json!({"data_bytes": ECHO_DATA, "counters": counters_delta(&after, &before)}),
    ))
}

// ---- The cost of an idle turn ----------------------------------------------------------------

/// The time of one `run_at` with no traffic (including the `Instant::now()` that the loop takes
/// for every call, as the I/O loop would), with `tcp` established and `udp` open flows to
/// loopback servers that stay silent: the cost of polling every flow on every turn.
fn idle_run_at(tcp: usize, udp: usize, calls: usize) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let tcp_port = listener.local_addr().unwrap().port();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let streams: Vec<TcpStream> = (0..tcp).map(|_| listener.accept().unwrap().0).collect();
        let _ = stop_rx.recv();
        drop(streams);
    });
    let udp_server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let udp_port = udp_server.local_addr().unwrap().port();
    let mut b = backend();
    let mut g = Gen::new();
    let mut rx = vec![0u8; NET_MAX_FRAME];
    for i in 0..tcp {
        open(&mut b, &mut g, &mut rx, 42_000 + i as u16, tcp_port);
    }
    for i in 0..udp {
        b.transmit(g.udp(43_000 + i as u16, udp_port, b"open"))
            .unwrap();
        b.run_at(Instant::now());
    }
    drain(&mut b, &mut rx, |_| {});
    assert_eq!(b.flows.count(FlowProto::Tcp), tcp, "TCP flows open");
    assert_eq!(b.flows.count(FlowProto::Udp), udp, "UDP flows open");
    for _ in 0..calls / 10 {
        b.run_at(Instant::now());
    }
    let cpu_start = thread_cpu();
    let start = Instant::now();
    for _ in 0..calls {
        b.run_at(Instant::now());
    }
    let wall = start.elapsed();
    let cpu = thread_cpu() - cpu_start;
    assert_eq!(drain(&mut b, &mut rx, |_| {}), 0, "the flows stayed silent");
    drop(b);
    stop_tx.send(()).unwrap();
    server.join().unwrap();
    Run {
        value: wall.as_secs_f64() * 1e9 / calls as f64,
        extra: json!({
            "tcp_flows": tcp,
            "udp_flows": udp,
            "calls": calls,
            "thread_cpu_ns_per_call": cpu.as_secs_f64() * 1e9 / calls as f64,
        }),
    }
}

/// The generator alone: building one 1460-byte TCP segment (copy and checksums).
fn generator_tcp_frame(frames: usize) -> Run {
    let mut g = Gen::new();
    let c = Conn {
        guest_port: 40_000,
        host_port: 9,
        data_start: 1,
        snd_nxt: 1,
        snd_una: 1,
        wnd: 0,
        rcv_nxt: 1,
    };
    let data = pattern(MSS);
    let start = Instant::now();
    for i in 0..frames {
        black_box(g.tcp(&c, i as u32, ACK | PSH, black_box(&data)));
    }
    Run {
        value: start.elapsed().as_secs_f64() * 1e9 / frames as f64,
        extra: json!({"frames": frames}),
    }
}

// ---- The series and the evidence -------------------------------------------------------------

struct Spec {
    name: &'static str,
    unit: &'static str,
    description: &'static str,
    run: Box<dyn Fn() -> Result<Run, String>>,
}

const PERIOD_1MS: Option<Duration> = Some(Duration::from_millis(1));
const TCP_BYTES: usize = 64 << 20;
const TCP_BYTES_PERIOD: usize = 16 << 20;
const UDP_COUNT: usize = 20_000;

fn specs() -> Vec<Spec> {
    fn ok(f: impl Fn() -> Run + 'static) -> Box<dyn Fn() -> Result<Run, String>> {
        Box::new(move || Ok(f()))
    }
    /// The same run with another value as the value of the series; the old one stays in the extras.
    fn value_from(mut run: Run, key: &str, old: &str) -> Run {
        let value = run.extra[key].as_f64().expect("a numeric extra");
        run.extra[old] = json!(run.value);
        run.value = value;
        run
    }
    fn lost(mut run: Run) -> Run {
        let delivered = run.extra["delivered_fraction"].as_f64().unwrap();
        run.extra["delivered_mb_per_s"] = json!(run.value);
        run.value = 1.0 - delivered;
        run
    }
    vec![
        Spec {
            name: "tcp_guest_to_host",
            unit: "MB/s",
            description: "64 MiB guest -> host server, run_at in a tight loop, the guest fills the usable window \
                (extra.guest_short_segments: segments shorter than the MSS it sent for that). Since ISSUE-706 the \
                backend announces the drained window in the same turn; the S11-31e baseline of 2026-11-26 was \
                taken before that fix",
            run: ok(|| tcp_guest_to_host(TCP_BYTES, None, Sender::FillWindow)),
        },
        Spec {
            name: "tcp_guest_to_host_full_segments",
            unit: "stalls per 64 MiB",
            description: "64 MiB guest -> host, tight loop, the guest sends only full segments: the value is the number \
                of times the usable window stayed below the MSS until the guest's own 300 ms timer (GUEST_RTO of the \
                bench). extra.mb_per_s is set by that timer, not a throughput of the backend. Expected 0 since \
                ISSUE-706 (the window update after the drain)",
            run: ok(|| {
                value_from(
                    tcp_guest_to_host(TCP_BYTES, None, Sender::FullSegments),
                    "guest_stalls_300ms",
                    "mb_per_s",
                )
            }),
        },
        Spec {
            name: "tcp_host_to_guest",
            unit: "MB/s",
            description: "64 MiB host server -> guest, run_at in a tight loop, one guest ACK per turn",
            run: ok(|| tcp_host_to_guest(TCP_BYTES, None)),
        },
        Spec {
            name: "tcp_guest_to_host_sleep_1ms",
            unit: "MB/s",
            description: "16 MiB guest -> host, thread::sleep(1 ms) after every run_at (actual period extra.mean_turn_us; \
                it depends on the run). Bound: the backend window per period, 65 535 B / extra.mean_turn_us \
                (43.4 MB/s at 1.51 ms; before ISSUE-706 about half of it)",
            run: ok(|| tcp_guest_to_host(TCP_BYTES_PERIOD, PERIOD_1MS, Sender::FillWindow)),
        },
        Spec {
            name: "tcp_host_to_guest_sleep_1ms",
            unit: "MB/s",
            description: "16 MiB host -> guest, thread::sleep(1 ms) after every run_at (actual period \
                extra.mean_turn_us; it depends on the run). Bound: the guest window per period, \
                65 535 B / extra.mean_turn_us (43.4 MB/s at 1.51 ms)",
            run: ok(|| tcp_host_to_guest(TCP_BYTES_PERIOD, PERIOD_1MS)),
        },
        Spec {
            name: "udp_guest_to_host",
            unit: "MB/s",
            description: "20000 datagrams of 1472 bytes guest -> host, 64 per turn, delivered rate at the server; \
                offered rate, delivered fraction and the system-wide netstat full-socket-buffer drops in extra",
            run: ok(|| udp_guest_to_host(UDP_COUNT, 64)),
        },
        Spec {
            name: "udp_host_to_guest",
            unit: "MB/s",
            description: "20000 datagrams of 1472 bytes host -> guest, unpaced server, run_at in a tight loop, delivered \
                rate. A lower bound of the backend: with every datagram delivered the rate is set by the server \
                (extra.server_offered_mb_per_s)",
            run: ok(|| udp_host_to_guest(UDP_COUNT, None, None)),
        },
        Spec {
            name: "udp_host_to_guest_sleep_1ms",
            unit: "fraction lost",
            description: "20000 datagrams host -> guest, unpaced server, thread::sleep(1 ms) after every run_at: the value \
                is the fraction lost. Bound of the delivered rate: UDP_RECV_BATCH 32 x 1472 B / extra.mean_turn_us (31.2 MB/s at 1.51 ms) \
                (extra.delivered_mb_per_s); the rest overflows a socket buffer (extra.system_udp_full_socket_buffer_drops)",
            run: ok(|| lost(udp_host_to_guest(UDP_COUNT, PERIOD_1MS, None))),
        },
        Spec {
            name: "udp_host_to_guest_sleep_1ms_paced",
            unit: "MB/s",
            description: "20000 datagrams host -> guest, the server sends 16 and sleeps 1 ms (below the 31 MB/s bound of \
                the sleep_1ms loop), thread::sleep(1 ms) after every run_at, delivered rate; losses in extra",
            run: ok(|| udp_host_to_guest(UDP_COUNT, PERIOD_1MS, Some(16))),
        },
        Spec {
            name: "tcp_round_trip",
            unit: "us",
            description: "median of 2000 one-byte request/echo round trips on one connection, tight loop; p99 and \
                extremes of each run in extra",
            run: ok(|| tcp_round_trip(2_000)),
        },
        Spec {
            name: "udp_round_trip",
            unit: "us",
            description: "median of 2000 64-byte datagram/echo round trips on one flow, tight loop; p99 in extra",
            run: ok(|| udp_round_trip(2_000)),
        },
        Spec {
            name: "icmp_echo_round_trip",
            unit: "us",
            description: "median of 500 echo request/reply round trips to 127.0.0.1 (56 data bytes), one host ICMP \
                socket per request, tight loop; p99 in extra",
            run: Box::new(|| icmp_echo_round_trip(500)),
        },
        Spec {
            name: "idle_run_at_no_flows",
            unit: "ns",
            description: "one run_at without traffic, no flows; includes one Instant::now() per call",
            run: ok(|| idle_run_at(0, 0, 200_000)),
        },
        Spec {
            name: "idle_run_at_tcp_1",
            unit: "ns",
            description: "one run_at without traffic, 1 established TCP flow; includes one Instant::now() per call",
            run: ok(|| idle_run_at(1, 0, 100_000)),
        },
        Spec {
            name: "idle_run_at_tcp_128",
            unit: "ns",
            description: "one run_at without traffic, 128 established TCP flows (L4); includes one Instant::now() per call",
            run: ok(|| idle_run_at(128, 0, 5_000)),
        },
        Spec {
            name: "idle_run_at_udp_64",
            unit: "ns",
            description: "one run_at without traffic, 64 UDP flows (L5); includes one Instant::now() per call",
            run: ok(|| idle_run_at(0, 64, 10_000)),
        },
        Spec {
            name: "idle_run_at_tcp_128_udp_64",
            unit: "ns",
            description: "one run_at without traffic, 128 TCP and 64 UDP flows; includes one Instant::now() per call",
            run: ok(|| idle_run_at(128, 64, 5_000)),
        },
        Spec {
            name: "generator_tcp_frame",
            unit: "ns",
            description: "the generator alone: one 1460-byte TCP segment built in place (copy and checksums)",
            run: ok(|| generator_tcp_frame(200_000)),
        },
    ]
}

/// The measurement. Ignored in ordinary runs; `tools/bench/nat_loopback_bench.py` sets
/// `OD_NAT_BENCH_OUT` (raw JSON path) and `OD_NAT_BENCH_RUNS` (runs per series, the first is the
/// warm-up) and runs it in a release build under `nice`.
#[test]
#[ignore = "S11-31e measurement: run through tools/bench/nat_loopback_bench.py"]
fn nat_loopback_bench() {
    let Ok(out) = std::env::var("OD_NAT_BENCH_OUT") else {
        eprintln!("OD_NAT_BENCH_OUT is not set: nothing measured");
        return;
    };
    let runs: usize = std::env::var("OD_NAT_BENCH_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    assert!(runs >= 6, "at least one warm-up and five counted runs");
    let only = std::env::var("OD_NAT_BENCH_ONLY").ok();
    let mut series = Vec::new();
    for spec in specs() {
        if only
            .as_deref()
            .is_some_and(|o| !o.split(',').any(|n| n == spec.name))
        {
            continue;
        }
        let mut values = Vec::new();
        let mut error = None;
        for _ in 0..runs {
            match (spec.run)() {
                Ok(run) => values.push(json!({"value": run.value, "extra": run.extra})),
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        eprintln!(
            "{}: {} runs{}",
            spec.name,
            values.len(),
            error
                .as_deref()
                .map_or(String::new(), |e| format!(", error: {e}"))
        );
        series.push(json!({
            "name": spec.name,
            "unit": spec.unit,
            "description": spec.description,
            "runs": values,
            "error": error,
        }));
    }
    let doc = json!({
        "schema": "od-nat-loopback-raw/1",
        "niceness_inside": niceness(),
        "debug_assertions": cfg!(debug_assertions),
        "runs_per_series": runs,
        "series": series,
    });
    std::fs::write(&out, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
}

/// Every scenario on small inputs, in the ordinary run: the bench keeps working as the backend
/// changes. Numbers from here mean nothing (debug build, tiny sizes).
#[test]
fn every_scenario_completes_on_small_inputs() {
    for sender in [Sender::FillWindow, Sender::FullSegments] {
        let r = tcp_guest_to_host(256 * 1024, None, sender);
        assert_eq!(r.extra["bytes"], 256 * 1024);
    }
    let r = tcp_host_to_guest(256 * 1024, Some(Duration::from_micros(100)));
    assert_eq!(r.extra["bytes"], 256 * 1024);
    let r = udp_guest_to_host(100, 16);
    assert!(r.extra["datagrams_delivered"].as_u64().unwrap() > 0);
    let r = udp_host_to_guest(100, None, None);
    assert!(r.extra["datagrams_delivered"].as_u64().unwrap() > 0);
    let r = udp_host_to_guest(64, Some(Duration::from_micros(100)), Some(16));
    assert!(r.extra["datagrams_delivered"].as_u64().unwrap() > 0);
    assert!(tcp_round_trip(5).value > 0.0);
    assert!(udp_round_trip(5).value > 0.0);
    // The unprivileged ICMP socket exists only on macOS ARM64 (icmp.rs, `open_icmp_socket`).
    let icmp = icmp_echo_round_trip(3);
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        assert!(icmp.unwrap().value > 0.0);
    }
    let r = idle_run_at(2, 2, 100);
    assert_eq!(
        (r.extra["tcp_flows"].as_u64(), r.extra["udp_flows"].as_u64()),
        (Some(2), Some(2))
    );
    assert!(generator_tcp_frame(10).value > 0.0);
}

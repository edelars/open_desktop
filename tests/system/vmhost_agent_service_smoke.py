#!/usr/bin/env python3
"""S11-22 smoke: the guest agent service of `od-vmhost --control-v2` over the TEST-ONLY agent channel.

The VMHost runs a test-only profile (no guest) with `--agent-test-inject 6`: its agent channel is a detached COM2 device
(`od_agent_channel_test_create_v1`), whose guest side is a socketpair on fd 6 (bytes in through `test_inject`, host bytes out
through `test_drain`). This script plays the controlling process on fd 3 (control v2) and the guest agent on fd 6 (frames of
protocols/guest/AGENT_PROTOCOL_V1.md, CRC checked with zlib.crc32 as an independent reference). Nothing here is a guest agent
or a guest: it checks the host side of the protocol only.

Scenarios: garbage before HELLO, HELLO -> CAPABILITIES and TIME_SYNC (fields checked), PING/PONG, a frame cut in the middle
(T_BYTE), RESUME -> TIME_SYNC reason 2, SHUTDOWN with ACK and DONE (-> stopped, guest_shutdown, exit 0), SHUTDOWN with a
timeout (shortened by `--agent-test-shutdown-timeout-ms`), SHUTDOWN refused by the agent, SHUTDOWN without an agent.

Usage: python3 tests/system/vmhost_agent_service_smoke.py [VMHOST_BINARY] [--repeat N]
Default binary: apps/.build/debug/od-vmhost (`cargo build -p od-host --offline`, then `cd apps && swift build`).
"""

from __future__ import annotations

import fcntl
import os
import socket
import struct
import sys
import tempfile
import time
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vmhost_control_v2_lifecycle_smoke as v2  # noqa: E402  (helpers of the control v2 smoke)
from vmhost_control_v2_lifecycle_smoke import (  # noqa: E402
    ACK, CONFIGURE, ERROR, PAUSE, QUERY, RESUME, RUNNING, SHUTDOWN, START, STATE, STATE_CHANGED, STOP, STOPPED, USER,
    UNSUPPORTED_NO_AGENT, SET_CLIPBOARD, Conn, Failure, check, configure_payload, expect_exit, parse_ack, parse_error,
)

SHUTTING_DOWN = 4
GUEST_SHUTDOWN = 4
SHUTDOWN_TIMEOUT, SHUTDOWN_REFUSED = 11, 26
OPERATION_IN_PROGRESS = 21

# Agent frame types (section 4)
A_HELLO, A_CAPABILITIES, A_PING, A_PONG, A_ERROR = 0x01, 0x02, 0x03, 0x04, 0x05
A_TIME_SYNC, A_TIME_SYNC_ACK = 0x10, 0x11
A_SHUTDOWN_REQUEST, A_SHUTDOWN_ACK, A_SHUTDOWN_DONE = 0x20, 0x21, 0x22
CAP_CLIPBOARD, CAP_SHUTDOWN, CAP_TIME_SET = 1 << 0, 1 << 2, 1 << 3
A_CLIPBOARD_SET, A_CLIPBOARD_ACK = 0x30, 0x31
CLIPBOARD_CHANGED = 69


def agent_frame(ftype: int, seq: int, payload: bytes = b"", version: int = 1) -> bytes:
    head = b"ODAG" + struct.pack("<HHII", version, ftype, seq, len(payload)) + struct.pack(
        "<I", zlib.crc32(payload) if payload else 0)
    return head + struct.pack("<I", zlib.crc32(head)) + payload


def hello_payload(bits: int = CAP_SHUTDOWN | CAP_TIME_SET, build: bytes = b"smoke") -> bytes:
    return struct.pack("<HHIIBBH", 1, 1, bits, 61440, 2, 0, len(build)) + build


class Guest:
    """The guest side of the TEST-ONLY agent channel: agent frames in both directions with resynchronization-free parsing
    (the host writes whole frames; a broken frame from the host is a failure of the smoke)."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        self.buffer = b""

    def send(self, data: bytes) -> None:
        self.sock.sendall(data)

    def recv(self, timeout: float = v2.TIMEOUT) -> tuple[int, int, bytes]:
        deadline = time.monotonic() + timeout
        while True:
            if len(self.buffer) >= 24:
                magic, version, ftype, seq, length, pcrc, hcrc = struct.unpack("<4sHHIIII", self.buffer[:24])
                check(magic == b"ODAG" and version == 1, f"agent header from the host: {self.buffer[:24].hex()}")
                check(hcrc == zlib.crc32(self.buffer[:20]), "header CRC of a host frame")
                if len(self.buffer) >= 24 + length:
                    payload = self.buffer[24:24 + length]
                    check(pcrc == (zlib.crc32(payload) if payload else 0), "payload CRC of a host frame")
                    self.buffer = self.buffer[24 + length:]
                    return ftype, seq, payload
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise Failure("timeout waiting for an agent frame from the host")
            self.sock.settimeout(remaining)
            data = self.sock.recv(65536)
            check(bool(data), "EOF on the guest side")
            self.buffer += data

    def expect(self, ftype: int, timeout: float = v2.TIMEOUT) -> tuple[int, bytes]:
        """Next frame of `ftype`; host PINGs on the way are answered with PONG (as an agent would)."""
        while True:
            got, seq, payload = self.recv(timeout)
            if got == A_PING and ftype != A_PING:
                self.send(agent_frame(A_PONG, seq, payload))
                continue
            check(got == ftype, f"agent frame type {got:#x}, expected {ftype:#x}")
            return seq, payload

    def quiet(self, seconds: float) -> None:
        """No frame other than PING/TIME_SYNC arrives within `seconds`."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            try:
                got, seq, payload = self.recv(max(0.01, deadline - time.monotonic()))
            except Failure:
                return
            if got == A_PING:
                self.send(agent_frame(A_PONG, seq, payload))
            else:
                check(got == A_TIME_SYNC, f"unexpected agent frame {got:#x}")


class AgentHost(v2.Host):
    """`od-vmhost --control-v2` with the control socket on fd 3 and the TEST-ONLY agent socket on fd 6 (built by `spawn`)."""

    guest: Guest | None = None
    _agent_parent: socket.socket | None = None

    def cleanup(self) -> None:
        super().cleanup()
        if self._agent_parent:
            self._agent_parent.close()


def spawn(binary: Path, bundle: str, *, agent: bool = True, args: list[str] | None = None,
          agent_fd_source: int | None = None) -> AgentHost:
    """The base class spawns with fd 3 only; for the agent socket its `posix_spawn` call gets one more DUP2 (fd 6)."""
    host = AgentHost.__new__(AgentHost)
    host.guest = None
    host._agent_parent = None
    argv_extra = list(args or [])
    child_fd = None
    if agent_fd_source is not None:
        check(not agent, "agent_fd_source cannot be combined with the normal stream-socket guest")
        child_fd = fcntl.fcntl(agent_fd_source, fcntl.F_DUPFD, 12)
        argv_extra = ["--agent-test-inject", "6"] + argv_extra
    elif agent:
        parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        child_fd = fcntl.fcntl(child.fileno(), fcntl.F_DUPFD, 12)
        child.close()
        host._agent_parent = parent
        argv_extra = ["--agent-test-inject", "6"] + argv_extra
    real_spawn = os.posix_spawn

    def spawn_with_agent_fd(path, argv, env, *, file_actions=()):
        actions = list(file_actions)
        if child_fd is not None:
            actions.append((os.POSIX_SPAWN_DUP2, child_fd, 6))
        return real_spawn(path, argv, env, file_actions=actions)

    os.posix_spawn = spawn_with_agent_fd
    try:
        v2.Host.__init__(host, binary, bundle, args=argv_extra)
    finally:
        os.posix_spawn = real_spawn
        if child_fd is not None:
            os.close(child_fd)
    if agent:
        host.guest = Guest(host._agent_parent)
    return host


def start_machine(conn: Conn) -> None:
    conn.handshake()
    conn.expect_ok(CONFIGURE, configure_payload())
    events, _ = conn.expect_ok(START)
    check(events == [(STOPPED, RUNNING, USER)], f"START events {events}")


def agent_hello(guest: Guest, seq: int = 1, bits: int = CAP_SHUTDOWN | CAP_TIME_SET) -> int:
    """HELLO; returns the seq of the TIME_SYNC that follows (0 without TIME_SET)."""
    guest.send(agent_frame(A_HELLO, seq, hello_payload(bits)))
    got_seq, caps = guest.expect(A_CAPABILITIES)
    check(got_seq == seq, "CAPABILITIES repeats the seq of HELLO")
    version, reserved, enabled, max_payload, period, session = struct.unpack("<HHIIIQ", caps)
    check((version, reserved) == (1, 0), f"CAPABILITIES version {version}, reserved {reserved}")
    check(enabled == bits & (CAP_CLIPBOARD | CAP_SHUTDOWN | CAP_TIME_SET), f"enabled_bits {enabled:#x} for {bits:#x}")
    check(max_payload == 61440 and period == 60 and session != 0, f"CAPABILITIES fields {max_payload}, {period}, {session}")
    if not bits & CAP_TIME_SET:
        return 0
    return expect_time_sync(guest, reason=1)


def expect_time_sync(guest: Guest, reason: int) -> int:
    seq, payload = guest.expect(A_TIME_SYNC)
    utc, mono, got_reason, reserved = struct.unpack("<qQII", payload)
    check(got_reason == reason and reserved == 0, f"TIME_SYNC reason {got_reason} (expected {reason}), reserved {reserved}")
    check(abs(utc - time.time_ns()) < 5_000_000_000, f"TIME_SYNC host_utc_ns {utc} is far from the clock of this host")
    check(mono > 0, "TIME_SYNC host_mono_ns")
    guest.send(agent_frame(A_TIME_SYNC_ACK, seq, struct.pack("<IIq", 1, 0, 0)))
    return seq


def scenario_handshake_ping_and_resync(binary: Path, bundle: str) -> None:
    host = spawn(binary, bundle)
    try:
        conn, guest = host.conn, host.guest
        # Garbage that the guest wrote before the agent started: it waits in the channel until START and is skipped by the scan.
        guest.send(b"\x00boot noise OD\xffODA")
        start_machine(conn)
        agent_hello(guest)
        # PING from the agent: PONG with the same seq and nonce.
        guest.send(agent_frame(A_PING, 2, struct.pack("<Q", 0xABCDEF)))
        seq, payload = guest.expect(A_PONG)
        check(seq == 2 and payload == struct.pack("<Q", 0xABCDEF), "PONG repeats seq and nonce")
        # A frame cut in the middle: after T_BYTE (2 s) it is dropped and the next frame is answered.
        whole = agent_frame(A_PING, 3, struct.pack("<Q", 3))
        guest.send(whole[:20])
        time.sleep(2.3)
        guest.send(agent_frame(A_PING, 4, struct.pack("<Q", 4)))
        seq, payload = guest.expect(A_PONG)
        check(seq == 4, f"PONG after the cut frame has seq {seq}")
        # A frame of an unknown type: ERROR unsupported_type with the seq of the frame; the stream goes on.
        guest.send(agent_frame(0x0100, 5))
        seq, payload = guest.expect(A_ERROR)
        check(seq == 5 and struct.unpack("<HHI", payload) == (2, 0x0100, 0), f"ERROR payload {payload.hex()}")
        # PAUSE and RESUME: TIME_SYNC reason 2.
        conn.expect_ok(PAUSE, struct.pack("<II", USER, 0))
        conn.expect_ok(RESUME, struct.pack("<II", USER, 0))
        expect_time_sync(guest, reason=2)
        events, ack = conn.expect_ok(STOP)
        check(events == [(RUNNING, STOPPED, USER)], f"STOP events {events}")
        conn.expect_closed()
        expect_exit(host, 0)
    finally:
        host.cleanup()


def scenario_shutdown_done(binary: Path, bundle: str) -> None:
    host = spawn(binary, bundle)
    try:
        conn, guest = host.conn, host.guest
        start_machine(conn)
        agent_hello(guest)
        rid = conn.next_id
        conn.next_id += 1
        conn.send(v2.frame(SHUTDOWN, rid, struct.pack("<Q", 0)))
        kind, got_rid, payload = conn.recv_event()
        check(kind == STATE_CHANGED and got_rid == rid, f"STATE_CHANGED expected, got {kind}")
        check(struct.unpack("<III", payload) == (RUNNING, SHUTTING_DOWN, USER), f"transition {struct.unpack('<III', payload)}")
        seq, request = guest.expect(A_SHUTDOWN_REQUEST)
        check(struct.unpack("<II", request) == (90000, 0), f"SHUTDOWN_REQUEST payload {request.hex()}")
        # While the request is in flight: QUERY answers shutting_down, a repeat of the ID is in_progress, PAUSE is refused.
        conn.expect_state(SHUTTING_DOWN, flags=1)
        conn.send(v2.frame(SHUTDOWN, rid, struct.pack("<Q", 0)))
        kind, got_rid, payload = conn.recv_event()
        check(kind == ACK and got_rid == rid and parse_ack(payload)["code"] == 1, "ACK in_progress for the repeated ID")
        conn.expect_error(PAUSE, OPERATION_IN_PROGRESS, struct.pack("<II", USER, 0))
        guest.send(agent_frame(A_SHUTDOWN_ACK, seq, struct.pack("<HHI", 0, 0, 0)))
        guest.send(agent_frame(A_SHUTDOWN_DONE, seq, struct.pack("<II", 1, 0)))
        kind, got_rid, payload = conn.recv_event()
        check(kind == STATE_CHANGED and got_rid == rid, "STATE_CHANGED -> stopped")
        check(struct.unpack("<III", payload) == (SHUTTING_DOWN, STOPPED, GUEST_SHUTDOWN), "stopped by guest_shutdown")
        kind, got_rid, payload = conn.recv_event()
        check(kind == ACK and got_rid == rid and parse_ack(payload) == {"code": 0, "kind": SHUTDOWN, "flags": 0, "state": STOPPED},
              "ACK ok for SHUTDOWN")
        conn.expect_closed()
        expect_exit(host, 0)
    finally:
        host.cleanup()


def scenario_shutdown_timeout_and_refusal(binary: Path, bundle: str) -> None:
    host = spawn(binary, bundle, args=["--agent-test-shutdown-timeout-ms", "1000"])
    try:
        conn, guest = host.conn, host.guest
        start_machine(conn)
        agent_hello(guest)
        # ACK but no DONE: after 1000 ms, STATE_CHANGED -> running and ERROR shutdown_timeout; the VMHost keeps running.
        began = time.monotonic()
        events, (kind, body) = rpc_shutdown(conn, guest, ack_status=0)
        check(kind == ERROR, "ERROR shutdown_timeout expected")
        error = parse_error(body)
        check(error["code"] == SHUTDOWN_TIMEOUT and error["state"] == RUNNING and not error["flags"] & v2.FLAG_FATAL,
              f"shutdown timeout error {error}")
        check(events == [(RUNNING, SHUTTING_DOWN, USER), (SHUTTING_DOWN, RUNNING, GUEST_SHUTDOWN)], f"events {events}")
        check(time.monotonic() - began >= 0.9, "the timeout is not shorter than the configured 1000 ms")
        conn.expect_state(RUNNING, flags=1)
        # The agent refuses (no privilege, OS code 1314): ERROR shutdown_refused with the status and the code.
        events, (kind, body) = rpc_shutdown(conn, guest, ack_status=1, os_error=1314)
        error = parse_error(body)
        check(kind == ERROR and error["code"] == SHUTDOWN_REFUSED and (error["aux0"], error["aux1"]) == (1, 1314),
              f"refusal error {error}")
        check(events[-1] == (SHUTTING_DOWN, RUNNING, GUEST_SHUTDOWN), f"events {events}")
        # STOP during a shutdown in flight interrupts it: STATE_CHANGED -> stopped (user), ACK of STOP, exit 0.
        rid = conn.next_id
        conn.next_id += 1
        conn.send(v2.frame(SHUTDOWN, rid, struct.pack("<Q", 0)))
        check(conn.recv_event()[0] == STATE_CHANGED, "-> shutting_down")
        guest.expect(A_SHUTDOWN_REQUEST)
        events, ack = conn.expect_ok(STOP)
        check(events == [(SHUTTING_DOWN, STOPPED, USER)], f"STOP events {events}")
        conn.expect_closed()
        expect_exit(host, 0)
    finally:
        host.cleanup()


def rpc_shutdown(conn: Conn, guest: Guest, ack_status: int, os_error: int = 0):
    rid = conn.next_id
    conn.next_id += 1
    conn.send(v2.frame(SHUTDOWN, rid, struct.pack("<Q", 0)))
    seq, _ = guest.expect(A_SHUTDOWN_REQUEST)
    guest.send(agent_frame(A_SHUTDOWN_ACK, seq, struct.pack("<HHI", ack_status, 0, os_error)))
    events = []
    while True:
        kind, got_rid, payload = conn.recv_event(timeout=5)
        check(got_rid == rid, f"answer for request {got_rid}, expected {rid}")
        if kind == STATE_CHANGED:
            events.append(struct.unpack("<III", payload))
            continue
        return events, (kind, payload)


def scenario_no_agent(binary: Path, bundle: str) -> None:
    # Without the flag the process has no agent channel; with it, an agent that never said HELLO is absent too.
    for agent in (False, True):
        host = spawn(binary, bundle, agent=agent)
        try:
            conn = host.conn
            start_machine(conn)
            conn.expect_error(SHUTDOWN, UNSUPPORTED_NO_AGENT, v2.struct.pack("<Q", 0))
            if agent:
                # An agent without the SHUTDOWN capability is no agent for SHUTDOWN either.
                agent_hello(host.guest, bits=CAP_TIME_SET)
                conn.expect_error(SHUTDOWN, UNSUPPORTED_NO_AGENT, v2.struct.pack("<Q", 0))
            conn.expect_ok(STOP)
            conn.expect_closed()
            expect_exit(host, 0)
        finally:
            host.cleanup()


def scenario_usage(binary: Path, bundle: str) -> None:
    for args in (["--agent-test-shutdown-timeout-ms", "1000"], ["--agent-test-inject", "3"]):
        host = spawn(binary, bundle, agent=False, args=args)
        try:
            expect_exit(host, 2)
        finally:
            host.cleanup()
    host = spawn(binary, bundle, args=["--agent-test-shutdown-timeout-ms", "999"])
    try:
        expect_exit(host, 2)
    finally:
        host.cleanup()


def scenario_clipboard_roundtrip_and_echo(binary: Path, bundle: str) -> None:
    """Control SET is queue-accepted; guest SET is surfaced only after its successful ACK."""
    host = spawn(binary, bundle)
    try:
        conn, guest = host.conn, host.guest
        conn.handshake()
        conn.expect_ok(CONFIGURE, configure_payload(clipboard=1))
        events, _ = conn.expect_ok(START)
        check(events == [(STOPPED, RUNNING, USER)], f"START events {events}")
        agent_hello(guest, bits=CAP_CLIPBOARD | CAP_SHUTDOWN | CAP_TIME_SET)

        # Host -> guest: successful control ACK means bounded queue acceptance; then guest receives and ACKs it.
        host_value = struct.pack("<II", 1, len(b"host text")) + b"host text"
        conn.expect_ok(SET_CLIPBOARD, host_value)
        seq, payload = guest.expect(A_CLIPBOARD_SET)
        check(payload == host_value, f"host clipboard payload {payload!r}")
        guest.send(agent_frame(A_CLIPBOARD_ACK, seq, struct.pack("<IHH", 1, 0, 0)))
        check(conn.agent_capabilities[-2:] == [0, CAP_CLIPBOARD | CAP_SHUTDOWN | CAP_TIME_SET],
              f"capability snapshots {conn.agent_capabilities}")

        # An echo of the current host value is suppressed before any newer clipboard text arrives.
        guest.send(agent_frame(A_CLIPBOARD_SET, 39, host_value))
        seq, ack = guest.expect(A_CLIPBOARD_ACK)
        check(seq == 39 and ack == struct.pack("<IHH", 1, 0, 0), "host-origin echo ACK")

        # Guest -> host: VMHost ACKs the agent, then publishes kind 69 with request ID zero.
        guest_value = struct.pack("<II", 1, len(b"guest text")) + b"guest text"
        guest.send(agent_frame(A_CLIPBOARD_SET, 40, guest_value))
        seq, ack = guest.expect(A_CLIPBOARD_ACK)
        check(seq == 40 and ack == struct.pack("<IHH", 1, 0, 0), f"guest clipboard ACK {seq}, {ack.hex()}")
        kind, request_id, payload = conn.recv_event()
        check(kind == CLIPBOARD_CHANGED and request_id == 0 and payload == guest_value,
              f"CLIPBOARD_CHANGED kind={kind}, request_id={request_id}, payload={payload!r}")

        # Repeating the accepted guest value produces no new host event.
        guest.send(agent_frame(A_CLIPBOARD_SET, 42, guest_value))
        seq, ack = guest.expect(A_CLIPBOARD_ACK)
        check(seq == 42 and ack == struct.pack("<IHH", 1, 0, 0), "duplicate guest text ACK")
        try:
            unexpected = conn.recv_event(timeout=0.25)
        except TimeoutError:
            unexpected = None
        check(unexpected is None, "clipboard echoes must not produce another CLIPBOARD_CHANGED")

        capability_count = len(conn.agent_capabilities)
        conn.expect_ok(STOP)
        check(len(conn.agent_capabilities) == capability_count,
              "STOP must use STATE_CHANGED -> ACK -> EOF without an extra capability event")
        conn.expect_closed()
        expect_exit(host, 0)
    finally:
        host.cleanup()


def scenario_clipboard_unavailable_capability(binary: Path, bundle: str) -> None:
    """No HELLO or no CLIPBOARD capability leaves the UI informed and SET refused without polling loops."""
    for hello_bits, expected_bits in ((None, 0), (CAP_SHUTDOWN | CAP_TIME_SET, CAP_SHUTDOWN | CAP_TIME_SET)):
        host = spawn(binary, bundle)
        try:
            conn, guest = host.conn, host.guest
            conn.handshake()
            conn.expect_ok(CONFIGURE, configure_payload(clipboard=1))
            events, _ = conn.expect_ok(START)
            check(events == [(STOPPED, RUNNING, USER)], f"START events {events}")
            if hello_bits is not None:
                agent_hello(guest, bits=hello_bits)
            payload = struct.pack("<II", 1, 8) + b"no agent"
            conn.expect_error(SET_CLIPBOARD, UNSUPPORTED_NO_AGENT, payload)
            check(conn.agent_capabilities[-1:] == [expected_bits],
                  f"expected capability status {expected_bits:#x}, got {conn.agent_capabilities}")
            conn.expect_ok(STOP)
            conn.expect_closed()
            expect_exit(host, 0)
        finally:
            host.cleanup()


def scenario_clipboard_capability_loss(binary: Path, bundle: str) -> None:
    """The live session publishes zero after the agent's liveness window expires."""
    host = spawn(binary, bundle)
    try:
        conn, guest = host.conn, host.guest
        conn.handshake()
        conn.expect_ok(CONFIGURE, configure_payload(clipboard=1))
        conn.expect_ok(START)
        agent_hello(guest, bits=CAP_CLIPBOARD | CAP_SHUTDOWN | CAP_TIME_SET)
        conn.expect_state(RUNNING, flags=1)
        check(conn.agent_capabilities[-2:] == [0, CAP_CLIPBOARD | CAP_SHUTDOWN | CAP_TIME_SET],
              f"capability snapshots before loss {conn.agent_capabilities}")

        # Agent v1 liveness is 30 seconds without a valid frame. Leave the guest peer silent; PINGs do not count as replies.
        time.sleep(31)
        conn.expect_error(SET_CLIPBOARD, UNSUPPORTED_NO_AGENT, struct.pack("<II", 1, 0))
        check(conn.agent_capabilities[-1:] == [0], f"loss capability snapshot {conn.agent_capabilities}")
        conn.expect_ok(STOP)
        conn.expect_closed()
        expect_exit(host, 0)
    finally:
        host.cleanup()


def scenario_agent_fd_types(binary: Path, bundle: str) -> None:
    """The test-only injected descriptor must be an open SOCK_STREAM and invalid fds produce no control frames."""

    def reject(source_fd: int, label: str) -> None:
        old_flags = fcntl.fcntl(source_fd, fcntl.F_GETFL)
        host = spawn(binary, bundle, agent=False, agent_fd_source=source_fd)
        try:
            check(host.conn is not None, f"{label}: control connection missing")
            check(host.conn.recv_event(timeout=2.0) is None, f"{label}: usage failure must not emit control frames")
            expect_exit(host, 2)
            check(fcntl.fcntl(source_fd, fcntl.F_GETFL) == old_flags,
                  f"{label}: validation must happen before changing descriptor flags")
        finally:
            host.cleanup()

    with tempfile.TemporaryFile() as regular_file:
        reject(regular_file.fileno(), "regular file")

    pipe_read, pipe_write = os.pipe()
    try:
        reject(pipe_read, "pipe")
    finally:
        os.close(pipe_read)
        os.close(pipe_write)

    datagram, peer = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
    try:
        reject(datagram.fileno(), "datagram socket")
    finally:
        datagram.close()
        peer.close()

    # A syntactically valid Int32 descriptor that is outside the child's open set is rejected during the open-fd check.
    host = spawn(binary, bundle, agent=False, args=["--agent-test-inject", str(2**31 - 1)])
    try:
        check(host.conn is not None, "closed fd: control connection missing")
        check(host.conn.recv_event(timeout=2.0) is None, "closed fd: usage failure must not emit control frames")
        expect_exit(host, 2)
    finally:
        host.cleanup()


def main() -> int:
    args = sys.argv[1:]
    repeat = 1
    if "--repeat" in args:
        index = args.index("--repeat")
        repeat = int(args[index + 1])
        del args[index:index + 2]
    binary = Path(args[0]) if args else v2.DEFAULT_BINARY
    check(binary.exists(), f"{binary} does not exist (cd apps && swift build)")
    scenarios = [
        ("handshake, ping, resync, resume", scenario_handshake_ping_and_resync),
        ("shutdown done", scenario_shutdown_done),
        ("shutdown timeout, refusal, stop", scenario_shutdown_timeout_and_refusal),
        ("no agent", scenario_no_agent),
        ("clipboard roundtrip and echo", scenario_clipboard_roundtrip_and_echo),
        ("clipboard unavailable capability", scenario_clipboard_unavailable_capability),
        ("clipboard capability loss", scenario_clipboard_capability_loss),
        ("usage", scenario_usage),
        ("agent fd types", scenario_agent_fd_types),
    ]
    for round_index in range(repeat):
        for name, scenario in scenarios:
            bundle = tempfile.mkdtemp(prefix="agent_smoke_", suffix=".odvm")
            try:
                scenario(binary, bundle)
            except Failure as failure:
                print(f"FAIL round {round_index + 1} {name}: {failure}", file=sys.stderr)
                return 1
            finally:
                for entry in os.listdir(bundle):
                    os.unlink(os.path.join(bundle, entry))
                os.rmdir(bundle)
            print(f"ok   round {round_index + 1} {name}")
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())

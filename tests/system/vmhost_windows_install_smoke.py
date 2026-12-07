#!/usr/bin/env python3
"""Slice 6 / I-5 smoke: VMHost for profile 128 `windows-x64` against a child executor (`od-vmhost --control-v2 --windows-helper`).

Acts as the controlling process (control v2 on fd 3), as the window (frame transport ODFT on fd 5) and as the input peer (ODIT v2 on fd 4).
The executor is, by default, `tests/system/windows_install_stub_runner.py`, a stub that speaks CLI.md 9.3 and EXECUTOR_CHANNELS_V1.md; the
real `od-runner` takes its place with ONE option, `--runner PATH` (then the checks that read the internals of the stub are skipped, and an
ISO and a disk size of the real thing are needed: `--iso FILE --disk-gib 64`).

Scenarios (each with a fresh bundle and a fresh VMHost process unless it says otherwise):
  manual     HELLO, ODIT HELLO before CONFIGURE (no ACCEPT yet), CONFIGURE (snapshot INSTALL_PHASE `none`, then ACCEPT with GUEST_DELIVERY = 1),
             ATTACH boot_media, PREPARE_DISK, PREPARE_INSTALL(manual) with PROGRESS that grows and INSTALL_PHASE steps, other requests in flight
             (`operation_in_progress`, QUERY works), a second PREPARE_INSTALL (attempt 2), START (INSTALL_PHASE installing before the ACK),
             ODFT frame with the pixels of the stub and the epoch of the executor, input records over ODIT v2 reach the executor (echo in
             `logs/com1.txt`, a new frame), a mode change mid-run (new MODE, other size), a burst through a paused pipe (EAGAIN, no loss, order),
             STOP within the grace and no orphan; a NEW process resumes the installation (snapshot `installing`), FINISH_INSTALL is refused until
             the target holds the marker (`install_incomplete`), the guest Shutdown gives `stopped` without a phase event, FINISH_INSTALL
             completes (INSTALL_PHASE before ACK), a second one is `install_exists`, START runs the installed system.
  unattended PREPARE_INSTALL with an account (the password goes through the descriptor, not argv), START with the opt-in COM1 flag:
             INSTALL_PHASE(completed, test_source) before STATE_CHANGED(guest_shutdown), the process stays alive; a dead-owner state is `failed`.
  refusals   no helper, no medium, bad flags, touched disk without state, START of a fresh bundle with a medium, PAUSE, SHUTDOWN, exits of the child.
  orphans    drop of control during PREPARE_INSTALL, SIGKILL of VMHost with a running child (the watchdog), STOP of a child that ignores SIGTERM.

Usage: python3 tests/system/vmhost_windows_install_smoke.py [--vmhost PATH] [--runner PATH] [--iso FILE] [--disk-gib N] [--only NAME ...]
Prints `ok` and exits 0 on success.
"""

from __future__ import annotations

import argparse
import json
import mmap
import os
import select
import shutil
import signal
import socket
import subprocess
import struct
import sys
import tempfile
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import display_transport_smoke as dt  # noqa: E402  (ODFT reader pieces)
import input_channel_smoke as base_input  # noqa: E402  (ODIT builders)
import vmhost_control_v2_lifecycle_smoke as v2  # noqa: E402
from vmhost_control_v2_lifecycle_smoke import (  # noqa: E402
    ACK, ERROR, STATE, STATE_CHANGED, PROGRESS, Failure, Host, check, configure_payload, frame, parse_ack, parse_error,
)

ROOT = Path(__file__).resolve().parents[2]
STUB = ROOT / "tests" / "system" / "windows_install_stub_runner.py"
HELPER_NAME = "od-runner"

PREPARE_INSTALL, FINISH_INSTALL, INSTALL_PHASE = 14, 15, 72
PROFILE = 128
(PHASE_NONE, PHASE_PREPARING, PHASE_PREPARED, PHASE_INSTALLING, PHASE_COMPLETED, PHASE_FAILED) = range(6)
FLAG_SNAPSHOT, FLAG_TEST_SOURCE, FLAG_MANUAL = 1, 2, 4
REASON_RUNNER_EXITED, REASON_RUNNER_UNAVAILABLE, REASON_HOST_STOP = 8, 9, 10
(UNSUPPORTED, UNSUPPORTED_NO_AGENT) = (4, 6)
INVALID_STATE, NOT_CONFIGURED, INVALID_RESOURCE = 1, 3, 17
DISK_IMAGE_UNAVAILABLE, OPERATION_IN_PROGRESS, INVALID_ARGUMENT = 13, 21, 20
IO_ERROR = 24
INSUFFICIENT_SPACE = 16
MEDIA_INVALID, INSTALL_EXISTS, INSTALL_FAILED, INSTALL_NOT_PREPARED, INSTALL_INCOMPLETE = 27, 28, 29, 30, 31
REASON_USER, REASON_GUEST_SHUTDOWN, REASON_HOST_FAILURE = 1, 4, 5
BOOT_MEDIA = 1
K_FOCUS, K_USAGE, K_MOTION = 3, 4, 5
USAGE_PAGE_KEYBOARD, USAGE_PAGE_BUTTON = 7, 9
KEY_A, KEY_F2, KEY_F9, KEY_F10 = 0x04, 0x3B, 0x42, 0x43
# More than the 16 KiB of a pipe (256 records of 64 bytes), fewer than the 256 records of the ODIT queue above the pipe: the pipe fills, the
# host meets EAGAIN and keeps the rest in its queue (a larger burst overflows the ODIT queue by design: a DOWN is rejected, INPUT_TRANSPORT 7.3).
BURST = 300
TIMEOUT = 20.0


class Env:
    """The things that the scenarios share."""

    def __init__(self, args: argparse.Namespace) -> None:
        self.vmhost = Path(args.vmhost)
        self.runner = Path(args.runner)
        self.stub = self.runner.resolve() == STUB.resolve() or args.stub_checks
        self.iso = Path(args.iso) if args.iso else None
        self.disk_bytes = int(args.disk_gib * (1 << 30)) if args.disk_gib else 1 << 20
        self.tmp = Path(tempfile.mkdtemp(prefix="vmhost_windows_smoke_"))
        if self.iso is None:
            self.iso = self.tmp / "fixture.iso"
            self.iso.write_bytes(bytes(3 << 20))
        # The firmware image for `run`: the real one when the driver of the real runner names it (`OD_FIRMWARE_IMAGE`), else a placeholder
        # (the stub does not read it).
        named = os.environ.get("OD_FIRMWARE_IMAGE")
        self.setup_nvram: Path | None = None
        self.firmware = Path(named) if named and not self.stub else self.tmp / "firmware.bin"
        if not self.firmware.exists():
            self.firmware.write_bytes(bytes(64))

    def bundle(self, name: str = "Win") -> str:
        root = self.tmp / uuid.uuid4().hex[:8]
        root.mkdir()
        bundle = root / f"{name}.odvm"
        for sub in ("", "disks", "logs"):
            (bundle / sub).mkdir(mode=0o700, exist_ok=True)
        return str(bundle)


# ---------------------------------------------------------------------------------------------------------------------
# control v2 helpers


def prepare_payload(flags: int = 1, edition: int = 0, user: bytes = b"", password: bytes = b"") -> bytes:
    return struct.pack("<HHBBHQ", flags, edition, len(user), 0, len(password), 0) + user + password


def prepare_disk_payload(name: bytes, capacity: int) -> bytes:
    return struct.pack("<HHIQ", 1, len(name), 0, capacity) + name


def parse_phase(payload: bytes) -> dict:
    check(len(payload) == 24, "INSTALL_PHASE length")
    phase, step, attempt, restarts, reason, flags = struct.unpack("<IIIIII", payload)
    return {"phase": phase, "step": step, "attempt": attempt, "restarts": restarts, "reason": reason, "flags": flags}


def parse_progress(payload: bytes) -> dict:
    request_kind, reserved, completed, total = struct.unpack("<IIQQ", payload)
    check(reserved == 0, "PROGRESS reserved")
    return {"request_kind": request_kind, "completed": completed, "total": total}


def send_request(conn, kind: int, payload: bytes = b"", fds: list[int] | None = None) -> int:
    rid = conn.next_id
    conn.next_id += 1
    if kind in (v2.START, v2.STOP, v2.SHUTDOWN) and not payload:
        payload = struct.pack("<Q", 0)
    conn.send(frame(kind, rid, payload), fds)
    return rid


def read_until_terminal(conn, rid: int, timeout: float = TIMEOUT) -> tuple[list[tuple[int, bytes]], tuple[int, bytes]]:
    """Frames of request `rid` up to its terminal ACK, ERROR or STATE; returns (events, terminal)."""
    events: list[tuple[int, bytes]] = []
    deadline = time.monotonic() + timeout
    while True:
        item = conn.recv_event(max(0.1, deadline - time.monotonic()))
        check(item is not None, f"EOF while waiting for the answer to request {rid}")
        kind, got, payload = item
        check(got == rid, f"frame kind {kind} carries request id {got}, expected {rid}")
        if kind in (ACK, ERROR, STATE):
            return events, (kind, payload)
        events.append((kind, payload))


def request(conn, kind: int, payload: bytes = b"", fds: list[int] | None = None, timeout: float = TIMEOUT):
    return read_until_terminal(conn, send_request(conn, kind, payload, fds), timeout)


def expect_ack(conn, kind: int, payload: bytes = b"", fds: list[int] | None = None, timeout: float = TIMEOUT):
    events, (got, body) = request(conn, kind, payload, fds, timeout)
    check(got == ACK, f"ACK expected for kind {kind}, got {got}: {parse_error(body) if got == ERROR else ''}")
    ack = parse_ack(body)
    check(ack["code"] == 0 and ack["kind"] == kind, f"ACK of kind {kind}: {ack}")
    return events, ack


def expect_error(conn, kind: int, code: int, payload: bytes = b"", fds: list[int] | None = None, timeout: float = TIMEOUT, **fields):
    events, (got, body) = request(conn, kind, payload, fds, timeout)
    check(got == ERROR, f"ERROR {code} expected for kind {kind}, got {got}")
    error = parse_error(body)
    check(error["code"] == code and error["failed_kind"] == kind, f"kind {kind}: expected code {code}, got {error['code']} ({error['detail']})")
    for name, value in fields.items():
        check(error[name] == value, f"kind {kind} code {code}: {name} = {error[name]}, expected {value}")
    return events, error


def phases(events: list[tuple[int, bytes]]) -> list[dict]:
    return [parse_phase(payload) for kind, payload in events if kind == INSTALL_PHASE]


def read_unsolicited(conn, timeout: float = TIMEOUT) -> tuple[int, bytes]:
    item = conn.recv_event(timeout)
    check(item is not None, "EOF while waiting for an event")
    check(item[1] == 0, f"unsolicited frame kind {item[0]} carries request id {item[1]}")
    return item[0], item[2]


def wait_unsolicited(conn, kind: int, timeout: float = TIMEOUT) -> tuple[list[tuple[int, bytes]], bytes]:
    """Reads rid-0 frames until `kind`; returns (the frames before it, its payload)."""
    before: list[tuple[int, bytes]] = []
    deadline = time.monotonic() + timeout
    while True:
        got, payload = read_unsolicited(conn, max(0.1, deadline - time.monotonic()))
        if got == kind:
            return before, payload
        before.append((got, payload))


def configure(conn, env: Env, boot_media: int = 1, memory: int = 4096) -> list[dict]:
    payload = configure_payload(profile=PROFILE, memory=memory, vcpu=2, screens=1, boot=boot_media, disks=[(1, 1, 1, b"system.raw")])
    events, ack = expect_ack(conn, v2.CONFIGURE, payload)
    check(not events, "CONFIGURE has no events before its ACK")
    kind, body = read_unsolicited(conn)
    check(kind == INSTALL_PHASE, f"the snapshot INSTALL_PHASE follows the ACK of CONFIGURE, got kind {kind}")
    snapshot = parse_phase(body)
    check(snapshot["flags"] & FLAG_SNAPSHOT, f"snapshot flag: {snapshot}")
    return [snapshot]


def attach_iso(conn, env: Env) -> None:
    fd = os.open(env.iso, os.O_RDONLY)
    try:
        expect_ack(conn, v2.ATTACH, v2.attach_payload(BOOT_MEDIA, 0), [fd])
    finally:
        os.close(fd)


def prepare_disk(conn, env: Env) -> None:
    expect_ack(conn, v2.PREPARE_DISK, prepare_disk_payload(b"system.raw", env.disk_bytes))


def start_host(env: Env, bundle: str, *, helper: bool = True, extra: list[str] | None = None, knobs: dict | None = None,
               firmware: str | None = None) -> Host:
    """VMHost child; `knobs` are the OD_STUB_* variables of the stub, set in the environment of this one process (the executors inherit it).

    `--windows-firmware` is always explicit (CLI.md 9.3: the helper would look at `OD_FIRMWARE_IMAGE` or next to itself): the image of
    `env.firmware` (the stub never reads it), or `firmware` for a test of a missing one."""
    args = ["--windows-helper", str(env.runner), "--windows-firmware", firmware or str(env.firmware)] if helper else []
    args += ["--input-version", "2"] + (extra or [])
    saved = {name: os.environ.get(name) for name in (knobs or {})}
    os.environ.update(knobs or {})
    try:
        host = Host(env.vmhost, bundle, display=True, input=True, args=args)
    finally:
        for name, value in saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value
    host.conn.handshake()
    return host


def read_state(bundle: str) -> dict | None:
    path = os.path.join(bundle, "install", "state.json")
    try:
        return json.loads(Path(path).read_text())
    except FileNotFoundError:
        return None


def stub_log(bundle: str, name: str) -> dict:
    return json.loads(Path(bundle, "logs", name).read_text())


def pid_dead(pid: int, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.05)
    return False


def com1_lines(bundle: str) -> list[str]:
    try:
        return Path(bundle, "logs", "com1.txt").read_text().splitlines()
    except FileNotFoundError:
        return []


def wait_com1(bundle: str, predicate, timeout: float = 8.0) -> list[str]:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        lines = com1_lines(bundle)
        if predicate(lines):
            return lines
        time.sleep(0.05)
    err = ""
    for name in ("stub-run.err", "stub-prepare.err"):
        try:
            err += f" [{name}: {Path(bundle, 'logs', name).read_text()[-600:]!r}]"
        except FileNotFoundError:
            pass
    raise Failure(f"timeout waiting for COM1 lines ({len(com1_lines(bundle))} lines): " + repr(com1_lines(bundle)[-3:]) + err)


# ---------------------------------------------------------------------------------------------------------------------
# the window (ODFT) and the input peer (ODIT v2)


class Window:
    """The frame transport peer: HELLO, ANNOUNCE with the memory, MODE and FRAME messages, torn-free reads of the slots."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        sock.settimeout(TIMEOUT)
        sock.sendall(dt.header(dt.KIND_HELLO))
        self.reader = dt.Reader(sock)
        head = self.reader.take(16)
        check(head[:4] == b"ODFT" and struct.unpack("<HHII", head[4:])[:2] == (dt.VERSION, dt.KIND_ANNOUNCE), "ANNOUNCE header")
        check(len(self.reader.fds) == 1, "ANNOUNCE carries one descriptor")
        fd = self.reader.fds[0]
        total, self.slot_count, screen, count, _ = struct.unpack("<QIIII", self.reader.take(24))
        self.header_map = mmap.mmap(fd, dt.GRANULE, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE, offset=0)
        self.data_map = mmap.mmap(fd, total - dt.GRANULE, mmap.MAP_SHARED, mmap.PROT_READ, offset=dt.GRANULE)
        os.close(fd)
        self.slot_size = struct.unpack_from("<I", self.header_map, 28)[0]
        self.modes: list[dict] = []
        self.frames: list[dict] = []
        kind, payload = self.reader.message()
        check(kind == dt.KIND_MODE, "MODE follows ANNOUNCE")
        self._mode(payload)

    def _mode(self, payload: bytes) -> None:
        count, flags, width, height, stride, fmt, screen = struct.unpack("<QIIIIII", payload)
        self.modes.append({"count": count, "active": bool(flags & 1), "width": width, "height": height, "stride": stride})

    def next_frame(self, timeout: float = 10.0) -> dict:
        """The next FRAME, with the pixels read under the seqlock; MODE messages on the way are recorded."""
        deadline = time.monotonic() + timeout
        while True:
            self.sock.settimeout(max(0.1, deadline - time.monotonic()))
            try:
                kind, payload = self.reader.message()
            except (socket.timeout, TimeoutError):
                raise Failure("no FRAME within the time") from None
            if kind == dt.KIND_MODE:
                self._mode(payload)
                continue
            if kind != dt.KIND_FRAME:
                continue
            generation, mode_count, slot, screen = struct.unpack("<QQII", payload)
            got_mode, width, height, stride, fmt, pixels = dt.read_slot_seqlock(self.header_map, self.data_map, slot, self.slot_size, generation)
            check(got_mode == mode_count, "descriptor mode count equals FRAME mode count")
            result = {"generation": generation, "epoch": mode_count, "width": width, "height": height, "pixels": pixels}
            self.frames.append(result)
            return result

    def drain_modes(self, seconds: float = 0.3) -> None:
        """Reads whatever is queued (MODE/FRAME) for a moment."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            ready, _, _ = select.select([self.sock], [], [], 0.05)
            if ready:
                try:
                    self.next_frame(1.0)
                except Failure:
                    pass


def uniform_seed(frame_: dict) -> int:
    """The stub fills a frame with one pixel `[seed, 0x40, 0x80, 0xFF]`; returns the seed after checking the whole frame."""
    pixels = frame_["pixels"]
    seed = pixels[0]
    expected = bytes([seed, 0x40, 0x80, 0xFF]) * (frame_["width"] * frame_["height"])
    check(pixels == expected, f"the frame {frame_['width']}x{frame_['height']} is not one uniform pattern (a torn or wrong frame)")
    return seed


# ---------------------------------------------------------------------------------------------------------------------
# the interactive install fixture (`firmware/uefi/tests/apps/install-fixture`), the guest of the real runner

FIXTURE_BARS = ((255, 255, 255), (255, 255, 0), (0, 255, 255), (0, 255, 0), (255, 0, 255), (255, 0, 0), (0, 0, 255), (0, 0, 0))
FIXTURE_BACKGROUND = (0x12, 0x1C, 0x2E)
FIXTURE_SIZE = (1024, 768)
KEY_ENTER = 0x28
GUEST_BOOT_SECONDS = 600.0


def pixel_at(frame_: dict, x: int, y: int) -> tuple[int, int, int]:
    """(red, green, blue) of a pixel of a frame (the window's pixels are B, G, R, X)."""
    offset = (y * frame_["width"] + x) * 4
    blue, green, red = frame_["pixels"][offset:offset + 3]
    return red, green, blue


def is_fixture_frame(frame_: dict) -> bool:
    """The frame `draw_frame` of the fixture paints: bars, swatches, a box; nothing is checked that depends on a key."""
    if (frame_["width"], frame_["height"]) != FIXTURE_SIZE:
        return False
    return (all(pixel_at(frame_, index * 128 + 64, 100) == FIXTURE_BARS[index] for index in range(8))
            and pixel_at(frame_, 5, 700) == FIXTURE_BACKGROUND and pixel_at(frame_, 512, 672) == (255, 255, 255))


def key_square(frame_: dict, index: int) -> bool:
    """The nth key the fixture read has painted a white 16 x 16 square (20 pixels apart, wrapping)."""
    x = (index * 20) % (FIXTURE_SIZE[0] - 20)
    return pixel_at(frame_, x + 8, FIXTURE_SIZE[1] // 4 * 3 + 16) == (255, 255, 255)


def wait_frame(window: "Window", predicate, what: str, timeout: float) -> dict:
    """Frames of the window until `predicate` holds (the guest boots in minutes under the real runner)."""
    deadline = time.monotonic() + timeout
    seen = 0
    while time.monotonic() < deadline:
        try:
            frame_ = window.next_frame(max(1.0, min(30.0, deadline - time.monotonic())))
        except Failure:
            continue
        seen += 1
        if predicate(frame_):
            return frame_
    raise Failure(f"no frame with {what} within {timeout:.0f} s ({seen} frames, the last modes: {window.modes[-2:]})")


def use_setup_nvram(env: "Env", bundle: str) -> None:
    """The fixture's EFI applications are unsigned: the platform boots them in Setup mode (as `windows_install_route_smoke.py` does).
    Done between PREPARE_INSTALL and START, only against the real runner."""
    if env.setup_nvram is None:
        path = env.tmp / "setup.nvram"
        done = subprocess.run([str(env.runner), "prepare-secure-boot-nvram", "setup", "--out", str(path)], capture_output=True, text=True)
        check(done.returncode == 0, f"prepare-secure-boot-nvram: {done.stderr[-300:]}")
        env.setup_nvram = path
    target = Path(bundle, "firmware", "nvram.bin")
    temporary = target.with_name("nvram.setup")
    temporary.write_bytes(env.setup_nvram.read_bytes())
    temporary.chmod(0o600)
    os.replace(temporary, target)


def typed_keys(com1: bytes) -> str:
    """The characters the fixture read (`OD8 key <scan> <char>` lines of COM1; a key without a character is `<scan>`)."""
    text = ""
    for line in com1.decode("latin-1").splitlines():
        parts = line.strip().split(" ")
        if len(parts) == 4 and parts[:2] == ["OD8", "key"]:
            scan, char = int(parts[2], 16), int(parts[3], 16)
            text += chr(char) if char else f"<{scan:02x}>"
    return text


class InputPeer:
    """ODIT v2 over fd 4."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        self.buffer = b""

    def send(self, *messages: bytes) -> None:
        self.sock.sendall(b"".join(messages))

    def hello(self) -> None:
        self.send(base_input.odit(base_input.K_HELLO, version=2))

    def read_message(self, timeout: float = 5.0) -> tuple[int, bytes] | None:
        deadline = time.monotonic() + timeout
        while True:
            if len(self.buffer) >= 16:
                version, kind, reserved, length = struct.unpack_from("<HHII", self.buffer, 4)
                if len(self.buffer) >= 16 + length:
                    body = self.buffer[16:16 + length]
                    self.buffer = self.buffer[16 + length:]
                    return kind, body
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return None
            ready, _, _ = select.select([self.sock], [], [], remaining)
            if not ready:
                return None
            data = self.sock.recv(4096)
            if not data:
                raise Failure("the input channel was closed")
            self.buffer += data

    def accept_flags(self, timeout: float = 5.0) -> int:
        item = self.read_message(timeout)
        check(item is not None and item[0] == base_input.K_ACCEPT, f"ACCEPT expected, got {item and item[0]}")
        flags, reserved = struct.unpack("<II", item[1])
        check(reserved == 0, "ACCEPT reserved")
        return flags

    def focus(self, gained: bool) -> bytes:
        return base_input.odit(base_input.K_FOCUS, struct.pack("<II", 1 if gained else 0, 0), version=2)

    def key(self, usage: int, down: bool) -> bytes:
        return base_input.odit(base_input.K_USAGE, struct.pack("<HHI", USAGE_PAGE_KEYBOARD, usage, 1 if down else 0), version=2)

    def button(self, button: int, down: bool) -> bytes:
        return base_input.odit(base_input.K_USAGE, struct.pack("<HHI", USAGE_PAGE_BUTTON, button, 1 if down else 0), version=2)

    def motion(self, epoch: int, x: int, y: int) -> bytes:
        return base_input.odit(base_input.K_MOTION, struct.pack("<QiiHHIQ", epoch, 0, 0, x, y, 1, 0), version=2)


def input_lines(bundle: str) -> list[str]:
    return [line for line in com1_lines(bundle) if line.startswith("OD8 stub input kind=")]


# ---------------------------------------------------------------------------------------------------------------------
# scenarios


def scenario_manual(env: Env) -> None:
    bundle = env.bundle()
    host = start_host(env, bundle, knobs={"OD_STUB_PREPARE_MS": "2400"})
    conn = host.conn
    peer = InputPeer(host.input)
    try:
        # ODIT HELLO before CONFIGURE: the ACCEPT waits for the profile (GUEST_DELIVERY follows it).
        peer.hello()
        check(peer.read_message(0.5) is None, "ACCEPT arrived before CONFIGURE")
        snapshot = configure(conn, env)[0]
        check(snapshot["phase"] == PHASE_NONE and snapshot["attempt"] == 0, f"snapshot of a fresh bundle: {snapshot}")
        # A START of a fresh bundle with a medium: not prepared.
        prepare_disk(conn, env)
        expect_error(conn, v2.START, INSTALL_NOT_PREPARED, aux0=0)
        # PREPARE_INSTALL without the medium: invalid_resource with the role.
        expect_error(conn, PREPARE_INSTALL, INVALID_RESOURCE, prepare_payload(), aux0=BOOT_MEDIA)
        attach_iso(conn, env)
        # Fields: bad flags bit, edition other than 0, only one of the pair of lengths.
        expect_error(conn, PREPARE_INSTALL, INVALID_ARGUMENT, prepare_payload(flags=5), aux0=0)
        expect_error(conn, PREPARE_INSTALL, INVALID_ARGUMENT, prepare_payload(edition=1), aux0=2)

        rid = send_request(conn, PREPARE_INSTALL, prepare_payload())
        if env.stub:
            # In flight: QUERY is answered, STOP and START are `operation_in_progress`. (The preparation of the real runner on the fixture
            # medium may end before the second request arrives: a race, so only the stub, which is slow on purpose, is asked.)
            events, (kind, body) = request(conn, v2.QUERY)
            check(kind == STATE, "QUERY while PREPARE_INSTALL is in flight")
            expect_error(conn, v2.STOP, OPERATION_IN_PROGRESS)
            expect_error(conn, v2.START, OPERATION_IN_PROGRESS)
        events, (kind, body) = read_until_terminal(conn, rid, 30)
        check(kind == ACK, f"ACK of PREPARE_INSTALL, got {kind}: {parse_error(body) if kind == ERROR else ''}")
        progress = [parse_progress(p) for k, p in events if k == PROGRESS]
        check(progress and all(p["request_kind"] == PREPARE_INSTALL for p in progress), "PROGRESS of request kind 14")
        done = [p["completed"] for p in progress]
        # completed/total count the bytes of the CURRENT step: they grow inside the conversion and restart at the next step.
        if env.stub:
            check(len(set(done)) >= 4 and done[:4] == sorted(done[:4]) and done[3] > done[0], f"PROGRESS grows: {done}")
        else:
            # The fixture medium is tiny (steps 2 and 3 of the real runner print a few lines at most): something was counted.
            check(len(done) >= 1 and done[-1] > 0, f"PROGRESS of the real runner: {done}")
        steps = [p for p in phases(events)]
        check([s["phase"] for s in steps][-1] == PHASE_PREPARED, f"INSTALL_PHASE prepared is the last event: {steps}")
        check({s["step"] for s in steps if s["phase"] == PHASE_PREPARING} >= {1, 2, 3, 6}, f"INSTALL_PHASE steps: {steps}")
        check(all(s["flags"] & FLAG_MANUAL for s in steps), "manual flag in INSTALL_PHASE")
        state = read_state(bundle)
        check(state and state["phase"] == "prepared" and state["mode"] == "manual" and state["attempt"] == 1, f"state.json: {state}")
        if env.stub:
            fds = stub_log(bundle, "stub-prepare.json")["fds"]
            check(fds == [3, 4], f"prepare inherits exactly the ISO (3) and the lock (4): {fds}")
            prepare_input = stub_log(bundle, "stub-prepare-input.json")
            check(prepare_input["password_bytes"] == 0 and prepare_input["user"] is None, "no account in the manual variant V0/V1")
        flags = peer.accept_flags()
        check(flags == 1, f"ACCEPT of a manual installation carries GUEST_DELIVERY = 1, got {flags}")
        # A second PREPARE_INSTALL on a prepared installation is a new attempt.
        events, ack = expect_ack(conn, PREPARE_INSTALL, prepare_payload())
        steps = phases(events)
        check(steps and steps[-1]["phase"] == PHASE_PREPARED and steps[-1]["attempt"] == 2, f"second attempt: {steps[-1:]}")

        # START: INSTALL_PHASE(installing) before the ACK, then the machine runs.
        if not env.stub:
            use_setup_nvram(env, bundle)  # the fixture's applications are unsigned
        events, ack = expect_ack(conn, v2.START, timeout=60)
        kinds = [k for k, _ in events]
        check(kinds == [INSTALL_PHASE, STATE_CHANGED], f"START events (INSTALL_PHASE, then STATE_CHANGED): {kinds}")
        started = parse_phase(events[0][1])
        check(started["phase"] == PHASE_INSTALLING and started["attempt"] == 2 and started["flags"] & FLAG_MANUAL, f"phase at START: {started}")
        check(struct.unpack("<III", events[1][1]) == (1, 2, REASON_USER), "STATE_CHANGED stopped -> running")
        # Operations that profile 128 refuses.
        expect_error(conn, v2.PAUSE, UNSUPPORTED, struct.pack("<II", 1, 0))
        expect_error(conn, v2.SHUTDOWN, UNSUPPORTED_NO_AGENT, struct.pack("<Q", 0))
        expect_error(conn, PREPARE_INSTALL, INVALID_STATE, prepare_payload())
        expect_error(conn, FINISH_INSTALL, INVALID_STATE)
        if env.stub:
            fds = stub_log(bundle, "stub-run.json")["fds"]
            check(fds == [4, 6, 7], f"run inherits the lock (4), the input pipe (6) and the frame memory (7): {fds}")
            run_pid = stub_log(bundle, "stub-run.json")["pid"]

            window = Window(host.display)
            first = window.next_frame()
            check(first["epoch"] == 1 and (first["width"], first["height"]) == (640, 480), f"first frame: {first['epoch']} {first['width']}x{first['height']}")
            check(window.modes[0]["count"] in (0, 1), f"first MODE: {window.modes[0]}")
            seed = uniform_seed(first)
            # Input: focus, a pointer position of the published epoch, a key press and release, a button.
            peer.send(peer.focus(True), peer.motion(first["epoch"], 16_000, 9_000), peer.key(KEY_A, True), peer.key(KEY_A, False),
                      peer.button(1, True), peer.button(1, False))
            lines = wait_com1(bundle, lambda l: len([x for x in l if x.startswith("OD8 stub input kind=")]) >= 5)
            echoed = [line for line in lines if line.startswith("OD8 stub input kind=")]
            check("kind=2 flags=1 epoch=1 page=0 usage=0 value=0 abs=16000,9000" in echoed[0], f"motion record: {echoed[0]}")
            check("kind=1 flags=0 epoch=0 page=7 usage=4 value=1" in echoed[1] and "kind=1 flags=0 epoch=0 page=7 usage=4 value=0" in echoed[2], f"key records: {echoed[1:3]}")
            check("kind=3 flags=0 epoch=1 page=9 usage=1 value=1" in echoed[3], f"button DOWN carries the epoch of the position: {echoed[3]}")
            check("kind=3 flags=0 epoch=0 page=9 usage=1 value=0" in echoed[4], f"button UP: {echoed[4]}")
            # A new frame follows the input (the stub changes its picture after every record).
            changed = window.next_frame()
            while uniform_seed(changed) == seed and changed["epoch"] == 1:
                changed = window.next_frame()
            check(changed["epoch"] == 1, "the epoch of the executor is the epoch of ODFT")

            # A mode change mid-run: F2 switches to 800x600, epoch 2; the MODE grows, the frame has the new size.
            peer.send(peer.key(KEY_F2, True), peer.key(KEY_F2, False))
            after = window.next_frame()
            while after["epoch"] != 2:
                after = window.next_frame()
            check((after["width"], after["height"]) == (800, 600), f"frame after the mode change: {after['width']}x{after['height']}")
            counts = [m["count"] for m in window.modes]
            check(counts == sorted(counts) and len(set(counts)) == len(counts) and counts[-1] == 2, f"MODE counts strictly grow: {counts}")
            uniform_seed(after)
            # The pointer of the NEW epoch works and is echoed with that epoch; one of the old epoch is reset (stale), never delivered with it.
            peer.send(peer.motion(2, 100, 200), peer.button(1, True), peer.button(1, False))
            lines = wait_com1(bundle, lambda l: any("epoch=2 page=0 usage=0" in x for x in l) and any("kind=3 flags=0 epoch=2" in x for x in l))
            check(any("kind=2 flags=1 epoch=2 page=0 usage=0 value=0 abs=100,200" in x for x in lines), "motion of epoch 2 reaches the executor")
        else:
            # The real runner and the interactive fixture: the first end-to-end proof of the whole chain "input event of the client -> VMHost ->
            # input pipe -> runner -> xHCI -> guest (ConIn) -> frame in the shared memory -> VMHost -> window".
            window = Window(host.display)
            frame_ = wait_frame(window, is_fixture_frame, "the frame of the fixture", GUEST_BOOT_SECONDS)
            check(window.modes[-1]["active"] and (window.modes[-1]["width"], window.modes[-1]["height"]) == FIXTURE_SIZE, f"MODE of the fixture: {window.modes[-1]}")
            check(not key_square(frame_, 0), "no key was read yet")
            peer.send(peer.focus(True))
            peer.send(peer.key(KEY_A, True), peer.key(KEY_A, False))
            wait_frame(window, lambda f: key_square(f, 0), "the square of the first key", 120)
            peer.send(peer.key(0x05, True), peer.key(0x05, False))  # b
            wait_frame(window, lambda f: key_square(f, 1), "the square of the second key", 120)

        stop_started = time.monotonic()
        events, ack = expect_ack(conn, v2.STOP, timeout=15)
        stop_seconds = time.monotonic() - stop_started
        check(stop_seconds < 5.0, f"STOP took {stop_seconds:.1f} s")
        check([k for k, _ in events] == [STATE_CHANGED], f"STOP of a manual installation sends no INSTALL_PHASE: {[k for k, _ in events]}")
        check(struct.unpack("<III", events[0][1]) == (2, 1, REASON_USER), "STATE_CHANGED running -> stopped")
        state = read_state(bundle)
        check(state["phase"] == "installing", f"a manual installation stays `installing` after STOP: {state['phase']}")
        if env.stub:
            check(pid_dead(run_pid, 3), "the executor is gone after STOP (no orphan)")
        else:
            report = json.loads(Path(bundle, "logs", "runner-report.json").read_text())
            check(report["host_stop"] is True and report["host_stop_reason"] == "sigterm", f"the executor stopped on SIGTERM: {report.get('host_stop_reason')}")
            check(report["input"]["accepted"] >= 4, f"the executor accepted the keys of the client: {report['input']}")
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # --- a NEW process resumes the installation, finishes it, runs the installed system ---
    # The executor stops reading after its first record for 1.5 s: the pipe (a few tens of KiB at most) fills, the host meets EAGAIN.
    host = start_host(env, bundle, knobs={"OD_STUB_INPUT_PAUSE_AFTER": "1", "OD_STUB_INPUT_PAUSE_MS": "1500"})
    conn = host.conn
    peer = InputPeer(host.input)
    try:
        snapshot = configure(conn, env)[0]
        check(snapshot["phase"] == PHASE_INSTALLING and snapshot["flags"] & FLAG_MANUAL and snapshot["attempt"] == 2, f"snapshot: {snapshot}")
        expect_error(conn, FINISH_INSTALL, INSTALL_INCOMPLETE, aux0=1)  # the target holds no installation yet
        events, ack = expect_ack(conn, v2.START)
        check(phases(events)[0]["phase"] == PHASE_INSTALLING, "START resumes the installation")
        if env.stub:
            window = Window(host.display)
            window.next_frame()
            # The EAGAIN path: the stub stops reading for a while after the first record; the burst fills the pipe and the host repeats.
            peer.hello()
            peer.accept_flags()
            peer.send(peer.focus(True))
            usage_ids = [0x04 + (i // 2) % 20 for i in range(BURST)]
            burst = b"".join(peer.key(usage, i % 2 == 0) for i, usage in enumerate(usage_ids))
            before = len(input_lines(bundle))  # the records of the earlier run and of the focus message stay in the log
            sent_at = time.monotonic()
            peer.send(burst)
            try:
                lines = wait_com1(bundle, lambda l: len(input_lines(bundle)) >= before + BURST, timeout=40)
            except Failure as stalled:
                raise Failure(f"{stalled}; VMHost stderr: {host.stderr_text()[-800:]!r}") from None
            records = input_lines(bundle)
            got = [(int(x.split("usage=")[1].split()[0]), int(x.split("value=")[1].split()[0])) for x in records[before:before + BURST]]
            expected = [(usage, 1 if i % 2 == 0 else 0) for i, usage in enumerate(usage_ids)]
            check(got == expected, f"{BURST} records arrive in order without loss")
            check(time.monotonic() - sent_at >= 1.2, "the burst waited for the paused executor (the pipe was full: EAGAIN path)")
            # F9: the "setup" writes the marker; F10: the guest shuts down.
            peer.send(peer.key(KEY_F9, True), peer.key(KEY_F9, False), peer.key(KEY_F10, True), peer.key(KEY_F10, False))
            events = []
            before, payload = wait_unsolicited(conn, v2.STATE_CHANGED) if False else ([], b"")
            kind, payload = read_unsolicited(conn, 10)
            check(kind == STATE_CHANGED, f"the end of the machine is STATE_CHANGED, got kind {kind}")
            from_state, to_state, reason = struct.unpack("<III", payload)
            check((from_state, to_state, reason) == (2, 1, REASON_GUEST_SHUTDOWN), f"running -> stopped (guest_shutdown): {(from_state, to_state, reason)}")
            check(read_state(bundle)["phase"] == "installing", "the phase stays `installing` after a guest Shutdown of a manual installation")
        else:
            # The real runner: the keys of the user start the "installation" of the fixture and its guest powers off.
            window = Window(host.display)
            wait_frame(window, is_fixture_frame, "the frame of the fixture", GUEST_BOOT_SECONDS)
            peer.hello()
            peer.accept_flags()
            peer.send(peer.focus(True))
            for index, usage in enumerate((0x06, 0x07)):  # c, d
                peer.send(peer.key(usage, True), peer.key(usage, False))
                wait_frame(window, lambda f, n=index: key_square(f, n), f"the square of key {index}", 120)
            peer.send(peer.key(KEY_ENTER, True), peer.key(KEY_ENTER, False))
            kind, payload = read_unsolicited(conn, 600)
            check(kind == STATE_CHANGED, f"the end of the machine is STATE_CHANGED, got kind {kind}")
            check(struct.unpack("<III", payload) == (2, 1, REASON_GUEST_SHUTDOWN), f"running -> stopped (guest_shutdown): {struct.unpack('<III', payload)}")
            check(read_state(bundle)["phase"] == "installing", "the phase stays `installing` after a guest Shutdown of a manual installation")
            check(typed_keys(Path(bundle, "logs", "com1.txt").read_bytes()) == "cd\r", "the guest read exactly the keys that were sent")
            # The fixture's system has a GPT, an ESP and FAT but no `bootmgfw.efi`: FINISH_INSTALL is `install_incomplete` (check 4), nothing changes.
            before = Path(bundle, "install", "state.json").read_bytes()
            expect_error(conn, FINISH_INSTALL, INSTALL_INCOMPLETE, aux0=4, timeout=120)
            check(Path(bundle, "install", "state.json").read_bytes() == before and Path(bundle, "install", "media.raw").exists(), "a refused FINISH_INSTALL changed something")
            # A new preparation of the installing machine needs the confirmation of the user (`discard_target`).
            attach_iso(conn, env)
            expect_error(conn, PREPARE_INSTALL, INSTALL_EXISTS, prepare_payload(flags=1), aux0=PHASE_INSTALLING)
            events, ack = expect_ack(conn, PREPARE_INSTALL, prepare_payload(flags=3), timeout=120)
            check(phases(events)[-1]["phase"] == PHASE_PREPARED and phases(events)[-1]["attempt"] == 3, f"attempt 3 after the confirmation: {phases(events)[-1:]}")
            check(read_state(bundle)["phase"] == "prepared", "the state is prepared again")
            expect_ack(conn, v2.STOP)
            v2_exit(host, 0)
            return
        # FINISH_INSTALL: INSTALL_PHASE(completed) before the ACK; then `install_exists`.
        events, ack = expect_ack(conn, FINISH_INSTALL)
        steps = phases(events)
        check(len(events) == 1 and steps and steps[0]["phase"] == PHASE_COMPLETED and steps[0]["flags"] & FLAG_MANUAL and not steps[0]["flags"] & FLAG_TEST_SOURCE,
              f"FINISH_INSTALL events: {steps}")
        check(read_state(bundle)["phase"] == "completed", "state.json is completed")
        expect_error(conn, FINISH_INSTALL, INSTALL_EXISTS, aux0=4)
        attach_iso(conn, env)  # the new process holds no medium yet: the refusal of a completed installation comes from the executor
        expect_error(conn, PREPARE_INSTALL, INSTALL_EXISTS, prepare_payload(), aux0=4)
        # START runs the installed system: `install/` is cleared by the child, there is no phase event.
        events, ack = expect_ack(conn, v2.START)
        check([k for k, _ in events] == [STATE_CHANGED], f"START of the installed system: {[k for k, _ in events]}")
        check(not os.path.exists(os.path.join(bundle, "install", "state.json")) or read_state(bundle) is None, "install/ is cleared")
        expect_ack(conn, v2.STOP, timeout=15)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # --- a bundle without a medium and without a state: the installed system ---
    bundle2 = env.bundle()
    host = start_host(env, bundle2)
    try:
        configure(conn := host.conn, env, boot_media=0)
        prepare_disk(conn, env)
        events, ack = expect_ack(conn, v2.START)
        check([k for k, _ in events] == [STATE_CHANGED], "START without a medium: the installed system")
        expect_ack(conn, v2.STOP, timeout=15)
        v2_exit(host, 0)
    finally:
        host.cleanup()


def v2_exit(host: Host, status: int) -> None:
    got = host.wait()
    check(got == status, f"VMHost exit status {got}, expected {status}: {host.stderr_text().strip()[-400:]}")


def scenario_unattended(env: Env) -> None:
    password = b"Zx9-secret-pw"
    # The fixture's guest cannot write the marker file of the payload disk (its FAT is read-only to the firmware), so against the real runner only
    # the COM1 source (the test opt-in) completes an installation; the payload source is the stub's.
    for com1 in (True, False) if env.stub else (True,):
        bundle = env.bundle()
        host = start_host(env, bundle, extra=["--windows-install-test-com1-completion"] if com1 else [],
                          knobs={"OD_STUB_PREPARE_MS": "300", "OD_STUB_UNATTENDED_MS": "1000"})
        conn = host.conn
        try:
            peer = InputPeer(host.input)
            peer.hello()
            check(configure(conn, env)[0]["phase"] == PHASE_NONE, "fresh bundle")
            prepare_disk(conn, env)
            attach_iso(conn, env)
            events, ack = expect_ack(conn, PREPARE_INSTALL, prepare_payload(flags=0, user=b"od8", password=password), timeout=30)
            check(peer.accept_flags() == 1, "ACCEPT carries GUEST_DELIVERY = 1 in every mode (an unattended run discards the records)")
            check(phases(events)[-1]["phase"] == PHASE_PREPARED and not phases(events)[-1]["flags"] & FLAG_MANUAL, "unattended prepared")
            if env.stub:
                fds = stub_log(bundle, "stub-prepare.json")["fds"]
                check(fds == [3, 4, 5], f"prepare of an account inherits the ISO, the lock and the password pipe: {fds}")
                argv = stub_log(bundle, "stub-prepare.json")["argv"]
                check(password.decode() not in " ".join(argv), "the password is not in argv")
                prepare_input = stub_log(bundle, "stub-prepare-input.json")
                check(prepare_input["password_bytes"] == len(password) and prepare_input["user"] == "od8", f"the child read the password: {prepare_input}")
            check(password.decode() not in host.stderr_text(), "the password is not in the VMHost log")
            state = read_state(bundle)
            check(state["phase"] == "prepared" and state["mode"] == "unattended" and "password" not in json.dumps(state), f"state.json: {state}")
            if not env.stub:
                use_setup_nvram(env, bundle)  # the fixture's applications are unsigned
            events, ack = expect_ack(conn, v2.START, timeout=60)
            check([k for k, _ in events] == [INSTALL_PHASE, STATE_CHANGED] and parse_phase(events[0][1])["phase"] == PHASE_INSTALLING, "START of an unattended installation")
            if env.stub:
                run_log = stub_log(bundle, "stub-run.json")
                run_argv = run_log["argv"]
                check("--input-fd" not in run_argv and "--frame-shm-fd" not in run_argv and run_log["fds"] == [4],
                      f"unattended run has no input channel and no frame memory (only the lock, 4): {run_log}")
                check("--parallel" not in run_argv, "no mode flag: the execution mode is the executor's (plan) decision")
            # The records of ODIT that reach an unattended run are taken and thrown away (GUEST_DELIVERY = 1): the VMHost neither blocks nor dies.
            peer.send(peer.focus(True), peer.key(KEY_A, True), peer.key(KEY_A, False))
            time.sleep(0.5)
            events, (kind, body) = request(conn, v2.QUERY)
            check(kind == STATE and struct.unpack("<III", body)[0] == 2, "an unattended run still runs after input records")
            if env.stub:
                check(run_argv[run_argv.index("--reset-restarts") + 1] == "32", "the restart limit is passed to an installation")
                check("--fast-storage" in run_argv, "an installation run writes its prepared medium and the target")
                check(("--completion-source" in run_argv) == com1, f"--completion-source only with the test flag: {run_argv}")
                if com1:
                    check(run_argv[run_argv.index("--completion-source") + 1] == "com1", "completion source com1")
            # The end: INSTALL_PHASE(completed) first, then STATE_CHANGED(running -> stopped, guest_shutdown); the process stays.
            kind, payload = read_unsolicited(conn, 15 if env.stub else GUEST_BOOT_SECONDS)
            check(kind == INSTALL_PHASE, f"INSTALL_PHASE(completed) precedes STATE_CHANGED, got kind {kind}")
            done = parse_phase(payload)
            check(done["phase"] == PHASE_COMPLETED and bool(done["flags"] & FLAG_TEST_SOURCE) == com1, f"completed phase: {done}")
            kind, payload = read_unsolicited(conn, 5)
            check(kind == STATE_CHANGED and struct.unpack("<III", payload) == (2, 1, REASON_GUEST_SHUTDOWN), "STATE_CHANGED guest_shutdown")
            events, (kind, body) = request(conn, v2.QUERY)
            check(kind == STATE and struct.unpack("<III", body)[0] == 1, "VMHost stays alive in `stopped`")
            # The installed system starts again from the same process; `completed` + START clears install/.
            events, ack = expect_ack(conn, v2.START, timeout=60)
            check([k for k, _ in events] == [STATE_CHANGED], "START after completion")
            if env.stub:
                installed_argv = stub_log(bundle, "stub-run.json")["argv"]
                check("--fast-storage" not in installed_argv, f"the installed system gets no fast-storage flag: {installed_argv}")
                expect_ack(conn, v2.STOP, timeout=15)
                v2_exit(host, 0)
            else:
                # The installed system of the fixture (`hello.efi`) prints its line and powers off by itself.
                kind, payload = read_unsolicited(conn, GUEST_BOOT_SECONDS)
                check(kind == STATE_CHANGED and struct.unpack("<III", payload) == (2, 1, REASON_GUEST_SHUTDOWN), f"the installed system ended: kind {kind}")
                check(b"OD-UEFI hello 0.1.0" in Path(bundle, "logs", "com1.txt").read_bytes(), "the installed system printed its line on COM1")
                check(read_state(bundle) is None and not os.path.exists(os.path.join(bundle, "install", "media.raw")), "install/ was cleared by the run of the installed system")
                host.sock.close()
                v2_exit(host, 0)
        finally:
            host.cleanup()

    # The file says `installing` of an unattended installation, and no child of this VMHost runs: the owner is dead (`failed`).
    bundle = env.bundle()
    Path(bundle, "install").mkdir()
    Path(bundle, "disks", "system.raw").write_bytes(b"")
    Path(bundle, "install", "state.json").write_text(json.dumps({
        "schema_version": 2, "mode": "unattended", "phase": "installing", "attempt": 3, "restarts": 0, "nonce": "ab" * 16,
        "edition": {"index": 1, "name": "Windows 11 Pro"}, "updated_at": 1_700_000_000,
        "iso": {"size_bytes": 1 << 20, "sha256": "cd" * 32}}))
    host = start_host(env, bundle)
    conn = host.conn
    try:
        snapshot = configure(conn, env)[0]
        check(snapshot["phase"] == PHASE_FAILED and snapshot["reason"] == REASON_RUNNER_EXITED and snapshot["attempt"] == 3, f"dead owner reads as failed/runner_exited: {snapshot}")
        expect_error(conn, v2.START, INSTALL_NOT_PREPARED, aux0=PHASE_INSTALLING)
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()


def scenario_refusals(env: Env) -> None:
    # A VMHost without the helper does not offer the profile.
    bundle = env.bundle()
    host = Host(env.vmhost, bundle, display=True, input=True, args=["--windows-helper", str(env.tmp / "missing" / HELPER_NAME)])
    try:
        host.conn.handshake()
        expect_error(host.conn, v2.CONFIGURE, UNSUPPORTED, configure_payload(profile=PROFILE, memory=4096, vcpu=2, boot=1, disks=[(1, 1, 1, b"system.raw")]), aux0=0)
        expect_error(host.conn, PREPARE_INSTALL, NOT_CONFIGURED, prepare_payload())
        expect_ack(host.conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # No firmware image for `run`: START is `io_error` with ENOENT, and no executor was started. Whatever the runner is.
    bundle = env.bundle()
    host = start_host(env, bundle, firmware=str(env.tmp / "missing" / "firmware.bin"))
    conn = host.conn
    try:
        configure(conn, env, boot_media=0)
        prepare_disk(conn, env)
        expect_error(conn, v2.START, IO_ERROR, aux0=2)
        check(not os.path.exists(os.path.join(bundle, "logs", "stub-run.json")), "the executor was not started")
        events, (kind, body) = request(conn, v2.QUERY)
        check(kind == STATE and struct.unpack("<III", body)[0] == 1, "stopped after the refused START")
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # A touched disk without a state: the child refuses (`install_exists`), nothing is changed.
    bundle = env.bundle()
    host = start_host(env, bundle)
    conn = host.conn
    try:
        configure(conn, env)
        prepare_disk(conn, env)
        attach_iso(conn, env)
        Path(bundle, "disks", "system.raw").write_bytes(b"\x01" * 8192)
        events, error = expect_error(conn, PREPARE_INSTALL, INSTALL_EXISTS, prepare_payload(), aux0=0)
        check(read_state(bundle) is None and not os.path.exists(os.path.join(bundle, "install", "media.raw")), "nothing was written")
        # The disk image of slot 0 must exist: after its removal START and PREPARE_INSTALL say so.
        Path(bundle, "disks", "system.raw").unlink()
        expect_error(conn, PREPARE_INSTALL, DISK_IMAGE_UNAVAILABLE, prepare_payload(), aux0=0)
        expect_error(conn, v2.START, DISK_IMAGE_UNAVAILABLE, aux0=0)
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # `discard_target`: a new preparation from `failed` and from `installing` needs the confirmation of the user on the wire.
    for old_phase, old_mode, aux in (("failed", "unattended", 5), ("installing", "manual", 3)):
        bundle = env.bundle()
        Path(bundle, "install").mkdir()
        disk = Path(bundle, "disks", "system.raw")
        with open(disk, "wb") as handle:
            handle.truncate(env.disk_bytes)
        disk.write_bytes(b"\x01" * 4096 + disk.read_bytes()[4096:])
        state = {"schema_version": 2, "mode": old_mode, "phase": old_phase, "attempt": 2, "restarts": 1, "updated_at": 1_700_000_000,
                 "iso": {"size_bytes": 1 << 20, "sha256": "cd" * 32}}
        if old_phase == "failed":
            state.update(nonce="ab" * 16, edition={"index": 1, "name": "Pro"}, failure={"code": "host_stop", "message": "stopped"})
        Path(bundle, "install", "state.json").write_text(json.dumps(state))
        host = start_host(env, bundle)
        conn = host.conn
        try:
            configure(conn, env)
            attach_iso(conn, env)
            account = dict(user=b"od8", password=b"pw-1") if old_mode == "unattended" else {}
            flags = 0 if old_mode == "unattended" else 1
            expect_error(conn, PREPARE_INSTALL, INSTALL_EXISTS, prepare_payload(flags=flags, **account), aux0=aux)
            check(read_state(bundle)["phase"] == old_phase and disk.read_bytes()[:4] == b"\x01\x01\x01\x01", "nothing was changed without the confirmation")
            events, ack = expect_ack(conn, PREPARE_INSTALL, prepare_payload(flags=flags | 2, **account), timeout=30)
            steps = phases(events)
            check(steps and steps[-1]["phase"] == PHASE_PREPARED and steps[-1]["attempt"] == 3, f"prepared again after the confirmation: {steps[-1:]}")
            if env.stub:
                check("--discard-target" in stub_log(bundle, "stub-prepare.json")["argv"], "the confirmation reaches the helper")
            check(disk.stat().st_size == env.disk_bytes and not any(disk.read_bytes()[:17408]), "the target was recreated empty with the same capacity")
            expect_ack(conn, v2.STOP)
            v2_exit(host, 0)
        finally:
            host.cleanup()

    # START without a state and with a medium: an untouched target is `install_not_prepared`; a touched one is the installed system.
    bundle = env.bundle()
    host = start_host(env, bundle)
    conn = host.conn
    try:
        configure(conn, env)
        prepare_disk(conn, env)
        expect_error(conn, v2.START, INSTALL_NOT_PREPARED, aux0=0)
        disk = Path(bundle, "disks", "system.raw")
        with open(disk, "r+b") as handle:
            handle.write(b"EFI PART")
        if env.stub:
            events, ack = expect_ack(conn, v2.START)
            check([k for k, _ in events] == [STATE_CHANGED], "a touched target with boot_media = 1 starts the installed system")
        else:
            # The real runner starts the installed system only with its NVRAM and TPM state (an installed system always has them): a bundle
            # with a touched disk and neither is refused by the executor, and VMHost reports it as `io_error` with the executor's words.
            events, error = expect_error(conn, v2.START, IO_ERROR)
            check("NVRAM" in error["detail"] and "installed system" in error["detail"], f"the executor's reason reaches the client: {error['detail']}")
            check(events == [], f"no event before the refusal: {[k for k, _ in events]}")
            state, = struct.unpack_from("<I", request(conn, v2.QUERY)[1][1])
            check(state == 1, f"the machine stays stopped after the refusal: state {state}")
        expect_ack(conn, v2.STOP, timeout=15)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # A start that fails leaves the phase `prepared` and answers io_error (no INSTALL_PHASE): the helper is gone before START.
    bundle = env.bundle()
    helper = env.tmp / ("helper-" + uuid.uuid4().hex[:6])
    shutil.copy2(env.runner, helper)
    saved_runner, env.runner = env.runner, helper
    host = start_host(env, bundle)
    env.runner = saved_runner
    conn = host.conn
    try:
        configure(conn, env)
        prepare_disk(conn, env)
        attach_iso(conn, env)
        expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
        helper.unlink()
        rid = send_request(conn, v2.START)
        events, (kind, body) = read_until_terminal(conn, rid, 15)
        check(kind == ERROR and parse_error(body)["code"] == IO_ERROR, f"START with a missing helper is io_error: {kind}")
        check(not [k for k, _ in events if k == INSTALL_PHASE], "no INSTALL_PHASE after a failed start")
        check(read_state(bundle)["phase"] == "prepared", "the phase stays prepared")
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # media_invalid is mapped, and nothing stays.
    bundle = env.bundle()
    host = start_host(env, bundle, knobs={"OD_STUB_PREPARE_FAIL": "media_invalid"})
    conn = host.conn
    try:
        configure(conn, env)
        prepare_disk(conn, env)
        if env.stub:
            attach_iso(conn, env)
        else:
            # The real runner reads the medium: a file that is no ISO is `media_invalid`.
            junk = env.tmp / "not-an-iso.bin"
            junk.write_bytes(bytes(3 << 20))
            fd = os.open(junk, os.O_RDONLY)
            try:
                expect_ack(conn, v2.ATTACH, v2.attach_payload(BOOT_MEDIA, 0), [fd])
            finally:
                os.close(fd)
        expect_error(conn, PREPARE_INSTALL, MEDIA_INVALID, prepare_payload(), aux0=0)
        check(read_state(bundle) is None and not os.path.exists(os.path.join(bundle, "install", "media.raw")), "nothing stays after media_invalid")
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    if not env.stub:
        return
    # A child that cannot run (a build without the fixture feature, exit 4): START is refused, the state is still `stopped`.
    bundle = env.bundle()
    host = start_host(env, bundle, knobs={"OD_STUB_UNSUPPORTED": "1"})
    conn = host.conn
    try:
        configure(conn, env, boot_media=0)
        prepare_disk(conn, env)
        expect_error(conn, v2.START, UNSUPPORTED, aux0=0)
        events, (kind, body) = request(conn, v2.QUERY)
        check(kind == STATE and struct.unpack("<III", body)[0] == 1, "stopped after a refused START")
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()


def scenario_orphans(env: Env) -> None:
    if not env.stub:
        return
    # 1. The control connection drops during PREPARE_INSTALL: the child is ended (SIGTERM, 500 ms, SIGKILL), VMHost exits 5 (12.3: a request was in flight).
    bundle = env.bundle()
    host = start_host(env, bundle, knobs={"OD_STUB_PREPARE_MS": "60000"})
    conn = host.conn
    try:
        configure(conn, env)
        prepare_disk(conn, env)
        attach_iso(conn, env)
        send_request(conn, PREPARE_INSTALL, prepare_payload())
        deadline = time.monotonic() + 10
        while not os.path.exists(os.path.join(bundle, "logs", "stub-prepare.json")) and time.monotonic() < deadline:
            time.sleep(0.05)
        pid = stub_log(bundle, "stub-prepare.json")["pid"]
        host.sock.close()
        check(pid_dead(pid, 5), "the prepare child is gone after the control connection was dropped")
        v2_exit(host, 5)  # CONTROL_PROTOCOL_V2 12.3: the transport was lost with a request in flight
        check(read_state(bundle) is None, "an interrupted preparation leaves no state file")
    finally:
        host.cleanup()

    # 2. SIGKILL of VMHost with a running child: the watchdog ends the child.
    bundle = env.bundle()
    host = start_host(env, bundle, knobs={"OD_STUB_PREPARE_MS": "200"})
    conn = host.conn
    try:
        configure(conn, env)
        prepare_disk(conn, env)
        attach_iso(conn, env)
        expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
        expect_ack(conn, v2.START)
        pid = stub_log(bundle, "stub-run.json")["pid"]
        os.kill(pid, 0)
        os.kill(host.pid, signal.SIGKILL)
        os.waitpid(host.pid, 0)
        host.status = -9
        check(pid_dead(pid, 20), "the executor is gone after VMHost was killed (watchdog)")
    finally:
        host.cleanup()

    # 3. STOP of a child that ignores SIGTERM: SIGKILL after the grace.
    bundle = env.bundle()
    host = start_host(env, bundle, extra=["--windows-stop-grace-ms", "700"], knobs={"OD_STUB_IGNORE_SIGTERM": "1"})
    conn = host.conn
    try:
        configure(conn, env, boot_media=0)
        prepare_disk(conn, env)
        expect_ack(conn, v2.START)
        pid = stub_log(bundle, "stub-run.json")["pid"]
        began = time.monotonic()
        expect_ack(conn, v2.STOP, timeout=15)
        took = time.monotonic() - began
        check(0.6 <= took < 5.0, f"STOP waited for the grace and then killed: {took:.2f} s")
        check(pid_dead(pid, 2), "the executor is gone after SIGKILL")
        v2_exit(host, 0)
    finally:
        host.cleanup()

    # 4. REVIEW-vmhost A1: the connection drops while a machine runs: the executor gets SIGTERM and nothing else. Its soft stop takes 1.5 s
    #    (longer than the 0.5 s grace of `prepare`); it must finish (its report is written at the end), and VMHost exits 5 at once (transport lost in `running`).
    bundle = env.bundle()
    host = start_host(env, bundle, knobs={"OD_STUB_PREPARE_MS": "200", "OD_STUB_TERM_DELAY_MS": "1500"})
    conn = host.conn
    try:
        peer = InputPeer(host.input)
        peer.hello()
        configure(conn, env)
        prepare_disk(conn, env)
        attach_iso(conn, env)
        expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
        expect_ack(conn, v2.START)
        log = stub_log(bundle, "stub-run.json")
        check("--stop-on-parent-exit" in log["argv"] and "--stop-on-sigterm" in log["argv"], f"run arguments: {log['argv']}")
        check("--fast-storage" in log["argv"], f"a manual installation gets fast storage: {log['argv']}")
        check(log["argv"][log["argv"].index("--firmware") + 1] == str(env.firmware), f"the firmware image is named explicitly: {log['argv']}")
        pid = log["pid"]
        report = Path(bundle, "logs", "stub-run-report.json")
        check(not report.exists(), "no report before the drop")
        host.sock.close()
        v2_exit(host, 5)  # CONTROL_PROTOCOL_V2 12.3: transport lost in `running`
        # The old rule killed the executor 0.5 s after SIGTERM; its report exists only if the soft stop ran to its end.
        deadline = time.monotonic() + 6
        while not report.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        check(report.exists() and json.loads(report.read_text())["outcome"] == "sigterm", "the soft stop of the executor ran to its end (SIGTERM only, no SIGKILL)")
        check(pid_dead(pid, 5), "the executor is gone after its soft stop")
    finally:
        host.cleanup()


def scenario_odctl(env: Env) -> None:
    """`odctl reinstall`: the confirmation `--yes` is the `discard_target` bit; without it the exit is 2 and nothing is touched."""
    import subprocess
    if not env.stub:
        return
    odctl = Path(env.vmhost).parent / "odctl"
    if not odctl.exists():
        print("scenario odctl: skipped (no odctl next to VMHost)")
        return
    bin_dir = env.tmp / "odctl-bin"
    bin_dir.mkdir()
    for source, target in ((env.vmhost, "od-vmhost"), (odctl, "odctl"), (env.runner, HELPER_NAME)):
        shutil.copy2(source, bin_dir / target)
    def run(*args: str, expect: int):
        done = subprocess.run([str(bin_dir / "odctl"), *args], capture_output=True, text=True, timeout=120, stdin=subprocess.DEVNULL,
                              env={**os.environ, "OD_STUB_PREPARE_MS": "200"})
        check(done.returncode == expect, f"odctl {' '.join(args)}: exit {done.returncode}, expected {expect}\n{done.stdout}\n{done.stderr}")
        return done

    # A machine of a small disk (`create` needs 64 GiB): the bundle is written by hand, as `odctl create` would write it.
    import plistlib
    bundle = env.tmp / "odctl-library" / "Re.odvm"
    for sub in ("", "disks", "logs"):
        (bundle / sub).mkdir(mode=0o700, parents=True, exist_ok=True)
    (bundle / "lock").write_bytes(b"")
    (bundle / "disks" / "system.raw").write_bytes(b"")
    with open(bundle / "disks" / "system.raw", "r+b") as handle:
        handle.truncate(env.disk_bytes)
    (bundle / "config.plist").write_bytes(plistlib.dumps({
        "schema_version": 1, "identity": str(uuid.uuid4()), "name": "Re", "machine_profile": "windows-x64", "memory_mib": 4096, "vcpu_count": 2,
        "disks": [{"path": "disks/system.raw", "format": "raw", "writable": True}], "boot_media": b"placeholder", "display": {"screens": 1},
        "network": "none", "audio": False, "shared_folders": [], "clipboard_sync": False}))
    run("reinstall", str(bundle), "--iso", str(env.iso), expect=0)
    state = read_state(str(bundle))
    check(state and state["phase"] == "prepared" and state["attempt"] == 1, f"first preparation: {state}")
    # `prepared`: nothing to erase, no `--yes` needed.
    run("reinstall", str(bundle), "--iso", str(env.iso), expect=0)
    check(read_state(str(bundle))["attempt"] == 2, "a prepared installation is prepared again without --yes")
    # `installing` with a dead owner reads as `failed`: needs --yes.
    state = read_state(str(bundle))
    state["phase"] = "installing"
    Path(bundle, "install", "state.json").write_text(json.dumps(state))
    disk = Path(bundle, "disks", "system.raw")
    size = disk.stat().st_size
    with open(disk, "r+b") as handle:
        handle.write(b"EFI PART")
    run("reinstall", str(bundle), "--iso", str(env.iso), expect=2)
    check(read_state(str(bundle))["phase"] == "installing" and disk.read_bytes()[:8] == b"EFI PART", "nothing changed without --yes")
    run("reinstall", str(bundle), "--iso", str(env.iso), "--yes", expect=0)
    state = read_state(str(bundle))
    check(state["phase"] == "prepared" and state["attempt"] == 3, f"restarted: {state}")
    check(disk.stat().st_size == size and not any(disk.read_bytes()[:17408]), "the target was recreated empty with the same capacity")
    check("--discard-target" in stub_log(str(bundle), "stub-prepare.json")["argv"], "the confirmation reached the helper")


def trace(text: str) -> None:
    if os.environ.get("OD_SMOKE_TRACE"):
        print("trace:", text, file=sys.stderr, flush=True)


def scenario_review(env: Env) -> None:
    """REVIEW-vmhost A2 to A6, the finish check, frames from another process, and a failure between the steps of a new preparation."""
    if not env.stub:
        return

    def fresh(knobs: dict, boot_media: int = 1, state: dict | None = None, disk: bool = True, extra: list[str] | None = None):
        bundle = env.bundle()
        if state is not None:
            Path(bundle, "install").mkdir()
            Path(bundle, "install", "state.json").write_text(json.dumps(state))
        if disk:
            with open(Path(bundle, "disks", "system.raw"), "wb") as handle:
                handle.truncate(env.disk_bytes)
        host = start_host(env, bundle, knobs=knobs, extra=extra)
        return bundle, host, host.conn

    # A3 and A4/A5 first: the markers of an unattended `installing` prove a finished installation. A preparation with the confirmation
    # sends INSTALL_PHASE(completed) first, then `install_exists` with aux0 = 4; the file now says `completed`.
    old = {"schema_version": 2, "mode": "unattended", "phase": "installing", "attempt": 2, "restarts": 1, "nonce": "ab" * 16,
           "edition": {"index": 1, "name": "Pro"}}
    # The COM1 opt-in is on, but the markers of the payload proved the completion (`payload_marker`): no `test_source`.
    bundle, host, conn = fresh({"OD_STUB_MARKERS_COMPLETE": "1"}, state=old, extra=["--windows-install-test-com1-completion"])
    try:
        configure(conn, env)
        attach_iso(conn, env)
        events, error = expect_error(conn, PREPARE_INSTALL, INSTALL_EXISTS, prepare_payload(flags=2, user=b"od8", password=b"pw"), aux0=4)
        got = phases(events)
        check(got and got[-1]["phase"] == PHASE_COMPLETED and got[-1]["attempt"] == 2, f"INSTALL_PHASE(completed) precedes install_exists: {got}")
        check(not got[-1]["flags"] & FLAG_TEST_SOURCE, f"a payload_marker completion has no test_source even with the COM1 opt-in: {got[-1]}")
        check(read_state(bundle)["phase"] == "completed", "the state is completed")
        # The same request again: the state was `completed` already, there is no transition, so no INSTALL_PHASE.
        events, error = expect_error(conn, PREPARE_INSTALL, INSTALL_EXISTS, prepare_payload(flags=2, user=b"od8", password=b"pw"), aux0=4)
        check(not phases(events), f"no INSTALL_PHASE for a repeated request on a completed installation: {phases(events)}")
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    trace('A5:')
    # A5: a helper that prints no `attempt` in its lines and result: the attempt is taken from `status`; a phase with attempt 0 is never sent.
    bundle, host, conn = fresh({"OD_STUB_PREPARE_NO_ATTEMPT": "1", "OD_STUB_PREPARE_MS": "300"})
    try:
        configure(conn, env)
        attach_iso(conn, env)
        events, ack = expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
        got = phases(events)
        check(got and all(item["attempt"] >= 1 for item in got), f"no INSTALL_PHASE with attempt 0: {got}")
        check(got[-1]["phase"] == PHASE_PREPARED and got[-1]["attempt"] == 1, f"prepared with the attempt of status: {got[-1:]}")
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    trace('A6: insufficient')
    # A6: insufficient_space with the numbers of the helper; a missing helper at PREPARE_INSTALL is io_error.
    bundle, host, conn = fresh({"OD_STUB_PREPARE_FAIL": "insufficient_space"})
    try:
        configure(conn, env)
        attach_iso(conn, env)
        expect_error(conn, PREPARE_INSTALL, INSUFFICIENT_SPACE, prepare_payload(), aux0=9 << 30, aux1=1 << 30)
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()
    helper = env.tmp / ("helper-" + uuid.uuid4().hex[:6])
    shutil.copy2(env.runner, helper)
    saved_runner, env.runner = env.runner, helper
    bundle, host, conn = fresh({})
    env.runner = saved_runner
    try:
        configure(conn, env)
        attach_iso(conn, env)
        helper.unlink()
        expect_error(conn, PREPARE_INSTALL, IO_ERROR, prepare_payload())
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    trace('A6: `status`')
    # A6: `status` that fails at CONFIGURE is `io_error` on CONFIGURE (not a quiet "no state"); the machine is not configured.
    bundle, host, conn = fresh({"OD_STUB_STATUS_FAIL": "1"})
    try:
        expect_error(conn, v2.CONFIGURE, IO_ERROR, configure_payload(profile=PROFILE, memory=4096, vcpu=2, screens=1, boot=1, disks=[(1, 1, 1, b"system.raw")]))
        expect_error(conn, v2.START, NOT_CONFIGURED)
        expect_ack(conn, v2.STOP)
        v2_exit(host, 0)
    finally:
        host.cleanup()

    trace('A4:')
    # A4: `marker_invalid` at the end of an unattended run is `guest_shutdown`, any other failure `host_failure`; INSTALL_PHASE(failed) first.
    for code, reason in (("marker_invalid", REASON_GUEST_SHUTDOWN), ("budget_exhausted", REASON_HOST_FAILURE)):
        bundle, host, conn = fresh({"OD_STUB_PREPARE_MS": "200", "OD_STUB_UNATTENDED_MS": "600", "OD_STUB_RUN_FAIL": code}, boot_media=1)
        try:
            peer = InputPeer(host.input)
            peer.hello()
            configure(conn, env)
            attach_iso(conn, env)
            expect_ack(conn, PREPARE_INSTALL, prepare_payload(flags=0, user=b"od8", password=b"pw"), timeout=30)
            expect_ack(conn, v2.START)
            kind, payload = read_unsolicited(conn, 15)
            check(kind == INSTALL_PHASE and parse_phase(payload)["phase"] == PHASE_FAILED, f"INSTALL_PHASE(failed) comes first ({code}): kind {kind}")
            kind, payload = read_unsolicited(conn, 5)
            check(kind == STATE_CHANGED and struct.unpack("<III", payload) == (2, 1, reason), f"STATE_CHANGED reason {reason} for {code}: {struct.unpack('<III', payload)}")
            expect_ack(conn, v2.STOP)
            v2_exit(host, 0)
        finally:
            host.cleanup()

    trace('An unknown `check`')
    # An unknown `check` of `finish` is io_error; a known one is install_incomplete with its number (here `no_gpt` = 1).
    for check_name, expected in (("something_new", IO_ERROR), ("no_bcd", INSTALL_INCOMPLETE)):
        bundle, host, conn = fresh({"OD_STUB_PREPARE_MS": "200", "OD_STUB_FINISH_CHECK": check_name})
        try:
            peer = InputPeer(host.input)
            peer.hello()
            configure(conn, env)
            attach_iso(conn, env)
            expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
            expect_error(conn, FINISH_INSTALL, expected, timeout=30)
            expect_ack(conn, v2.STOP, timeout=15)
            v2_exit(host, 0)
        finally:
            host.cleanup()

    trace('The writer of another')
    # The writer of another process publishes as fast as it can (EXECUTOR_CHANNELS_V1 3.2): VMHost reads under the seqlock and republishes,
    # so no torn frame may reach the window (`uniform_seed` checks every pixel), and the epoch never goes back. Sizes beyond Full HD pass.
    for size in ("640x480", "2560x1440"):
        bundle, host, conn = fresh({"OD_STUB_PREPARE_MS": "200", "OD_STUB_FRAME_LOOP": "1", "OD_STUB_FRAME_MIN_MS": "0", "OD_STUB_FRAME_SIZE": size})
        try:
            peer = InputPeer(host.input)
            peer.hello()
            configure(conn, env)
            attach_iso(conn, env)
            expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
            expect_ack(conn, v2.START)
            window = Window(host.display)
            width, height = (int(part) for part in size.split("x"))
            last_epoch, seeds = 0, set()
            for _ in range(120):
                frame_ = window.next_frame(15)
                check((frame_["width"], frame_["height"]) == (width, height), f"frame size {frame_['width']}x{frame_['height']} for {size}")
                seeds.add(uniform_seed(frame_))
                check(frame_["epoch"] >= last_epoch, "the mode epoch never decreases")
                last_epoch = frame_["epoch"]
            check(len(seeds) > 3, f"the frames change ({len(seeds)} patterns)")
            check(Path(bundle, "logs", "stub-run.json").exists() and host.sock.fileno() >= 0, "the connection stayed open")
            expect_ack(conn, v2.STOP, timeout=15)
            v2_exit(host, 0)
        finally:
            host.cleanup()

    trace('A failure between')
    # A failure between the steps of a new preparation (the executor dies after effect N of 4: 1 target recreated, 2 state removed,
    # 3 install/ rebuilt, 4 state written): the request is an error, VMHost lives, and the same request again succeeds.
    for step in (1, 2, 3, 4):
        bundle, host, conn = fresh({"OD_STUB_PREPARE_MS": "200", "OD_STUB_DIE_AFTER_STEP": str(step)})
        try:
            configure(conn, env)
            attach_iso(conn, env)
            expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)  # the first one has nothing to erase: no failure
            events, error = expect_error(conn, PREPARE_INSTALL, INSTALL_FAILED, prepare_payload(), timeout=30)
            check(error["state"] == 1, f"VMHost stays stopped after the death at step {step}")
            events, ack = expect_ack(conn, PREPARE_INSTALL, prepare_payload(), timeout=30)
            state = read_state(bundle)
            check(state and state["phase"] == "prepared", f"recovered after the death at step {step}: {state}")
            check(phases(events)[-1]["phase"] == PHASE_PREPARED, f"prepared again after step {step}")
            check(Path(bundle, "install", "media.raw").exists() and Path(bundle, "disks", "system.raw").stat().st_size == env.disk_bytes,
                  "the media and the target of full capacity are there")
            expect_ack(conn, v2.STOP)
            v2_exit(host, 0)
        finally:
            host.cleanup()


SCENARIOS = {"manual": scenario_manual, "unattended": scenario_unattended, "refusals": scenario_refusals, "orphans": scenario_orphans, "review": scenario_review, "odctl": scenario_odctl}


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--vmhost", default=str(v2.DEFAULT_BINARY))
    parser.add_argument("--runner", default=str(STUB), help="the executor: the stub (default) or the real od-runner")
    parser.add_argument("--stub-checks", action="store_true", help="run the checks of the stub internals for another runner path")
    parser.add_argument("--iso", help="an ISO file (the stub needs none)")
    parser.add_argument("--disk-gib", type=int, help="size of the target disk in GiB (the stub: 1 MiB by default; od-runner: 64..1023)")
    parser.add_argument("--only", nargs="*", choices=sorted(SCENARIOS))
    args = parser.parse_args(argv[1:])
    if not Path(args.vmhost).exists():
        print(f"error: VMHost binary not found: {args.vmhost}", file=sys.stderr)
        return 2
    env = Env(args)
    try:
        for name in args.only or list(SCENARIOS):
            SCENARIOS[name](env)
            print(f"scenario {name}: ok")
    except (Failure, OSError, struct.error) as error:
        print(f"FAIL: {error!r}", file=sys.stderr)
        return 1
    finally:
        import shutil
        if os.environ.get("OD_SMOKE_KEEP"):
            print(f"kept: {env.tmp}", file=sys.stderr)
        else:
            shutil.rmtree(env.tmp, ignore_errors=True)
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

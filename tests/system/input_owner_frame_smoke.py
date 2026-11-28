#!/usr/bin/env python3
"""S10-16 headless same-owner FRAME_TRANSPORT + v2 input process smoke."""

from __future__ import annotations

import fcntl
import hashlib
import mmap
import os
import re
import signal
import socket
import struct
import sys
import tempfile
import time
from pathlib import Path

import display_transport_smoke as frame
import input_owner_v2_smoke as owner

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
EXPECTED_SHA256 = "a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2"


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


class Host:
    def __init__(self, binary: Path, frame_send_buffer: int | None = None) -> None:
        self.stderr_path = tempfile.NamedTemporaryFile(prefix="input_owner_frame_", delete=False).name
        self.pid = 0
        self.frame_sock, frame_child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        self.input_sock, input_child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        if frame_send_buffer is not None:
            frame_child.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, frame_send_buffer)
        frame_fd = fcntl.fcntl(frame_child.fileno(), fcntl.F_DUPFD_CLOEXEC, 10)
        input_fd = fcntl.fcntl(input_child.fileno(), fcntl.F_DUPFD_CLOEXEC, 10)
        args = [str(binary), "--input-owner-frame-smoke", "--frame-fd", "3", "--input-fd", "4",
                "--input-image", str(owner.IMAGE), "--input-version", "2", "--input-prime-queue-full", "1"]
        try:
            self.pid = os.posix_spawn(str(binary), args, os.environ, file_actions=[
                (os.POSIX_SPAWN_DUP2, frame_fd, 3),
                (os.POSIX_SPAWN_DUP2, input_fd, 4),
                (os.POSIX_SPAWN_OPEN, 2, self.stderr_path, os.O_WRONLY | os.O_TRUNC, 0o600),
            ], setsigdef={signal.SIGPIPE})
        finally:
            os.close(frame_fd)
            os.close(input_fd)
            frame_child.close()
            input_child.close()
        self.frame_sock.settimeout(frame.TIMEOUT)
        self.input_sock.settimeout(frame.TIMEOUT)

    def stderr(self) -> str:
        try:
            return Path(self.stderr_path).read_text(errors="replace")
        except OSError:
            return ""

    def finish(self) -> str:
        self.input_sock.shutdown(socket.SHUT_WR)
        status = self.wait_status()
        check(os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0,
              f"VMHost exit status {status}: {self.stderr()}")
        return self.stderr()

    def wait_status(self) -> int:
        deadline = time.monotonic() + 15
        status = None
        while time.monotonic() < deadline:
            waited, candidate = os.waitpid(self.pid, os.WNOHANG)
            if waited == self.pid:
                status = candidate
                self.pid = 0
                break
            time.sleep(0.02)
        check(status is not None, f"VMHost did not exit in 15 seconds: {self.stderr()}")
        return status

    def close(self) -> None:
        for sock in (self.frame_sock, self.input_sock):
            try:
                sock.close()
            except OSError:
                pass
        if self.pid > 0:
            try:
                os.kill(self.pid, 9)
                os.waitpid(self.pid, 0)
            except OSError:
                pass
            self.pid = 0
        try:
            os.unlink(self.stderr_path)
        except OSError:
            pass


def receive_frame(sock: socket.socket, hello_already_sent: bool = False) -> None:
    if not hello_already_sent:
        sock.sendall(frame.header(frame.KIND_HELLO))
    reader = frame.Reader(sock)
    announce = reader.take(16)
    check(announce[:4] == b"ODFT" and struct.unpack("<HHII", announce[4:]) ==
          (frame.VERSION, frame.KIND_ANNOUNCE, 0, 24), f"ANNOUNCE header: {announce.hex()}")
    check(len(reader.fds) == 1, "ANNOUNCE must carry one shared-memory FD")
    fd = reader.fds.pop()
    total_size, slots, screen, screen_count, reserved = struct.unpack("<QIIII", reader.take(24))
    check((screen, screen_count, reserved) == (0, 1, 0), "ANNOUNCE screen identity")
    check(os.fstat(fd).st_size == total_size, "fstat size must match ANNOUNCE before mmap")
    header_map = None
    data_map = None
    try:
        header_map = mmap.mmap(fd, frame.GRANULE, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE, offset=0)
        data_map = mmap.mmap(fd, total_size - frame.GRANULE, mmap.MAP_SHARED, mmap.PROT_READ, offset=frame.GRANULE)
    except BaseException:
        if header_map is not None:
            header_map.close()
        raise
    finally:
        os.close(fd)
    try:
        check(header_map[:4] == b"ODFS", "shared-memory magic")
        version, header_size = struct.unpack_from("<HH", header_map, 4)
        check((version, header_size) == (frame.VERSION, 64), "shared-memory version/header size")
        check(struct.unpack_from("<I", header_map, 60)[0] == 0, "shared-memory screen index")
        check(struct.unpack_from("<I", header_map, 20)[0] == slots, "header slot count differs from ANNOUNCE")
        mode_kind, mode_payload = reader.message()
        check(mode_kind == frame.KIND_MODE and len(mode_payload) == 32, "MODE must follow ANNOUNCE")
        mode_count, flags, width, height, stride, pixel_format, mode_screen = struct.unpack("<QIIIIII", mode_payload)
        check((mode_count, flags, width, height, stride, pixel_format, mode_screen) ==
              (1, 1, 64, 48, 256, 1, 0), "same-owner MODE fields")
        frame_kind, payload = reader.message()
        check(frame_kind == frame.KIND_FRAME and len(payload) == 24, "FRAME must follow MODE")
        generation, mode_epoch, slot, frame_screen = struct.unpack("<QQII", payload)
        check((generation, mode_epoch, frame_screen) == (1, 1, 0), "same-owner FRAME generation/epoch/screen")
        mode_in_slot, got_width, got_height, got_stride, got_format, pixels = frame.read_slot_seqlock(
            header_map, data_map, slot, struct.unpack_from("<I", header_map, 28)[0], generation)
        check((mode_in_slot, got_width, got_height, got_stride, got_format) == (1, 64, 48, 256, 1),
              "shared slot descriptor differs from FRAME/MODE")
        check(len(pixels) == 12_288, f"frame byte count {len(pixels)}")
        digest = hashlib.sha256(pixels).hexdigest()
        check(digest == EXPECTED_SHA256, f"same-owner shared slot SHA-256 {digest}")
        print(f"frame transport same-owner ok: ANNOUNCE/MODE/FRAME screen=0 64x48 bytes=12288 generation=1 mode_epoch=1 sha256={digest}")
    finally:
        if header_map is not None:
            header_map.close()
        if data_map is not None:
            data_map.close()


def receive_input(sock: socket.socket) -> None:
    sock.sendall(owner.odit(owner.K_HELLO))
    header = recv_exact(sock, 16, "EOF before input ACCEPT")
    magic, version, kind, reserved, length = struct.unpack("<4sHHII", header)
    check((magic, version, kind, reserved, length) == (b"ODIT", 2, owner.K_ACCEPT, 0, 8), "input ACCEPT header")
    payload = recv_exact(sock, length, "EOF in input ACCEPT payload")
    check(len(payload) == length and struct.unpack("<II", payload) == (0, 0), "ACCEPT must retain GUEST_DELIVERY=0")
    sock.sendall(b"".join([
        owner.focus(True),
        owner.motion(1, 32767, 1234),
        owner.usage(9, 1, True),
        owner.motion(0, 100, 200, wheel=120),  # stale absolute part is stripped; wheel remains
        owner.motion(1, 50, 60, pan=1),
        owner.motion(1, 70, 80, pan=-1),
    ]))


def recv_exact(sock: socket.socket, length: int, error: str) -> bytes:
    result = bytearray()
    while len(result) < length:
        data = sock.recv(length - len(result))
        check(data, error)
        result.extend(data)
    return bytes(result)


def finish_input(host: Host) -> str:
    receive_input(host.input_sock)
    text = host.finish()
    check("queue_full_retry=" in text and int(re.search(r"queue_full_retry=(\d+)", text).group(1)) >= 1,
          f"input queue-full head was not retried: {text}")
    check("vmhost_stale_abs=1" in text and "vmhost_pan_rejected=2" in text,
          f"stale/PAN input disposition missing: {text}")
    wheel = re.search(r"wheel_accepted=(-?\d+)", text)
    check(wheel is not None and int(wheel.group(1)) == 120, f"wheel preservation: {text}")
    check("focus_lost=1" in text and "endpoint_unbound=true" in text, f"EOF cleanup: {text}")
    return text


def main(argv: list[str]) -> int:
    binary = Path(argv[1]) if len(argv) > 1 else DEFAULT_VMHOST
    if not binary.exists():
        print(f"VMHost binary not found: {binary}", file=sys.stderr)
        return 2
    host = Host(binary)
    try:
        receive_frame(host.frame_sock)
        finish_input(host)
        print("same-owner frame and input path passed with default socket buffer")
    except (Failure, OSError, struct.error) as error:
        print(f"FAIL: {error}; VMHost stderr: {host.stderr()}", file=sys.stderr)
        return 1
    finally:
        host.close()

    host = Host(binary, frame_send_buffer=64)
    try:
        host.frame_sock.sendall(frame.header(frame.KIND_HELLO))
        time.sleep(0.8)  # force ANNOUNCE/MODE/FRAME through the writer's partial-send/EAGAIN path
        receive_frame(host.frame_sock, hello_already_sent=True)
        text = finish_input(host)
        would_block = re.search(r"owner frame notification queue .*send_would_block=(\d+)", text)
        check(would_block is not None and int(would_block.group(1)) >= 1,
              f"tiny send buffer did not exercise writer EAGAIN: {text}")
        print("tiny SO_SNDBUF/delayed reader: EAGAIN retry drained complete ANNOUNCE/MODE/FRAME and input")
    except (Failure, OSError, struct.error) as error:
        print(f"FAIL: {error}; VMHost stderr: {host.stderr()}", file=sys.stderr)
        return 1
    finally:
        host.close()

    host = Host(binary)
    try:
        host.frame_sock.sendall(frame.header(frame.KIND_HELLO, version=frame.VERSION - 1))
        host.frame_sock.close()
        host.input_sock.close()
        status = host.wait_status()
        check(os.WIFEXITED(status) and os.WEXITSTATUS(status) != 0,
              f"foreign frame version/closed peer should exit normally with error, got wait status {status:#x}")
        text = host.stderr()
        check("endpoint_unbound=true" in text and "input-owner summary" in text,
              f"owner cleanup did not complete after VERSION send failure: {text}")
        print("foreign-version peer close: normal error exit and owner cleanup; no SIGPIPE")
    except (Failure, OSError, struct.error) as error:
        print(f"FAIL: {error}; VMHost stderr: {host.stderr()}", file=sys.stderr)
        return 1
    finally:
        host.close()
    print("input_owner_frame_smoke: ok (same firmware owner; no display session/window/guest delivery)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

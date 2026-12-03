#!/usr/bin/env python3
"""Headless v2 socket -> VMHost -> public C input ABI -> same firmware-owner smoke (no guest delivery)."""

from __future__ import annotations

import fcntl
import os
import re
import socket
import struct
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
IMAGE = ROOT / "tests" / "fixtures" / "guest" / "stage10" / "display_probe_bars_64x48_seed0.img"
FRAME_SHA256 = "a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2"
BASE_PATH = ROOT / "tests" / "system" / "input_channel_smoke.py"
K_HELLO, K_ACCEPT, K_FOCUS, K_USAGE, K_MOTION = 1, 2, 3, 4, 5

spec = __import__("importlib.util").util.spec_from_file_location("input_v1_helpers", BASE_PATH)
assert spec is not None and spec.loader is not None
base = __import__("importlib.util").util.module_from_spec(spec)
spec.loader.exec_module(base)


class Failure(Exception):
    pass


def check(ok: bool, message: str) -> None:
    if not ok:
        raise Failure(message)


def odit(kind: int, payload: bytes = b"") -> bytes:
    return base.odit(kind, payload, version=2)


def focus(gained: bool) -> bytes:
    return odit(K_FOCUS, struct.pack("<II", int(gained), 0))


def usage(page: int, ident: int, down: bool) -> bytes:
    return odit(K_USAGE, struct.pack("<HHI", page, ident, int(down)))


def motion(epoch: int, x: int = 0, y: int = 0, wheel: int = 0, pan: int = 0, absolute: bool = True) -> bytes:
    payload = struct.pack("<QiiHHIQ", epoch if absolute else 0, wheel, pan, x, y, int(absolute), 0)
    return odit(K_MOTION, payload)


class Child:
    def __init__(self, binary: Path, no_xhci: bool = False, prime: bool = False) -> None:
        self.stderr_path = tempfile.NamedTemporaryFile(prefix="od_input_owner_", delete=False).name
        parent, child = socket.socketpair()
        source = fcntl.fcntl(child.fileno(), fcntl.F_DUPFD_CLOEXEC, 10)
        args = [str(binary), "--input-owner-smoke", "--input-fd", "3", "--input-image", str(IMAGE), "--input-version", "2"]
        if no_xhci:
            args += ["--input-no-xhci", "1"]
        if prime:
            args += ["--input-prime-queue-full", "1"]
        try:
            self.pid = os.posix_spawn(str(binary), args, os.environ, file_actions=[
                (os.POSIX_SPAWN_DUP2, source, 3),
                (os.POSIX_SPAWN_OPEN, 2, self.stderr_path, os.O_WRONLY | os.O_TRUNC, 0o600),
            ])
        finally:
            os.close(source)
            child.close()
        self.sock = parent
        self.sock.settimeout(15)

    def stderr(self) -> str:
        try:
            return Path(self.stderr_path).read_text()
        except OSError:
            return ""

    def expect_accept(self) -> None:
        self.sock.sendall(odit(K_HELLO))
        header = self._read(16)
        version, kind, reserved, length = struct.unpack("<HHII", header[4:])
        check(header[:4] == b"ODIT" and version == 2 and kind == K_ACCEPT and reserved == 0 and length == 8,
              f"bad ACCEPT header {header.hex()}")
        flags, reserved = struct.unpack("<II", self._read(8))
        check(flags == 0 and reserved == 0, "ACCEPT must keep GUEST_DELIVERY=0")

    def _read(self, n: int) -> bytes:
        out = bytearray()
        while len(out) < n:
            chunk = self.sock.recv(n - len(out))
            if not chunk:
                raise Failure("VMHost closed input socket early")
            out.extend(chunk)
        return bytes(out)

    def wait_log(self, marker: str, timeout: float = 15) -> str:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            text = self.stderr()
            if marker in text:
                return text
            time.sleep(0.02)
        raise Failure(f"missing log {marker!r}: {self.stderr()}")

    def finish(self) -> str:
        self.sock.shutdown(socket.SHUT_WR)
        self.sock.close()
        deadline = time.monotonic() + 15
        status = None
        while time.monotonic() < deadline:
            waited, candidate = os.waitpid(self.pid, os.WNOHANG)
            if waited == self.pid:
                status = candidate
                self.pid = 0
                break
            time.sleep(0.02)
        if status is None:
            self.kill()
            raise Failure(f"VMHost did not exit within 15 seconds: {self.stderr()}")
        check(os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0, f"VMHost exit status {status}: {self.stderr()}")
        return self.stderr()

    def kill(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass
        try:
            if self.pid > 0:
                os.kill(self.pid, 9)
                os.waitpid(self.pid, 0)
                self.pid = 0
        except OSError:
            pass


def scenario_owner_pipeline(binary: Path) -> None:
    child = Child(binary, prime=True)
    try:
        ready = child.wait_log("input-owner headless board ready")
        match = re.search(r"epoch=(\d+) hid=true", ready)
        check(match is not None, f"probe owner missing active display/HID: {ready}")
        epoch = int(match.group(1))
        check(epoch > 0, f"probe mode epoch must be nonzero for stale-epoch case: {ready}")
        frame_log = child.wait_log("input-owner frame ")
        frame_match = re.search(
            r"input-owner frame width=(\d+) height=(\d+) bytes=(\d+) generation=(\d+) mode_epoch=(\d+) sha256=([0-9a-f]{64})",
            frame_log,
        )
        check(frame_match is not None, f"same-owner frame-copy evidence is missing: {frame_log}")
        width, height, byte_count, generation, frame_epoch = map(int, frame_match.groups()[:5])
        digest = frame_match.group(6)
        check((width, height, byte_count, generation, frame_epoch, digest) ==
              (64, 48, 12_288, 1, epoch, FRAME_SHA256),
              f"same-owner frame-copy metadata/hash mismatch: {frame_log}")
        child.expect_accept()
        child.sock.sendall(b"".join([
            focus(True),
            motion(epoch, 32767, 1234),
            usage(9, 1, True),
            motion(max(0, epoch - 1), 100, 200, wheel=120),  # stale absolute is stripped; wheel survives
            motion(epoch, 50, 60, pan=1),                    # whole PAN record is rejected before queue coalescing
            motion(epoch, 70, 80, pan=-1),                   # opposite PAN must not cancel into an accepted MOTION
        ]))
        # EOF itself closes a still-focused channel; its queued FOCUS_LOST must pass through the same C endpoint.
        time.sleep(0.15)
        text = child.finish()
        check("queue_full_retry=" in text and int(re.search(r"queue_full_retry=(\d+)", text).group(1)) >= 1,
              f"socket head was not retried after real C queue-full: {text}")
        check("vmhost_stale_abs=1" in text and "vmhost_pan_rejected=2" in text,
              f"stale/PAN ingress disposition missing: {text}")
        wheel_match = re.search(r"wheel_accepted=(-?\d+)", text)
        check(wheel_match is not None and int(wheel_match.group(1)) == 120,
              f"stale absolute's wheel was not preserved exactly once: {text}")
        check("focus_lost=1" in text and "endpoint_unbound=true" in text, f"EOF focus release/unbind missing: {text}")
        print(f"same-owner frame+socket->C input ok: 64x48/12288 generation=1 sha256={FRAME_SHA256}; "
              "queue-full retry, stale absolute, pan reject, focus release; GUEST_DELIVERY=0")
    finally:
        child.kill()


def scenario_device_absent(binary: Path) -> None:
    child = Child(binary, no_xhci=True)
    try:
        ready = child.wait_log("input-owner headless board ready")
        check("hid=false" in ready, f"no-xHCI profile unexpectedly reports HID: {ready}")
        child.expect_accept()
        child.sock.sendall(focus(True) + motion(0, wheel=120, absolute=False))
        time.sleep(0.1)
        text = child.finish()
        check("absent=" in text and int(re.search(r"absent=(\d+)", text).group(1)) >= 1,
              f"DEVICE_NOT_PRESENT was not handled locally: {text}")
        print("absent xHCI path ok: records do not pin queue; GUEST_DELIVERY=0")
    finally:
        child.kill()


def main(argv: list[str]) -> int:
    binary = Path(argv[1]) if len(argv) > 1 else DEFAULT_VMHOST
    check(binary.exists(), f"VMHost not found: {binary}")
    check(IMAGE.is_file() and 0 < IMAGE.stat().st_size <= 4 * 1024 * 1024, f"probe fixture size mismatch: {IMAGE}")
    try:
        scenario_owner_pipeline(binary)
        scenario_device_absent(binary)
    except (Failure, OSError, struct.error) as error:
        print(f"FAIL: {error!r}", file=sys.stderr)
        return 1
    print("input_owner_v2_smoke: ok (headless same-board C ABI path; no display session or guest delivery)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

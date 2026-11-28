#!/usr/bin/env python3
"""S10-16 combined ODIT v2 -> C owner -> firmware xHCI/UEFI ConIn + persistent ODFT smoke.

This test-only headless path uses one LoadedFirmwareBoard. It checks actual ConIn status/key/count/raw-report fields
encoded by the executing firmware probe in three frames on one persistent FRAME_TRANSPORT_V1 connection. It does not
exercise the production app/control lifecycle or guest OS delivery (GUEST_DELIVERY=0).
"""

from __future__ import annotations

import fcntl
import hashlib
import mmap
import os
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import display_transport_smoke as frame
import input_owner_v2_smoke as input_v2

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "release" / "od-vmhost"
EFI_NOT_READY = 0x8000000000000006
FRAME_BYTES = 640 * 480 * 4
FRAME_HASHES = {
    "READY": "5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279",
    "DOWN": "c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27",
    "UP": "ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1",
}
REPORT_DOWN = bytes([0, 0, 4, 0, 0, 0, 0, 0])
REPORT_UP = bytes(8)


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def recv_exact(sock: socket.socket, count: int, error: str) -> bytes:
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        check(chunk, error)
        data.extend(chunk)
    return bytes(data)


class Host:
    def __init__(self, binary: Path, image: Path, send_buffer: int | None = None) -> None:
        self.stderr_path = tempfile.NamedTemporaryFile(prefix="od_conin_v2_owner_", delete=False).name
        self.frame_sock, frame_child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        self.input_sock, input_child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        if send_buffer is not None:
            frame_child.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, send_buffer)
        frame_fd = fcntl.fcntl(frame_child.fileno(), fcntl.F_DUPFD_CLOEXEC, 10)
        input_fd = fcntl.fcntl(input_child.fileno(), fcntl.F_DUPFD_CLOEXEC, 10)
        args = [str(binary), "--input-owner-conin-frame-smoke", "--frame-fd", "3", "--input-fd", "4",
                "--input-image", str(image), "--input-version", "2"]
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
        self.frame_sock.settimeout(60)
        self.input_sock.settimeout(30)
        self.status: int | None = None

    def stderr(self) -> str:
        try:
            return Path(self.stderr_path).read_text(errors="replace")
        except OSError:
            return ""

    def wait_status(self, timeout: float = 20) -> int:
        deadline = time.monotonic() + timeout
        status = None
        while time.monotonic() < deadline:
            pid, candidate = os.waitpid(self.pid, os.WNOHANG)
            if pid == self.pid:
                self.pid = 0
                status = candidate
                break
            time.sleep(0.02)
        check(status is not None, f"VMHost did not finish within 20 seconds: {self.stderr()}")
        return status

    def finish(self) -> str:
        self.input_sock.shutdown(socket.SHUT_WR)
        status = self.wait_status()
        check(os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0, f"VMHost exit status {status}: {self.stderr()}")
        return self.stderr()

    def close(self) -> None:
        self.frame_sock.close()
        self.input_sock.close()
        if self.pid:
            try:
                os.kill(self.pid, signal.SIGKILL)
                os.waitpid(self.pid, 0)
            except OSError:
                pass
            self.pid = 0
        try:
            os.unlink(self.stderr_path)
        except OSError:
            pass


def receive_announce_and_mode(reader: frame.Reader) -> tuple[mmap.mmap, mmap.mmap, int]:
    head = reader.take(16)
    check(head[:4] == b"ODFT" and struct.unpack("<HHII", head[4:]) == (frame.VERSION, frame.KIND_ANNOUNCE, 0, 24),
          "ODFT ANNOUNCE header")
    check(len(reader.fds) == 1, "ANNOUNCE carries exactly one shared-memory descriptor")
    fd = reader.fds.pop()
    total_size, slots, screen, screens, reserved = struct.unpack("<QIIII", reader.take(24))
    check(screen == 0 and screens == 1 and reserved == 0, "single-screen owner ANNOUNCE")
    check(os.fstat(fd).st_size == total_size, "shared-memory size")
    header = mmap.mmap(fd, frame.GRANULE, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE, offset=0)
    data = mmap.mmap(fd, total_size - frame.GRANULE, mmap.MAP_SHARED, mmap.PROT_READ, offset=frame.GRANULE)
    os.close(fd)
    check(header[:4] == b"ODFS" and struct.unpack_from("<HH", header, 4) == (frame.VERSION, 64), "ODFS header")
    check(struct.unpack_from("<I", header, 20)[0] == slots, "slot count")
    kind, payload = reader.message()
    check(kind == frame.KIND_MODE and len(payload) == 32, "initial MODE follows ANNOUNCE")
    mode = struct.unpack("<QIIIIII", payload)
    check(mode == (1, 1, 640, 480, 2560, 1, 0), f"initial ODFT mode: {mode}")
    return header, data, struct.unpack_from("<I", header, 28)[0]


def read_frame(reader: frame.Reader, header: mmap.mmap, data: mmap.mmap, slot_size: int,
               stage: str, generation: int) -> bytes:
    kind, payload = reader.message()
    check(kind == frame.KIND_FRAME and len(payload) == 24, f"expected {stage} FRAME notification")
    got_generation, epoch, slot, screen = struct.unpack("<QQII", payload)
    check((got_generation, epoch, screen) == (generation, 1, 0), f"{stage} frame generation/epoch/screen: {(got_generation, epoch, screen)}")
    mode, width, height, stride, pixel_format, pixels = frame.read_slot_seqlock(
        header, data, slot, slot_size, got_generation)
    check((mode, width, height, stride, pixel_format, len(pixels)) == (1, 640, 480, 2560, 1, FRAME_BYTES),
          f"{stage} slot metadata/length")
    digest = hashlib.sha256(pixels).hexdigest()
    check(digest == FRAME_HASHES[stage], f"{stage} full frame SHA-256 {digest}")
    fields = decode_probe_fields(pixels)
    validate_stage(stage, fields)
    print(f"ConIn {stage}: status=0x{fields['status']:016x} scan={fields['scan']} unicode=0x{fields['unicode']:04x} "
          f"success={fields['success']} not_ready={fields['not_ready']} raw={fields['raw_count']} "
          f"generation={got_generation} epoch=1 bytes={len(pixels)} sha256={digest}")
    return pixels


def decode_probe_fields(pixels: bytes) -> dict[str, object]:
    payload = bytearray(44)
    for byte_index in range(44):
        for bit in range(8):
            x = 8 + byte_index * 14 + 2
            y = 48 + bit * 18 + 2
            offset = (y * 640 + x) * 4
            cell = pixels[offset:offset + 4]
            check(cell[3] == 0 and cell[:3] in (b"\xff\xff\xff", b"\x20\x20\x20"), "frame field cell color")
            if cell[0] == 0xFF:
                payload[byte_index] |= 1 << bit
    return {
        "status": struct.unpack_from("<Q", payload, 0)[0],
        "scan": struct.unpack_from("<H", payload, 8)[0],
        "unicode": struct.unpack_from("<H", payload, 10)[0],
        "success": struct.unpack_from("<I", payload, 12)[0],
        "not_ready": struct.unpack_from("<I", payload, 16)[0],
        "raw_count": struct.unpack_from("<I", payload, 20)[0],
        "reports": bytes(payload[28:44]),
    }


def validate_stage(stage: str, fields: dict[str, object]) -> None:
    status = fields["status"]
    scan = fields["scan"]
    unicode = fields["unicode"]
    success = fields["success"]
    not_ready = fields["not_ready"]
    raw_count = fields["raw_count"]
    reports = fields["reports"]
    if stage == "READY":
        check((status, scan, unicode, success, raw_count, reports) ==
              (EFI_NOT_READY, 0, 0, 0, 0, bytes(16)) and not_ready >= 1,
              f"READY must be actual NOT_READY with no key/report: {fields}")
    elif stage == "DOWN":
        check((status, scan, unicode, success, raw_count, reports) ==
              (0, 0, 0x61, 1, 1, REPORT_DOWN + bytes(8)) and not_ready >= 1,
              f"DOWN must be one actual SUCCESS for a and raw DOWN: {fields}")
    else:
        check((status, scan, unicode, success, raw_count, reports) ==
              (EFI_NOT_READY, 0, 0x61, 1, 2, REPORT_DOWN + REPORT_UP) and not_ready >= 2,
              f"UP must be fresh NOT_READY after UP with no duplicate key: {fields}")


def main(argv: list[str]) -> int:
    binary = Path(argv[1]) if len(argv) > 1 else DEFAULT_VMHOST
    if not binary.exists():
        print(f"VMHost binary not found: {binary}", file=sys.stderr)
        return 2
    with tempfile.TemporaryDirectory(prefix="od-xhci-conin-owner-") as tmp_name:
        tmp = Path(tmp_name)
        target = tmp / "firmware-target"
        image_a, image_b = tmp / "probe-a.bin", tmp / "probe-b.bin"
        build = ["python3", "tools/build/build_firmware.py", "--xhci-input-probe", "--target-dir", str(target)]
        subprocess.run([*build, "--out", str(image_a)], cwd=ROOT, check=True, timeout=600)
        subprocess.run([*build, "--out", str(image_b)], cwd=ROOT, check=True, timeout=600)
        bytes_a = image_a.read_bytes()
        bytes_b = image_b.read_bytes()
        check(bytes_a == bytes_b, "two generated ODFWIMG1 probes must be byte-identical")
        print(f"probe ROM reproducible: bytes={len(bytes_a)} sha256={hashlib.sha256(bytes_a).hexdigest()}")
        host = Host(binary, image_a)
        header = data = None
        try:
            host.frame_sock.sendall(frame.header(frame.KIND_HELLO))
            host.input_sock.sendall(input_v2.odit(input_v2.K_HELLO))
            reader = frame.Reader(host.frame_sock)
            header, data, slot_size = receive_announce_and_mode(reader)
            read_frame(reader, header, data, slot_size, "READY", 2)
            accept_head = recv_exact(host.input_sock, 16, "EOF before ODIT ACCEPT")
            check(accept_head[:4] == b"ODIT" and struct.unpack("<HHII", accept_head[4:]) == (2, 2, 0, 8), "ODIT ACCEPT header")
            flags, reserved = struct.unpack("<II", recv_exact(host.input_sock, 8, "EOF in ODIT ACCEPT"))
            check(flags == 0 and reserved == 0, "GUEST_DELIVERY remains zero")
            host.input_sock.sendall(input_v2.focus(True) + input_v2.usage(7, 0x04, True))
            read_frame(reader, header, data, slot_size, "DOWN", 3)
            host.input_sock.sendall(input_v2.usage(7, 0x04, False))
            read_frame(reader, header, data, slot_size, "UP", 4)
            text = host.finish()
            check("ConIn READY generation=2" in text and "ConIn DOWN generation=3" in text and "ConIn UP generation=4" in text,
                  f"same-owner stage logs: {text}")
            check("focus_lost=1" in text and "endpoint_unbound=true" in text and "guest_delivery=0" in text,
                  f"EOF/focus/unbind boundary: {text}")
            print("ODIT v2 -> VMHost -> one C firmware owner -> xHCI driver/UEFI ConIn -> persistent ODFT: PASS (GUEST_DELIVERY=0)")
        except (Failure, frame.Failure, OSError, struct.error, EOFError) as error:
            print(f"FAIL: {error}; VMHost stderr: {host.stderr()}", file=sys.stderr)
            return 1
        finally:
            if header is not None:
                header.close()
            if data is not None:
                data.close()
            host.close()

        # An EOF before the verified UP frame is an incomplete test run, never a success-shaped abort.
        host = Host(binary, image_a)
        header = data = None
        try:
            host.frame_sock.sendall(frame.header(frame.KIND_HELLO))
            host.input_sock.sendall(input_v2.odit(input_v2.K_HELLO))
            reader = frame.Reader(host.frame_sock)
            header, data, slot_size = receive_announce_and_mode(reader)
            read_frame(reader, header, data, slot_size, "READY", 2)
            accept = recv_exact(host.input_sock, 16, "EOF before ODIT ACCEPT")
            check(accept[:4] == b"ODIT" and struct.unpack("<HHII", accept[4:]) == (2, 2, 0, 8), "early-EOF ACCEPT")
            check(struct.unpack("<II", recv_exact(host.input_sock, 8, "EOF in ODIT ACCEPT")) == (0, 0), "early-EOF GUEST_DELIVERY")
            host.input_sock.sendall(input_v2.focus(True) + input_v2.usage(7, 0x04, True))
            read_frame(reader, header, data, slot_size, "DOWN", 3)
            host.input_sock.shutdown(socket.SHUT_WR)
            status = host.wait_status()
            check(os.WIFEXITED(status) and os.WEXITSTATUS(status) != 0,
                  f"EOF before UP must fail, got wait status {status:#x}")
            text = host.stderr()
            check("ConIn input sequence failed" in text or "ConIn input ended before verified UP frame" in text,
                  f"incomplete ConIn stage was not reported: {text}")
            check("ConIn UP" not in text and "endpoint_unbound=true" in text,
                  f"early EOF falsely reported UP or skipped cleanup: {text}")
            print("early EOF after DOWN: nonzero incomplete-run exit, no UP success, owner unbound")
        except (Failure, frame.Failure, OSError, struct.error, EOFError) as error:
            print(f"FAIL early-EOF regression: {error}; VMHost stderr: {host.stderr()}", file=sys.stderr)
            return 1
        finally:
            if header is not None:
                header.close()
            if data is not None:
                data.close()
            host.close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

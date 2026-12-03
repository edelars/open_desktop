#!/usr/bin/env python3
"""S10-16 v2 socket smoke: version selection, HID absolute payload, button ordering and no downgrade."""

from __future__ import annotations

import importlib.util
import struct
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
BASE_PATH = ROOT / "tests" / "system" / "input_channel_smoke.py"
spec = importlib.util.spec_from_file_location("input_channel_smoke_v1", BASE_PATH)
assert spec is not None and spec.loader is not None
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)

PAYLOAD_V2 = {0: 0, 1: 0, 2: 8, 3: 8, 4: 8, 5: 32, 6: 32}


class V2Host(base.Host):
    def __init__(self, binary: Path) -> None:
        super().__init__(binary, ["--input-version", "2", "--input-trace", "1"])

    def read_message(self, timeout: float = base.TIMEOUT) -> tuple[int, bytes]:
        import socket
        import time

        deadline = time.monotonic() + timeout
        while True:
            if len(self.buffer) >= 16:
                base.check(self.buffer[:4] == b"ODIT", "v2 VMHost response has foreign magic")
                version, kind, reserved, length = struct.unpack_from("<HHII", self.buffer, 4)
                base.check(version == 2 and reserved == 0 and PAYLOAD_V2.get(kind) == length,
                           f"malformed v2 VMHost header {self.buffer[:16].hex()}")
                if len(self.buffer) >= 16 + length:
                    body = self.buffer[16:16 + length]
                    self.buffer = self.buffer[16 + length:]
                    return kind, body
            remaining = deadline - time.monotonic()
            base.check(remaining > 0, "timeout waiting for v2 ODIT response")
            self.input.settimeout(remaining)
            try:
                data = self.input.recv(4096)
            except socket.timeout:
                raise base.Failure("timeout waiting for v2 ODIT response") from None
            if data == b"":
                raise base.Closed()
            self.buffer += data

    def hello_v2(self) -> int:
        self.send(base.odit(base.K_HELLO, version=2))
        kind, body = self.read_message()
        base.check(kind == base.K_ACCEPT, f"v2 first response is kind {kind}, not ACCEPT")
        flags, reserved = struct.unpack("<II", body)
        base.check(reserved == 0 and flags == 0, "v2 ACCEPT must advertise GUEST_DELIVERY=0")
        return flags

    def motion_v2(self, epoch: int, x: int, y: int) -> bytes:
        payload = struct.pack("<QiiHHIQ", epoch, 0, 0, x, y, 1, 0)
        return base.odit(base.K_MOTION, payload, version=2)


def scenario_v2_queue(binary: Path) -> None:
    host = V2Host(binary)
    try:
        mode_epoch, _, _ = host.frame_handshake()
        base.check(host.hello_v2() == 0, "v2 guest delivery is disabled")
        host.send(
            base.odit(base.K_FOCUS, struct.pack("<II", 1, 0), version=2),
            host.motion_v2(mode_epoch, 32_767, 1_234),
            base.odit(base.K_USAGE, struct.pack("<HHI", 9, 1, 1), version=2),
            base.odit(base.K_FOCUS, struct.pack("<II", 0, 0), version=2),
        )
        deadline = time.monotonic() + base.TIMEOUT
        while time.monotonic() < deadline and "FOCUS LOST" not in host.stderr_text():
            time.sleep(0.02)
        host.finish()
        trace = host.stderr_text()
        base.check("MOTION dx=0 dy=0 wheel=0 pan=0 absHID=32767,1234" in trace, "VMHost trace used v2 HID units")
        base.check("USAGE page=9 id=1 state=DOWN" in trace, "VMHost trace received button DOWN after position")
        base.check("FOCUS LOST" in trace, "FOCUS LOST reached the queue")
    finally:
        host.kill()


def scenario_no_downgrade(binary: Path) -> None:
    host = V2Host(binary)
    try:
        host.frame_handshake()
        host.send(base.hello())  # Explicit v1 peer against an explicitly selected v2 VMHost.
        response = host.expect_input_closed()
        base.check(len(response) >= 16, "missing v2 VERSION response")
        version, kind = struct.unpack_from("<HH", response, 4)
        base.check(version == 2 and kind == base.K_VERSION, f"unexpected mismatch response version={version}, kind={kind}")
        base.check(host.frame_alive(), "input version mismatch closed frame transport")
        host.finish()
    finally:
        host.kill()


def main(argv: list[str]) -> int:
    binary = Path(argv[1]) if len(argv) > 1 else DEFAULT_VMHOST
    if not binary.exists():
        print(f"error: VMHost binary not found: {binary}", file=sys.stderr)
        return 2
    try:
        scenario_v2_queue(binary)
        scenario_no_downgrade(binary)
    except (base.Failure, base.Closed, OSError, struct.error) as error:
        print(f"FAIL: {error!r}", file=sys.stderr)
        return 1
    print("input_transport_v2_smoke: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

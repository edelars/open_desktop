#!/usr/bin/env python3
"""S10-16 connected test-only ControlV2 firmware-owner profile smoke.

Proves ControlV2 CONFIGURE/START owns one real firmware board, publishes its existing probe frame over the nonblocking
ODFT transport, drains ODIT v2 input through the same owner, and releases it on STOP. GUEST_DELIVERY remains zero;
the halted display fixture does not prove guest-visible input or causal ConIn changes.
"""

from __future__ import annotations

import importlib.util
import os
import struct
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_BINARY = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
IMAGE = ROOT / "tests" / "fixtures" / "guest" / "stage10" / "display_probe_bars_64x48_seed0.img"
LIFECYCLE_PATH = ROOT / "tests" / "system" / "vmhost_control_v2_lifecycle_smoke.py"
INPUT_PATH = ROOT / "tests" / "system" / "input_owner_v2_smoke.py"
PROFILE = 16


def load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


control = load("control_v2_lifecycle_helpers", LIFECYCLE_PATH)
input_v2 = load("input_owner_v2_helpers", INPUT_PATH)


def main() -> int:
    binary = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_BINARY
    control.check(binary.exists(), f"{binary} does not exist (cd apps && swift build)")
    control.check(IMAGE.is_file(), f"firmware fixture missing: {IMAGE}")
    bundle = tempfile.mkdtemp(prefix="control_v2_firmware_owner_", suffix=".odvm")
    host = control.Host(binary, bundle, display=True, input=True, args=[
        "--input-version", "2", "--firmware-owner-test-image", str(IMAGE),
    ])
    try:
        conn = host.conn
        conn.handshake()
        host.input.settimeout(control.TIMEOUT)
        host.input.sendall(input_v2.odit(input_v2.K_HELLO))
        accept = host.input.recv(24)
        control.check(len(accept) == 24 and accept[:16] == b"ODIT" + struct.pack("<HHII", 2, 2, 0, 8),
                      "ODIT v2 ACCEPT header")
        control.check(struct.unpack("<II", accept[16:]) == (0, 0), "GUEST_DELIVERY=0")

        _, configured = conn.expect_ok(control.CONFIGURE, control.configure_payload(profile=PROFILE, screens=1))
        control.check(configured["state"] == control.STOPPED, "test-only profile configured")
        events, started = conn.expect_ok(control.START, struct.pack("<Q", 0))
        control.check(events == [(control.STOPPED, control.RUNNING, control.USER)] and started["state"] == control.RUNNING,
                      "START transitions into the running firmware-owner profile")

        # The reader HELLO is serviced by DisplayProfileRunner's nonblocking socket poll after START.
        control.check_frame_transport(host.display)
        _, stats = control.wait_stats(conn, 0, lambda item: item["state"] == control.RUNNING and item["frames"] >= 1)
        control.check(stats["frames"] >= 1, "one owner's frame reached the ODFT frame transport")

        # Focus gain is host state; an absolute motion is submitted to the same bound C ABI endpoint.
        host.input.sendall(input_v2.focus(True) + input_v2.motion(epoch=1, x=1234, y=2345))
        time.sleep(0.15)
        _, paused = conn.expect_ok(control.PAUSE, struct.pack("<II", control.USER, 0))
        control.check(paused["state"] == control.PAUSED, "PAUSE")
        _, resumed = conn.expect_ok(control.RESUME, struct.pack("<II", control.SYSTEM_WAKE, 0))
        control.check(resumed["state"] == control.RUNNING, "RESUME")
        events, stopped = conn.expect_ok(control.STOP, struct.pack("<Q", 0))
        control.check(events == [(control.RUNNING, control.STOPPED, control.USER)] and stopped["state"] == control.STOPPED,
                      "STOP releases the firmware owner")
        conn.expect_closed()
        control.expect_exit(host, 0)
        stderr = host.stderr_text()
        control.check(stderr.count("input-owner headless board ready") == 1, "exactly one firmware board was created")
        control.check("firmware-owner test stopped acceptedInput=1" in stderr,
                      "one ODIT motion record drained into the bound input owner")
        print("ControlV2 profile 16 -> one firmware owner -> ODFT frame + ODIT v2 input -> PAUSE/RESUME/STOP: PASS")
        print("GUEST_DELIVERY=0; guest-visible input and causal ConIn frame changes are not claimed")
        return 0
    except control.Failure as failure:
        print(f"FAIL: {failure}; stderr: {host.stderr_text().strip()}", file=sys.stderr)
        return 1
    finally:
        host.cleanup()
        for entry in os.listdir(bundle):
            os.unlink(os.path.join(bundle, entry))
        os.rmdir(bundle)


if __name__ == "__main__":
    sys.exit(main())

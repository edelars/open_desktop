#!/usr/bin/env python3
"""Headless ControlV2 profile16 ODIT -> firmware ConIn -> persistent ODFT causal smoke."""

from __future__ import annotations

import hashlib
import importlib.util
import os
import socket
import struct
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_BINARY = ROOT / "apps" / ".build" / "debug" / "od-vmhost"


def load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


control = load("control_v2_lifecycle_helpers", ROOT / "tests/system/vmhost_control_v2_lifecycle_smoke.py")
input_v2 = load("input_owner_v2_helpers", ROOT / "tests/system/input_owner_v2_smoke.py")
frame = load("display_transport_helpers", ROOT / "tests/system/display_transport_smoke.py")
conin = load("firmware_conin_helpers", ROOT / "tests/system/firmware_xhci_conin_v2_owner_smoke.py")

PROFILE = 16


def main() -> int:
    binary = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_BINARY
    control.check(binary.is_file(), f"VMHost binary missing: {binary}; build with `cd apps && swift build`")
    host = None
    header = data = None
    with tempfile.TemporaryDirectory(prefix="od-control-v2-conin-") as temp:
        temp_path = Path(temp)
        target = temp_path / "firmware-target"
        image_a, image_b = temp_path / "probe-a.odfw", temp_path / "probe-b.odfw"
        build = ["python3", "tools/build/build_firmware.py", "--xhci-input-probe", "--target-dir", str(target)]
        import subprocess

        print("building deterministic ConIn firmware fixture", flush=True)
        subprocess.run([*build, "--out", str(image_a)], cwd=ROOT, check=True, timeout=600)
        subprocess.run([*build, "--out", str(image_b)], cwd=ROOT, check=True, timeout=600)
        image_bytes = image_a.read_bytes()
        control.check(image_bytes == image_b.read_bytes(), "generated ODFWIMG1 fixtures must be byte-identical")
        print(f"ConIn ODFWIMG1 reproducible: bytes={len(image_bytes)} sha256={hashlib.sha256(image_bytes).hexdigest()}")

        bundle_path = temp_path / "profile16.odvm"
        bundle_path.mkdir()
        bundle = str(bundle_path)
        host = control.Host(binary, bundle, display=True, input=True, args=[
            "--input-version", "2", "--firmware-owner-test-image", str(image_a), "--firmware-owner-conin-test",
        ])
        try:
            conn = host.conn
            assert conn is not None and host.display is not None and host.input is not None
            # Firmware READY is a bounded guest run performed during CONFIGURE/START; allow that real work to finish.
            conn.recv_event = lambda timeout=120: control.Conn.recv_event(conn, timeout)
            host.wait = lambda timeout=120: control.Host.wait(host, timeout)
            conn.handshake()
            host.display.settimeout(120)
            host.display.sendall(frame.header(frame.KIND_HELLO))
            host.input.settimeout(120)
            host.input.sendall(input_v2.odit(input_v2.K_HELLO))

            print("configuring profile16", flush=True)
            _, configured = conn.expect_ok(control.CONFIGURE, control.configure_payload(profile=PROFILE, screens=1))
            control.check(configured["state"] == control.STOPPED, "profile16 configured")
            print("starting ConIn firmware owner", flush=True)
            events, started = conn.expect_ok(control.START, struct.pack("<Q", 0))
            control.check(events == [(control.STOPPED, control.RUNNING, control.USER)] and started["state"] == control.RUNNING,
                          "profile16 START")

            print("reading ODIT accept and ODFT READY", flush=True)
            accept = conin.recv_exact(host.input, 24, "EOF before ODIT ACCEPT")
            control.check(accept[:16] == b"ODIT" + struct.pack("<HHII", 2, 2, 0, 8), "ODIT v2 ACCEPT header")
            control.check(struct.unpack("<II", accept[16:]) == (0, 0), "GUEST_DELIVERY=0")
            reader = frame.Reader(host.display)
            header, data, slot_size = conin.receive_announce_and_mode(reader)
            conin.read_frame(reader, header, data, slot_size, "READY", 2)

            print("sending A DOWN", flush=True)
            host.input.sendall(input_v2.focus(True) + input_v2.usage(7, 0x04, True))
            conin.read_frame(reader, header, data, slot_size, "DOWN", 3)
            print("sending A UP", flush=True)
            host.input.sendall(input_v2.usage(7, 0x04, False))
            conin.read_frame(reader, header, data, slot_size, "UP", 4)

            print("stopping profile16 owner", flush=True)
            host.input.shutdown(socket.SHUT_WR)
            events, stopped = conn.expect_ok(control.STOP, struct.pack("<Q", 0))
            control.check(events == [(control.RUNNING, control.STOPPED, control.USER)] and stopped["state"] == control.STOPPED,
                          "STOP releases the profile16 owner")
            conn.expect_closed()
            control.expect_exit(host, 0)
            stderr = host.stderr_text()
            for stage, generation in (("READY", 2), ("DOWN", 3), ("UP", 4)):
                control.check(f"ConIn {stage} generation={generation}" in stderr, f"verified firmware {stage} stage log")
            control.check("keyboardUsages=0007/0004:DOWN,0007/0004:UP keyboardUsageOverflow=0" in stderr,
                          "exact A DOWN/UP accepted by the same owner")
            control.check("focus_lost=1" in stderr and "endpoint_unbound=true" in stderr,
                          "EOF focus release and endpoint teardown")
            stop_lines = [line for line in stderr.splitlines() if "firmware-owner test stopped" in line]
            control.check(len(stop_lines) == 1 and "acceptedInput=3" in stop_lines[0],
                          "one profile16 owner completed exactly DOWN, UP and EOF focus release")
            control.check("input-owner summary accepted=3 focus_lost=1" in stderr,
                          "owner accepted both key edges and one EOF focus release")
            print("ControlV2 profile16 ODIT A DOWN/UP -> EFI ConIn -> causal ODFT READY/DOWN/UP: PASS")
            print("No AppKit capture bypass; no guest OS delivery claim; GUEST_DELIVERY=0")
            return 0
        except (control.Failure, conin.Failure, frame.Failure, OSError, struct.error) as error:
            print(f"FAIL: {error}; VMHost stderr: {host.stderr_text().strip()}", file=sys.stderr)
            return 1
        finally:
            if header is not None:
                header.close()
            if data is not None:
                data.close()
            host.cleanup()


if __name__ == "__main__":
    sys.exit(main())

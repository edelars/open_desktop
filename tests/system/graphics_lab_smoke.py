#!/usr/bin/env python3
"""Signed VMHost Metal/readback smoke for the S10B graphics lab (host path only).

Usage:
  python3 tests/system/graphics_lab_smoke.py [--vmhost PATH]
  python3 tests/system/graphics_lab_smoke.py --build
  python3 tests/system/graphics_lab_smoke.py --vmhost ORDINARY_VMHOST --expect-unsupported

The runner signs a temporary copy of the selected executable with the project's
existing VMHost entitlements and Hardened Runtime, verifies its ad-hoc identity,
then checks every byte returned by the real graphics-lab CLI. A successful run
requires a real Metal device and completed shared-event fences; backend/device
unavailability is a failure, never a skipped or passing case.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
ENTITLEMENTS = ROOT / "apps" / "vmhost" / "Configuration" / "vmhost.entitlements"
TIMEOUT = 90
BUILD_TIMEOUT = 600
CASES = (
    (1, 1, "191970"),  # RGB navy; B and R deliberately differ.
    (799, 599, "d83a21"),
    (800, 600, "21a7e4"),
    (800, 600, "191970"),  # Full-size S10B reference A.
)
FENCE_FIELDS = (
    "target_fence",
    "zero_present_fence",
    "clear_fence",
    "present_fence",
    "repeat_present_fence",
    "destroy_fence",
)


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def run(argv: list[str], *, timeout: int = TIMEOUT, env: dict[str, str] | None = None,
        cwd: Path | None = None) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(argv, capture_output=True, text=True, timeout=timeout, env=env, cwd=cwd)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Failure(f"{argv!r}: {error}") from error


def build_vmhost(scratch: Path) -> Path:
    """Build od-host and the opt-in VMHost into isolated scratch directories."""
    cargo_target = scratch / "cargo-target"
    swift_scratch = scratch / "swift"
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(cargo_target)
    cargo = run(["cargo", "build", "--offline", "-p", "od-host", "--features", "graphics-lab"],
                timeout=BUILD_TIMEOUT, env=env, cwd=ROOT)
    check(cargo.returncode == 0, f"cargo build failed: {(cargo.stderr or cargo.stdout).strip()[-2000:]}")
    host_library = cargo_target / "debug" / "libod_host.a"
    check(host_library.is_file(), f"build did not produce {host_library}")

    env["OD_GRAPHICS_LAB_LIBRARY"] = str(host_library)
    swift = run(
        ["swift", "build", "--package-path", str(ROOT / "apps"), "--scratch-path", str(swift_scratch),
         "--product", "od-vmhost"],
        timeout=BUILD_TIMEOUT, env=env, cwd=ROOT,
    )
    check(swift.returncode == 0, f"Swift build failed: {(swift.stderr or swift.stdout).strip()[-3000:]}")
    binary = swift_scratch / "debug" / "od-vmhost"
    check(binary.is_file(), f"build did not produce {binary}")
    return binary


def copy_and_sign(source: Path, destination: Path) -> dict[str, str]:
    check(source.is_file(), f"VMHost binary not found: {source}")
    check(ENTITLEMENTS.is_file(), f"VMHost entitlements not found: {ENTITLEMENTS}")
    shutil.copy2(source, destination)
    sign = run(["/usr/bin/codesign", "--force", "--sign", "-", "--options", "runtime",
                "--entitlements", str(ENTITLEMENTS), str(destination)])
    check(sign.returncode == 0, f"ad-hoc signing failed: {(sign.stderr or sign.stdout).strip()}")
    verify = run(["/usr/bin/codesign", "--verify", "--strict", "--verbose=2", str(destination)])
    check(verify.returncode == 0, f"codesign verification failed: {(verify.stderr or verify.stdout).strip()}")

    details = run(["/usr/bin/codesign", "-dv", "--verbose=4", str(destination)])
    check(details.returncode == 0, f"cannot inspect signature: {(details.stderr or details.stdout).strip()}")
    metadata = {}
    for line in (details.stderr + "\n" + details.stdout).splitlines():
        key, sep, value = line.partition("=")
        if sep:
            metadata[key.strip()] = value.strip()
    check(metadata.get("Identifier"), "codesign did not report a stable executable Identifier")
    check(metadata.get("Signature", "").casefold() == "adhoc", "VMHost copy is not explicitly ad-hoc signed")
    check(metadata.get("TeamIdentifier", "").casefold() == "not set", "ad-hoc copy unexpectedly reports a TeamIdentifier")
    flags_match = re.search(r"\bflags=([^\s]+)", details.stderr + "\n" + details.stdout)
    flags = flags_match.group(1) if flags_match else ""
    check("runtime" in flags.casefold(), "Hardened Runtime is absent from VMHost signature")

    entitlements = run(["/usr/bin/codesign", "-d", "--entitlements", ":-", str(destination)])
    check(entitlements.returncode == 0, f"cannot inspect signed entitlements: {(entitlements.stderr or entitlements.stdout).strip()}")
    raw = entitlements.stdout or entitlements.stderr
    try:
        signed_entitlements = plistlib.loads(raw.encode() if isinstance(raw, str) else raw)
    except Exception as error:
        raise Failure(f"signed entitlements are not a readable plist: {error}") from error
    check(signed_entitlements.get("com.apple.security.cs.allow-jit") is True,
          "signed VMHost lacks com.apple.security.cs.allow-jit")
    return {"identifier": metadata["Identifier"], "signature": metadata["Signature"],
            "team_identifier": metadata["TeamIdentifier"], "flags": flags}


def parse_report(stdout: str, label: str) -> dict:
    lines = stdout.splitlines()
    check(len(lines) == 1, f"{label}: expected exactly one JSON line on stdout, got {len(lines)} lines")
    try:
        report = json.loads(lines[0])
    except json.JSONDecodeError as error:
        raise Failure(f"{label}: stdout is not a JSON report: {lines[0]!r}") from error
    check(isinstance(report, dict), f"{label}: report is not a JSON object")
    return report


def check_report(report: dict, width: int, height: int, color_hex: str, output: Path) -> None:
    expected_keys = {
        "width", "height", "color_hex", "epoch", *FENCE_FIELDS, "device", "event_value",
        "event_completed", "ack_count", "image_hidden", "output_bytes", "output_path",
    }
    check(expected_keys <= report.keys(), f"report missing fields: {sorted(expected_keys - report.keys())}")
    check(type(report["width"]) is int and type(report["height"]) is int
          and report["width"] == width and report["height"] == height,
          f"report dimensions {(report['width'], report['height'])}, expected {(width, height)}")
    check(str(report["color_hex"]).lstrip("#").casefold() == color_hex.casefold(),
          f"report color {report['color_hex']!r}, expected {color_hex}")
    check(isinstance(report["device"], str) and report["device"].strip(), "report has no Metal device name")
    check(report["event_completed"] is True, "report did not confirm successful command-buffer/event completion")
    check(report["image_hidden"] is True, "report did not confirm IMAGE was hidden after ACK")
    check(type(report["ack_count"]) is int and report["ack_count"] == len(FENCE_FIELDS),
          f"ACK count {report['ack_count']}, expected {len(FENCE_FIELDS)}")
    check(type(report["output_bytes"]) is int and report["output_bytes"] == width * height * 4,
          f"reported output size {report['output_bytes']}, expected {width * height * 4}")
    check(Path(report["output_path"]).resolve() == output.resolve(), "report output_path does not identify requested file")

    fences = [report[field] for field in FENCE_FIELDS]
    check(all(type(value) is int for value in fences), f"fence IDs must be integers, not booleans: {fences!r}")
    check(fences == [1, 2, 3, 4, 5, 6], f"expected exact guest fence IDs 1..6, got {fences!r}")
    check(type(report.get("epoch")) is int and report["epoch"] == 1,
          f"expected integer epoch 1, got {report.get('epoch')!r}")
    event_value = report["event_value"]
    check(type(event_value) is int and event_value == report["repeat_present_fence"],
          f"shared event should stop at repeat PRESENT fence {fences[4]}, got {event_value!r}")

    pixel = bytes((int(color_hex[4:6], 16), int(color_hex[2:4], 16), int(color_hex[0:2], 16), 0))
    expected = pixel * (width * height)
    try:
        actual = output.read_bytes()
    except OSError as error:
        raise Failure(f"cannot read graphics output {output}: {error}") from error
    check(len(actual) == len(expected), f"output has {len(actual)} bytes, expected {len(expected)}")
    if actual != expected:
        first = next(index for index, pair in enumerate(zip(actual, expected)) if pair[0] != pair[1])
        byte_offset = first - first % 4
        raise Failure(
            f"pixel bytes differ at pixel {byte_offset // 4} (x={byte_offset // 4 % width}, "
            f"y={byte_offset // 4 // width}): got {actual[byte_offset:byte_offset + 4].hex()}, "
            f"expected {expected[byte_offset:byte_offset + 4].hex()}"
        )
    digest = hashlib.sha256(actual).hexdigest()
    if "sha256" in report:
        check(report["sha256"] == digest, f"reported SHA-256 {report['sha256']!r} != {digest}")


def run_positive(binary: Path, workdir: Path) -> None:
    for index, (width, height, color_hex) in enumerate(CASES):
        output = workdir / f"graphics-{index}-{width}x{height}-{color_hex}.raw"
        result = run([str(binary), "--graphics-lab", str(width), str(height), color_hex, str(output)])
        check(result.returncode == 0,
              f"{width}x{height} #{color_hex}: VMHost exit {result.returncode}: "
              f"{(result.stderr or result.stdout).strip()[-1200:]}")
        report = parse_report(result.stdout, f"{width}x{height} #{color_hex}")
        check_report(report, width, height, color_hex, output)
        print(f"graphics-lab {width}x{height} #{color_hex}: ok device={report['device']} "
              f"event={report['event_value']} bytes={report['output_bytes']}")


def run_cli_rejections(binary: Path, workdir: Path) -> None:
    invalid = (
        ("zero width", ["0", "1", "191970", str(workdir / "bad-width.raw")]),
        ("malformed color", ["1", "1", "not-hex", str(workdir / "bad-color.raw")]),
        ("missing output", ["1", "1", "191970"]),
    )
    for label, args in invalid:
        output = Path(args[-1]) if len(args) == 4 else None
        result = run([str(binary), "--graphics-lab", *args])
        check(result.returncode == 64, f"invalid CLI case {label!r} exit {result.returncode}, expected 64")
        check(result.stderr.startswith("od-vmhost: graphics-lab:"),
              f"invalid CLI case {label!r} lacked expected diagnostic prefix: {result.stderr!r}")
        check(not result.stdout.strip(), f"invalid CLI case {label!r} emitted stdout: {result.stdout!r}")
        check(output is None or not output.exists(), f"invalid CLI case {label!r} created {output}")
        print(f"graphics-lab rejects {label}: exit={result.returncode}")


def expect_unsupported(source: Path, workdir: Path) -> None:
    signed = workdir / "od-vmhost-negative"
    identity = copy_and_sign(source, signed)
    output = workdir / "unsupported.raw"
    result = run([str(signed), "--graphics-lab", "1", "1", "191970", str(output)])
    check(result.returncode != 0, "ordinary VMHost unexpectedly accepted the graphics-lab command")
    check(result.returncode == 1, f"ordinary VMHost exit {result.returncode}, expected usage exit 1")
    expected_error = (
        "od-vmhost-smoke: usage: od-vmhost-smoke --socket-fd FD "
        "[--display-smoke pattern|probe [--input-fd FD [--input-trace 1]]]"
    )
    check(result.stderr.strip() == expected_error,
          f"ordinary VMHost usage diagnostic mismatch: {result.stderr.strip()!r}")
    check(not result.stdout.strip(), "ordinary VMHost emitted a success report")
    check(not output.exists(), "ordinary VMHost created graphics-lab output despite rejecting the command")
    print(f"ordinary VMHost rejection: ok identity={identity['identifier']} exit={result.returncode}")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vmhost", type=Path, default=DEFAULT_VMHOST,
                        help=f"already-built od-vmhost binary (default: {DEFAULT_VMHOST})")
    parser.add_argument("--build", action="store_true", help="build opt-in od-vmhost in an isolated temporary target")
    parser.add_argument("--expect-unsupported", action="store_true",
                        help="positive control: verify an ordinary VMHost rejects --graphics-lab")
    args = parser.parse_args(argv)

    try:
        with tempfile.TemporaryDirectory(prefix="graphics_lab_smoke_") as tmp:
            workdir = Path(tmp)
            source = build_vmhost(workdir / "build") if args.build else args.vmhost
            if args.expect_unsupported:
                expect_unsupported(source, workdir)
                return 0

            signed = workdir / "od-vmhost-signed"
            identity = copy_and_sign(source, signed)
            print(f"signature ok identifier={identity['identifier']} signature={identity['signature']} "
                  f"flags={identity['flags']}")
            run_cli_rejections(signed, workdir)
            run_positive(signed, workdir)
    except (Failure, OSError, ValueError, TypeError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    print("graphics lab smoke ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

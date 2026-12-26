#!/usr/bin/env python3
"""Verify the signed display package through the S10-22 PCI UEFI delivery path."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

FILES = (
    "oddisplay.sys",
    "odresize.exe",
    "oddisplay.inf",
    "install-display.ps1",
    "oddisplay.cer",
    "oddisplay.package.json",
)
RECORD = re.compile(rb"^OD8-DISPLAY-FILE ([a-z0-9.-]+) ([0-9]+) ([0-9a-f]{64})\r?$", re.MULTILINE)
COMPLETE = b"\r\nOD8-DISPLAY-DELIVERY COMPLETE\r\n"
FAIL = b"OD8-DISPLAY-DELIVERY FAIL"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def file_identity(path: Path) -> tuple[int, str]:
    stat = path.stat()
    if not path.is_file() or path.is_symlink():
        raise ValueError(f"not a regular non-symlink file: {path}")
    return stat.st_size, sha256(path)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", required=True, type=Path, help="built od-runner executable")
    parser.add_argument("--firmware", required=True, type=Path, help="s8-20-nvme-fixture firmware image")
    parser.add_argument("--efi-bin", required=True, type=Path, help="compiled display-delivery.efi")
    parser.add_argument("--package", required=True, type=Path, help="verified package directory")
    parser.add_argument("--payload-raw", required=True, type=Path, help="verified oddisplay.raw payload image")
    parser.add_argument("--payload-sha256", required=True, help="pinned SHA-256 of --payload-raw")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    for name, path in (("runner", args.runner), ("firmware", args.firmware), ("compiled EFI bin", args.efi_bin)):
        if not path.is_file():
            raise ValueError(f"{name} is not a file: {path}")
    if args.package.is_symlink():
        raise ValueError(f"package path must not be a symlink: {args.package}")
    package = args.package.resolve(strict=True)
    if not package.is_dir():
        raise ValueError(f"package is not a directory: {package}")
    if args.payload_raw.is_symlink():
        raise ValueError(f"payload raw must not be a symlink: {args.payload_raw}")
    payload = args.payload_raw.resolve(strict=True)
    if not payload.is_file():
        raise ValueError(f"payload raw is not a regular file: {payload}")
    pinned = args.payload_sha256.lower()
    if not re.fullmatch(r"[0-9a-f]{64}", pinned):
        raise ValueError("--payload-sha256 must be 64 hexadecimal characters")
    before = sha256(payload)
    if before != pinned:
        raise ValueError(f"payload raw SHA-256 mismatch before run: expected {pinned}, got {before}")

    expected: dict[str, tuple[int, str]] = {}
    for name in FILES:
        source = package / name
        expected[name] = file_identity(source)
    entries = tuple(package.iterdir())
    actual_names = {p.name for p in entries}
    if actual_names != set(FILES) or any(not p.is_file() or p.is_symlink() for p in entries):
        raise ValueError(f"package must contain exactly six regular delivery files; found {sorted(actual_names)}")

    repo = Path(__file__).resolve().parents[2]
    builder = repo / "tools/build/make_test_disk.py"
    with tempfile.TemporaryDirectory(prefix="od-display-delivery-") as temp_name:
        work = Path(temp_name)
        system_disk = work / "system.raw"
        subprocess.run(
            [sys.executable, str(builder), "--esp-fat32", "--bootx64", str(args.efi_bin.resolve()), "--out", str(system_disk)],
            cwd=repo,
            check=True,
        )
        if not system_disk.is_file() or system_disk.stat().st_size == 0:
            raise RuntimeError("test disk builder did not create system.raw")

        try:
            run = subprocess.run(
                [
                    str(args.runner.resolve()),
                    "boot-firmware",
                    "--image",
                    str(args.firmware.resolve()),
                    "--budget",
                    "350000000",
                    "--cpu-loop",
                    "unified",
                    "--guest",
                    "windows",
                    "--vcpus",
                    "2",
                    "--no-turbo",
                    "--nvme-pci",
                    "--disk",
                    str(system_disk),
                    "--disk-write-cache",
                    str(system_disk),
                    "--display-test-disk",
                    str(payload),
                    "--display-test-sha256",
                    pinned,
                    "--display-test-pci",
                    "--stop-snapshot",
                    str(work / "stop.json"),
                    "--com1-out",
                    str(work / "com1.bin"),
                    "--com1-live",
                    str(work / "com1.live"),
                ],
                cwd=repo,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
        finally:
            after = sha256(payload)
            if after != before or after != pinned:
                raise RuntimeError(f"payload raw changed during guest run: before={before}, after={after}, pinned={pinned}")
        if run.returncode != 0:
            raise RuntimeError(f"runner exit {run.returncode}; stdout={run.stdout.decode(errors='replace')}; stderr={run.stderr.decode(errors='replace')}")
        try:
            report = json.loads(run.stdout)
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise RuntimeError(f"runner did not return JSON: {run.stdout!r}") from error
        if report.get("status") != "completed" or report.get("exit") != "halted" or report.get("activity") != "Halted":
            raise RuntimeError(f"unexpected guest terminal status: {report}")
        if not isinstance(report.get("retired"), int) or report["retired"] > 350_000_000:
            raise RuntimeError(f"instruction budget was exceeded or absent: {report.get('retired')}")

        com1_path = work / "com1.bin"
        if not com1_path.is_file():
            raise RuntimeError("runner did not write COM1 output")
        com1 = com1_path.read_bytes()
        if FAIL in com1 or com1.count(COMPLETE) != 1:
            raise RuntimeError("EFI delivery completion marker missing, duplicated, or failure marker present")
        records = RECORD.findall(com1)
        observed: dict[str, tuple[int, str]] = {}
        for raw_name, raw_size, raw_digest in records:
            name = raw_name.decode("ascii")
            if name in observed:
                raise RuntimeError(f"duplicate EFI package record: {name}")
            observed[name] = (int(raw_size), raw_digest.decode("ascii"))
        if set(observed) != set(FILES):
            raise RuntimeError(f"EFI package record names differ: expected={sorted(FILES)}, observed={sorted(observed)}")
        for name in FILES:
            if observed[name] != expected[name]:
                raise RuntimeError(f"EFI package record differs from source package for {name}: expected={expected[name]}, observed={observed[name]}")
        if sha256(payload) != pinned:
            raise RuntimeError("payload raw SHA-256 changed after validating guest output")

    print("display-delivery-smoke: PASS")
    print("status=completed exit=halted activity=Halted vcpus=2 parallel=false budget=350000000")
    print(f"payload_sha256={pinned}")
    for name in FILES:
        size, digest = expected[name]
        print(f"{name} {size} {digest}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
        print(f"display-delivery-smoke: FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)

#!/usr/bin/env python3
"""Compare display package bytes reported through the S10-22 PCI UEFI path."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

BUILD_TOOLS = Path(__file__).resolve().parents[2] / "tools" / "build"
sys.path.insert(0, str(BUILD_TOOLS))
import make_display_delivery_disk as delivery_disk

RECORD = re.compile(rb"OD8-DISPLAY-FILE ([a-z0-9.-]+) ([0-9]+) ([0-9a-f]{64})\r?")
RECORD_PREFIX = b"OD8-DISPLAY-FILE"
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


def source_package_identity(package: Path) -> tuple[dict[str, tuple[int, str]], bool]:
    hashes, wdk = delivery_disk.validate_package(package)
    source_names = set(hashes) | {delivery_disk.PACKAGE_MANIFEST}
    measured = {name: file_identity(package / name) for name in sorted(source_names)}
    for name, digest in hashes.items():
        if measured[name][1] != digest:
            raise ValueError(f"package changed while measuring source identity: {name}")
    return measured, wdk


def parse_records(com1: bytes) -> dict[str, tuple[int, str]]:
    observed: dict[str, tuple[int, str]] = {}
    for line in com1.splitlines():
        if RECORD_PREFIX not in line:
            continue
        match = RECORD.fullmatch(line)
        if match is None:
            raise RuntimeError(f"malformed EFI package record: {line!r}")
        name = match.group(1).decode("ascii")
        if name in observed:
            raise RuntimeError(f"duplicate EFI package record: {name}")
        observed[name] = (int(match.group(2)), match.group(3).decode("ascii"))
    return observed


def compare_records(
    observed: dict[str, tuple[int, str]], expected: dict[str, tuple[int, str]]
) -> None:
    if set(observed) != set(expected):
        raise RuntimeError(
            f"EFI package record names differ: expected={sorted(expected)}, observed={sorted(observed)}"
        )
    for name, identity in expected.items():
        if observed[name] != identity:
            raise RuntimeError(
                f"EFI package record differs from source package for {name}: expected={identity}, observed={observed[name]}"
            )


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", required=True, type=Path, help="built od-runner executable")
    parser.add_argument("--firmware", required=True, type=Path, help="s8-20-nvme-fixture firmware image")
    parser.add_argument("--efi-bin", required=True, type=Path, help="compiled display-delivery.efi")
    parser.add_argument("--package", required=True, type=Path, help="display package source directory")
    parser.add_argument("--payload-raw", required=True, type=Path, help="oddisplay.raw payload image")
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

    expected, _wdk = source_package_identity(package)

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
        compare_records(parse_records(com1), expected)
        if sha256(payload) != pinned:
            raise RuntimeError("payload raw SHA-256 changed after validating guest output")

    print("display-delivery-smoke: PASS")
    print("status=completed exit=halted activity=Halted vcpus=2 parallel=false budget=350000000")
    print(f"payload_sha256={pinned}")
    for name in sorted(expected):
        size, digest = expected[name]
        print(f"{name} {size} {digest}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, RuntimeError, ValueError, delivery_disk.DeliveryError, subprocess.CalledProcessError) as error:
        print(f"display-delivery-smoke: FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)

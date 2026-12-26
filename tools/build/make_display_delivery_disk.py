#!/usr/bin/env python3
"""Create a verified FAT32 payload disk containing a display package."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import stat
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import build_display_package as package_builder


PACKAGE_MANIFEST = "oddisplay.package.json"
PAYLOAD_NAMES = ("oddisplay.sys", "oddisplay.inf", "odresize.exe", "oddisplay.cer",
                 "install-display.ps1")


class DeliveryError(Exception):
    pass


def digest(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def copy_regular(source: Path, destination: Path) -> None:
    before = source.lstat()
    if not stat.S_ISREG(before.st_mode) or source.is_symlink() or (
            getattr(before, "st_file_attributes", 0) & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400)):
        raise DeliveryError(f"source is not a regular non-reparse file: {source.name}")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(source, flags)
    try:
        opened = os.fstat(descriptor)
        if not stat.S_ISREG(opened.st_mode) or (before.st_ino and opened.st_ino != before.st_ino):
            raise DeliveryError(f"source changed while opening: {source.name}")
        with os.fdopen(descriptor, "rb", closefd=False) as reader, destination.open("xb") as writer:
            shutil.copyfileobj(reader, writer)
    finally:
        os.close(descriptor)


def read_manifest(package: Path) -> dict:
    path = package / PACKAGE_MANIFEST
    if path.is_symlink() or not path.is_file():
        raise DeliveryError("package manifest is missing or not a regular file")
    value = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(value, dict):
        raise DeliveryError("package manifest must be a JSON object")
    return value


def validate_package(package: Path, manifest: dict | None = None) -> tuple[dict[str, str], bool]:
    if package.is_symlink() or not package.is_dir():
        raise DeliveryError("package directory must be a non-symlink directory")
    manifest = manifest if manifest is not None else read_manifest(package)
    mode = manifest.get("format")
    wdk = mode == "open-desktop-test-driver-package-wdk-v1"
    if mode not in ("open-desktop-test-driver-package-v1",
                    "open-desktop-test-driver-package-wdk-v1"):
        raise DeliveryError("unsupported display package manifest")
    expected: dict[str, str] = {}
    if wdk:
        rows = manifest.get("files")
        if not isinstance(rows, dict):
            raise DeliveryError("WDK package file hashes are missing")
        if any(not isinstance(name, str) or not isinstance(value, str) for name, value in rows.items()):
            raise DeliveryError("WDK package file hashes must be strings")
        expected = dict(rows)
        required = (*PAYLOAD_NAMES, "oddisplay.cat")
    else:
        rows = manifest.get("files")
        if not isinstance(rows, dict):
            raise DeliveryError("package file hashes are missing")
        expected = {}
        for name, row in rows.items():
            if not isinstance(name, str) or not isinstance(row, dict) or not isinstance(row.get("sha256"), str):
                raise DeliveryError("package file hash entries are malformed")
            expected[name] = row["sha256"]
        for name in ("oddisplay.cer", "install-display.ps1"):
            row = manifest.get(name)
            if not isinstance(row, dict) or not isinstance(row.get("sha256"), str):
                raise DeliveryError(f"package hash is missing: {name}")
            expected[name] = row["sha256"]
        required = PAYLOAD_NAMES
    for name in required:
        path = package / name
        if path.is_symlink() or not path.is_file():
            raise DeliveryError(f"package file is missing or not regular: {name}")
        if expected.get(name) != digest(path):
            raise DeliveryError(f"package hash mismatch: {name}")
    return expected, wdk


def verify_wdk_signatures(package: Path) -> None:
    if os.name != "nt":
        raise DeliveryError("a WDK CAT is included only after Windows trust and SignTool checks; run this on Windows")
    script = Path(__file__).with_name("verify_display_package_wdk.ps1")
    powershell = shutil.which("powershell.exe") or shutil.which("pwsh.exe")
    if not powershell:
        raise DeliveryError("PowerShell is required to verify the WDK package")
    result = subprocess.run([powershell, "-NoProfile", "-NonInteractive", "-File",
                             str(script), "-PackageDirectory", str(package)], check=False)
    if result.returncode:
        raise DeliveryError("WDK signature, signer pin, or CAT membership verification failed")


def verify_stage(package: Path, wdk: bool) -> None:
    if wdk:
        verify_wdk_signatures(package)
    else:
        package_builder.verify(package)


def make_disk(package_dir: Path, image_tool: Path, disk: Path) -> None:
    package = package_dir.expanduser().absolute()
    output = disk.expanduser().absolute()
    if output.exists() or output.is_symlink():
        raise DeliveryError(f"refusing to replace existing disk: {output}")
    image = image_tool.expanduser().absolute()
    if image.is_symlink() or not image.is_file():
        raise DeliveryError("--image-tool must name an existing regular executable")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="od-display-disk-") as temporary:
        root = Path(temporary)
        stage = root / "verified-package"
        stage.mkdir()
        copy_regular(package / PACKAGE_MANIFEST, stage / PACKAGE_MANIFEST)
        staged_manifest = read_manifest(stage)
        mode = staged_manifest.get("format")
        wdk = mode == "open-desktop-test-driver-package-wdk-v1"
        names = [*PAYLOAD_NAMES, "oddisplay.cat"] if wdk else list(PAYLOAD_NAMES)
        for name in names:
            copy_regular(package / name, stage / name)
        expected, wdk = validate_package(stage, staged_manifest)
        verify_stage(stage, wdk)

        payload = root / "payload"
        payload.mkdir()
        payload_names = [*names, PACKAGE_MANIFEST]
        rows = []
        checked_hashes = {}
        for name in payload_names:
            destination = payload / name
            copy_regular(stage / name, destination)
            if name in expected and digest(destination) != expected[name]:
                raise DeliveryError(f"staged package changed before image creation: {name}")
            checked_hashes[name] = digest(destination)
            rows.append({"path": f"OD8/Display/{name}", "source": name,
                         "sha256": checked_hashes[name],
                         "origin": f"verified display package file: {name}"})
        delivery = {
            "version": 1,
            "comment": ("PnP-ready WDK display package; CAT and signer pin verified"
                        if wdk else "Diagnostic PE-only display package; no PnP CAT"),
            "spare_mib": 16,
            "files": rows,
        }
        manifest = payload / "delivery-manifest.json"
        manifest.write_text(json.dumps(delivery, indent=2) + "\n", encoding="utf-8")
        command = [str(image), "make-data-disk", str(manifest), str(output)]
        result = subprocess.run(command, check=False)
        if result.returncode:
            raise DeliveryError(f"od-image-tool make-data-disk failed ({result.returncode})")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package-dir", type=Path, required=True)
    parser.add_argument("--image-tool", type=Path, required=True,
                        help="built od-image-tool executable")
    parser.add_argument("--disk", type=Path, required=True,
                        help="new FAT32 raw disk path")
    args = parser.parse_args(argv)
    try:
        make_disk(args.package_dir, args.image_tool, args.disk)
    except (OSError, ValueError, TypeError, KeyError, DeliveryError,
            package_builder.PackageError) as error:
        print(f"make_display_delivery_disk: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

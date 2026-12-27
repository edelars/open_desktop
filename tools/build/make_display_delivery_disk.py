#!/usr/bin/env python3
"""Create a verified FAT32 payload disk containing a display package."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

import build_display_package as package_builder


PACKAGE_MANIFEST = "oddisplay.package.json"
PAYLOAD_NAMES = ("oddisplay.sys", "oddisplay.inf", "odresize.exe", "oddisplay.cer",
                 "install-display.ps1")
WDK_PACKAGE_NAMES = (*PAYLOAD_NAMES, "oddisplay.cat", PACKAGE_MANIFEST)
PE_PACKAGE_NAMES = (*PAYLOAD_NAMES, PACKAGE_MANIFEST)
DELIVERY_MANIFEST = "delivery-manifest.json"
WDK_DELIVERY_COMMENT = "WDK display package; CAT and signer pin verified"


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


def reject_duplicate_json_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise DeliveryError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def regular_entry(path: Path, *, directory: bool, label: str) -> None:
    info = path.lstat()
    reparse = getattr(info, "st_file_attributes", 0) & getattr(
        stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400
    )
    expected_type = stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode)
    if not expected_type or path.is_symlink() or reparse:
        kind = "directory" if directory else "file"
        raise DeliveryError(f"{label} is not a regular non-reparse {kind}: {path}")


def require_exact_files(directory: Path, names: tuple[str, ...], label: str) -> None:
    regular_entry(directory, directory=True, label=label)
    entries = tuple(directory.iterdir())
    expected = set(names)
    actual = {entry.name for entry in entries}
    if actual != expected or len(entries) != len(expected):
        raise DeliveryError(
            f"{label} must contain exactly {sorted(expected)}; found {sorted(actual)}"
        )
    for entry in entries:
        regular_entry(entry, directory=False, label=f"{label} entry")


def read_manifest(package: Path) -> dict:
    path = package / PACKAGE_MANIFEST
    regular_entry(path, directory=False, label="package manifest")
    value = json.loads(
        path.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicate_json_keys
    )
    if not isinstance(value, dict):
        raise DeliveryError("package manifest must be a JSON object")
    return value


def validate_package(package: Path, manifest: dict | None = None) -> tuple[dict[str, str], bool]:
    regular_entry(package, directory=True, label="package directory")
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
        required = (*PAYLOAD_NAMES, "oddisplay.cat")
        if set(rows) != set(required):
            raise DeliveryError("WDK package file names differ from the required set")
        expected = dict(rows)
    else:
        rows = manifest.get("files")
        if not isinstance(rows, dict):
            raise DeliveryError("package file hashes are missing")
        for name, row in rows.items():
            if not isinstance(name, str) or not isinstance(row, dict) or not isinstance(row.get("sha256"), str):
                raise DeliveryError("package file hash entries are malformed")
            expected[name] = row["sha256"]
        if set(rows) != set(package_builder.FILES):
            raise DeliveryError("package file names differ from the required set")
        for name in ("oddisplay.cer", "install-display.ps1"):
            row = manifest.get(name)
            if not isinstance(row, dict) or not isinstance(row.get("sha256"), str):
                raise DeliveryError(f"package hash is missing: {name}")
            expected[name] = row["sha256"]
        required = PAYLOAD_NAMES
    package_names = WDK_PACKAGE_NAMES if wdk else PE_PACKAGE_NAMES
    require_exact_files(package, package_names, "package directory")
    for name in required:
        path = package / name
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


def delivery_manifest_for(
    package: Path, names: tuple[str, ...], source_prefix: str, comment: str
) -> dict:
    rows = []
    for name in names:
        rows.append({
            "path": f"OD8/Display/{name}",
            "source": f"{source_prefix}{name}",
            "sha256": digest(package / name),
            "origin": f"verified display package file: {name}",
        })
    return {
        "version": 1,
        "comment": comment,
        "spare_mib": 16,
        "files": rows,
    }


def encode_delivery_manifest(value: dict) -> bytes:
    return (json.dumps(value, indent=2) + "\n").encode("utf-8")


def wdk_delivery_bytes(package: Path) -> bytes:
    return encode_delivery_manifest(
        delivery_manifest_for(package, WDK_PACKAGE_NAMES, "package/", WDK_DELIVERY_COMMENT)
    )


def copy_wdk_package(source: Path, destination: Path, mode: int = 0o777) -> None:
    require_exact_files(source, WDK_PACKAGE_NAMES, "WDK package")
    destination.mkdir(mode=mode)
    for name in WDK_PACKAGE_NAMES:
        copy_regular(source / name, destination / name)


def export_verified_wdk(package_dir: Path, output_dir: Path) -> str:
    if os.name == "nt" and sys.version_info < (3, 13):
        raise DeliveryError(
            "WDK export on Windows requires Python 3.13+ for private staging permissions"
        )
    package = package_dir.expanduser().absolute()
    output = output_dir.expanduser().absolute()
    if output.exists() or output.is_symlink():
        raise DeliveryError(f"refusing to replace existing export: {output}")

    with tempfile.TemporaryDirectory(prefix="od-display-export-") as temporary:
        root = Path(temporary)
        verified = root / "verified-package"
        copy_wdk_package(package, verified, mode=0o700)
        _expected, wdk = validate_package(verified)
        if not wdk:
            raise DeliveryError("verified WDK export requires a WDK package")
        expected_delivery = wdk_delivery_bytes(verified)
        verify_stage(verified, wdk)
        if wdk_delivery_bytes(verified) != expected_delivery:
            raise DeliveryError("WDK delivery manifest changed during verification")

        output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(
            prefix="od-display-export-publish-", dir=output.parent
        ) as publish_temporary:
            staged_export = Path(publish_temporary) / "export"
            staged_export.mkdir(mode=0o700)
            staged_package = staged_export / "package"
            copy_wdk_package(verified, staged_package, mode=0o700)
            validate_package(staged_package)
            if wdk_delivery_bytes(staged_package) != expected_delivery:
                raise DeliveryError("export package differs from verified WDK bytes")
            delivery_path = staged_export / DELIVERY_MANIFEST
            delivery_path.write_bytes(expected_delivery)
            if delivery_path.read_bytes() != expected_delivery:
                raise DeliveryError("published staging manifest differs from verified bytes")
            export_hash = hashlib.sha256(expected_delivery).hexdigest()
            os.rename(staged_export, output)
            return export_hash


def validate_export_pin(value: str) -> str:
    pinned = value.lower()
    if re.fullmatch(r"[0-9a-f]{64}", pinned) is None:
        raise DeliveryError("--export-sha256 must be 64 hexadecimal characters")
    return pinned


def make_disk_from_export(
    export_dir: Path, export_sha256: str, image_tool: Path, disk: Path
) -> None:
    export = export_dir.expanduser().absolute()
    image = image_tool.expanduser().absolute()
    output = disk.expanduser().absolute()
    pinned = validate_export_pin(export_sha256)
    if output.exists() or output.is_symlink():
        raise DeliveryError(f"refusing to replace existing disk: {output}")
    regular_entry(image, directory=False, label="--image-tool")
    regular_entry(export, directory=True, label="verified export")
    entries = tuple(export.iterdir())
    if {entry.name for entry in entries} != {"package", DELIVERY_MANIFEST} or len(entries) != 2:
        raise DeliveryError(
            "verified export must contain exactly package and delivery-manifest.json"
        )
    regular_entry(export / "package", directory=True, label="verified export package")
    regular_entry(export / DELIVERY_MANIFEST, directory=False, label="delivery manifest")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="od-display-disk-export-") as temporary:
        root = Path(temporary)
        manifest_copy = root / DELIVERY_MANIFEST
        copy_regular(export / DELIVERY_MANIFEST, manifest_copy)
        if digest(manifest_copy) != pinned:
            raise DeliveryError("delivery manifest SHA-256 does not match --export-sha256")
        manifest_bytes = manifest_copy.read_bytes()
        verified_package = root / "package"
        copy_wdk_package(export / "package", verified_package)
        _expected, wdk = validate_package(verified_package)
        if not wdk:
            raise DeliveryError("verified export does not contain a WDK package")
        if manifest_bytes != wdk_delivery_bytes(verified_package):
            raise DeliveryError("delivery manifest differs from the verified WDK package")
        run_image_tool(image, manifest_copy, output)


def run_image_tool(image: Path, manifest: Path, output: Path) -> None:
    result = subprocess.run(
        [str(image), "make-data-disk", str(manifest), str(output)], check=False
    )
    if result.returncode:
        raise DeliveryError(f"od-image-tool make-data-disk failed ({result.returncode})")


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
        for name in payload_names:
            destination = payload / name
            copy_regular(stage / name, destination)
            if name in expected and digest(destination) != expected[name]:
                raise DeliveryError(f"staged package changed before image creation: {name}")
        comment = ("PnP-ready WDK display package; CAT and signer pin verified"
                   if wdk else "Diagnostic PE-only display package; no PnP CAT")
        delivery = delivery_manifest_for(payload, tuple(payload_names), "", comment)
        manifest = payload / DELIVERY_MANIFEST
        manifest.write_bytes(encode_delivery_manifest(delivery))
        run_image_tool(image, manifest, output)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package-dir", type=Path)
    parser.add_argument("--image-tool", type=Path, help="built od-image-tool executable")
    parser.add_argument("--disk", type=Path, help="new FAT32 raw disk path")
    parser.add_argument("--export-verified-wdk", type=Path,
                        help="new directory for a Windows-verified WDK package export")
    parser.add_argument("--from-verified-export", type=Path,
                        help="verified WDK export directory received from Windows")
    parser.add_argument("--export-sha256", help="pinned delivery-manifest.json SHA-256")
    args = parser.parse_args(argv)
    try:
        if args.export_verified_wdk is not None:
            if (args.package_dir is None or args.from_verified_export is not None
                    or args.export_sha256 is not None or args.image_tool is not None
                    or args.disk is not None):
                parser.error("--export-verified-wdk requires only --package-dir and its output path")
            print(export_verified_wdk(args.package_dir, args.export_verified_wdk))
        elif args.from_verified_export is not None:
            if (args.package_dir is not None or args.export_sha256 is None
                    or args.image_tool is None or args.disk is None):
                parser.error("--from-verified-export requires --export-sha256, --image-tool, and --disk only")
            make_disk_from_export(
                args.from_verified_export, args.export_sha256, args.image_tool, args.disk
            )
        else:
            if (args.package_dir is None or args.image_tool is None or args.disk is None
                    or args.export_sha256 is not None):
                parser.error("--package-dir, --image-tool, and --disk are required for disk creation")
            make_disk(args.package_dir, args.image_tool, args.disk)
    except (OSError, ValueError, TypeError, KeyError, DeliveryError,
            package_builder.PackageError) as error:
        print(f"make_display_delivery_disk: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

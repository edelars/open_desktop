#!/usr/bin/env python3
"""Build a local Windows display-driver test kit and a FAT32 delivery disk."""

from __future__ import annotations

import argparse
import json
import re
import shutil
import stat
import sys
import tempfile
import zipfile
from pathlib import Path

import make_display_delivery_disk as delivery


WDK_SHA256 = "c393d03dfb640b5c92f546b32f6770ef68cd3aaf691956e7d66d8e2c28a1b55e"
SDK_SHA256 = "1c8b332abba402808880ddba4d70e663f834ded44cf4771a2c191e9485e7cdcd"
WDK_ID = "Microsoft.Windows.WDK.x64"
WDK_VERSION = "10.0.26100.6584"
SDK_ID = "Microsoft.Windows.SDK.CPP"
SDK_VERSION = "10.0.26100.9457"
WDK_BASE = "c/bin/10.0.26100.0/"
SDK_BASE = "c/bin/10.0.26100.0/x64/"
DRIVER_INPUTS = ("oddisplay.sys", "oddisplay.inf", "odresize.exe")

# Explicit archive paths only. No archive-wide extraction is performed.
WDK_FILES = {
    "kits/x86/Inf2Cat.exe": WDK_BASE + "x86/Inf2Cat.exe",
    "kits/x86/Microsoft.UniversalStore.HardwareWorkflow.Cabinets.dll":
        WDK_BASE + "x86/Microsoft.UniversalStore.HardwareWorkflow.Cabinets.dll",
    "kits/x86/Microsoft.UniversalStore.HardwareWorkflow.Catalogs.dll":
        WDK_BASE + "x86/Microsoft.UniversalStore.HardwareWorkflow.Catalogs.dll",
    "kits/x86/Microsoft.UniversalStore.HardwareWorkflow.InfReader.dll":
        WDK_BASE + "x86/Microsoft.UniversalStore.HardwareWorkflow.InfReader.dll",
    "kits/x86/Microsoft.UniversalStore.HardwareWorkflow.SubmissionBuilder.dll":
        WDK_BASE + "x86/Microsoft.UniversalStore.HardwareWorkflow.SubmissionBuilder.dll",
    "kits/x86/WindowsProtectedFiles.xml": WDK_BASE + "x86/WindowsProtectedFiles.xml",
    "kits/Microsoft.DriverKit.Telemetry.dll": WDK_BASE + "Microsoft.DriverKit.Telemetry.dll",
    "kits/wdksqmapi.dll": WDK_BASE + "wdksqmapi.dll",
    "WDK-LICENSE.txt": "LICENSE.txt",
}
SDK_FILES = {
    "kits/x64/signtool.exe": SDK_BASE + "signtool.exe",
    "kits/x64/signtool.exe.manifest": SDK_BASE + "signtool.exe.manifest",
    "kits/x64/AppxSip.dll": SDK_BASE + "appxsip.dll",
    "kits/x64/AppxPackaging.dll": SDK_BASE + "appxpackaging.dll",
    "kits/x64/OpcServices.dll": SDK_BASE + "opcservices.dll",
    "kits/x64/mssign32.dll": SDK_BASE + "mssign32.dll",
    "kits/x64/wintrust.dll": SDK_BASE + "wintrust.dll",
    "kits/x64/wintrust.dll.ini": SDK_BASE + "wintrust.dll.ini",
    "kits/x64/Microsoft.Windows.Build.Appx.AppxSip.dll.manifest":
        SDK_BASE + "Microsoft.Windows.Build.Appx.AppxSip.dll.manifest",
    "kits/x64/Microsoft.Windows.Build.Appx.AppxPackaging.dll.manifest":
        SDK_BASE + "Microsoft.Windows.Build.Appx.AppxPackaging.dll.manifest",
    "kits/x64/Microsoft.Windows.Build.Appx.OpcServices.dll.manifest":
        SDK_BASE + "Microsoft.Windows.Build.Appx.OpcServices.dll.manifest",
    "kits/x64/Microsoft.Windows.Build.Signing.mssign32.dll.manifest":
        SDK_BASE + "Microsoft.Windows.Build.Signing.mssign32.dll.manifest",
    "kits/x64/Microsoft.Windows.Build.Signing.wintrust.dll.manifest":
        SDK_BASE + "Microsoft.Windows.Build.Signing.wintrust.dll.manifest",
    "kits/x64/makecat.exe": SDK_BASE + "makecat.exe",
    "kits/x64/makecat.exe.manifest": SDK_BASE + "makecat.exe.manifest",
}
KIT_REPO_FILES = {
    "tools/build/prepare_display_test.ps1": Path(__file__).with_name("prepare_display_test.ps1"),
    "tools/build/build_display_package_wdk.ps1": Path(__file__).with_name("build_display_package_wdk.ps1"),
    "guest/windows/drivers/display/install-display.ps1":
        Path(__file__).resolve().parents[2] / "guest/windows/drivers/display/install-display.ps1",
}
KIT_COMMENT = "Local Windows display-driver test kit; not a WDK-certified driver package"
SOURCES_TEXT = f"""Local development files for Open Desktop's Windows display-driver test.

This kit is for local development and must not be redistributed. It does not
make the included driver WDK-certified, HLK-tested, or production-signed.

WDK package: {WDK_ID} {WDK_VERSION}
WDK source: https://www.nuget.org/packages/{WDK_ID}/{WDK_VERSION}
WDK archive SHA-256: {WDK_SHA256}
WDK license: WDK-LICENSE.txt (copied from the package's LICENSE.txt)

SDK package: {SDK_ID} {SDK_VERSION}
SDK source: https://www.nuget.org/packages/{SDK_ID}/{SDK_VERSION}
SDK archive SHA-256: {SDK_SHA256}
SDK license and terms: https://aka.ms/WinSDKLicenseURL
"""


class KitError(Exception):
    pass


def require_regular(path: Path, label: str) -> None:
    delivery.regular_entry(path, directory=False, label=label)


def copy_checked(source: Path, destination: Path) -> None:
    require_regular(source, "source")
    destination.parent.mkdir(parents=True, exist_ok=True)
    delivery.copy_regular(source, destination)


def validate_archive(path: Path, expected_hash: str, package_id: str, version: str) -> zipfile.ZipFile:
    require_regular(path, "archive")
    if delivery.digest(path) != expected_hash:
        raise KitError(f"{package_id} archive SHA-256 mismatch")
    archive = zipfile.ZipFile(path)
    nuspecs = [name for name in archive.namelist() if name.endswith(".nuspec")]
    if len(nuspecs) != 1:
        archive.close()
        raise KitError(f"{package_id} archive must contain exactly one nuspec")
    metadata = archive.read(nuspecs[0]).decode("utf-8-sig", "strict")
    if not re.search(rf"<id>\s*{re.escape(package_id)}\s*</id>", metadata, re.I):
        archive.close()
        raise KitError(f"unexpected NuGet package id in {package_id} archive")
    if not re.search(rf"<version>\s*{re.escape(version)}\s*</version>", metadata, re.I):
        archive.close()
        raise KitError(f"unexpected NuGet package version in {package_id} archive")
    return archive


def copy_allowlisted_archive(archive: zipfile.ZipFile, files: dict[str, str], root: Path) -> None:
    for destination, member in files.items():
        matches = [info for info in archive.infolist() if info.filename == member]
        if len(matches) != 1:
            raise KitError(f"archive member missing or duplicated: {member}")
        info = matches[0]
        mode = stat.S_IFMT(info.external_attr >> 16)
        if info.flag_bits & 1 or (mode and mode != stat.S_IFREG):
            raise KitError(f"archive member is encrypted or not a regular file: {member}")
        target = root / "OD8" / destination
        target.parent.mkdir(parents=True, exist_ok=True)
        with archive.open(info, "r") as reader, target.open("xb") as writer:
            shutil.copyfileobj(reader, writer)


def has_pe_certificate_table(path: Path) -> bool:
    """Return whether a PE32/PE32+ input has an Authenticode certificate table."""
    data = path.read_bytes()
    if len(data) < 64 or data[:2] != b"MZ":
        raise KitError(f"driver input is not a PE file: {path.name}")
    pe_offset = int.from_bytes(data[0x3C:0x40], "little")
    if pe_offset + 24 > len(data) or data[pe_offset:pe_offset + 4] != b"PE\0\0":
        raise KitError(f"driver input has an invalid PE header: {path.name}")
    optional_size = int.from_bytes(data[pe_offset + 20:pe_offset + 22], "little")
    optional = pe_offset + 24
    if optional + optional_size > len(data) or optional_size < 112:
        raise KitError(f"driver input has an invalid PE optional header: {path.name}")
    magic = int.from_bytes(data[optional:optional + 2], "little")
    directory_base = 96 if magic == 0x10B else 112 if magic == 0x20B else None
    if directory_base is None or directory_base + 8 * 5 > optional_size:
        raise KitError(f"driver input has an unsupported PE optional header: {path.name}")
    count = int.from_bytes(data[optional + directory_base - 4:optional + directory_base], "little")
    if count <= 4:
        return False
    cert = optional + directory_base + 8 * 4
    cert_offset = int.from_bytes(data[cert:cert + 4], "little")
    cert_size = int.from_bytes(data[cert + 4:cert + 8], "little")
    if cert_offset == 0 and cert_size == 0:
        return False
    if cert_offset == 0 or cert_size == 0 or cert_offset + cert_size > len(data):
        raise KitError(f"driver input has a malformed PE certificate table: {path.name}")
    return True


def copy_kit(source_root: Path, wdk_zip: Path, sdk_zip: Path, readme: Path | None,
             stage: Path) -> dict[str, str]:
    source_root = source_root.expanduser().absolute()
    delivery.require_exact_files(source_root, DRIVER_INPUTS, "--source-root")
    for name in DRIVER_INPUTS:
        source = source_root / name
        target = stage / "OD8/driver" / name
        copy_checked(source, target)
        if name.lower().endswith((".sys", ".exe")) and has_pe_certificate_table(target):
            raise KitError(f"signed driver input is not accepted: {name}")

    with tempfile.TemporaryDirectory(prefix="od-display-toolchain-") as temporary:
        private = Path(temporary)
        private_wdk = private / "wdk.nupkg"
        private_sdk = private / "sdk.nupkg"
        delivery.copy_regular(wdk_zip.expanduser().absolute(), private_wdk)
        delivery.copy_regular(sdk_zip.expanduser().absolute(), private_sdk)
        wdk = validate_archive(private_wdk, WDK_SHA256, WDK_ID, WDK_VERSION)
        try:
            sdk = validate_archive(private_sdk, SDK_SHA256, SDK_ID, SDK_VERSION)
        except Exception:
            wdk.close()
            raise
        try:
            copy_allowlisted_archive(wdk, WDK_FILES, stage)
            copy_allowlisted_archive(sdk, SDK_FILES, stage)
        finally:
            wdk.close()
            sdk.close()

    for relative, source in KIT_REPO_FILES.items():
        copy_checked(source, stage / "OD8" / relative)
    if readme is not None:
        copy_checked(readme.expanduser().absolute(), stage / "OD8/START.txt")
    else:
        (stage / "OD8/START.txt").write_text(
            "Open Desktop display-driver local test kit.\n"
            "Run tools\\build\\prepare_display_test.ps1 from an elevated PowerShell.\n"
            "This is a local test package, not a WDK-certified driver.\n",
            encoding="utf-8",
        )
    (stage / "OD8/TOOLCHAIN-SOURCES.txt").write_text(SOURCES_TEXT, encoding="utf-8")

    return {
        path.relative_to(stage).as_posix(): delivery.digest(path)
        for path in sorted((stage / "OD8").rglob("*")) if path.is_file()
    }


def make_disk(source_root: Path, wdk_archive: Path, sdk_archive: Path, image_tool: Path,
              disk: Path, readme: Path | None = None) -> None:
    image = image_tool.expanduser().absolute()
    output = disk.expanduser().absolute()
    if output.exists() or output.is_symlink():
        raise KitError(f"refusing to replace existing disk: {output}")
    require_regular(image, "--image-tool")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="od-display-test-kit-") as temporary:
        root = Path(temporary)
        kit = root / "payload"
        kit.mkdir()
        hashes = copy_kit(source_root, wdk_archive, sdk_archive, readme, kit)
        rows = [
            {"path": path, "source": path, "sha256": digest,
             "origin": "local Windows display-driver test kit file"}
            for path, digest in sorted(hashes.items())
        ]
        manifest = {
            "version": 1,
            "comment": KIT_COMMENT,
            "spare_mib": 16,
            "files": rows,
        }
        for row in rows:
            source = kit / row["source"]
            if delivery.digest(source) != row["sha256"]:
                raise KitError(f"staged file hash changed: {row['path']}")
        manifest_path = kit / delivery.DELIVERY_MANIFEST
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        delivery.run_image_tool(image, manifest_path, output)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-root", type=Path, required=True)
    parser.add_argument("--wdk-archive", type=Path, required=True)
    parser.add_argument("--sdk-archive", type=Path, required=True)
    parser.add_argument("--image-tool", type=Path, required=True)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--readme", type=Path, help="user instructions copied to OD8/START.txt")
    args = parser.parse_args(argv)
    try:
        make_disk(args.source_root, args.wdk_archive, args.sdk_archive,
                  args.image_tool, args.disk, args.readme)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile, KitError,
            delivery.DeliveryError) as error:
        print(f"make_display_test_kit: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

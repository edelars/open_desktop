#!/usr/bin/env python3
"""Create or verify a locally test-signed Open Desktop display package.

This macOS path signs the PE files with a short-lived, self-signed test
certificate. It deliberately does not create a Windows driver catalog; use
build_display_package_wdk.ps1 on a Windows WDK host for a real CAT.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


FILES = ("oddisplay.sys", "oddisplay.inf", "odresize.exe")
CERT_NAME = "oddisplay.cer"
MANIFEST_NAME = "oddisplay.package.json"
INSTALLER_NAME = "install-display.ps1"
CERT_DAYS = 21


class PackageError(Exception):
    pass


def executable(name: str) -> str:
    found = shutil.which(name)
    if found is None:
        raise PackageError(f"required tool not found on PATH: {name}")
    return found


def invoke(args: list[str]) -> None:
    print("+ " + " ".join(args), flush=True)
    result = subprocess.run(args, check=False)
    if result.returncode:
        raise PackageError(f"command failed ({result.returncode}): {args[0]}")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def regular_file(path: Path, label: str) -> None:
    if path.is_symlink() or not path.is_file():
        raise PackageError(f"{label} must be a regular non-symlink file: {path}")


def validate_layout(source: Path, output: Path) -> None:
    if source.is_symlink() or not source.is_dir():
        raise PackageError(f"source root must be a directory, not a symlink: {source}")
    if output.is_symlink():
        raise PackageError(f"output directory must not be a symlink: {output}")
    if output.exists():
        raise PackageError(f"output directory must be new: {output}")
    for name in FILES:
        regular_file(source / name, "input")
        if (output / name).exists() or (output / name).is_symlink():
            raise PackageError(f"refusing to replace existing output: {output / name}")
    for name in (CERT_NAME, MANIFEST_NAME):
        if (output / name).exists() or (output / name).is_symlink():
            raise PackageError(f"refusing to replace existing output: {output / name}")
    if source.resolve() == output.resolve():
        raise PackageError("source and output directories must be different")


def sign_pe(osslsigncode: str, certificate: Path, private_key: Path,
            source: Path, destination: Path, description: str) -> None:
    invoke([osslsigncode, "sign", "-certs", str(certificate), "-key",
            str(private_key), "-n", description, "-in", str(source),
            "-out", str(destination)])
    invoke([osslsigncode, "verify", "-CAfile", str(certificate),
            "-in", str(destination)])


def build(source_root: Path, output_dir: Path) -> None:
    source = source_root.expanduser().absolute()
    output = output_dir.expanduser().absolute()
    validate_layout(source, output)
    openssl = executable("openssl")
    osslsigncode = executable("osslsigncode")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="oddisplay-package-", dir=output.parent) as staging:
        stage_root = Path(staging)
        stage = stage_root / "package"
        stage.mkdir()
        # The key, PEM certificate, and intermediate files never enter the output.
        with tempfile.TemporaryDirectory(prefix="signing-", dir=stage_root) as temporary:
            work = Path(temporary)
            key = work / "test-signing-key.pem"
            pem_cert = work / "test-signing-cert.pem"
            der_cert = work / CERT_NAME
            invoke([openssl, "genpkey", "-algorithm", "RSA", "-pkeyopt",
                    "rsa_keygen_bits:3072", "-out", str(key)])
            invoke([openssl, "req", "-new", "-x509", "-key", str(key),
                    "-sha256", "-days", str(CERT_DAYS), "-subj",
                    "/CN=Open Desktop Temporary Test Driver Signing",
                    "-addext", "keyUsage=critical,digitalSignature",
                    "-addext", "extendedKeyUsage=codeSigning", "-out", str(pem_cert)])
            invoke([openssl, "x509", "-in", str(pem_cert), "-outform", "DER",
                    "-out", str(der_cert)])

            for name, description in (("oddisplay.sys", "Open Desktop test display driver"),
                                      ("odresize.exe", "Open Desktop test resize helper")):
                sign_pe(osslsigncode, pem_cert, key, source / name,
                        stage / name, description)

            # The INF remains byte-for-byte identical to the supplied build input.
            shutil.copyfile(source / "oddisplay.inf", stage / "oddisplay.inf")
            shutil.copyfile(der_cert, stage / CERT_NAME)
            installer_source = Path(__file__).resolve().parents[2] / "guest/windows/drivers/display" / INSTALLER_NAME
            regular_file(installer_source, "installer")
            shutil.copyfile(installer_source, stage / INSTALLER_NAME)

        manifest = {
            "format": "open-desktop-test-driver-package-v1",
            "signature_mode": "self-signed-test-authenticode",
            "certificate_days": CERT_DAYS,
            "files": {name: {"sha256": sha256(stage / name)} for name in FILES},
            CERT_NAME: {"sha256": sha256(stage / CERT_NAME)},
            INSTALLER_NAME: {"sha256": sha256(stage / INSTALLER_NAME)},
            "catalog": None,
            "catalog_note": "A real PnP CAT requires Windows WDK Inf2Cat; see build_display_package_wdk.ps1.",
        }
        manifest_path = stage / MANIFEST_NAME
        manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n",
                                 encoding="utf-8")
        verify(stage)
        os.replace(stage, output)


def verify(package_dir: Path) -> None:
    package = package_dir.expanduser().absolute()
    if package.is_symlink() or not package.is_dir():
        raise PackageError(f"package directory must be a directory, not a symlink: {package}")
    manifest_path = package / MANIFEST_NAME
    regular_file(manifest_path, "manifest")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict):
        raise PackageError("package manifest must be a JSON object")
    if manifest.get("format") != "open-desktop-test-driver-package-v1":
        raise PackageError("unsupported package manifest format")
    file_hashes = manifest.get("files")
    if not isinstance(file_hashes, dict):
        raise PackageError("package manifest file hashes are malformed")
    for name in (*FILES, CERT_NAME, INSTALLER_NAME):
        path = package / name
        regular_file(path, "package file")
        if name in FILES:
            row = file_hashes.get(name)
        else:
            row = manifest.get(name)
        expected = row.get("sha256") if isinstance(row, dict) else None
        if not isinstance(expected, str) or sha256(path) != expected:
            raise PackageError(f"package hash mismatch: {name}")

    openssl = executable("openssl")
    osslsigncode = executable("osslsigncode")
    with tempfile.TemporaryDirectory(prefix="oddisplay-verify-") as temporary:
        pem_cert = Path(temporary) / "package-cert.pem"
        invoke([openssl, "x509", "-inform", "DER", "-in", str(package / CERT_NAME),
                "-out", str(pem_cert)])
        for name in ("oddisplay.sys", "odresize.exe"):
            invoke([osslsigncode, "verify", "-CAfile", str(pem_cert),
                    "-in", str(package / name)])


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-root", type=Path,
                        help="directory containing unsigned oddisplay.sys, oddisplay.inf, odresize.exe")
    parser.add_argument("--output-dir", type=Path,
                        help="new directory for the signed package")
    parser.add_argument("--verify-package", type=Path,
                        help="verify hashes and Authenticode signatures in an existing package")
    args = parser.parse_args(argv)
    try:
        if args.verify_package:
            if args.source_root or args.output_dir:
                parser.error("--verify-package cannot be combined with build options")
            verify(args.verify_package)
        else:
            if not args.source_root or not args.output_dir:
                parser.error("--source-root and --output-dir are required for package creation")
            build(args.source_root, args.output_dir)
    except (OSError, ValueError, json.JSONDecodeError, PackageError) as error:
        print(f"build_display_package: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

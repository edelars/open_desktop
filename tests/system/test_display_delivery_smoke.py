"""Small synthetic tests for display package inventory and EFI record parsing."""

from __future__ import annotations

import hashlib
import json
import tempfile
import unittest
from pathlib import Path

import display_delivery_smoke as smoke


class DisplayDeliverySmokeTests(unittest.TestCase):
    def make_package(self, root: Path, *, wdk: bool) -> tuple[Path, dict[str, bytes]]:
        package = root / "package"
        package.mkdir()
        names = set(smoke.delivery_disk.PAYLOAD_NAMES)
        if wdk:
            names.add("oddisplay.cat")
        contents = {name: (f"synthetic unsigned fixture:{name}\n").encode() for name in names}
        for name, data in contents.items():
            (package / name).write_bytes(data)

        if wdk:
            rows = {name: hashlib.sha256(data).hexdigest() for name, data in contents.items()}
            manifest = {
                "format": "open-desktop-test-driver-package-wdk-v1",
                "files": rows,
            }
        else:
            rows = {
                name: {"sha256": hashlib.sha256(contents[name]).hexdigest()}
                for name in smoke.delivery_disk.package_builder.FILES
            }
            manifest = {
                "format": "open-desktop-test-driver-package-v1",
                "files": rows,
                "oddisplay.cer": {
                    "sha256": hashlib.sha256(contents["oddisplay.cer"]).hexdigest()
                },
                "install-display.ps1": {
                    "sha256": hashlib.sha256(contents["install-display.ps1"]).hexdigest()
                },
            }
        (package / smoke.delivery_disk.PACKAGE_MANIFEST).write_text(
            json.dumps(manifest), encoding="utf-8"
        )
        return package, contents

    def test_accepts_six_file_diagnostic_package(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            package, contents = self.make_package(Path(temporary), wdk=False)
            identities, wdk = smoke.source_package_identity(package)
        self.assertFalse(wdk)
        self.assertEqual(len(identities), 6)
        self.assertEqual(set(identities) - {smoke.delivery_disk.PACKAGE_MANIFEST}, set(contents))

    def test_accepts_seven_file_wdk_package_with_catalog(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            package, contents = self.make_package(Path(temporary), wdk=True)
            identities, wdk = smoke.source_package_identity(package)
        self.assertTrue(wdk)
        self.assertEqual(len(identities), 7)
        self.assertIn("oddisplay.cat", identities)
        self.assertEqual(set(identities) - {smoke.delivery_disk.PACKAGE_MANIFEST}, set(contents))

    def test_rejects_catalog_in_diagnostic_package(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            package, _ = self.make_package(Path(temporary), wdk=False)
            (package / "oddisplay.cat").write_bytes(b"synthetic catalog")
            with self.assertRaisesRegex(
                smoke.delivery_disk.DeliveryError,
                "package directory must contain exactly.*oddisplay.cat",
            ):
                smoke.source_package_identity(package)

    def test_rejects_missing_catalog_in_wdk_package(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            package, _ = self.make_package(Path(temporary), wdk=True)
            (package / "oddisplay.cat").unlink()
            with self.assertRaisesRegex(
                smoke.delivery_disk.DeliveryError,
                "package directory must contain exactly.*oddisplay.cat",
            ):
                smoke.source_package_identity(package)

    def test_rejects_unexpected_package_file(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            package, _ = self.make_package(Path(temporary), wdk=False)
            (package / "unexpected.bin").write_bytes(b"unexpected")
            with self.assertRaisesRegex(
                smoke.delivery_disk.DeliveryError,
                "package directory must contain exactly.*unexpected.bin",
            ):
                smoke.source_package_identity(package)

    def test_rejects_duplicate_manifest_keys(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            package, _ = self.make_package(Path(temporary), wdk=False)
            path = package / smoke.delivery_disk.PACKAGE_MANIFEST
            original = path.read_text(encoding="utf-8")
            path.write_text(original.replace("{", '{"format":"duplicate",', 1), encoding="utf-8")
            with self.assertRaises(smoke.delivery_disk.DeliveryError):
                smoke.source_package_identity(package)

    def test_com1_records_compare_sizes_and_hashes(self) -> None:
        expected = {"oddisplay.sys": (23, "a" * 64)}
        output = b"OD8-DISPLAY-FILE oddisplay.sys 23 " + b"a" * 64 + b"\r\n"
        observed = smoke.parse_records(output)
        smoke.compare_records(observed, expected)
        with self.assertRaisesRegex(RuntimeError, "differs from source package"):
            smoke.compare_records({"oddisplay.sys": (22, "b" * 64)}, expected)

    def test_rejects_malformed_duplicate_missing_and_unexpected_com1_records(self) -> None:
        line = b"OD8-DISPLAY-FILE oddisplay.sys 23 " + b"a" * 64
        with self.assertRaisesRegex(RuntimeError, "malformed EFI package record"):
            smoke.parse_records(b"OD8-DISPLAY-FILE oddisplay.sys nope " + b"a" * 64 + b"\r\n")
        with self.assertRaisesRegex(RuntimeError, "duplicate EFI package record"):
            smoke.parse_records(line + b"\r\n" + line + b"\r\n")
        expected = {"oddisplay.sys": (23, "a" * 64)}
        with self.assertRaisesRegex(RuntimeError, "record names differ"):
            smoke.compare_records({}, expected)
        with self.assertRaisesRegex(RuntimeError, "record names differ"):
            smoke.compare_records({"extra.bin": (1, "b" * 64)}, expected)


if __name__ == "__main__":
    unittest.main()

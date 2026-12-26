import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import make_display_delivery_disk as delivery


class DisplayDeliveryTests(unittest.TestCase):
    def make_pe_package(self, root: Path) -> Path:
        package = root / "package"
        package.mkdir()
        files = {name: ("fixture-" + name).encode()
                 for name in (*delivery.PAYLOAD_NAMES, "oddisplay.cer")}
        for name, data in files.items():
            (package / name).write_bytes(data)
        manifest = {
            "format": "open-desktop-test-driver-package-v1",
            "files": {name: {"sha256": hashlib.sha256((package / name).read_bytes()).hexdigest()}
                      for name in ("oddisplay.sys", "oddisplay.inf", "odresize.exe")},
            "oddisplay.cer": {"sha256": hashlib.sha256((package / "oddisplay.cer").read_bytes()).hexdigest()},
            "install-display.ps1": {"sha256": hashlib.sha256((package / "install-display.ps1").read_bytes()).hexdigest()},
            "catalog": None,
        }
        (package / delivery.PACKAGE_MANIFEST).write_text(json.dumps(manifest), encoding="utf-8")
        return package

    def test_pe_package_is_diagnostic_without_catalog(self):
        with tempfile.TemporaryDirectory() as temporary:
            package = self.make_pe_package(Path(temporary))
            _, wdk = delivery.validate_package(package)
            self.assertFalse(wdk)

    def test_package_hash_mismatch_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            package = self.make_pe_package(Path(temporary))
            (package / "oddisplay.inf").write_bytes(b"changed")
            with self.assertRaisesRegex(delivery.DeliveryError, "hash mismatch: oddisplay.inf"):
                delivery.validate_package(package)

    def test_unrecognized_package_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            (package / delivery.PACKAGE_MANIFEST).write_text(
                json.dumps({"format": "zip-manifest-is-not-a-package"}), encoding="utf-8")
            with self.assertRaisesRegex(delivery.DeliveryError, "unsupported"):
                delivery.validate_package(package)

    def test_malformed_manifest_field_types_are_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            (package / delivery.PACKAGE_MANIFEST).write_text(
                json.dumps({"format": "open-desktop-test-driver-package-v1", "files": []}),
                encoding="utf-8")
            with self.assertRaisesRegex(delivery.DeliveryError, "hashes are missing"):
                delivery.validate_package(package)

    def test_make_disk_verifies_and_uses_staged_files_after_source_replacement(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = self.make_pe_package(root)
            image_tool = root / "od-image-tool"
            image_tool.write_bytes(b"stub")
            output = root / "disk.raw"
            verified_paths = []

            def verify_staged(staged, wdk):
                verified_paths.append(staged)
                self.assertFalse(wdk)
                self.assertEqual((staged / "oddisplay.sys").read_bytes(), b"fixture-oddisplay.sys")
                (package / "oddisplay.sys").write_bytes(b"replaced-after-copy")

            def image_tool_call(command, check=False):
                manifest = json.loads(Path(command[2]).read_text(encoding="utf-8"))
                sys_row = next(row for row in manifest["files"]
                               if row["path"] == "OD8/Display/oddisplay.sys")
                staged_sys = Path(command[2]).parent / "oddisplay.sys"
                self.assertEqual(delivery.digest(staged_sys), sys_row["sha256"])
                self.assertEqual(staged_sys.read_bytes(), b"fixture-oddisplay.sys")
                return SimpleNamespace(returncode=0)

            with patch.object(delivery, "verify_stage", side_effect=verify_staged) as verify_mock, \
                    patch.object(delivery.subprocess, "run", side_effect=image_tool_call):
                delivery.make_disk(package, image_tool, output)
            verify_mock.assert_called_once()
            self.assertEqual(len(verified_paths), 1)

    def test_bad_pe_signature_returns_failure_without_running_image_tool(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = self.make_pe_package(root)
            (package / "oddisplay.sys").write_bytes(b"tampered but rehashed")
            manifest_path = package / delivery.PACKAGE_MANIFEST
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            manifest["files"]["oddisplay.sys"]["sha256"] = hashlib.sha256(
                (package / "oddisplay.sys").read_bytes()).hexdigest()
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            image_tool = root / "od-image-tool"
            image_tool.write_bytes(b"stub")
            output = root / "disk.raw"

            with patch.object(delivery.package_builder, "verify",
                              side_effect=delivery.package_builder.PackageError("signature rejected")), \
                    patch.object(delivery.subprocess, "run") as run_image_tool:
                result = delivery.main(["--package-dir", str(package),
                                        "--image-tool", str(image_tool),
                                        "--disk", str(output)])
            self.assertEqual(result, 1)
            run_image_tool.assert_not_called()
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()

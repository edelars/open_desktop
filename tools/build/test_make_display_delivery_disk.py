import hashlib
import json
import shutil
import tempfile
import io
import unittest
from pathlib import Path
from types import SimpleNamespace
from contextlib import redirect_stdout
from unittest.mock import patch

import make_display_delivery_disk as delivery


class DisplayDeliveryTests(unittest.TestCase):
    @staticmethod
    def make_pe_package(root: Path) -> Path:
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


class VerifiedWdkExportTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.package = self.root / "wdk-package"
        self.contents = self.make_wdk_package(self.package)
        self.image_tool = self.root / "od-image-tool"
        self.image_tool.write_bytes(b"synthetic tool marker")
        self.export_number = 0
        self.disk = self.root / "disk.raw"

    def tearDown(self):
        self.temporary.cleanup()

    def make_wdk_package(self, package: Path) -> dict[str, bytes]:
        package.mkdir(parents=True)
        names = (*delivery.PAYLOAD_NAMES, "oddisplay.cat")
        contents = {name: ("unsigned unit fixture:" + name + "\n").encode() for name in names}
        for name, data in contents.items():
            (package / name).write_bytes(data)
        manifest = {
            "format": "open-desktop-test-driver-package-wdk-v1",
            "files": {name: hashlib.sha256(data).hexdigest() for name, data in contents.items()},
        }
        (package / delivery.PACKAGE_MANIFEST).write_text(json.dumps(manifest), encoding="utf-8")
        return contents

    def make_export(self) -> tuple[Path, str]:
        self.export_number += 1
        output = self.root / f"export-{self.export_number}"
        with patch.object(delivery, "verify_wdk_signatures") as verify:
            pin = delivery.export_verified_wdk(self.package, output)
        verify.assert_called_once()
        self.assertNotEqual(verify.call_args.args[0].resolve(), self.package.resolve())
        return output, pin

    def make_pe_fixture(self) -> Path:
        holder = self.root / "pe-fixture"
        holder.mkdir()
        return DisplayDeliveryTests.make_pe_package(holder)

    def run_image_tool(self, export: Path, pin: str) -> None:
        def image_tool_call(command, check=False):
            manifest_path = Path(command[-2])
            disk_path = Path(command[-1])
            self.assertNotEqual(manifest_path.parent.resolve(), export.resolve())
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            for row in manifest["files"]:
                source = manifest_path.parent / row["source"]
                self.assertTrue(source.is_file())
                self.assertTrue(source.resolve().is_relative_to(manifest_path.parent.resolve()))
            disk_path.write_bytes(b"synthetic raw disk")
            return SimpleNamespace(returncode=0)

        with patch.object(delivery.subprocess, "run", side_effect=image_tool_call):
            delivery.make_disk_from_export(export, pin, self.image_tool, self.disk)
        self.assertEqual(self.disk.read_bytes(), b"synthetic raw disk")

    def test_export_returns_pin_for_exact_seven_file_wdk_package(self):
        output, pin = self.make_export()
        self.assertEqual({item.name for item in output.iterdir()}, {"package", "delivery-manifest.json"})
        package = output / "package"
        self.assertEqual(
            {item.name for item in package.iterdir()},
            set(self.contents) | {delivery.PACKAGE_MANIFEST},
        )
        for name, data in self.contents.items():
            self.assertEqual((package / name).read_bytes(), data)
        manifest_path = output / "delivery-manifest.json"
        self.assertEqual(hashlib.sha256(manifest_path.read_bytes()).hexdigest(), pin)
        rows = json.loads(manifest_path.read_text(encoding="utf-8"))["files"]
        self.assertEqual(
            {row["source"] for row in rows},
            {f"package/{name}" for name in (*self.contents, delivery.PACKAGE_MANIFEST)},
        )

    def test_export_refuses_pe_missing_output_and_does_not_overwrite(self):
        with patch.object(delivery, "verify_wdk_signatures") as verify:
            with self.assertRaises(delivery.DeliveryError):
                delivery.export_verified_wdk(self.make_pe_fixture(), self.root / "pe-export")
            verify.assert_not_called()
            with self.assertRaises(FileNotFoundError):
                delivery.export_verified_wdk(self.root / "missing-package", self.root / "missing-export")

        existing = self.root / "existing-export"
        existing.mkdir()
        marker = existing / "keep.txt"
        marker.write_text("original", encoding="utf-8")
        with patch.object(delivery, "verify_wdk_signatures") as verify:
            with self.assertRaises(delivery.DeliveryError):
                delivery.export_verified_wdk(self.package, existing)
            verify.assert_not_called()
        self.assertEqual(marker.read_text(encoding="utf-8"), "original")

    def test_export_refuses_older_python_before_signature_check(self):
        output = self.root / "old-python-export"
        fake_os = SimpleNamespace(name="nt")
        fake_sys = SimpleNamespace(version_info=(3, 12, 9))
        with patch.object(delivery, "os", fake_os), \
                patch.object(delivery, "sys", fake_sys), \
                patch.object(delivery, "verify_wdk_signatures") as verify:
            with self.assertRaisesRegex(delivery.DeliveryError, r"Python 3\.13"):
                delivery.export_verified_wdk(self.package, output)
        verify.assert_not_called()
        self.assertFalse(output.exists())

    def test_export_verification_failure_or_staged_manifest_change_leaves_no_output(self):
        output = self.root / "failed-export"
        with patch.object(delivery, "verify_wdk_signatures", side_effect=delivery.DeliveryError("signature rejected")):
            with self.assertRaisesRegex(delivery.DeliveryError, "signature rejected"):
                delivery.export_verified_wdk(self.package, output)
        self.assertFalse(output.exists())

        def alter_staged_manifest(staged: Path):
            path = staged / delivery.PACKAGE_MANIFEST
            path.write_bytes(path.read_bytes() + b"\n")

        changed_output = self.root / "changed-export"
        with patch.object(delivery, "verify_wdk_signatures", side_effect=alter_staged_manifest):
            with self.assertRaises(delivery.DeliveryError):
                delivery.export_verified_wdk(self.package, changed_output)
        self.assertFalse(changed_output.exists())

    def test_export_rejects_extra_and_symlink_source_entries(self):
        extra = self.root / "extra-package"
        shutil.copytree(self.package, extra)
        (extra / "foreign.bin").write_bytes(b"foreign")
        with patch.object(delivery, "verify_wdk_signatures"):
            with self.assertRaises(delivery.DeliveryError):
                delivery.export_verified_wdk(extra, self.root / "extra-export")

        linked = self.root / "linked-package"
        shutil.copytree(self.package, linked)
        (linked / "oddisplay.cat").unlink()
        (linked / "oddisplay.cat").symlink_to(self.package / "oddisplay.cat")
        with patch.object(delivery, "verify_wdk_signatures"):
            with self.assertRaises(delivery.DeliveryError):
                delivery.export_verified_wdk(linked, self.root / "linked-export")

    def test_import_rejects_missing_malformed_and_wrong_export_pin(self):
        export, pin = self.make_export()
        for invalid in ("", "not-a-sha256", "0" * 64 if pin != "0" * 64 else "1" * 64):
            with self.subTest(pin=invalid):
                with self.assertRaises(delivery.DeliveryError):
                    delivery.make_disk_from_export(export, invalid, self.image_tool, self.disk)
        with self.assertRaises(SystemExit) as missing_pin:
            delivery.main(["--from-verified-export", str(export),
                           "--image-tool", str(self.image_tool), "--disk", str(self.disk)])
        self.assertEqual(missing_pin.exception.code, 2)
        self.assertFalse(self.disk.exists())

    def test_import_rejects_package_catalog_manifest_and_inventory_tampering(self):
        cases = ("oddisplay.sys", "oddisplay.cat", delivery.PACKAGE_MANIFEST, "delivery-manifest.json")
        for name in cases:
            with self.subTest(name=name):
                export, pin = self.make_export()
                target = export / name if name == "delivery-manifest.json" else export / "package" / name
                suffix = b"\n" if name == delivery.PACKAGE_MANIFEST else b"tampered"
                target.write_bytes(target.read_bytes() + suffix)
                with patch.object(delivery.subprocess, "run") as image_tool:
                    with self.assertRaises(delivery.DeliveryError):
                        delivery.make_disk_from_export(export, pin, self.image_tool, self.disk)
                    image_tool.assert_not_called()
                self.assertFalse(self.disk.exists())

        export, pin = self.make_export()
        (export / "package" / "oddisplay.cat").unlink()
        with self.assertRaises(delivery.DeliveryError):
            delivery.make_disk_from_export(export, pin, self.image_tool, self.disk)

        export, pin = self.make_export()
        (export / "package" / "foreign.bin").write_bytes(b"foreign")
        with self.assertRaises(delivery.DeliveryError):
            delivery.make_disk_from_export(export, pin, self.image_tool, self.disk)

    def test_import_rejects_symlink_and_foreign_source_path(self):
        export, pin = self.make_export()
        cat = export / "package" / "oddisplay.cat"
        cat.unlink()
        cat.symlink_to(self.package / "oddisplay.cat")
        with self.assertRaises(delivery.DeliveryError):
            delivery.make_disk_from_export(export, pin, self.image_tool, self.disk)

        export, _ = self.make_export()
        manifest_path = export / "delivery-manifest.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest["files"][0]["source"] = "../outside/oddisplay.sys"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        pin = hashlib.sha256(manifest_path.read_bytes()).hexdigest()
        with self.assertRaises(delivery.DeliveryError):
            delivery.make_disk_from_export(export, pin, self.image_tool, self.disk)

    def test_import_uses_exported_snapshot_and_image_tool_staging_only(self):
        export, pin = self.make_export()
        original = (export / "package" / "oddisplay.sys").read_bytes()
        (self.package / "oddisplay.sys").write_bytes(b"changed source after export")
        self.run_image_tool(export, pin)
        self.assertEqual((export / "package" / "oddisplay.sys").read_bytes(), original)

    def test_cli_dispatches_both_modes(self):
        output = self.root / "cli-export"
        exported_stdout = io.StringIO()
        with redirect_stdout(exported_stdout), patch.object(
            delivery, "export_verified_wdk", return_value="a" * 64
        ) as export_call:
            self.assertEqual(delivery.main(["--package-dir", str(self.package),
                                            "--export-verified-wdk", str(output)]), 0)
        export_call.assert_called_once_with(Path(self.package), Path(output))
        self.assertIn("a" * 64, exported_stdout.getvalue())

        imported_stdout = io.StringIO()
        with redirect_stdout(imported_stdout), patch.object(
            delivery, "make_disk_from_export"
        ) as import_call:
            self.assertEqual(delivery.main(["--from-verified-export", str(output),
                                            "--export-sha256", "a" * 64,
                                            "--image-tool", str(self.image_tool),
                                            "--disk", str(self.disk)]), 0)
        import_call.assert_called_once_with(Path(output), "a" * 64, Path(self.image_tool), Path(self.disk))


if __name__ == "__main__":
    unittest.main()

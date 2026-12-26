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

    def test_installed_bundle_mode_requires_a_seed_input(self) -> None:
        smoke.validate_mode_args(True, Path("installed-fixture.efi"))
        smoke.validate_mode_args(
            True, Path("installed-fixture.efi"), Path("OpenDesktopPackageTests.xctest")
        )
        smoke.validate_mode_args(False, None)
        with self.assertRaisesRegex(ValueError, "requires --seed-efi-bin"):
            smoke.validate_mode_args(True, None)
        with self.assertRaisesRegex(ValueError, "requires --installed-bundle"):
            smoke.validate_mode_args(False, Path("installed-fixture.efi"))
        with self.assertRaisesRegex(ValueError, "--dual-display-xctest requires --installed-bundle"):
            smoke.validate_mode_args(False, None, Path("OpenDesktopPackageTests.xctest"))

    def test_installed_report_accepts_only_clean_shutdown_and_published_state(self) -> None:
        report = {
            "status": "completed",
            "exit": "stopped",
            "stop_reason": "Shutdown",
            "reset_restarts": 0,
            "tpm_state": {"written": True},
            "state_publication": {"published": True},
        }
        smoke.validate_shutdown_report(
            report,
            "synthetic installed run",
            require_state_publication=True,
            require_reset_restarts=True,
        )
        for field, value in (
            ("status", "run_error"),
            ("exit", "halted"),
            ("stop_reason", "Reset"),
            ("reset_restarts", 1),
        ):
            invalid = dict(report)
            invalid[field] = value
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                smoke.validate_shutdown_report(
                    invalid,
                    "synthetic installed run",
                    require_state_publication=True,
                    require_reset_restarts=True,
                )
        invalid_tpm = dict(report, tpm_state={"written": False})
        with self.assertRaisesRegex(RuntimeError, "TPM state was not published"):
            smoke.validate_shutdown_report(
                invalid_tpm,
                "synthetic installed run",
                require_state_publication=True,
                require_reset_restarts=True,
            )
        invalid_state = dict(report, state_publication={"published": False})
        with self.assertRaisesRegex(RuntimeError, "state publication failed"):
            smoke.validate_shutdown_report(
                invalid_state,
                "synthetic installed run",
                require_state_publication=True,
                require_reset_restarts=True,
            )

    def test_installed_com1_requires_the_single_pci_marker_and_package_records(self) -> None:
        digest = "a" * 64
        expected = {"oddisplay.sys": (3, digest)}
        record = b"OD8-DISPLAY-FILE oddisplay.sys 3 " + digest.encode() + b"\r\n"
        com1 = smoke.PCI_MARKER + b"\r\n" + record + smoke.COMPLETE
        smoke.validate_installed_com1(com1, expected)
        for invalid in (
            record + smoke.COMPLETE,
            smoke.PCI_MARKER + b"\r\n" + smoke.PCI_MARKER + b"\r\n" + record + smoke.COMPLETE,
            smoke.PCI_MARKER + b"\r\nOD8-DISPLAY-DELIVERY FAIL pci profile\r\n",
        ):
            with self.subTest(com1=invalid), self.assertRaises(RuntimeError):
                smoke.validate_installed_com1(invalid, expected)

    def test_dual_com1_requires_the_exact_dual_completion_marker(self) -> None:
        digest = "a" * 64
        expected = {"oddisplay.sys": (3, digest)}
        record = b"OD8-DISPLAY-FILE oddisplay.sys 3 " + digest.encode() + b"\r\n"
        com1 = (
            smoke.PCI_MARKER
            + b"\r\n"
            + record
            + smoke.DUAL_COMPLETE
            + b"\r\n"
            + smoke.COMPLETE
        )
        smoke.validate_installed_com1(com1, expected, dual_display=True)
        for invalid in (
            smoke.PCI_MARKER + b"\r\n" + record + smoke.COMPLETE,
            smoke.PCI_MARKER
            + b"\r\n"
            + record
            + smoke.DUAL_COMPLETE
            + b"\r\n"
            + smoke.DUAL_COMPLETE
            + b"\r\n"
            + smoke.COMPLETE,
            smoke.PCI_MARKER
            + b"\r\nOD8-DISPLAY-DUAL COMPLETE wrong\r\n"
            + record
            + smoke.COMPLETE,
        ):
            with self.subTest(com1=invalid), self.assertRaises(RuntimeError):
                smoke.validate_installed_com1(invalid, expected, dual_display=True)

    def test_dual_report_requires_both_frames_without_errors(self) -> None:
        report = {
            "frame": {"published": 2, "aborted": 0, "oversize": 0, "unsupported_format": 0},
            "second_frame": {"published": 1, "aborted": 0, "oversize": 0, "unsupported_format": 0},
        }
        self.assertEqual(smoke.validate_dual_frame_report(report)["second_frame"]["published"], 1)
        for section, counter in (
            ("frame", "aborted"),
            ("second_frame", "oversize"),
            ("second_frame", "unsupported_format"),
        ):
            invalid = json.loads(json.dumps(report))
            invalid[section][counter] = 1
            with self.subTest(section=section, counter=counter), self.assertRaises(RuntimeError):
                smoke.validate_dual_frame_report(invalid)
        no_secondary = {"frame": report["frame"]}
        with self.assertRaisesRegex(RuntimeError, "missing second_frame"):
            smoke.validate_dual_frame_report(no_secondary)

    def test_dual_xctest_must_report_selected_test_as_passed(self) -> None:
        passed = (
            b"Test Case '-[OpenDesktopVMHostTests.WindowsRunnerXCTests "
            b"testDualPCIDisplayGuest]' passed (0.1 seconds).\n"
        )
        smoke.validate_dual_xctest_output(passed)
        for invalid in (
            b"Test Case '-[OpenDesktopVMHostTests.WindowsRunnerXCTests testOther]' passed.\n",
            b"Test Case '-[OpenDesktopVMHostTests.WindowsRunnerXCTests testDualPCIDisplayGuest]' skipped.\n",
            b"Test Case '-[OpenDesktopVMHostTests.WindowsRunnerXCTests testDualPCIDisplayGuest]' failed.\n",
        ):
            with self.subTest(output=invalid), self.assertRaises(RuntimeError):
                smoke.validate_dual_xctest_output(invalid)

    def test_installed_run_result_requires_guest_shutdown(self) -> None:
        smoke.validate_installed_result(
            b'{"event":"phase","phase":"none"}\n'
            b'{"event":"result","ok":true,"outcome":"guest_shutdown"}\n',
            "synthetic installed run",
        )
        with self.assertRaisesRegex(RuntimeError, "guest_shutdown"):
            smoke.validate_installed_result(
                b'{"event":"result","ok":true,"outcome":"budget_exhausted"}\n',
                "synthetic installed run",
            )

    def test_installed_report_checks_vcpu_count_and_instruction_budget(self) -> None:
        report = {"vcpus": [0, 1], "retired": 387_684_123}
        self.assertEqual(smoke.validate_vcpu_metrics(report, "synthetic seed", 2), (2, 387_684_123))
        for invalid in (
            {"vcpus": [0], "retired": 1},
            {"vcpus": [0, 1, 2], "retired": 1},
            {"vcpus": [0, 1], "retired": int(smoke.INSTALLED_BUDGET) + 1},
            {"vcpus": [0, 1]},
        ):
            with self.subTest(report=invalid), self.assertRaises(RuntimeError):
                smoke.validate_vcpu_metrics(invalid, "synthetic seed", 2)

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

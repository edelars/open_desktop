#!/usr/bin/env python3
"""Tests of the check/bench media builder and its golden check (make_bench_media.py).

Run: python3 -I tools/build/test_make_bench_media.py

The media are built from small synthetic ISO-9660 images (make_test_disk.py), so
the two real images in `iso/` are not read and nothing is written outside the
temporary directory. The Rust `od-image-tool` binary must be built (release or
debug, `OD_IMAGE_TOOL` names one); `7zz` extracts the ESP files.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools" / "build" / "make_bench_media.py"
DISK = ROOT / "tools" / "build" / "make_test_disk.py"


def load_module():
    spec = importlib.util.spec_from_file_location("make_bench_media", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    sys.modules["make_bench_media"] = module
    spec.loader.exec_module(module)
    return module


def load_disk_module():
    spec = importlib.util.spec_from_file_location("make_test_disk", DISK)
    module = importlib.util.module_from_spec(spec)
    sys.modules["make_test_disk"] = module
    spec.loader.exec_module(module)
    return module


builder = load_module()
disk = load_disk_module()


def sha256(bytes_: bytes) -> str:
    return hashlib.sha256(bytes_).hexdigest()


def tool_path() -> Path:
    named = os.environ.get("OD_IMAGE_TOOL")
    candidates = [Path(named)] if named else [ROOT / "target/release/od-image-tool",
                                              ROOT / "target/debug/od-image-tool"]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise RuntimeError("build od-image-tool first (cargo build --release -p od-image-tool --offline)")


def windows_iso(directory: Path, setup: bytes) -> Path:
    path = directory / "windows.iso"
    disk.write_iso9660_tree(path, {"SOURCES/SETUP.EXE": setup})
    return path


def linux_iso(directory: Path, kernel: bytes, initrd: bytes) -> Path:
    path = directory / "linux.iso"
    disk.write_iso9660_tree(path, {"INSTALL/AMD/VMLINUZ": kernel, "INSTALL/AMD/INITRD.GZ": initrd})
    return path


def spec_file(directory: Path, windows: Path, linux: Path) -> Path:
    path = directory / "spec.json"
    path.write_text(json.dumps({
        "schema": builder.SPEC_SCHEMA,
        "media": [
            {"name": "windows", "iso": str(windows), "builder": "od-image-tool",
             "output": "windows.raw"},
            {"name": "linux", "iso": str(linux), "builder": "esp-fat32",
             "output": "linux.raw",
             "files": [
                 {"from": "INSTALL/AMD/VMLINUZ", "to": "BOOTX64.EFI"},
                 {"from": "INSTALL/AMD/INITRD.GZ", "to": "INITRD.IMG"},
             ]},
        ],
    }, indent=2) + "\n")
    return path


class MediaTestBase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.tmp = Path(self._tmp.name)
        self.kernel = b"MZ" + bytes(range(256)) * 3
        self.initrd = bytes(reversed(range(256))) * 2
        self.windows = windows_iso(self.tmp, b"setup script")
        self.linux = linux_iso(self.tmp, self.kernel, self.initrd)
        self.spec = spec_file(self.tmp, self.windows, self.linux)
        self.out = self.tmp / "media"
        self.manifest = self.out / "media.json"
        self.tool = tool_path()

    def run_tool(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "--spec", str(self.spec), *args],
                              capture_output=True, text=True, check=False)

    def build(self, *args: str) -> subprocess.CompletedProcess[str]:
        return self.run_tool("build", "--out", str(self.out), "--tool", str(self.tool), *args)

    def check(self, *args: str) -> subprocess.CompletedProcess[str]:
        return self.run_tool("check", "--out", str(self.out), "--tool", str(self.tool), *args)

    def records(self) -> dict:
        return {row["name"]: row for row in json.loads(self.manifest.read_text())["media"]}


class BuildTest(MediaTestBase):
    def test_build_writes_both_media_and_the_manifest(self) -> None:
        result = self.build()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        data = json.loads(self.manifest.read_text())
        self.assertEqual(data["schema"], builder.MANIFEST_SCHEMA)
        records = self.records()
        self.assertEqual(sorted(records), ["linux", "windows"])
        windows = records["windows"]
        self.assertEqual(windows["builder"], "od-image-tool")
        self.assertEqual(windows["iso"]["size"], self.windows.stat().st_size)
        self.assertEqual(windows["iso"]["sha256"], sha256(self.windows.read_bytes()))
        self.assertEqual(windows["output"]["path"], str(self.out.resolve() / "windows.raw"))
        self.assertEqual(windows["output"]["sha256"],
                         sha256((self.out / "windows.raw").read_bytes()))
        self.assertEqual(windows["tool"]["sha256"], sha256(self.tool.read_bytes()))
        self.assertGreater(windows["output"]["files"], 0)
        linux = records["linux"]
        self.assertEqual(linux["builder"], "esp-fat32")
        self.assertEqual(linux["output"]["path"], str(self.out.resolve() / "linux.raw"))
        self.assertEqual(linux["output"]["size"], 40 * 1024 * 1024)
        self.assertEqual([item["to"] for item in linux["files"]], ["BOOTX64.EFI", "INITRD.IMG"])
        # The ESP holds the two files of the ISO at \EFI\BOOT.
        raw = (self.out / "linux.raw").read_bytes()
        self.assertIn(b"BOOTX64", raw)
        self.assertIn(b"INITRD  IMG", raw)
        self.assertIn(self.kernel[:512], raw)
        self.assertIn(self.initrd[:512], raw)

    def test_the_media_are_reproducible(self) -> None:
        first = self.build()
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        before = self.records()
        rebuilt = self.build("--force")
        self.assertEqual(rebuilt.returncode, 0, rebuilt.stdout + rebuilt.stderr)
        after = self.records()
        for name in ("linux", "windows"):
            self.assertEqual(before[name]["output"]["sha256"], after[name]["output"]["sha256"])

    def test_an_existing_output_is_refused_without_force(self) -> None:
        self.assertEqual(self.build().returncode, 0)
        digest = self.records()["linux"]["output"]["sha256"]
        again = self.build()
        self.assertEqual(again.returncode, builder.EXIT_USAGE)
        self.assertIn("--force", again.stderr)
        self.assertEqual(sha256((self.out / "linux.raw").read_bytes()), digest)

    def test_only_builds_the_named_medium(self) -> None:
        result = self.build("--only", "linux")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(sorted(self.records()), ["linux"])
        self.assertFalse((self.out / "windows.raw").exists())


class CheckTest(MediaTestBase):
    def setUp(self) -> None:
        super().setUp()
        result = self.build()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_stored_medium_matches_its_manifest(self) -> None:
        result = self.check()
        self.assertEqual(result.returncode, builder.EXIT_MATCH, result.stdout + result.stderr)
        self.assertIn("GOLDEN: MATCH", result.stdout)

    def test_a_rebuild_matches_the_stored_media(self) -> None:
        result = self.check("--rebuild")
        self.assertEqual(result.returncode, builder.EXIT_MATCH, result.stdout + result.stderr)
        self.assertIn("GOLDEN: MATCH", result.stdout)

    def test_a_changed_medium_is_a_golden_mismatch(self) -> None:
        medium = self.out / "linux.raw"
        data = bytearray(medium.read_bytes())
        data[4096] ^= 0xFF
        medium.write_bytes(bytes(data))
        result = self.check()
        self.assertEqual(result.returncode, builder.EXIT_MISMATCH, result.stdout + result.stderr)
        self.assertIn("GOLDEN: MISMATCH", result.stdout)

    def test_a_missing_medium_is_a_golden_mismatch(self) -> None:
        (self.out / "windows.raw").unlink()
        result = self.check()
        self.assertEqual(result.returncode, builder.EXIT_MISMATCH, result.stdout + result.stderr)
        self.assertIn("is missing", result.stdout)

    def test_a_changed_iso_is_a_different_input(self) -> None:
        windows_iso(self.tmp, b"another setup script")
        result = self.check()
        self.assertEqual(result.returncode, builder.EXIT_INPUTS, result.stdout + result.stderr)
        self.assertIn("INPUTS DIFFER", result.stdout)

    def test_a_missing_manifest_is_a_usage_error(self) -> None:
        self.manifest.unlink()
        result = self.check()
        self.assertEqual(result.returncode, builder.EXIT_USAGE)
        self.assertIn("manifest", result.stderr)


class SpecTest(MediaTestBase):
    def test_an_unknown_builder_is_refused(self) -> None:
        data = json.loads(self.spec.read_text())
        data["media"][0]["builder"] = "hdiutil"
        self.spec.write_text(json.dumps(data))
        result = self.build()
        self.assertEqual(result.returncode, builder.EXIT_USAGE)
        self.assertIn("builder", result.stderr)
        self.assertFalse(self.out.exists())

    def test_an_esp_without_a_boot_application_is_refused(self) -> None:
        data = json.loads(self.spec.read_text())
        data["media"][1]["files"] = [{"from": "INSTALL/AMD/VMLINUZ", "to": "OTHER.EFI"}]
        self.spec.write_text(json.dumps(data))
        result = self.build()
        self.assertEqual(result.returncode, builder.EXIT_USAGE)
        self.assertIn("BOOTX64.EFI", result.stderr)

    def test_an_unknown_field_is_refused(self) -> None:
        data = json.loads(self.spec.read_text())
        data["media"][0]["force"] = True
        self.spec.write_text(json.dumps(data))
        result = self.build()
        self.assertEqual(result.returncode, builder.EXIT_USAGE)
        self.assertIn("unknown fields", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)

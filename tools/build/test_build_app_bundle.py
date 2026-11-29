#!/usr/bin/env python3
"""Assembly checks for build_app_bundle.py."""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().with_name("build_app_bundle.py")
SPEC = importlib.util.spec_from_file_location("app_bundle_builder", SCRIPT)
assert SPEC and SPEC.loader
BUILDER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BUILDER)


class AssemblyTest(unittest.TestCase):
    def test_utf8proc_license_is_copied_before_signing(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            binaries = root / "bin"
            binaries.mkdir()
            for name in ("OpenDesktop", "od-vmhost"):
                (binaries / name).write_bytes(b"executable")
            license_path = root / "out/OpenDesktop.app/Contents/Resources/ThirdParty/utf8proc/LICENSE.md"
            expected = BUILDER.UTF8PROC_LICENSE.read_bytes()
            signed = []

            def run(command: list[str], cwd: Path | None = None) -> str:
                if command[0] == "codesign" and "--sign" in command:
                    self.assertEqual(license_path.read_bytes(), expected)
                    signed.append(command[-1])
                return ""

            with patch.object(BUILDER, "run", side_effect=run):
                BUILDER.assemble(binaries, root / "out", "codesign")

            self.assertEqual(license_path.read_bytes(), expected)
            self.assertEqual(len(signed), 2)


if __name__ == "__main__":
    unittest.main()

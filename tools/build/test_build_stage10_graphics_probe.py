#!/usr/bin/env python3
"""Tests for the code-only Stage 10 graphics/display probe."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/build/build_stage10_graphics_probe.py"
FIXTURES = ROOT / "tests/fixtures/guest/stage10"
SPEC = importlib.util.spec_from_file_location("stage10_graphics_probe_builder", SCRIPT)
assert SPEC and SPEC.loader
BUILDER = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = BUILDER
SPEC.loader.exec_module(BUILDER)


class Stage10GraphicsProbeBuilderTest(unittest.TestCase):
    def test_committed_fixture_is_exactly_the_generated_code(self) -> None:
        code, manifest = BUILDER.build()
        self.assertEqual((FIXTURES / "graphics_probe.bin").read_bytes(), code)
        self.assertEqual(
            json.loads((FIXTURES / "graphics_probe.json").read_text(encoding="utf-8")),
            manifest,
        )
        self.assertEqual(manifest["code_bytes"], len(code))
        self.assertEqual(manifest["fixture_sha256"], hashlib.sha256(code).hexdigest())

    def test_fixture_is_raw_code_and_runtime_inputs_are_not_embedded(self) -> None:
        code, manifest = BUILDER.build()
        self.assertLess(len(code), 0x20000 - BUILDER.RIP)
        self.assertEqual(manifest["fixture_format"],
                         "raw executable bytes loaded at GPA 0x9000; harness supplies all runtime RAM")
        self.assertEqual(set(manifest["runtime_inputs"]),
                         {"vertices", "vertex_shader", "pixel_shader"})
        # These are payload prefixes from the runtime objects, not instruction encodings.
        self.assertNotIn(bytes.fromhex("000000000000003f00000000"), code)
        self.assertNotIn(bytes.fromhex("4000010000000000"), code)
        self.assertNotIn(bytes.fromhex("4000000000000000"), code)

    def test_register_and_displacement_encodings_are_valid(self) -> None:
        code, _ = BUILDER.build()
        # CMP R8D, 2 followed by near JE to the B scene.
        self.assertIn(bytes.fromhex("4181f8020000000f84"), code)
        # MOV [RSI+0x80], ECX uses mod=10 disp32, not sign-extended disp8.
        self.assertIn(bytes.fromhex("898e80000000"), code)
        # REP MOVSD copies the complete frame.
        self.assertIn(bytes.fromhex("f3a5"), code)

    def test_epoch_is_runtime_owned_and_generation_increment_is_64_bit(self) -> None:
        code, manifest = BUILDER.build()
        # EPOCH is loaded once into R12D and EXPECT receives that register.
        self.assertIn(bytes.fromhex("448b670c"), code)
        self.assertGreaterEqual(code.count(bytes.fromhex("44896714")), 4)
        self.assertIn(bytes.fromhex("4539e2"), code)  # cmp r10d, r12d
        self.assertEqual(manifest["epoch_source"],
                         "R12D is read once from graphics EPOCH before OPEN; zero is rejected; all EXPECT writes and later EPOCH checks use R12D")
        # Snapshot both generation halves before publication, increment with carry,
        # and verify both halves afterward.
        self.assertIn(bytes.fromhex("448bae80000000"), code)  # mov r13d, [rsi+0x80]
        self.assertIn(bytes.fromhex("448bb684000000"), code)  # mov r14d, [rsi+0x84]
        self.assertIn(bytes.fromhex("4183c5014183d600"), code)  # add r13d,1; adc r14d,0
        self.assertIn(bytes.fromhex("4539ea"), code)  # cmp r10d, r13d
        self.assertIn(bytes.fromhex("4539f2"), code)  # cmp r10d, r14d

    def test_recovery_fixture_is_exactly_the_generated_code(self) -> None:
        code, manifest = BUILDER.build_recovery()
        self.assertEqual((FIXTURES / "graphics_recovery.bin").read_bytes(), code)
        self.assertEqual(
            json.loads((FIXTURES / "graphics_recovery.json").read_text(encoding="utf-8")),
            manifest,
        )
        self.assertEqual(manifest["code_bytes"], len(code))
        self.assertEqual(manifest["fixture_sha256"], hashlib.sha256(code).hexdigest())
        self.assertLess(len(code), 0x20000 - BUILDER.RIP)

    def test_recovery_manifest_covers_both_baselines_and_loss_states(self) -> None:
        code, manifest = BUILDER.build_recovery()
        self.assertGreater(len(code), 0)
        self.assertEqual(manifest["loss_state_register"],
                         "R8D: 0=EMPTY, 1=PENDING, 2=DONE; all other registers start at zero")
        self.assertEqual(manifest["setup"]["target_object"], {"A": 5, "B": 12})
        self.assertEqual(manifest["initial_state"]["empty"]["last"], {"A": 6, "B": 13})
        self.assertEqual(manifest["initial_state"]["pending"]["status"], 16)
        self.assertEqual(manifest["initial_state"]["done"]["status"], 0)
        self.assertEqual(manifest["reset_poll_limit"], 4096)
        self.assertEqual(manifest["reset_failure_hlt"],
                         {"timeout": "0x563", "disabled": "0x564", "unexpected_state": "0x565"})
        self.assertEqual(manifest["success_rax"], 0)
        self.assertIn("ACK -> EMPTY and IMAGE hidden", manifest["recovery_sequence"]["DONE"][2])

    def test_command_line_output_is_reproducible(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "--output-dir", directory],
                check=False, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(directory) / "graphics_probe.bin").read_bytes(),
                             (FIXTURES / "graphics_probe.bin").read_bytes())
            self.assertEqual((Path(directory) / "graphics_probe.json").read_bytes(),
                             (FIXTURES / "graphics_probe.json").read_bytes())
            self.assertEqual((Path(directory) / "graphics_recovery.bin").read_bytes(),
                             (FIXTURES / "graphics_recovery.bin").read_bytes())
            self.assertEqual((Path(directory) / "graphics_recovery.json").read_bytes(),
                             (FIXTURES / "graphics_recovery.json").read_bytes())


if __name__ == "__main__":
    unittest.main()

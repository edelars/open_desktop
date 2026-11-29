#!/usr/bin/env python3
"""Self-test of tools/build/firmware_check_all.py: coverage of smoke scripts and key lines."""

from __future__ import annotations

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import firmware_check_all as check_all


class FirmwareCheckAllTest(unittest.TestCase):
    def test_every_firmware_smoke_script_has_a_step(self):
        on_disk = {path.name for path in (check_all.ROOT / "tests" / "system").glob("firmware_*_smoke.py")}
        covered = {step.script for step in check_all.steps() if step.script}
        self.assertEqual(covered, on_disk)

    def test_prerequisites_name_earlier_steps(self):
        seen = set()
        for step in check_all.steps():
            self.assertTrue(set(step.needs) <= seen, step.name)
            seen.add(step.name)
        self.assertEqual(len(seen), len(check_all.steps()))

    def test_od_host_release_uses_swift_link_target_with_custom_cargo_target_dir(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = check_all.Context(Path(temporary), reset_cycles=2)
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(Path(temporary) / "other-target")}), \
                    patch.object(check_all, "call") as call:
                with open(os.devnull, "w", encoding="utf-8") as log:
                    check_all.build_od_host_release(context, log)

        command = call.call_args.args[0]
        self.assertIn("--target-dir", command)
        target_index = command.index("--target-dir") + 1
        self.assertEqual(Path(command[target_index]), check_all.ROOT / "target")
        self.assertEqual(context.vmhost, check_all.ROOT / "apps" / ".build" / "release" / "od-vmhost")

    def test_key_line_prefers_cargo_summary_and_failure_marker(self):
        log = ("test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured\n"
               "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured\n")
        self.assertEqual(check_all.key_line(log, False),
                         "cargo test: 5 passed; 0 failed; 1 ignored (2 result lines)")
        report = "RuntimeError: x: {'exit_detail': 'Unsupported { opcode: 148 }', 'rip': '0x227cae', " + "p" * 200 + "}"
        self.assertIn("exit_detail=Unsupported { opcode: 148 } rip=0x227cae", check_all.key_line(report, True))
        failing = "step\nthread 'x' panicked at y\nSTEP FAILED: exit 101\n"
        self.assertEqual(check_all.key_line(failing, True), "thread 'x' panicked at y")
        self.assertEqual(check_all.key_line("a\nlast\n", False), "last")
        self.assertEqual(check_all.key_line("", False), "(no output)")

    def test_table_has_one_line_per_row_plus_header(self):
        text = check_all.table([("a", "0", "1", "ok"), ("bb", "2", "10", "bad")])
        self.assertEqual(len(text.splitlines()), 3)
        self.assertIn("bad", text)


if __name__ == "__main__":
    unittest.main()

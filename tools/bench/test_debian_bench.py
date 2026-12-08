"""Tests of the sample classification of tools/bench/debian_bench.py (no machine is started)."""
from __future__ import annotations

import unittest

from debian_bench import sample_completed, stop_kind

END = "ODBENCH-BEGIN mode=disk\nODBENCH-END mode=disk seconds=42 status=0\n"


class StopKindTests(unittest.TestCase):
    def test_a_clean_acpi_shutdown_is_shutdown(self) -> None:
        self.assertEqual(stop_kind("stopped", "shutdown"), "shutdown")

    def test_other_stops_keep_their_kind(self) -> None:
        self.assertEqual(stop_kind("halted", None), "halted")
        self.assertEqual(stop_kind("unsupported", None), "unsupported")
        self.assertEqual(stop_kind("stopped", "reset"), "stopped")


class SampleCompletedTests(unittest.TestCase):
    def test_a_finished_bench_is_a_sample(self) -> None:
        for kind in ("shutdown", "halted"):
            self.assertTrue(sample_completed(0, kind, END, "disk"), kind)

    def test_a_refused_boot_is_not_a_sample(self) -> None:
        # The runner exits 0 on a refused instruction too; the console has no end line.
        self.assertFalse(sample_completed(0, "unsupported", "ODBENCH-BEGIN mode=disk\n", "disk"))
        self.assertFalse(sample_completed(0, "budget_exhausted", END, "disk"))
        self.assertFalse(sample_completed(1, "shutdown", END, "disk"))
        self.assertFalse(sample_completed(0, None, END, "disk"))

    def test_the_end_line_must_match_the_mode_and_report_success(self) -> None:
        self.assertFalse(sample_completed(0, "shutdown", END, "geekbench"))
        self.assertFalse(
            sample_completed(0, "shutdown", "ODBENCH-END mode=disk seconds=42 status=1\n", "disk")
        )
        self.assertFalse(sample_completed(0, "shutdown", "ODBENCH-END mode=none seconds=1 status=0\n", "disk"))
        self.assertFalse(sample_completed(0, "shutdown", "ODBENCH-BEGIN mode=disk\n", "disk"))


if __name__ == "__main__":
    unittest.main()

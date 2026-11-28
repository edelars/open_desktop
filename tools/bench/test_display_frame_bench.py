from __future__ import annotations

import unittest

from tools.bench.display_frame_bench import parse_lines, percentile, summarize


class DisplayFrameBenchmarkTest(unittest.TestCase):
    def test_parse_generation_records_and_completion_counts(self) -> None:
        records, summaries = parse_lines(
            "S10_BENCH|publish|gen=12|device_to_slot_ns=20|publish_mach_ns=500\n"
            "S10_BENCH|slot_texture|gen=12|slot_to_texture_ns=30|ui_copy_cpu_ns=10\n"
            "S10_BENCH|present|gen=12|present_mach_ns=800|ui_render_cpu_ns=11\n"
            "S10_BENCH|sample|index=1|gen=12|present_mach_ns=800\n"
            "S10_BENCH|complete|warmup=1|samples=1|attempts=2|dropped=0|coalesced=queued=2 coalesced=0\n"
        )
        self.assertEqual(records["publish"][0]["gen"], "12")
        self.assertEqual(records["slot_texture"][0]["slot_to_texture_ns"], "30")
        self.assertIn("attempts=2", summaries["complete"])

    def test_percentiles_and_spread_preserve_raw_samples(self) -> None:
        self.assertEqual(percentile([0, 10, 20, 30, 40], 0.95), 38)
        result = summarize([7, 9, 11])
        self.assertEqual(result["samples"], [7, 9, 11])
        self.assertEqual(result["spread_max_minus_min"], 4)
        self.assertEqual(result["p50"], 9)


if __name__ == "__main__":
    unittest.main()

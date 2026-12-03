"""Focused tests for app-owned soak sample eligibility; no app or guest run."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from desktop_app_soak import SAMPLE_INTERVAL, WARMUP, WINDOW, classify_samples, read_events, eligible_running_sample


class RunningSampleEligibilityTests(unittest.TestCase):
    def test_sleep_event_inside_sample_precedes_observed_pause(self) -> None:
        events = [
            {"event": "ready", "state": "running", "elapsed_s": 0.3},
            {"event": "host_event", "kind": "sleep", "elapsed_s": 300.5323},
            {"event": "state_changed", "from": "running", "to": "paused",
             "pause_reason": "systemSleep", "elapsed_s": 300.7749},
            {"event": "host_event", "kind": "wake", "elapsed_s": 305.5323},
            {"event": "state_changed", "from": "paused", "to": "running",
             "pause_reason": "none", "elapsed_s": 305.7749},
        ]

        self.assertFalse(eligible_running_sample(events, 300.50, 300.62))
        self.assertFalse(eligible_running_sample(events, 305.80, 330.00))
        self.assertTrue(eligible_running_sample(events, 336.00, 366.00))

    def test_ingested_host_event_is_preserved_through_final_sample_classification(self) -> None:
        raw_events = [
            {"event": "ready", "state": "running", "elapsed_s": 0.3},
            {"event": "host_event", "kind": "sleep", "elapsed_s": 300.5323},
            {"event": "state_changed", "from": "running", "to": "paused",
             "pause_reason": "systemSleep", "elapsed_s": 300.7749},
            {"event": "host_event", "kind": "wake", "elapsed_s": 305.5323},
            {"event": "state_changed", "from": "paused", "to": "running",
             "pause_reason": "none", "elapsed_s": 305.7749},
        ]
        with tempfile.TemporaryDirectory() as directory:
            trace = Path(directory) / "events.jsonl"
            trace.write_text("".join(json.dumps(event) + "\n" for event in raw_events), encoding="utf-8")
            trace_size = trace.stat().st_size
            offset, events = read_events(trace, 0)

        self.assertEqual(offset, trace_size)
        self.assertEqual([event["event"] for event in events], ["ready", "host_event", "state_changed", "host_event", "state_changed"])
        rows = [
            {"sample_start_s": 0.10, "sample_end_s": 0.30},
            {"sample_start_s": 5.40, "sample_end_s": 30.00},
            {"sample_start_s": 36.00, "sample_end_s": 66.00},
        ]
        classify_samples(rows, events, ready_elapsed=0.3, warmup=300)
        self.assertFalse(rows[0]["eligible"], "sleep host_event inside sample must invalidate it before observed pause")
        self.assertFalse(rows[1]["eligible"], "wake host_event must reset the running settle period")
        self.assertTrue(rows[2]["eligible"])

    def test_predeclared_cadence_clears_both_score_windows_for_full_event_schedule(self) -> None:
        events = [{"event": "ready", "state": "running", "elapsed_s": 0.3}]
        for cycle in range(12):
            sleep = 300.5 + cycle * 300
            events.extend([
                {"event": "host_event", "kind": "sleep", "elapsed_s": sleep},
                {"event": "state_changed", "from": "running", "to": "paused", "pause_reason": "systemSleep", "elapsed_s": sleep + 0.3},
                {"event": "host_event", "kind": "wake", "elapsed_s": sleep + 60},
                {"event": "state_changed", "from": "paused", "to": "running", "elapsed_s": sleep + 60.3},
                {"event": "host_event", "kind": "screens", "elapsed_s": sleep + 120},
                {"event": "host_event", "kind": "memory", "elapsed_s": sleep + 180},
                {"event": "host_event", "kind": "low-space", "elapsed_s": sleep + 240},
                {"event": "state_changed", "from": "running", "to": "paused", "pause_reason": "diskSpace", "elapsed_s": sleep + 240.3},
                {"event": "state_changed", "from": "paused", "to": "running", "elapsed_s": sleep + 240.5},
            ])

        rows = [{"sample_start_s": start - WARMUP, "sample_end_s": start + 1 - WARMUP}
                for start in range(int(WARMUP), int(WARMUP + 3600), int(SAMPLE_INTERVAL))]
        classify_samples(rows, events, ready_elapsed=0.3)
        first = sum(row["eligible"] and 0 <= (row["sample_start_s"] + row["sample_end_s"]) / 2 < WINDOW for row in rows)
        last = sum(row["eligible"] and 3600 - WINDOW <= (row["sample_start_s"] + row["sample_end_s"]) / 2 < 3600 for row in rows)
        self.assertGreaterEqual(first, 13)
        self.assertGreaterEqual(last, 13)


if __name__ == "__main__":
    unittest.main()

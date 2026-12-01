"""Focused tests for app-owned soak sample eligibility; no app or guest run."""

from __future__ import annotations

import unittest

from desktop_app_soak import eligible_running_sample


class RunningSampleEligibilityTests(unittest.TestCase):
    def test_sleep_event_inside_sample_precedes_observed_pause(self) -> None:
        events = [
            {"event": "ready", "state": "running", "elapsed_s": 0.0},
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


if __name__ == "__main__":
    unittest.main()

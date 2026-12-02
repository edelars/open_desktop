"""Focused parser/contract tests for the signed S11-24 clipboard CPU gate; no app launch."""

from __future__ import annotations

import unittest
from unittest import mock
import signal
import tempfile
import json
from pathlib import Path

import clipboard_cpu_gate as gate
import desktop_app_soak as soak


def valid_trace() -> list[dict]:
    events = [{"event": "ready", "elapsed_s": 1.0, "state": "running",
               "app_is_active": True, "key_window_is_machine": True,
               "clipboard_poll_cpu_gate": True}]
    conditions = gate.EXPECTED_INTERVALS
    for index, (pair, condition) in enumerate(conditions):
        cpu = 0.03 if condition == "active" else 0.006 + (pair * 0.001)
        wall = 30.0
        start_user = 20.0 + index
        start_system = 5.0 + index
        events.append({"event": "clipboard_cpu_interval_start", "pair": pair, "condition": condition,
                       "elapsed_s": 10.0 + index * 33, "state": "running", "app_is_active": True,
                       "key_window_is_machine": True, "window_is_key": True,
                       "app_pid": 101, "vmhost_pid": 202})
        events.append({
            "event": "clipboard_cpu_interval_end", "pair": pair, "condition": condition,
            "elapsed_s": 40.0 + index * 33, "state": "running", "app_is_active": True,
            "key_window_is_machine": True, "window_is_key": True, "valid": True, "invalid_reasons": [],
            "wall_s": wall, "app_user_cpu_s_start": start_user, "app_user_cpu_s_end": start_user + cpu,
            "app_system_cpu_s_start": start_system, "app_system_cpu_s_end": start_system,
            "app_user_cpu_s": cpu, "app_system_cpu_s": 0.0, "app_total_cpu_s": cpu,
            "app_one_core_percent": 100.0 * cpu / wall, "clipboard_timer_callbacks": 60 if condition == "active" else 0,
            "pasteboard_change_count_start": 9, "pasteboard_change_count_end": 9,
            "text_read_attempts": 0, "text_write_attempts": 0, "clipboard_send_attempts": 0,
            "synthetic_clipboard_capability": condition == "active"})
    events.extend([
        {"event": "clipboard_cpu_gate_complete", "valid": True, "intervals": 6, "pairs": 3,
         "clipboard_text_logged": False},
        {"event": "stopped", "graceful": True, "state": "stopped"},
    ])
    return events


class CPUTimeParserTests(unittest.TestCase):
    def test_parses_ps_cumulative_time_forms(self) -> None:
        self.assertEqual(gate.parse_cputime("00:01"), 1)
        self.assertEqual(gate.parse_cputime("00:00.01"), 0.01)
        self.assertEqual(gate.parse_cputime("01:02:03"), 3723)
        self.assertEqual(gate.parse_cputime("2-01:02:03"), 176523)

    def test_rejects_unknown_or_out_of_range_time(self) -> None:
        for value in ("", "1:90", "99:00:00", "00:60:00", "not-time"):
            with self.subTest(value=value), self.assertRaises(soak.Failure):
                gate.parse_cputime(value)

    def test_ps_time_resolution_uses_fractional_seconds_field(self) -> None:
        for raw, expected in (("0:00.36", 0.01), ("01:02:03.123", 0.001), ("00:02", 1)):
            with self.subTest(raw=raw), mock.patch.object(gate, "command", return_value=raw):
                sample = gate.process_cputime(321)
            self.assertEqual(sample["raw_cputime"], raw)
            self.assertEqual(sample["resolution_seconds"], expected)


class CodeSignatureMetadataTests(unittest.TestCase):
    def test_accepts_explicitly_identified_ad_hoc_signature_without_trusted_team_claim(self) -> None:
        metadata = gate.parse_codesign_metadata(
            "Identifier=dev.opendesk.OpenDesktop\nTeamIdentifier=not set\n"
            f"CDHash={'a' * 40}\nSignature=adhoc\n", "OpenDesktop.app")
        self.assertEqual(metadata["signing_class"], "ad_hoc")
        self.assertEqual(metadata["Signature"], "adhoc")
        self.assertEqual(metadata["TeamIdentifier"], "not set")
        self.assertIn("no Developer ID", metadata["trust_statement"])

    def test_team_identifier_is_not_reported_as_developer_id_trust(self) -> None:
        metadata = gate.parse_codesign_metadata(
            "Identifier=dev.opendesk.OpenDesktop\nTeamIdentifier=TEAM123\n"
            f"CDHash={'b' * 40}\nAuthority=Example Team\n", "OpenDesktop.app")
        self.assertEqual(metadata["signing_class"], "team_identified")
        self.assertIn("not asserted", metadata["trust_statement"])

    def test_rejects_missing_or_malformed_cdhash_and_ambiguous_adhoc_metadata(self) -> None:
        base = "Identifier=dev.opendesk.OpenDesktop\nTeamIdentifier=not set\nSignature=adhoc\n"
        for raw in (base, base + "CDHash=xyz\n", base.replace("Signature=adhoc", "") + f"CDHash={'c' * 40}\n"):
            with self.subTest(raw=raw), self.assertRaises(soak.Failure):
                gate.parse_codesign_metadata(raw, "OpenDesktop.app")


def boundary_pair(*, lag: float = 0.0, observed_wall: float = 30.0,
                  cpu_start: float = 4.0, cpu_end: float = 5.0) -> list[dict]:
    common = {"pair": 1, "condition": "baseline", "runner_observation_lag_s": lag}
    def sample(event: str, app_elapsed: float, runner_elapsed: float, cpu: float) -> dict:
        return {**common, "event": event, "app_elapsed_s": app_elapsed,
                "runner_observed_monotonic_s": 100.0 + runner_elapsed,
                "vmhost": {"started": "Mon Dec  1 10:00:00 2026",
                           "ps_cputime": {"cumulative_cpu_seconds": cpu, "resolution_seconds": 1}}}
    return [sample("clipboard_cpu_interval_start", 10.0, 0.0, cpu_start),
            sample("clipboard_cpu_interval_end", 40.0, observed_wall, cpu_end)]


class ClipboardGateContractTests(unittest.TestCase):
    def test_accepts_exact_baabba_contract_and_reports_paired_dispersion(self) -> None:
        result = gate.validate_event_trace(valid_trace())
        self.assertEqual(len(result["intervals"]), 6)
        self.assertEqual([row["pair"] for row in result["pairs"]], [1, 2, 3])
        self.assertEqual(result["paired_delta_summary"]["unit"], "one_core_percent_points")
        self.assertGreater(result["paired_delta_summary"]["max"], result["paired_delta_summary"]["min"])

    def test_graceful_exit_without_complete_event_is_rejected(self) -> None:
        events = [row for row in valid_trace() if row["event"] != "clipboard_cpu_gate_complete"]
        with self.assertRaisesRegex(soak.Failure, "complete event"):
            gate.validate_event_trace(events)

    def test_gate_failure_is_rejected_even_with_graceful_exit(self) -> None:
        events = valid_trace()
        events.insert(-1, {"event": "clipboard_cpu_gate_failed", "reason": "foreground_machine_window_lost"})
        with self.assertRaisesRegex(soak.Failure, "failure event"):
            gate.validate_event_trace(events)

    def test_runner_stop_handshake_requires_complete_gate_and_all_boundaries(self) -> None:
        complete = {"event": "clipboard_cpu_gate_complete", "valid": True, "intervals": 6, "pairs": 3}
        with tempfile.TemporaryDirectory() as directory:
            stop_path = Path(directory) / "events.jsonl.stop"
            with self.assertRaisesRegex(soak.Failure, "all 12 process boundaries"):
                gate.request_runner_stop_after_complete(complete, 11, stop_path)
            self.assertFalse(stop_path.exists())
            with self.assertRaisesRegex(soak.Failure, "incomplete"):
                gate.request_runner_stop_after_complete({**complete, "valid": False}, 12, stop_path)
            self.assertFalse(stop_path.exists())

            gate.request_runner_stop_after_complete(complete, 12, stop_path)
            self.assertTrue(stop_path.exists())
            with self.assertRaisesRegex(soak.Failure, "already exists"):
                gate.request_runner_stop_after_complete(complete, 12, stop_path)

    def test_runner_stop_timeout_event_cannot_pass_trace(self) -> None:
        events = valid_trace()
        events.insert(-1, {"event": "clipboard_cpu_gate_runner_stop_timeout", "wait_seconds": 10})
        with self.assertRaisesRegex(soak.Failure, "failure event"):
            gate.validate_event_trace(events)

    def test_generic_failure_is_rejected_even_with_graceful_exit(self) -> None:
        events = valid_trace()
        events.insert(-1, {"event": "failed", "reason": "some unrelated app failure"})
        with self.assertRaisesRegex(soak.Failure, "failure event"):
            gate.validate_event_trace(events)

    def test_rejects_misordered_intervals_and_focus_loss(self) -> None:
        events = valid_trace()
        rows = [row for row in events if row["event"] == "clipboard_cpu_interval_end"]
        rows[0]["key_window_is_machine"] = False
        with self.assertRaisesRegex(soak.Failure, "foreground/key-window"):
            gate.validate_event_trace(events)

        events = valid_trace()
        starts = [index for index, row in enumerate(events) if row["event"] == "clipboard_cpu_interval_start"]
        events[starts[0]], events[starts[1]] = events[starts[1]], events[starts[0]]
        with self.assertRaisesRegex(soak.Failure, "matching interval start"):
            gate.validate_event_trace(events)

    def test_rejects_text_access_tick_count_and_inconsistent_cpu(self) -> None:
        cases = []
        events = valid_trace()
        events[2]["text_read_attempts"] = 1
        cases.append((events, "attempted clipboard"))
        events = valid_trace()
        events[4]["clipboard_timer_callbacks"] = 120
        cases.append((events, "expected timer firings"))
        events = valid_trace()
        events[2]["app_one_core_percent"] = 8.0
        cases.append((events, "disagrees with raw CPU"))
        for trace, message in cases:
            with self.subTest(message=message), self.assertRaisesRegex(soak.Failure, message):
                gate.validate_event_trace(trace)

    def test_rejects_clipboard_payload_fields(self) -> None:
        events = valid_trace()
        events[0]["clipboard_payload"] = "private value"
        with self.assertRaisesRegex(soak.Failure, "private clipboard field"):
            gate.validate_event_trace(events)


class RunnerOutcomeTests(unittest.TestCase):
    def test_cleanup_failure_cannot_write_passed_result(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            result = Path(directory) / "result.json"
            for orphans, live in (([{"pid": 202}], []), ([], ["od-vmhost:old-generation"])):
                with self.subTest(orphans=orphans, live=live), self.assertRaises(soak.Failure):
                    cleanup = gate.require_clean_shutdown(orphans, live)
                    gate.write_success_result(result, {"task": "gate"}, cleanup)
                self.assertFalse(result.exists(), "cleanup failure must not create a successful artifact")
            with self.assertRaisesRegex(soak.Failure, "without clean owned-process shutdown"):
                gate.write_success_result(result, {"task": "gate"},
                                          {"process_group_orphans": 1, "live_owned_generations": []})
            self.assertFalse(result.exists())

            cleanup = gate.require_clean_shutdown([], [])
            gate.write_success_result(result, {"task": "gate"}, cleanup)
            self.assertTrue(json.loads(result.read_text(encoding="utf-8"))["passed"])

    def test_failed_artifact_is_augmented_after_mocked_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            failed = Path(directory) / "failed.json"
            failed.write_text(json.dumps({"passed": False, "failure": "lost foreground"}), encoding="utf-8")
            app = mock.Mock(pid=101)
            app.poll.return_value = 0
            remaining = [{"pid": 303, "pgid": 101, "command": "orphan"}]
            with mock.patch.object(gate.soak, "cleanup_process_group", return_value=remaining) as cleanup_process, \
                    mock.patch.object(gate, "owned_generation_check", side_effect=[
                        {"role": "OpenDesktop", "pid": 101, "started": "app-start", "status": "gone"},
                        {"role": "od-vmhost", "pid": 202, "started": "vm-start", "status": "gone"}]) as check_generation:
                cleanup = gate.finalize_cleanup_outcome(
                    app, 101, Path(directory) / "stop", Path(directory), [False],
                    {"started": "app-start"}, 202, {"started": "vm-start"},
                    [{"event": "failed", "reason": "machine_window_resigned_key"}])
            cleanup_process.assert_called_once()
            self.assertEqual(check_generation.call_count, 2)
            gate.append_cleanup_outcome(failed, cleanup)

            result = json.loads(failed.read_text(encoding="utf-8"))
            self.assertFalse(result["passed"])
            self.assertEqual(result["cleanup_outcome"]["app_returncode"], 0)
            self.assertEqual(result["cleanup_outcome"]["process_group"]["remaining_members"][0]["pid"], 303)
            self.assertFalse(result["cleanup_outcome"]["graceful_stop_event_seen"])

    def test_cleanup_exception_is_recorded_in_failure_outcome(self) -> None:
        app = mock.Mock(pid=101)
        app.poll.return_value = 3
        with mock.patch.object(gate.soak, "cleanup_process_group", side_effect=soak.Failure("killpg denied")), \
                mock.patch.object(gate, "owned_generation_check", return_value=None):
            outcome = gate.finalize_cleanup_outcome(
                app, 101, Path("stop"), Path("."), [False], {"started": "app-start"},
                None, None, [])
        self.assertEqual(outcome["app_returncode"], 3)
        self.assertEqual(outcome["cleanup_errors"], ["killpg denied"])
        self.assertFalse(outcome["process_group"]["verified"])
        self.assertIsNone(outcome["process_group"]["remaining_members"])
        self.assertIsNone(outcome["process_group_orphans"])
        with tempfile.TemporaryDirectory() as directory:
            failed = Path(directory) / "failed.json"
            failed.write_text(json.dumps({"passed": False}), encoding="utf-8")
            gate.append_cleanup_outcome(failed, outcome)
            saved = json.loads(failed.read_text(encoding="utf-8"))["cleanup_outcome"]
        self.assertFalse(saved["process_group"]["verified"])
        self.assertIsNone(saved["process_group"]["remaining_members"])

    def test_final_event_sidecar_matches_refreshed_failure_events(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            failed, sidecar = root / "failed.json", root / "events.jsonl"
            failed.write_text(json.dumps({"passed": False, "events": [{"event": "ready"}]}), encoding="utf-8")
            final_events = [{"event": "ready"}, {"event": "stopped", "graceful": True}]
            gate.append_cleanup_outcome(failed, {"graceful_stop_event_seen": True}, final_events)
            gate.write_events_sidecar(sidecar, final_events)
            self.assertEqual(json.loads(failed.read_text(encoding="utf-8"))["events"], final_events)
            self.assertEqual([json.loads(line) for line in sidecar.read_text(encoding="utf-8").splitlines()],
                             final_events)

    def test_stale_boundary_and_interval_span_are_rejected(self) -> None:
        with self.assertRaisesRegex(soak.Failure, "stale process CPU boundary"):
            gate.external_cpu_intervals(boundary_pair(lag=5.0), "vmhost")
        with self.assertRaisesRegex(soak.Failure, "boundary span disagrees"):
            gate.external_cpu_intervals(boundary_pair(observed_wall=10.0), "vmhost")
        with self.assertRaisesRegex(soak.Failure, "invalid vmhost cumulative CPU"):
            gate.external_cpu_intervals(boundary_pair(observed_wall=0.0), "vmhost")

    def test_negative_external_cpu_delta_is_rejected(self) -> None:
        with self.assertRaisesRegex(soak.Failure, "invalid vmhost cumulative CPU"):
            gate.external_cpu_intervals(boundary_pair(cpu_start=2.0, cpu_end=1.0), "vmhost")

    def test_cancellation_handler_is_registered_and_raises_for_cleanup_path(self) -> None:
        with mock.patch.object(gate.signal, "signal") as register:
            gate.install_cancellation_handlers()
        self.assertEqual([call.args[0] for call in register.call_args_list],
                         [signal.SIGTERM, signal.SIGHUP, signal.SIGINT])
        self.assertTrue(all(call.args[1] is soak.on_signal for call in register.call_args_list))
        with mock.patch.object(soak.signal, "signal"):
            with self.assertRaises(soak.Terminated) as caught:
                soak.on_signal(signal.SIGTERM, None)
        self.assertEqual(caught.exception.signum, signal.SIGTERM)


if __name__ == "__main__":
    unittest.main()

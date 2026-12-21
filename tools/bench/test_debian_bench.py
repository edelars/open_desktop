"""Tests of the sample classification of tools/bench/debian_bench.py (no machine is started)."""
from __future__ import annotations

import contextlib
import io
import os
import sys
import tempfile
from types import SimpleNamespace
import unittest
from pathlib import Path
from unittest import mock

from debian_bench import (
    elf_map_capture_status,
    firmware_runner_command,
    main,
    result_completed,
    run_completion_fields,
    run_native,
    sample_completed,
    stop_kind,
)

BUILD_TOOLS = Path(__file__).resolve().parents[1] / "build"
sys.path.insert(0, str(BUILD_TOOLS))
import make_debian_bench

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


class HostTimeoutTests(unittest.TestCase):
    def test_geekbench_map_is_firmware_only(self) -> None:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            main(["--path", "linux-direct", "--mode", "geekbench-map"])
        self.assertEqual(caught.exception.code, 2)
        self.assertIn("requires --path firmware", stderr.getvalue())

    def test_geekbench_map_requires_four_vcpus(self) -> None:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            main(["--mode", "geekbench-map", "--vcpus", "2"])
        self.assertEqual(caught.exception.code, 2)
        self.assertIn("requires --vcpus 4", stderr.getvalue())

    def test_natural_child_completion_keeps_outputs_and_is_not_a_timeout(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            command = [
                sys.executable,
                "-c",
                "import sys; print('child stdout'); print('child stderr', file=sys.stderr)",
            ]
            exit_code, timed_out, forced_kill = run_native(command, out, 2)
            self.assertEqual(exit_code, 0)
            self.assertFalse(timed_out)
            self.assertFalse(forced_kill)
            self.assertIn("child stdout", (out / "stdout.txt").read_text())
            self.assertIn("child stderr", (out / "stderr.txt").read_text())
            self.assertEqual(
                run_completion_fields(exit_code, "shutdown", END, "disk", timed_out),
                {"host_timeout": False, "completed": True, "stop_exit_kind": "shutdown"},
            )

    def test_timeout_terms_child_and_persists_its_final_output_but_disqualifies_completion(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            command = [
                sys.executable,
                "-c",
                "import signal,time; signal.signal(signal.SIGTERM, lambda *_: "
                "(print('term handled', flush=True), exit(0))); "
                "print('ready', flush=True); time.sleep(30)",
            ]
            with mock.patch("debian_bench.HOST_TIMEOUT_GRACE_S", 2):
                exit_code, timed_out, forced_kill = run_native(command, out, 0.5)
            stdout = (out / "stdout.txt").read_text()
            self.assertEqual(exit_code, 0)
            self.assertTrue(timed_out)
            self.assertFalse(forced_kill)
            self.assertIn("term handled", stdout)
            self.assertEqual(
                run_completion_fields(exit_code, "shutdown", END, "disk", timed_out),
                {"host_timeout": True, "completed": False, "stop_exit_kind": "host-timeout"},
            )

    def test_unresponsive_child_is_killed_and_reaped_after_grace(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            pid_file = out / "child.pid"
            command = [
                sys.executable,
                "-c",
                "import os,signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
                "open(os.environ['PID_FILE'],'w').write(str(os.getpid())); "
                "print('ready', flush=True); time.sleep(30)",
            ]
            with mock.patch.dict(os.environ, {"PID_FILE": str(pid_file)}), mock.patch(
                "debian_bench.HOST_TIMEOUT_GRACE_S", 0.15
            ):
                exit_code, timed_out, forced_kill = run_native(command, out, 0.5)
            self.assertTrue(timed_out)
            self.assertTrue(forced_kill)
            child_pid = int(pid_file.read_text())
            with self.assertRaises(ProcessLookupError):
                os.kill(child_pid, 0)
            self.assertIn("ready", (out / "stdout.txt").read_text())

    def test_cancellation_reaps_child_without_classifying_it_as_timeout(self) -> None:
        process = mock.MagicMock()
        process.poll.side_effect = [None, None]
        process.wait.side_effect = [KeyboardInterrupt(), -15]
        with tempfile.TemporaryDirectory() as temp, mock.patch(
            "debian_bench.subprocess.Popen", return_value=process
        ):
            with self.assertRaises(KeyboardInterrupt):
                run_native(["fake-runner"], Path(temp), None)
        process.terminate.assert_called_once_with()
        self.assertEqual(process.wait.call_count, 2)
        self.assertFalse(run_completion_fields(0, "shutdown", END, "disk", False)["host_timeout"])


class GeekbenchMapRecipeTests(unittest.TestCase):
    def test_map_runner_uses_msr_gp_without_host_signal_hook(self) -> None:
        args = SimpleNamespace(
            runner=Path("target/release/od-runner"),
            mode="geekbench-map",
            no_write_cache=False,
            com1_live=False,
            ram_mib=4096,
            page_fault_signature=None,
            turbo_stats=False,
            turbo_profile=False,
            stop_snapshot=False,
            vcpus=4,
        )
        command = firmware_runner_command(
            args,
            Path("run"),
            Path("esp.raw"),
            Path("working.raw"),
            Path("seed.nv"),
            Path("com1.bin"),
            20_000_000_000,
            None,
        )
        msr = command.index("--msr-unknown")
        self.assertEqual(command[msr : msr + 2], ["--msr-unknown", "gp"])
        self.assertNotIn("--stop-on-sigterm", command)
        self.assertEqual(command[command.index("--vcpus") + 1], "4")

        args.mode = "geekbench"
        benchmark_command = firmware_runner_command(
            args,
            Path("run"),
            Path("esp.raw"),
            Path("working.raw"),
            Path("seed.nv"),
            Path("com1.bin"),
            150_000_000_000,
            300,
        )
        msr = benchmark_command.index("--msr-unknown")
        self.assertEqual(benchmark_command[msr : msr + 2], ["--msr-unknown", "gp"])
        self.assertIn("--stop-on-sigterm", benchmark_command)

    def test_map_rejects_host_timeout_signal_hook(self) -> None:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            main(["--mode", "geekbench-map", "--vcpus", "4", "--host-timeout-s", "300"])
        self.assertEqual(caught.exception.code, 2)
        self.assertIn("does not support --host-timeout-s", stderr.getvalue())

    def test_capture_status_requires_a_real_offset_zero_mapping_line(self) -> None:
        self.assertEqual(
            elf_map_capture_status("geekbench-map", ["ELF_MAP status=not-found"]),
            "not-captured",
        )
        self.assertEqual(
            elf_map_capture_status(
                "geekbench-map",
                ["ELF_MAP status=captured pid=19 start=7f00 end=7f10 perms=r-xp offset=00000000 personality=00040000 launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64"],
            ),
            "captured",
        )
        self.assertEqual(
            elf_map_capture_status(
                "geekbench-map",
                ["ELF_MAP status=captured pid=19 start=7f00 end=7f10 perms=r-xp offset=00000000 personality=00000000 launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64"],
            ),
            "addr-no-randomize-not-set",
        )
        for invalid in (
            "ELF_MAP status=captured pid=19",
            "ELF_MAP status=captured pid=19 start=7f00 end=7f10 perms=r-xp offset=00001000 personality=00040000 launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64",
            "ELF_MAP status=captured pid=19 start=7f00 end=7f10 perms=r-xp offset=00000000 personality=00040000 launch=setarch-addr-no-randomize path=/tmp/other",
            "ELF_MAP status=captured pid=19 start=7f10 end=7f00 perms=r-xp offset=00000000 personality=00040000 launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64",
            "ELF_MAP status=captured pid=19 start=7f00 end=7f10 perms=r-xp offset=00000000 personality=00040000 launch=setarch-other path=/opt/geekbench/geekbench_x86_64",
        ):
            self.assertEqual(elf_map_capture_status("geekbench-map", [invalid]), "not-captured")
        self.assertIsNone(elf_map_capture_status("geekbench", ["ELF_MAP pid=19 ..."]))

    def test_map_result_requires_validated_personality_mapping(self) -> None:
        self.assertTrue(result_completed(True, "geekbench", None))
        self.assertTrue(result_completed(True, "geekbench-map", "captured"))
        self.assertFalse(result_completed(True, "geekbench-map", "not-captured"))
        self.assertFalse(result_completed(True, "geekbench-map", "addr-no-randomize-not-set"))
        self.assertFalse(result_completed(False, "geekbench-map", "captured"))

    def test_guest_recipe_emits_offset_zero_map_and_stops_target(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        self.assertIn("geekbench-map)", recipe)
        self.assertIn("setarch --addr-no-randomize ./geekbench6 --cpu &", recipe)
        self.assertIn('personality=$(cat "/proc/$target/personality"', recipe)
        self.assertIn('ELF_MAP status=addr-no-randomize-not-set', recipe)
        self.assertIn("launch=setarch-addr-no-randomize", recipe)
        self.assertIn("test -x /rootfs/usr/bin/setarch", recipe)
        self.assertIn('/opt/geekbench/geekbench_x86_64', recipe)
        self.assertIn('ELF_MAP status=captured pid=%s', recipe)
        self.assertIn('kill -TERM "$target"', recipe)
        self.assertIn('kill -TERM "$launcher"', recipe)

    def test_linux_direct_rejects_firmware_host_timeout_without_using_timeout_s(self) -> None:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            main(["--path", "linux-direct", "--host-timeout-s", "10", "--timeout-s", "123"])
        self.assertEqual(caught.exception.code, 2)
        self.assertIn("requires --path firmware", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()

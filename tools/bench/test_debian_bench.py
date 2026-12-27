"""Tests of the sample classification of tools/bench/debian_bench.py (no machine is started)."""
from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from pathlib import Path
from unittest import mock

from debian_bench import (
    EXPECTED_GEEKBENCH_SECTIONS,
    PC_SNAPSHOT_MODE,
    SECTION_WINDOW_MODE,
    SectionWindowHostSampler,
    SectionWindowObserver,
    elf_map_capture_status,
    expected_rip_hit_elf,
    expected_geekbench_elf_sha256,
    pc_snapshot_elf_map_status,
    pc_snapshot_host_preflight,
    pc_snapshot_sidecar_status,
    firmware_runner_command,
    main,
    map_lines_for_validation,
    rip_hit_bias_status,
    rip_hit_diagnostic_complete,
    rip_hit_guest_bias_arg,
    rip_hit_guest_elf_args,
    rip_hit_elf_map_match,
    rip_hit_load_bias,
    rip_hit_multicore_marker_seen,
    section_window_bias_status,
    section_window_benchmark_exit_status,
    section_window_diagnostic_complete,
    section_window_end_status,
    section_window_expected_elf,
    section_window_elf_map_status,
    section_window_guest_elf_args,
    rip_hit_sidecar,
    run_native_section_window,
    validate_rip_hit_output_path,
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
    def test_pc_snapshot_preflight_requires_sample_privilege_path_before_boot(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            sample = Path(temp) / "sample"
            sample.write_text("sample tool")
            with (
                mock.patch("debian_bench.sys.platform", "linux"),
                mock.patch("debian_bench.SAMPLE_TOOL", sample),
                mock.patch("debian_bench.shutil.which", return_value="/usr/bin/sudo"),
                mock.patch.dict(os.environ, {"OD_SAMPLE_VIA_SUDO_NICE": "1"}),
            ):
                self.assertIn("requires macOS", pc_snapshot_host_preflight())
            with (
                mock.patch("debian_bench.sys.platform", "darwin"),
                mock.patch("debian_bench.SAMPLE_TOOL", sample),
                mock.patch("debian_bench.shutil.which", return_value="/usr/bin/sudo"),
                mock.patch.dict(os.environ, {}, clear=True),
            ):
                self.assertIn("OD_SAMPLE_VIA_SUDO_NICE=1", pc_snapshot_host_preflight())
            absent_sample = Path(temp) / "absent-sample"
            with (
                mock.patch("debian_bench.sys.platform", "darwin"),
                mock.patch("debian_bench.SAMPLE_TOOL", absent_sample),
                mock.patch("debian_bench.shutil.which", return_value="/usr/bin/sudo"),
                mock.patch.dict(os.environ, {"OD_SAMPLE_VIA_SUDO_NICE": "1"}),
            ):
                self.assertIn("requires /usr/bin/sample", pc_snapshot_host_preflight())
            with (
                mock.patch("debian_bench.sys.platform", "darwin"),
                mock.patch("debian_bench.SAMPLE_TOOL", sample),
                mock.patch("debian_bench.shutil.which", return_value=None),
                mock.patch.dict(os.environ, {"OD_SAMPLE_VIA_SUDO_NICE": "1"}),
            ):
                self.assertIn("requires sudo", pc_snapshot_host_preflight())
            with (
                mock.patch("debian_bench.sys.platform", "darwin"),
                mock.patch("debian_bench.SAMPLE_TOOL", sample),
                mock.patch("debian_bench.shutil.which", return_value="/usr/bin/sudo"),
                mock.patch.dict(os.environ, {"OD_SAMPLE_VIA_SUDO_NICE": "1"}),
            ):
                self.assertIsNone(pc_snapshot_host_preflight())

    def test_pc_snapshot_requires_firmware_and_single_vcpu(self) -> None:
        for argv, expected in (
            (["--path", "linux-direct", "--mode", PC_SNAPSHOT_MODE], "requires --path firmware"),
            (["--mode", PC_SNAPSHOT_MODE, "--vcpus", "4"], "requires --vcpus 1"),
        ):
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
                main(argv)
            self.assertEqual(caught.exception.code, 2)
            self.assertIn(expected, stderr.getvalue())

    def test_pc_snapshot_requires_native_runner_manifest_and_profile_wrapper_contract(self) -> None:
        wrapper = Path(__file__).resolve().parent / "background_pc_snapshot_runner.py"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            native = root / "od-runner"
            source = root / "sources.sha256"
            native.write_bytes(b"native runner")
            native.chmod(0o755)
            source.write_text("source inputs\n")
            env = {
                **os.environ,
                "OD_SECTION_RUNNER": str(native),
                "OD_PC_SNAPSHOT_SOURCE_MANIFEST": str(source),
            }
            stderr = io.StringIO()
            with mock.patch.dict(os.environ, env), contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
                main(["--mode", PC_SNAPSHOT_MODE, "--runner", str(wrapper)])
            self.assertEqual(caught.exception.code, 2)
            self.assertIn("requires --turbo-profile", stderr.getvalue())

    def test_pc_snapshot_rejects_missing_source_manifest_before_runner_start(self) -> None:
        wrapper = Path(__file__).resolve().parent / "background_pc_snapshot_runner.py"
        with tempfile.TemporaryDirectory() as temp:
            native = Path(temp) / "od-runner"
            native.write_bytes(b"native runner")
            native.chmod(0o755)
            stderr = io.StringIO()
            env = {**os.environ, "OD_SECTION_RUNNER": str(native)}
            env.pop("OD_PC_SNAPSHOT_SOURCE_MANIFEST", None)
            with mock.patch.dict(os.environ, env, clear=True), contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
                main(["--mode", PC_SNAPSHOT_MODE, "--runner", str(wrapper), "--turbo-profile"])
            self.assertEqual(caught.exception.code, 2)
            self.assertIn("requires existing OD_PC_SNAPSHOT_SOURCE_MANIFEST", stderr.getvalue())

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
    def test_pc_snapshot_runner_forces_live_com1_and_profile_without_parallel_vcpus(self) -> None:
        args = SimpleNamespace(
            runner=Path("tools/bench/background_pc_snapshot_runner.py"), mode=PC_SNAPSHOT_MODE,
            no_write_cache=False, com1_live=False, ram_mib=4096, page_fault_signature=None,
            turbo_stats=False, turbo_profile=True, stop_snapshot=False, vcpus=1,
            rip_hit_spec=None,
        )
        command = firmware_runner_command(
            args, Path("run"), Path("working.raw"), Path("seed.nv"), Path("com1.bin"),
            3_000_000_000_000, None,
        )
        self.assertIn("--turbo-profile", command)
        self.assertIn("--com1-live", command)
        self.assertEqual(command[command.index("--com1-live") + 1], "run/com1-live.txt")
        self.assertNotIn("--parallel", command)
        self.assertNotIn("--vcpus", command)
        self.assertNotIn("--stop-on-sigterm", command)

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
        self.assertEqual(command.count("--disk"), 1)
        disk_index = command.index("--disk")
        self.assertEqual(command[disk_index + 1], "working.raw")
        cache_index = command.index("--disk-write-cache")
        self.assertEqual(command[cache_index + 1], "working.raw")

        args.mode = "geekbench"
        benchmark_command = firmware_runner_command(
            args,
            Path("run"),
            Path("working.raw"),
            Path("seed.nv"),
            Path("com1.bin"),
            150_000_000_000,
            300,
        )
        msr = benchmark_command.index("--msr-unknown")
        self.assertEqual(benchmark_command[msr : msr + 2], ["--msr-unknown", "gp"])
        self.assertIn("--stop-on-sigterm", benchmark_command)
        self.assertNotIn("--rip-hit-spec", benchmark_command)

    def test_map_rejects_host_timeout_signal_hook(self) -> None:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            main(["--mode", "geekbench-map", "--vcpus", "4", "--host-timeout-s", "300"])
        self.assertEqual(caught.exception.code, 2)
        self.assertIn("does not support --host-timeout-s", stderr.getvalue())

    def test_rip_hit_requires_firmware_four_vcpus_spec_and_no_host_timeout(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            spec = Path(temp) / "spec.json"
            spec.write_text(json.dumps({"load_bias": 0x555555400000, "elf_sha256": "a" * 64}))
            (Path(temp) / "manifest.json").write_text(json.dumps({"geekbench": {
                "x86_64_sha256": "a" * 64, "avx2_sha256": "b" * 64,
            }}))
            for argv, expected in (
                (["--path", "linux-direct", "--mode", "geekbench-rip-hit", "--vcpus", "4", "--rip-hit-spec", str(spec)], "requires --path firmware"),
                (["--mode", "geekbench-rip-hit", "--vcpus", "2", "--rip-hit-spec", str(spec)], "requires --vcpus 4"),
                (["--mode", "geekbench-rip-hit", "--vcpus", "4"], "requires an existing --rip-hit-spec"),
                (["--mode", "geekbench-rip-hit", "--vcpus", "4", "--rip-hit-spec", str(spec), "--artifacts-dir", temp, "--host-timeout-s", "300"], "does not support --host-timeout-s"),
                (["--mode", "geekbench", "--rip-hit-spec", str(spec)], "only valid with --mode geekbench-rip-hit"),
            ):
                stderr = io.StringIO()
                with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
                    main(argv)
                self.assertEqual(caught.exception.code, 2)
                self.assertIn(expected, stderr.getvalue())

    def test_rip_hit_runner_command_forwards_spec_without_signal_hook(self) -> None:
        spec = Path("run/rip-hit-spec.json")
        args = SimpleNamespace(
            runner=Path("target/release/od-runner"),
            mode="geekbench-rip-hit",
            no_write_cache=False,
            com1_live=True,
            ram_mib=4096,
            page_fault_signature=None,
            turbo_stats=False,
            turbo_profile=False,
            stop_snapshot=True,
            vcpus=4,
            rip_hit_spec=spec,
        )
        command = firmware_runner_command(
            args,
            Path("run"),
            Path("working.raw"),
            Path("seed.nv"),
            Path("com1.bin"),
            1_000_000_000_000,
            None,
        )
        self.assertEqual(command[command.index("--rip-hit-spec") + 1], str(spec))
        self.assertIn("--com1-live", command)
        snapshot_index = command.index("--stop-snapshot")
        self.assertEqual(command[snapshot_index + 1], str(Path("run") / "stop-snapshot.json"))
        self.assertIn("--msr-unknown", command)
        self.assertNotIn("--stop-on-sigterm", command)
        self.assertEqual(command[command.index("--budget") + 1], "1000000000000")


class GeekbenchSectionWindowTests(unittest.TestCase):
    def test_section_window_elf_target_and_manifest_validation(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            artifacts = Path(temp)
            manifest_path = artifacts / "manifest.json"
            manifest_path.write_text(json.dumps({"geekbench": {
                "x86_64_sha256": "a" * 64,
                "avx2_sha256": "b" * 64,
            }}))
            self.assertEqual(section_window_expected_elf(artifacts, "geekbench_x86_64"), ("a" * 64, "manifest-verified"))
            self.assertEqual(section_window_expected_elf(artifacts, "geekbench_avx2"), ("b" * 64, "manifest-verified"))
            self.assertEqual(
                section_window_guest_elf_args(SECTION_WINDOW_MODE, "geekbench_avx2", "b" * 64),
                f"od.section-window-elf=geekbench_avx2 od.section-window-elf-sha256={'b' * 64}",
            )
            manifest_path.unlink()
            self.assertEqual(
                section_window_expected_elf(artifacts, "geekbench_x86_64"),
                (None, "legacy-unverified"),
            )
            with self.assertRaises(FileNotFoundError):
                section_window_expected_elf(artifacts, "geekbench_avx2")
            with self.assertRaises(ValueError):
                section_window_guest_elf_args(SECTION_WINDOW_MODE, "bad-elf", None)
            manifest_path.write_text(json.dumps({"geekbench": {"x86_64_sha256": "a" * 64}}))
            with self.assertRaisesRegex(ValueError, "avx2_sha256"):
                section_window_expected_elf(artifacts, "geekbench_avx2")

    def test_section_window_elf_map_requires_expected_path_same_no_aslr_map_and_hash(self) -> None:
        def map_line(basename: str, digest: str | None) -> str:
            suffix = f" sha256={digest}" if digest is not None else ""
            return (
                "ELF_MAP status=captured pid=41 start=555555400000 end=555555500000 "
                "perms=r-xp offset=00000000 personality=00040000 "
                f"launch=setarch-addr-no-randomize path=/opt/geekbench/{basename}{suffix}"
            )

        avx2_line = map_line("geekbench_avx2", "b" * 64)
        status, observed = section_window_elf_map_status([avx2_line], "geekbench_avx2", "b" * 64)
        self.assertEqual(status, "captured")
        self.assertEqual(observed["pid"], 41)
        self.assertEqual(observed["sha256"], "b" * 64)
        self.assertEqual(
            section_window_elf_map_status([map_line("geekbench_x86_64", "a" * 64)], "geekbench_x86_64", "a" * 64)[0],
            "captured",
        )
        self.assertEqual(section_window_elf_map_status([avx2_line], "geekbench_avx2", None)[1]["bias_status"], "verified")
        self.assertEqual(section_window_elf_map_status([avx2_line], "geekbench_x86_64", "b" * 64)[0], "path-mismatch")
        self.assertEqual(section_window_elf_map_status([map_line("geekbench_avx2", None)], "geekbench_avx2", "b" * 64)[0], "sha256-missing")
        self.assertEqual(section_window_elf_map_status([map_line("geekbench_x86_64", None)], "geekbench_x86_64", "a" * 64)[0], "sha256-missing")
        self.assertEqual(section_window_elf_map_status([map_line("geekbench_avx2", "c" * 64)], "geekbench_avx2", "b" * 64)[0], "sha256-mismatch")
        self.assertEqual(section_window_elf_map_status([avx2_line.replace("personality=00040000", "personality=00000000")], "geekbench_avx2", "b" * 64)[0], "addr-no-randomize-not-set")
        self.assertEqual(section_window_elf_map_status([map_line("geekbench_avx2", "b" * 64).replace("pid=41", "pid=0")], "geekbench_avx2", "b" * 64)[0], "invalid-pid")
        self.assertEqual(section_window_elf_map_status([map_line("geekbench_x86_64", None)], "geekbench_x86_64", None)[0], "legacy-unverified")
        self.assertEqual(section_window_elf_map_status([map_line("geekbench_avx2", None)], "geekbench_avx2", None)[0], "sha256-missing")
        self.assertEqual(section_window_elf_map_status([avx2_line, map_line("geekbench_x86_64", "a" * 64)], "geekbench_avx2", "b" * 64)[0], "conflicting-map-records")

    def test_section_window_requires_clean_firmware_configuration(self) -> None:
        for argv, expected in (
            (["--path", "linux-direct", "--mode", SECTION_WINDOW_MODE, "--vcpus", "4"], "requires --path firmware"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "2"], "requires --vcpus 4"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--quantum", "4096"], "requires --quantum 65536"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--budget", "1000"], "requires --budget 7000000000000"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--host-timeout-s", "60"], "does not support --host-timeout-s"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--turbo-stats"], "other diagnostics and --no-write-cache"),
        ):
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
                main(argv)
            self.assertEqual(caught.exception.code, 2)
            self.assertIn(expected, stderr.getvalue())

    def test_section_window_sampling_and_snapshot_are_explicit_opt_ins_and_forwarded(self) -> None:
        captured_command: list[str] = []

        def fake_run_firmware(args, out_dir, working, budget, timeout_s, host_timeout_s):
            args.section_window_observer = SectionWindowObserver()
            args.section_window_reader_error = None
            args.section_window_observer.host_samples = []
            captured_command.extend(firmware_runner_command(
                args, out_dir, working, out_dir / "seed.nv", out_dir / "com1.bin", budget, host_timeout_s
            ))
            return 5, "", "unsupported", "synthetic test stop", {}, False, False

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            out_dir = root / "run"
            artifacts = root / "artifacts"
            stale_dir = root / "stale-run"
            stale_dir.mkdir()
            (stale_dir / "stop-snapshot.json").write_text("old snapshot")
            stale_stderr = io.StringIO()
            with (
                mock.patch.object(Path, "is_file", return_value=True),
                mock.patch("debian_bench.working_copy"),
                mock.patch("debian_bench.run_firmware") as run_firmware,
                contextlib.redirect_stderr(stale_stderr),
            ):
                stale_result = main([
                    "--mode", SECTION_WINDOW_MODE, "--path", "firmware", "--vcpus", "4",
                    "--artifacts-dir", str(artifacts), "--out-dir", str(stale_dir),
                ])
            self.assertEqual(stale_result, 2)
            run_firmware.assert_not_called()
            self.assertIn("stop-snapshot.json", stale_stderr.getvalue())
            with (
                mock.patch.object(Path, "is_file", return_value=True),
                mock.patch("debian_bench.working_copy"),
                mock.patch("debian_bench.sha256_file", return_value="test-hash"),
                mock.patch("debian_bench.run_firmware", side_effect=fake_run_firmware),
            ):
                sampling_args = [
                    option
                    for section in (
                        "File Compression", "Navigation", "HTML5 Browser", "PDF Renderer",
                        "Photo Library", "Clang", "Text Processing", "Asset Compression",
                        "Object Detection", "Background Blur", "Horizon Detection", "Object Remover",
                        "HDR", "Photo Filter", "Ray Tracer", "Structure from Motion",
                    )
                    for option in ("--sample-multicore-section", section)
                ]
                result = main([
                    "--mode", SECTION_WINDOW_MODE, "--path", "firmware", "--vcpus", "4",
                    "--stop-snapshot", *sampling_args, "--sample-seconds", "2",
                    "--artifacts-dir", str(artifacts), "--out-dir", str(out_dir),
                ])
            self.assertEqual(result, 1)
            snapshot_index = captured_command.index("--stop-snapshot")
            self.assertEqual(captured_command[snapshot_index + 1], str(out_dir / "stop-snapshot.json"))
            summary = json.loads((out_dir / "summary.json").read_text())
            self.assertEqual(
                summary["stop_snapshot"],
                {"requested": True, "diagnostic_opt_in": True},
            )
            self.assertTrue(summary["section_window"]["stop_snapshot_requested"])
            self.assertEqual(summary["section_window"]["capture_status"], "incomplete")
            self.assertEqual(summary["section_window_elf"]["expected_basename"], "geekbench_x86_64")
            self.assertIsNone(summary["section_window_elf"]["expected_sha256"])
            self.assertEqual(summary["section_window_elf"]["expected_sha256_status"], "legacy-unverified")
            self.assertTrue(summary["host_sampling"]["requested"])
            self.assertEqual(
                summary["host_sampling"]["selected_multicore_sections"],
                [
                    "File Compression", "Navigation", "HTML5 Browser", "PDF Renderer",
                    "Photo Library", "Clang", "Text Processing", "Asset Compression",
                    "Object Detection", "Background Blur", "Horizon Detection", "Object Remover",
                    "HDR", "Photo Filter", "Ray Tracer", "Structure from Motion",
                ],
            )
            self.assertEqual(summary["host_sampling"]["sample_seconds"], 2)
            self.assertEqual(summary["host_sampling"]["sample_interval_ms"], 1)
            self.assertTrue((out_dir / "host-samples.json").is_file())
            self.assertNotIn("--sample-multicore-section", captured_command)

    def test_section_window_runner_forces_live_com1_without_rip_or_turbo_instrumentation(self) -> None:
        args = SimpleNamespace(
            runner=Path("target/release/od-runner"), mode=SECTION_WINDOW_MODE,
            no_write_cache=False, com1_live=False, ram_mib=4096,
            page_fault_signature=None, turbo_stats=False, turbo_profile=False,
            stop_snapshot=False, vcpus=4, rip_hit_spec=None,
        )
        command = firmware_runner_command(
            args, Path("run"), Path("working.raw"), Path("seed.nv"),
            Path("com1.bin"), 7_000_000_000_000, None,
        )
        self.assertEqual(command[command.index("--com1-live") + 1], str(Path("run") / "com1-live.txt"))
        self.assertNotIn("--rip-hit-spec", command)
        self.assertNotIn("--turbo-stats", command)
        self.assertNotIn("--turbo-profile", command)
        self.assertNotIn("--page-fault-signature", command)
        self.assertNotIn("--stop-snapshot", command)
        self.assertNotIn("--stop-on-sigterm", command)
        self.assertEqual(command[command.index("--budget") + 1], "7000000000000")

    def test_section_window_guest_uses_launcher_and_verifies_same_process_elf(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        start = recipe.index("    geekbench-section-window)")
        end = recipe.index("    geekbench-rip-hit)", start)
        branch = recipe[start:end]
        self.assertIn("./geekbench6 --cpu", branch)
        self.assertIn("od.section-window-elf=*) SECTION_WINDOW_EXPECTED_ELF=", recipe)
        self.assertIn("od.section-window-elf-sha256=*) SECTION_WINDOW_EXPECTED_SHA256=", recipe)
        self.assertIn('if [ "$executable" = "$elf_path" ]', branch)
        self.assertIn('sha256sum "/proc/$target/exe"', branch)
        self.assertIn('"/proc/$target/personality"', branch)
        self.assertIn('-v elf_path="$elf_path" -v sha256="$observed_sha256"', branch)
        self.assertIn('$3 == "00000000" && $6 == elf_path', branch)
        self.assertIn('path=%s sha256=%s\\n', branch)
        self.assertIn('map_status=legacy-unverified', branch)
        self.assertIn('map_status=sha256-mismatch', branch)
        self.assertIn('wait "$logger"', branch)
        self.assertIn('if [ "$map_status" != verified ] && [ "$map_status" != legacy-unverified ]', branch)

    def _full_section_lines(self) -> list[str]:
        return ["Single-Core", *EXPECTED_GEEKBENCH_SECTIONS,
                "Multi-Core", *EXPECTED_GEEKBENCH_SECTIONS]

    def _feed_section_lines(self, observer: SectionWindowObserver, lines: list[str]) -> None:
        for timestamp, line in enumerate(lines, start=10):
            observer.feed((line + "\r\n").encode(), timestamp)

    def _feed_section_lines_with_timestamps(
        self, observer: SectionWindowObserver, lines: list[str], overrides: dict[int, int]
    ) -> None:
        for index, line in enumerate(lines):
            observer.feed((line + "\r\n").encode(), overrides.get(index, index + 10))

    def test_section_window_observer_times_boundary_and_requires_all_32_sections(self) -> None:
        observer = SectionWindowObserver()
        lines = self._full_section_lines()
        multicore_start = 1 + len(EXPECTED_GEEKBENCH_SECTIONS) + 1
        asset_index = lines.index("Running Asset Compression", multicore_start)
        object_index = lines.index("Running Object Detection", multicore_start)
        background_index = lines.index("Running Background Blur", multicore_start)
        receipt_times = {
            index: 100 + index * 10
            + (27 if index > asset_index else 0)
            + (37 if index > object_index else 0)
            for index in range(len(lines))
        }
        self._feed_section_lines_with_timestamps(observer, lines, receipt_times)
        result = observer.result()
        self.assertEqual(result["capture_status"], "captured")
        section_count = len(EXPECTED_GEEKBENCH_SECTIONS)
        self.assertEqual(result["section_counts"], {"Single-Core": section_count, "Multi-Core": section_count})
        self.assertEqual(result["object_detection"]["receipt_monotonic_ns"], receipt_times[object_index])
        self.assertEqual(result["background_blur"]["receipt_monotonic_ns"], receipt_times[background_index])
        self.assertEqual(result["elapsed_ns"], receipt_times[background_index] - receipt_times[object_index])
        self.assertEqual(result["multi_asset_compression"]["receipt_monotonic_ns"], receipt_times[asset_index])
        self.assertEqual(result["multi_asset_compression"]["line"], "Running Asset Compression")
        self.assertEqual(result["multi_asset_elapsed_ns"], receipt_times[object_index] - receipt_times[asset_index])
        self.assertNotEqual(result["multi_asset_elapsed_ns"], result["elapsed_ns"])
        self.assertEqual(
            result["object_detection"]["offset_start"],
            sum(len((line + "\r\n").encode()) for line in lines[: 1 + section_count + 1 + 8]),
        )
        self.assertEqual(result["background_blur"]["line"], "Running Background Blur")

    def test_section_window_rejects_out_of_order_and_incomplete_suite(self) -> None:
        out_of_order = SectionWindowObserver()
        out_of_order.feed(b"Multi-Core\nRunning Background Blur\nRunning Object Detection\n", 1)
        self.assertEqual(out_of_order.result()["capture_status"], "incomplete")
        incomplete = SectionWindowObserver()
        self._feed_section_lines(incomplete, self._full_section_lines()[:-1])
        section_count = len(EXPECTED_GEEKBENCH_SECTIONS)
        self.assertEqual(incomplete.result()["section_counts"], {"Single-Core": section_count, "Multi-Core": section_count - 1})
        self.assertEqual(incomplete.result()["capture_status"], "incomplete")
        self.assertIsNone(incomplete.result()["multi_asset_elapsed_ns"])
        duplicate = SectionWindowObserver()
        duplicate_lines = self._full_section_lines()
        duplicate_lines[2] = duplicate_lines[1]
        self._feed_section_lines(duplicate, duplicate_lines)
        self.assertEqual(duplicate.result()["section_counts"], {"Single-Core": section_count, "Multi-Core": section_count})
        self.assertEqual(duplicate.result()["capture_status"], "incomplete")
        self.assertIsNone(duplicate.result()["multi_asset_elapsed_ns"])
        reordered = SectionWindowObserver()
        reordered_lines = self._full_section_lines()
        multicore_start = 1 + section_count + 1
        reordered_lines[multicore_start + 1], reordered_lines[multicore_start + 2] = (
            reordered_lines[multicore_start + 2], reordered_lines[multicore_start + 1]
        )
        self._feed_section_lines(reordered, reordered_lines)
        self.assertEqual(reordered.result()["capture_status"], "incomplete")
        self.assertIsNone(reordered.result()["multi_asset_elapsed_ns"])
        substituted = SectionWindowObserver()
        substituted_lines = self._full_section_lines()
        substituted_lines[3] = "Running Unknown Workload"
        self._feed_section_lines(substituted, substituted_lines)
        self.assertEqual(substituted.result()["capture_status"], "incomplete")
        self.assertIsNone(substituted.result()["multi_asset_elapsed_ns"])
        backwards_time = SectionWindowObserver()
        lines = self._full_section_lines()
        object_index = lines.index("Running Object Detection", 1 + section_count + 1)
        self._feed_section_lines_with_timestamps(
            backwards_time,
            lines,
            {object_index: 1},
        )
        self.assertIsNone(backwards_time.result()["multi_asset_elapsed_ns"])

    def test_section_window_reader_tails_full_run_incrementally_without_stopping(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            live = out / "com1-live.txt"
            lines = ["Single-Core", *EXPECTED_GEEKBENCH_SECTIONS,
                     "Multi-Core", *EXPECTED_GEEKBENCH_SECTIONS]
            script = (
                "import os,pathlib,sys,time; print(os.environ['OD_WINDOWS_2P_QUANTUM'], flush=True); "
                f"lines={lines!r}; f=pathlib.Path(sys.argv[1]).open('wb'); "
                "[(f.write((line+'\\r\\n').encode()), f.flush(), "
                "time.sleep(0.03) if line in ('Running Object Detection','Running Background Blur') else None) "
                "for line in lines]; f.write(b'SECTION_BENCH_EXIT status=7\\n'); f.close()"
            )
            with mock.patch("debian_bench.SectionWindowHostSampler") as sampler_factory:
                exit_code, observer, reader_error = run_native_section_window(
                    [sys.executable, "-c", script, str(live)], out, live,
                    {**os.environ, "OD_WINDOWS_2P_QUANTUM": "65536"},
                )
            sampler_factory.assert_not_called()
            self.assertEqual(exit_code, 0)
            self.assertIsNone(reader_error)
            result = observer.result()
            self.assertEqual(result["capture_status"], "captured")
            section_count = len(EXPECTED_GEEKBENCH_SECTIONS)
            self.assertEqual(result["section_counts"], {"Single-Core": section_count, "Multi-Core": section_count})
            self.assertGreaterEqual(result["background_blur"]["receipt_monotonic_ns"], result["object_detection"]["receipt_monotonic_ns"])
            self.assertIn("65536", (out / "stdout.txt").read_text())

    def test_section_window_host_sampling_is_opt_in_multicore_only_and_keeps_completion_rules(self) -> None:
        class FinishedSample:
            pid = 900

            def poll(self):
                return 0

            def wait(self, timeout=None):
                return 0

        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            commands: list[list[str]] = []

            def spawn(command, stdout, stderr):
                commands.append(command)
                sample_path = Path(command[command.index("-file") + 1])
                sample_path.write_text("stack sample fixture\n")
                return FinishedSample()

            sampler = SectionWindowHostSampler(out, ["Clang", "Background Blur"], 2)
            sampler.runner_pid = 321
            observer = SectionWindowObserver(sampler.on_multicore_section)
            lines = ["Single-Core", *EXPECTED_GEEKBENCH_SECTIONS,
                     "Multi-Core", *EXPECTED_GEEKBENCH_SECTIONS]
            with mock.patch("debian_bench.subprocess.Popen", side_effect=spawn):
                for receipt, line in enumerate(lines, start=100):
                    observer.feed((line + "\r\n").encode(), receipt)
                observer.host_samples = sampler.finish()

            result = observer.result()
            self.assertEqual(result["capture_status"], "captured")
            profiles = result["host_samples"]
            self.assertEqual([profile["section"] for profile in profiles], ["Clang", "Background Blur"])
            self.assertEqual([profile["status"] for profile in profiles], ["captured", "captured"])
            self.assertEqual([profile["marker"]["line"] for profile in profiles],
                             ["Running Clang", "Running Background Blur"])
            self.assertTrue(all(profile["runner_pid"] == 321 for profile in profiles))
            self.assertTrue(all(profile["sample_process_pid"] == 900 for profile in profiles))
            self.assertTrue(all(profile["sample_interval_ms"] == 1 for profile in profiles))
            self.assertGreater(profiles[0]["marker"]["receipt_monotonic_ns"], 100)
            multicore_start = 1 + len(EXPECTED_GEEKBENCH_SECTIONS) + 1
            expected_marker_offsets = [
                sum(len((line + "\r\n").encode()) for line in lines[:multicore_start + EXPECTED_GEEKBENCH_SECTIONS.index(
                    "Running " + section
                )])
                for section in ("Clang", "Background Blur")
            ]
            self.assertEqual(
                [profile["marker"]["offset_start"] for profile in profiles],
                expected_marker_offsets,
            )
            self.assertTrue(all(profile["sample_path"].startswith(str(out)) for profile in profiles))
            self.assertTrue(all(command[0] == "/usr/bin/sample" and command[1] == "321" for command in commands))
            self.assertTrue(all(command[2:5] == ["2", "1", "-mayDie"] for command in commands))

            map_line = (
                "ELF_MAP status=captured pid=19 start=555555400000 end=555555500000 perms=r-xp "
                "offset=00000000 personality=00040000 launch=setarch-addr-no-randomize "
                "path=/opt/geekbench/geekbench_x86_64"
            )
            console = "\n".join([
                map_line, "Single-Core", *EXPECTED_GEEKBENCH_SECTIONS,
                "Multi-Core", *EXPECTED_GEEKBENCH_SECTIONS,
                "SECTION_BENCH_EXIT status=28",
                "ODBENCH-END mode=geekbench-section-window seconds=42 status=28",
            ])
            self.assertTrue(section_window_diagnostic_complete(
                0, "shutdown", console, result, None, "verified", "captured"
            ))

            failed_sampler = SectionWindowHostSampler(out, ["Clang"], 1)
            failed_sampler.runner_pid = 321
            failed_observer = SectionWindowObserver(failed_sampler.on_multicore_section)
            with mock.patch("debian_bench.subprocess.Popen", side_effect=OSError("sample unavailable")):
                for receipt, line in enumerate(lines, start=200):
                    failed_observer.feed((line + "\r\n").encode(), receipt)
                failed_observer.host_samples = failed_sampler.finish()
            failed_result = failed_observer.result()
            self.assertEqual(failed_result["capture_status"], "captured")
            self.assertEqual(failed_result["host_samples"][0]["status"], "launch-failed")
            self.assertTrue(section_window_diagnostic_complete(
                0, "shutdown", console, failed_result, None, "verified", "captured"
            ))

    def test_section_window_sampling_options_are_restricted_and_bounded(self) -> None:
        for argv, expected in (
            (["--mode", "disk", "--section-window-elf", "geekbench_avx2"], "requires --mode geekbench-section-window"),
            (["--mode", SECTION_WINDOW_MODE, "--section-window-elf", "bad-elf"], "invalid choice"),
            (["--mode", "disk", "--sample-multicore-section", "Clang"], "require --mode geekbench-section-window"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--sample-seconds", "2"],
             "requires at least one --sample-multicore-section"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--sample-multicore-section", "Clang",
              "--sample-multicore-section", "HDR", "--sample-seconds", "0"], "between 1 and 30"),
            (["--mode", SECTION_WINDOW_MODE, "--vcpus", "4", "--sample-multicore-section", "Clang",
              "--sample-multicore-section", "Clang"], "values must be unique"),
        ):
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
                main(argv)
            self.assertEqual(caught.exception.code, 2)
            self.assertIn(expected, stderr.getvalue())

    def test_section_window_requires_full_run_and_clean_guest_end_but_preserves_upload_failure(self) -> None:
        map_line = (
            "ELF_MAP status=captured pid=19 start=555555400000 end=555555500000 perms=r-xp "
            "offset=00000000 personality=00040000 launch=setarch-addr-no-randomize "
            "path=/opt/geekbench/geekbench_x86_64"
        )
        self.assertEqual(section_window_bias_status([map_line]), "verified")
        self.assertEqual(section_window_bias_status([map_line.replace("555555400000", "555555300000", 1)]), "bias-mismatch")
        self.assertEqual(section_window_bias_status([]), "not-captured")
        lines = [map_line, *self._full_section_lines(), "SECTION_BENCH_EXIT status=28",
                 "ODBENCH-END mode=geekbench-section-window seconds=42 status=28"]
        console = "\n".join(lines)
        observer = SectionWindowObserver()
        self._feed_section_lines(observer, self._full_section_lines())
        self.assertTrue(section_window_diagnostic_complete(
            0, "shutdown", console, observer.result(), None, "verified", "captured"
        ))
        self.assertFalse(section_window_diagnostic_complete(
            0, "shutdown", console, observer.result(), None, "verified", "sha256-missing"
        ))
        self.assertEqual(section_window_end_status(console), 28)
        self.assertEqual(section_window_benchmark_exit_status(console), 28)
        self.assertFalse(section_window_diagnostic_complete(
            0, "shutdown", console.replace(
                "ODBENCH-END mode=geekbench-section-window seconds=42 status=28",
                "ODBENCH-END mode=geekbench-section-window seconds=42 status=0",
            ),
            observer.result(), None, "verified", "captured"
        ))
        self.assertFalse(section_window_diagnostic_complete(
            0, "budget_exhausted", console, observer.result(), None, "verified", "captured"
        ))
        self.assertFalse(section_window_diagnostic_complete(
            0, "shutdown", console, observer.result(), "reader failed", "verified", "captured"
        ))
        incomplete_console = "\n".join([map_line, *self._full_section_lines()[:-1],
            "SECTION_BENCH_EXIT status=1", "ODBENCH-END mode=geekbench-section-window seconds=42 status=1"])
        self.assertFalse(section_window_diagnostic_complete(
            0, "shutdown", incomplete_console, observer.result(), None, "verified", "captured"
        ))


class FirmwareDiskBuilderTests(unittest.TestCase):
    def test_pc_snapshot_refuses_stale_clock_artifacts_before_copy_or_runner_start(self) -> None:
        wrapper = Path(__file__).resolve().parent / "background_pc_snapshot_runner.py"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            artifacts = root / "artifacts"
            artifacts.mkdir()
            (artifacts / "manifest.json").write_text(
                json.dumps({"geekbench": {"x86_64_sha256": "a" * 64}})
            )
            native = root / "od-runner"
            native.write_bytes(b"runner")
            native.chmod(0o755)
            sources = root / "sources.sha256"
            sources.write_text("source hashes\n")
            env = {
                **os.environ,
                "OD_SECTION_RUNNER": str(native),
                "OD_PC_SNAPSHOT_SOURCE_MANIFEST": str(sources),
                "OD_SAMPLE_VIA_SUDO_NICE": "1",
            }
            for stale_name in (
                "background-pc-sample-clock.json", "background-pc-map-clock.json",
                "background-pc-sample-clock.json.partial", "background-pc-map-clock.json.partial",
            ):
                out_dir = root / stale_name
                out_dir.mkdir()
                (out_dir / stale_name).write_text("stale")
                stderr = io.StringIO()
                with (
                    mock.patch.dict(os.environ, env),
                    mock.patch.object(Path, "is_file", return_value=True),
                    mock.patch("debian_bench.sys.platform", "darwin"),
                    mock.patch("debian_bench.SAMPLE_TOOL", Path("/usr/bin/sample")),
                    mock.patch("debian_bench.shutil.which", return_value="/usr/bin/sudo"),
                    mock.patch("debian_bench.working_copy") as working_copy,
                    contextlib.redirect_stderr(stderr),
                ):
                    result = main([
                        "--mode", PC_SNAPSHOT_MODE, "--runner", str(wrapper),
                        "--artifacts-dir", str(artifacts), "--out-dir", str(out_dir),
                        "--turbo-profile",
                    ])
                self.assertEqual(result, 2)
                self.assertIn(stale_name, stderr.getvalue())
                working_copy.assert_not_called()

    def test_builder_invokes_combined_disk_generator_with_layout_manifest(self) -> None:
        with mock.patch.object(make_debian_bench, "run") as run:
            make_debian_bench.build_firmware_disk(Path("out"))
        command = run.call_args.args[0]
        self.assertIn("--combined-fat32-rootfs", command)
        self.assertEqual(command[command.index("--rootfs") + 1], "out/rootfs.raw")
        self.assertEqual(command[command.index("--out") + 1], "out/firmware-disk.raw")
        self.assertEqual(command[command.index("--layout-out") + 1], "out/firmware-disk-layout.json")

    def test_manifest_records_composite_disk_hash_and_partition_layout(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            out = root / "out"
            geekbench = root / "geekbench"
            out.mkdir()
            geekbench.mkdir()
            iso = root / "debian.iso"
            iso.write_bytes(b"iso fixture")
            for name in (
                "geekbench6", "geekbench_x86_64", "geekbench_avx2", "geekbench.plar",
                "geekbench-workload.plar",
            ):
                (geekbench / name).write_bytes(name.encode())
            for name in ("vmlinuz", "initrd.img", "rootfs.raw", "firmware-disk.raw"):
                (out / name).write_bytes(name.encode())
            layout = {"esp_start_lba": 2048, "rootfs_start_lba": 81920}
            (out / "firmware-disk-layout.json").write_text(json.dumps(layout))
            (out / "packages.txt").write_text("linux-image-amd64 1\nfio 2\ninitramfs-tools 3\nlibc6 4\n")
            (out / "builder.txt").write_text("mke2fs fixture\n")

            manifest = make_debian_bench.write_manifest(out, iso, geekbench, "debian:13")

            self.assertEqual(manifest["firmware_disk_layout"], layout)
            self.assertEqual(
                manifest["artifacts"]["firmware-disk.raw"],
                make_debian_bench.sha256_file(out / "firmware-disk.raw"),
            )

    def test_rip_hit_sidecar_is_reported_even_when_guest_budget_did_not_finish_benchmark(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            spec_path = root / "spec.json"
            output_path = root / "hits.json"
            candidate = {"elf_vaddr": 4096, "expected_bytes": "90", "form_tag": "nop", "symbol": None}
            spec_path.write_text(json.dumps({
                "elf_sha256": "a" * 64,
                "load_bias": 0x555555400000,
                "output_path": "hits.json",
                "candidates": [candidate],
            }))
            output_path.write_text(json.dumps({
                "schema_version": 1,
                "diagnostic_only": True,
                "elf_sha256": "a" * 64,
                "load_bias": "0x555555400000",
                "load_bias_status": "runtime_bytes_verified",
                "capture_status": "not_observed",
                "candidate_count": 1,
                "vcpus": [0, 1],
                "candidates": [
                    {"vcpu": vcpu, "elf_vaddr": "0x1000", "guest_rip": "0x555555401000",
                     "expected_bytes": "90", "form_tag": "nop", "symbol": None,
                     "native_retired": 0, "slow_step_retired": 0, "overflowed": False,
                     "capture_status": "not_observed"}
                    for vcpu in (0, 1)
                ],
            }))
            args = SimpleNamespace(mode="geekbench-rip-hit", rip_hit_spec=spec_path, vcpus=2)
            result = rip_hit_sidecar(args)
            self.assertEqual(result["status"], "written")
            self.assertEqual(result["capture_status"], "not_observed")
            self.assertTrue(result["path"].endswith("hits.json"))
            self.assertFalse(rip_hit_diagnostic_complete("geekbench-rip-hit", True, True, result, "verified"))
            result["capture_status"] = "captured"
            self.assertTrue(rip_hit_diagnostic_complete("geekbench-rip-hit", True, True, result, "verified"))
            self.assertFalse(rip_hit_diagnostic_complete("geekbench-rip-hit", False, True, result, "verified"))
            self.assertFalse(rip_hit_diagnostic_complete("geekbench-rip-hit", True, False, result, "verified"))
            output_path.write_text("[]")
            self.assertEqual(
                rip_hit_sidecar(args)["status"],
                "invalid-sidecar",
            )
            output_path.write_text(json.dumps({
                "schema_version": 1, "diagnostic_only": True, "elf_sha256": "a" * 64,
                "load_bias": "0x555555400000", "load_bias_status": "explicit_bias_no_candidate_match",
                "capture_status": "captured",
                "candidate_count": 1, "vcpus": [0, 1], "candidates": [],
            }))
            self.assertEqual(
                rip_hit_sidecar(args)["status"],
                "invalid-sidecar",
            )
            output_path.write_text(json.dumps({
                "schema_version": 1, "diagnostic_only": True, "elf_sha256": "a" * 64,
                "load_bias": "0x555555400000", "load_bias_status": "runtime_bytes_verified",
                "capture_status": "captured", "candidate_count": 1, "vcpus": [9, 10],
                "candidates": [],
            }))
            self.assertEqual(rip_hit_sidecar(args)["status"], "invalid-sidecar")
            output_path.write_text(json.dumps({
                "schema_version": 1, "diagnostic_only": True, "elf_sha256": "a" * 64,
                "load_bias": "0x555555400000", "load_bias_status": "runtime_bytes_verified",
                "capture_status": "byte_mismatch", "candidate_count": 1, "vcpus": [0, 1],
                "candidates": [
                    {"vcpu": 0, "elf_vaddr": "0x1000", "guest_rip": "0x555555401000",
                     "expected_bytes": "90", "form_tag": "nop", "symbol": None,
                     "native_retired": 1, "slow_step_retired": 0, "overflowed": False,
                     "capture_status": "byte_mismatch"},
                    {"vcpu": 1, "elf_vaddr": "0x1000", "guest_rip": "0x555555401000",
                     "expected_bytes": "90", "form_tag": "nop", "symbol": None,
                     "native_retired": 0, "slow_step_retired": 0, "overflowed": False,
                     "capture_status": "not_observed"},
                ],
            }))
            mismatch = rip_hit_sidecar(args)
            self.assertEqual(mismatch["status"], "written")
            self.assertEqual(mismatch["capture_status"], "byte_mismatch")
            self.assertFalse(rip_hit_diagnostic_complete(
                "geekbench-rip-hit", True, True, mismatch, "verified"
            ))

    def test_rip_hit_sidecar_rejects_stale_and_wrapper_owned_paths(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            out = root / "run"
            out.mkdir()
            spec = root / "spec.json"
            spec.write_text(json.dumps({"output_path": "hits.json"}))
            self.assertIsNone(validate_rip_hit_output_path(spec, out))
            (root / "hits.json").write_text("old sidecar")
            self.assertIn("already exists", validate_rip_hit_output_path(spec, out))
            spec.write_text(json.dumps({"output_path": str(out / "summary.json")}))
            self.assertIn("wrapper run artifact", validate_rip_hit_output_path(spec, out))
            spec = out / "stdout.txt"
            spec.write_text(json.dumps({"output_path": "hits.json"}))
            self.assertIn("spec must not alias", validate_rip_hit_output_path(spec, out))
            snapshot = out / "stop-snapshot.json"
            snapshot.write_text(json.dumps({"output_path": str(root / "hits-snapshot.json")}))
            self.assertIn("spec must not alias", validate_rip_hit_output_path(snapshot, out))
            external = root / "external-spec.json"
            external.write_text(json.dumps({"output_path": str(root / "hits-2.json")}))
            out_stdout = out / "stdout.txt"
            out_stdout.unlink()
            os.link(external, out_stdout)
            self.assertIn("hardlink", validate_rip_hit_output_path(external, out))
            out_stdout.unlink()
            snapshot.unlink()
            os.link(external, snapshot)
            self.assertIn("hardlink", validate_rip_hit_output_path(external, out))

    def test_rip_hit_requires_this_run_mapping_to_match_explicit_bias(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            spec = Path(temp) / "spec.json"
            spec.write_text(json.dumps({"load_bias": 0x555555400000, "elf_sha256": "a" * 64}))
            args = SimpleNamespace(
                mode="geekbench-rip-hit", rip_hit_spec=spec,
                rip_hit_elf_basename="geekbench_x86_64",
            )
            line = "ELF_MAP status=captured pid=19 start=555555400000 end=555555500000 perms=r-xp offset=00000000 personality=00040000 launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64"
            self.assertEqual(rip_hit_bias_status(args, [line]), "verified")
            self.assertEqual(rip_hit_bias_status(args, [line.replace("555555400000", "555555300000", 1)]), "bias-mismatch")
            self.assertEqual(
                rip_hit_bias_status(args, [line.replace("personality=00040000", "personality=00000000")]),
                "addr-no-randomize-not-set",
            )
            self.assertIsNone(rip_hit_elf_map_match(line.replace("pid=19", "pid=0"), "geekbench_x86_64"))
            self.assertEqual(rip_hit_bias_status(args, []), "not-captured")
            avx2_line = line.replace("geekbench_x86_64", "geekbench_avx2")
            self.assertIsNone(rip_hit_elf_map_match(line, "geekbench_avx2"))
            self.assertIsNotNone(rip_hit_elf_map_match(avx2_line, "geekbench_avx2"))
            self.assertEqual(
                elf_map_capture_status("geekbench-rip-hit", [line], "geekbench_x86_64"),
                "captured",
            )
            self.assertEqual(
                elf_map_capture_status("geekbench-rip-hit", [avx2_line], "geekbench_x86_64"),
                "not-captured",
            )

    def test_rip_hit_bias_must_be_a_json_u64(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            spec = Path(temp) / "spec.json"
            spec.write_text(json.dumps({"load_bias": 0x555555400000}))
            self.assertEqual(rip_hit_load_bias(spec), 0x555555400000)
            spec.write_text(json.dumps({"load_bias": "0x555555400000"}))
            with self.assertRaises(ValueError):
                rip_hit_load_bias(spec)
            self.assertEqual(
                rip_hit_guest_bias_arg("geekbench-rip-hit", 0x555555400000),
                "od.rip-hit-load-bias=0x555555400000",
            )
            self.assertEqual(rip_hit_guest_bias_arg("geekbench"), "")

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

    def test_pc_snapshot_mapping_requires_personality_range_and_exact_elf_hash(self) -> None:
        digest = "a" * 64
        line = (
            "ELF_MAP status=captured pid=37 start=555555400000 end=555555500000 "
            f"perms=r-xp offset=00000000 personality=00040000 "
            f"launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64 sha256={digest}"
        )
        status, mapping = pc_snapshot_elf_map_status([line], digest)
        self.assertEqual(status, "captured")
        self.assertEqual(mapping["pid"], 37)
        self.assertEqual(mapping["start"], 0x555555400000)
        self.assertEqual(pc_snapshot_elf_map_status([line.replace(digest, "b" * 64)], digest)[0], "elf-hash-mismatch")
        self.assertEqual(
            pc_snapshot_elf_map_status([line.replace("personality=00040000", "personality=00000000")], digest)[0],
            "addr-no-randomize-not-set",
        )
        self.assertEqual(pc_snapshot_elf_map_status([], digest), ("not-captured", None))

    def test_pc_snapshot_uses_live_com1_map_when_final_console_is_empty(self) -> None:
        map_line = (
            "ELF_MAP status=captured pid=37 start=555555400000 end=555555500000 "
            "perms=r-xp offset=00000000 personality=00040000 "
            "launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64 "
            f"sha256={'a' * 64}"
        )
        with tempfile.TemporaryDirectory() as temp:
            live = Path(temp) / "com1-live.txt"
            live.write_text("boot output\n" + map_line + "\n")
            self.assertEqual(map_lines_for_validation(PC_SNAPSHOT_MODE, "", live), [map_line])
            # Other modes keep using the final console and do not inherit PC snapshot behavior.
            self.assertEqual(map_lines_for_validation("geekbench-map", "", live), [])
            self.assertEqual(map_lines_for_validation("geekbench-map", map_line + "\n", live), [map_line])

    def test_pc_snapshot_expected_elf_hash_comes_from_build_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            artifacts = Path(temp)
            expected = "a" * 64
            (artifacts / "manifest.json").write_text(json.dumps({"geekbench": {"x86_64_sha256": expected}}))
            self.assertEqual(expected_geekbench_elf_sha256(artifacts), expected)
            (artifacts / "manifest.json").write_text(json.dumps({"geekbench": {"x86_64_sha256": "bad"}}))
            with self.assertRaises(ValueError):
                expected_geekbench_elf_sha256(artifacts)

    def test_rip_hit_elf_must_match_exactly_one_manifest_payload_hash(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            artifacts = Path(temp)
            spec = artifacts / "spec.json"
            spec.write_text(json.dumps({"elf_sha256": "b" * 64}))
            manifest = {"geekbench": {"x86_64_sha256": "a" * 64, "avx2_sha256": "b" * 64}}
            (artifacts / "manifest.json").write_text(json.dumps(manifest))
            self.assertEqual(expected_rip_hit_elf(artifacts, spec), ("geekbench_avx2", "b" * 64))
            manifest["geekbench"]["x86_64_sha256"] = "b" * 64
            (artifacts / "manifest.json").write_text(json.dumps(manifest))
            with self.assertRaisesRegex(ValueError, "exactly one"):
                expected_rip_hit_elf(artifacts, spec)
            manifest["geekbench"]["x86_64_sha256"] = "c" * 64
            manifest["geekbench"]["avx2_sha256"] = "d" * 64
            (artifacts / "manifest.json").write_text(json.dumps(manifest))
            with self.assertRaisesRegex(ValueError, "exactly one"):
                expected_rip_hit_elf(artifacts, spec)
            self.assertEqual(
                rip_hit_guest_elf_args("geekbench-rip-hit", "geekbench_avx2", "b" * 64),
                f"od.rip-hit-elf=geekbench_avx2 od.rip-hit-elf-sha256={'b' * 64}",
            )

    def test_pc_snapshot_requires_sealed_sample_and_all_matching_sidecar_hashes(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            payloads = {
                "background-pc-sample.txt": b"sample", "background-pc.map": b"map",
                "background-pc.ready": b"ready", "background-pc.pre": b"pre",
            }
            for name, content in payloads.items():
                (out / name).write_bytes(content)
            digest = lambda name: hashlib.sha256(payloads[name]).hexdigest()
            bounds = {
                "pid": 200, "runner_sha256": "1" * 64, "source_sha256": "2" * 64,
                "start_mono_ns": 1_000_000_000, "end_mono_ns": 6_000_000_000,
                "sample_sha256": digest("background-pc-sample.txt"),
                "map_sha256": digest("background-pc.map"),
                "ready_sha256": digest("background-pc.ready"),
                "pre_sha256": digest("background-pc.pre"),
            }
            (out / "section-observation.txt").write_text(
                "stop_reason=snapshot_pending_seal stop_time=3.1\nstop_reason=snapshot_ready\n"
            )
            (out / "background-pc-bounds.json").write_text(json.dumps(bounds))
            self.assertEqual(pc_snapshot_sidecar_status(out), ("captured", bounds))
            self.assertEqual(pc_snapshot_sidecar_status(out, "9" * 64, "2" * 64)[0], "sidecar-provenance-mismatch")
            self.assertEqual(pc_snapshot_sidecar_status(out, "1" * 64, "9" * 64)[0], "sidecar-provenance-mismatch")
            (out / "background-pc-sample.txt").write_bytes(b"changed")
            self.assertEqual(pc_snapshot_sidecar_status(out)[0], "sidecar-hash-mismatch")
            (out / "section-observation.txt").write_text("stop_reason=global_cap stop_time=3.1\n")
            self.assertEqual(pc_snapshot_sidecar_status(out)[0], "snapshot-not-ready")
            (out / "section-observation.txt").write_text(
                "stop_reason=snapshot_ready\nstop_reason=global_cap\n"
            )
            self.assertEqual(pc_snapshot_sidecar_status(out)[0], "snapshot-not-ready")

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

    def test_pc_snapshot_guest_recipe_keeps_exact_elf_alive_after_mapping(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        start = recipe.index("    geekbench-pc-snapshot)")
        end = recipe.index("    geekbench-section-window)", start)
        branch = recipe[start:end]
        self.assertIn("unshare --net -- stdbuf -oL -eL setarch --addr-no-randomize ./geekbench6 --cpu", branch)
        self.assertIn('if [ "$executable" = "/opt/geekbench/geekbench_x86_64" ]; then', branch)
        self.assertIn('sha256sum "/proc/$target/exe"', branch)
        self.assertIn('cat "/proc/$target/personality"', branch)
        self.assertIn('$2 == "r-xp" && $3 == "00000000"', branch)
        self.assertIn('sha256=%s\\n', branch)
        self.assertIn('path=/opt/geekbench/geekbench_x86_64', branch)
        self.assertIn('status_file=/tmp/geekbench-pc-snapshot.status', branch)
        self.assertIn('read_section_bench_status "$status_file"', branch)
        self.assertIn('wait "$logger"', branch)
        self.assertNotIn('kill -TERM "$target"', branch)
        self.assertNotIn('stop_process', branch)
        run_script = recipe.split("cat > /rootfs/bench/run.sh <<'RUN'\n", 1)[1].split("\nRUN\nchmod", 1)[0]
        syntax = subprocess.run(["/bin/sh", "-n"], input=run_script, text=True, capture_output=True)
        self.assertEqual(syntax.returncode, 0, syntax.stderr)

    def test_rip_hit_guest_recipe_targets_multicore_and_stops_after_detection(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        self.assertIn("geekbench-rip-hit)", recipe)
        self.assertIn("unshare --net -- stdbuf -oL -eL setarch --addr-no-randomize ./geekbench6 --cpu >\"$log\" 2>&1 &", recipe)
        self.assertIn('if [ "$executable" = "$elf_path" ]; then', recipe)
        self.assertIn('od.rip-hit-elf=*) RIP_HIT_EXPECTED_ELF=', recipe)
        self.assertIn('od.rip-hit-elf-sha256=*) RIP_HIT_EXPECTED_SHA256=', recipe)
        self.assertIn('actual_sha256=$(sha256sum "$elf_path"', recipe)
        self.assertIn('RIP_HIT_LOAD status=started elf=$RIP_HIT_EXPECTED_ELF', recipe)
        self.assertIn('if (line == "Single-Core" || line == "Multi-Core") marker=line', recipe)
        self.assertIn('else if (line ~ /^Running .+$/) marker=line', recipe)
        self.assertIn('multicore && object_detection && line == "Running Background Blur"', recipe)
        self.assertIn('sub(/\\r$/, "", line)', recipe)
        self.assertIn('sub(/^[[:space:]]+/, "", line)', recipe)
        self.assertIn('sub(/[[:space:]]+$/, "", line)', recipe)
        self.assertIn('multicore && line == "Running Object Detection"', recipe)
        self.assertIn('multicore && object_detection && line == "Running Background Blur"', recipe)
        self.assertIn("RIP_HIT_STOP mode=$MODE status=marker section=Multi-Core sequence=Running Object Detection>Running Background Blur", recipe)
        self.assertIn("RIP_HIT_STOP mode=$MODE status=marker-not-reached section=Multi-Core sequence=Running Object Detection>Running Background Blur", recipe)
        self.assertIn("RIP_HIT_STOP mode=$MODE status=load-bias-unverified section=Multi-Core sequence=Running Object Detection>Running Background Blur", recipe)
        self.assertIn('[ "$attempt" -lt 36000 ]', recipe)
        self.assertIn('sleep 1', recipe)
        self.assertIn("od.rip-hit-load-bias=*) RIP_HIT_EXPECTED_BIAS=", recipe)
        self.assertIn('start=$expected_bias ', recipe)
        self.assertIn('stop_process() {', recipe)
        self.assertIn('kill -TERM "$pid" 2>/dev/null || true', recipe)
        self.assertIn('kill -KILL "$pid" 2>/dev/null || true', recipe)
        self.assertIn("wait \"$launcher\"", recipe)
        self.assertLess(recipe.index('cat "$log"', recipe.index("    geekbench-rip-hit)")), recipe.index('RIP_HIT_STOP mode=$MODE status=marker ', recipe.index("    geekbench-rip-hit)")))
        self.assertIn("test -x /rootfs/usr/bin/stdbuf", recipe)
        self.assertIn("test -x /rootfs/usr/bin/unshare", recipe)
        self.assertIn("test -x /rootfs/usr/bin/sha256sum", recipe)
        self.assertIn('start=$expected_bias ', recipe)
        self.assertIn("status=load-bias-unverified", recipe)
        self.assertIn("status=launch-failed reason=target-not-found-or-network-isolation-unavailable", recipe)
        run_script = recipe.split("cat > /rootfs/bench/run.sh <<'RUN'\n", 1)[1].split("\nRUN\nchmod", 1)[0]
        syntax = subprocess.run(["/bin/sh", "-n"], input=run_script, text=True, capture_output=True)
        self.assertEqual(syntax.returncode, 0, syntax.stderr)

    def test_rip_hit_progress_shell_awk_reports_only_new_markers_and_keeps_strict_boundary(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        run_script = recipe.split("cat > /rootfs/bench/run.sh <<'RUN'\n", 1)[1].split("\nRUN\nchmod", 1)[0]
        helper_start = run_script.index("rip_hit_progress() {")
        helper_end = run_script.index("\n}\n", helper_start) + len("\n}")
        helper = run_script[helper_start:helper_end]
        with tempfile.TemporaryDirectory() as temp:
            log = Path(temp) / "geekbench.log"
            log.write_text(
                "Single-Core\nRunning Object Detection\nRunning Background Blur\n"
                "Multi-Core\nRunning Background Blur\n"
            )

            def scan(last_marker: str) -> subprocess.CompletedProcess:
                return subprocess.run(
                    ["/bin/sh", "-c", helper + '\nrip_hit_progress "$1" "$2"', "progress-test", last_marker, str(log)],
                    text=True,
                    capture_output=True,
                )

            expected_progress = ["RIP_HIT_PROGRESS marker=Running Background Blur"]
            for previous_marker in ("", "Single-Core", "Running Object Detection"):
                repeated = scan(previous_marker)
                self.assertEqual(repeated.returncode, 0, repeated.stderr)
                self.assertEqual(repeated.stdout.splitlines(), expected_progress)
            unchanged = scan("Running Background Blur")
            self.assertEqual(unchanged.returncode, 0, unchanged.stderr)
            self.assertEqual(unchanged.stdout, "")
            with log.open("a") as stream:
                stream.write("Running Object Detection\n")
            object_detection = scan("Running Background Blur")
            self.assertEqual(object_detection.stdout.splitlines(), ["RIP_HIT_PROGRESS marker=Running Object Detection"])
            with log.open("a") as stream:
                stream.write("Running Background Blur\n")
            boundary = scan("Running Object Detection")
            self.assertEqual(boundary.stdout.splitlines(), [
                "RIP_HIT_PROGRESS marker=Running Background Blur",
                "RIP_HIT_FOUND",
            ])
            failed = subprocess.run(
                ["/bin/sh", "-c", helper + '\nrip_hit_progress "" "$1"', "progress-test", str(log / "missing")],
                text=True,
                capture_output=True,
            )
            self.assertNotEqual(failed.returncode, 0)

    def test_section_window_guest_recipe_runs_full_cpu_suite_without_marker_stop(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        section_start = recipe.index("    geekbench-section-window)")
        section_end = recipe.index("    geekbench-rip-hit)", section_start)
        branch = recipe[section_start:section_end]
        self.assertIn("unshare --net -- stdbuf -oL -eL setarch --addr-no-randomize ./geekbench6 --cpu", branch)
        self.assertIn("| tee \"$log\" &", branch)
        self.assertIn('wait "$logger"', branch)
        self.assertIn("SECTION_BENCH_EXIT status=$benchmark_status", branch)
        self.assertIn('status_file=/tmp/geekbench-section-window.status', branch)
        self.assertIn('rm -f "$status_file"', branch)
        self.assertIn('printf \'%s\\n\' "$benchmark_status" > "$status_file"', branch)
        self.assertIn('benchmark_status=$(read_section_bench_status "$status_file")', branch)
        self.assertLess(
            branch.index('printf \'%s\\n\' "$benchmark_status" > "$status_file"'),
            branch.index('echo "SECTION_BENCH_EXIT status=$benchmark_status"'),
        )
        after_wait = branch.split('wait "$logger"', 1)[1]
        self.assertNotIn("sed ", after_wait)
        self.assertNotIn("tail ", after_wait)
        self.assertIn("Do not terminate Geekbench at either receipt marker", branch)
        self.assertNotIn("RIP_HIT_STOP", branch)
        self.assertNotIn("stop_process", branch)
        self.assertNotIn('kill -TERM "$target"', branch)
        self.assertNotIn("--multi-core", branch)
        run_script = recipe.split("cat > /rootfs/bench/run.sh <<'RUN'\n", 1)[1].split("\nRUN\nchmod", 1)[0]
        syntax = subprocess.run(["/bin/sh", "-n"], input=run_script, text=True, capture_output=True)
        self.assertEqual(syntax.returncode, 0, syntax.stderr)

    def test_section_window_status_file_preserves_exit_codes_without_external_parser(self) -> None:
        recipe = make_debian_bench.CONTAINER_BUILD
        run_script = recipe.split("cat > /rootfs/bench/run.sh <<'RUN'\n", 1)[1].split("\nRUN\nchmod", 1)[0]
        function_start = run_script.index("read_section_bench_status() {")
        function_end = run_script.index("\n}\n", function_start) + len("\n}")
        status_reader = run_script[function_start:function_end]
        shell = (
            status_reader
            + '\nbenchmark_status=$(read_section_bench_status "$1") || benchmark_status=2\n'
            + 'STATUS=$benchmark_status\nprintf "%s\\n" "$STATUS"\n'
        )
        with tempfile.TemporaryDirectory() as temp:
            status_file = Path(temp) / "status"
            for source, expected in (
                ("0\n", "0\n"),
                ("255\n", "255\n"),
                ("bad\n", "2\n"),
                ("255\nextra\n", "2\n"),
            ):
                status_file.write_text(source)
                result = subprocess.run(
                    ["/bin/sh", "-c", shell, "section-status-test", str(status_file)],
                    text=True,
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, expected)
            status_file.unlink()
            result = subprocess.run(
                ["/bin/sh", "-c", shell, "section-status-test", str(status_file)],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, "2\n")

    def test_rip_hit_host_accepts_only_multicore_post_detection_stop(self) -> None:
        single_core = "\n".join((
            "Single-Core", "Running Object Detection", "Running Background Blur",
            "RIP_HIT_STOP mode=geekbench-rip-hit status=marker section=Multi-Core "
            "sequence=Running Object Detection>Running Background Blur",
        ))
        self.assertFalse(rip_hit_multicore_marker_seen(single_core))
        multicore = "\r\n".join((
            "Single-Core", "  Running Object Detection  ", "  Running Background Blur  ",
            "Multi-Core", "  Running Object Detection\r", "  Running Background Blur\r",
            "RIP_HIT_STOP mode=geekbench-rip-hit status=marker section=Multi-Core "
            "sequence=Running Object Detection>Running Background Blur",
        ))
        self.assertTrue(rip_hit_multicore_marker_seen(multicore))
        self.assertFalse(rip_hit_multicore_marker_seen(multicore.replace("Multi-Core", "Other")))
        stop_before_sequence = "\n".join((
            "RIP_HIT_STOP mode=geekbench-rip-hit status=marker section=Multi-Core "
            "sequence=Running Object Detection>Running Background Blur",
            "Multi-Core", "Running Object Detection", "Running Background Blur",
        ))
        self.assertFalse(rip_hit_multicore_marker_seen(stop_before_sequence))

    def test_linux_direct_rejects_firmware_host_timeout_without_using_timeout_s(self) -> None:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            main(["--path", "linux-direct", "--host-timeout-s", "10", "--timeout-s", "123"])
        self.assertEqual(caught.exception.code, 2)
        self.assertIn("requires --path firmware", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()

#!/usr/bin/env python3
"""Short paired A/B runs of the Windows Setup UI interval (S8-25).

The supplied config is a known-good Setup UI invocation. Each measured run gets
copy-on-write clones of pristine target and payload disks; source media and NVRAM
are passed through unchanged. Profiling is an explicitly separate diagnostic run.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import platform
import resource
import statistics
import struct
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET_NICE = -5
MAX_BUDGET = 350_000_000_000


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def file_facts(path: Path) -> dict:
    stat = path.stat()
    return {"path": str(path.resolve()), "size_bytes": stat.st_size,
            "allocated_bytes": stat.st_blocks * 512, "mtime_ns": stat.st_mtime_ns}


def frame_facts(path: Path) -> dict:
    with path.open("rb") as stream:
        header = stream.read(64)
    if len(header) != 64 or header[:8] != b"ODFBRAW1" or struct.unpack_from("<I", header, 8)[0] != 64:
        raise RuntimeError(f"unrecognized framebuffer dump header: {path}")
    stat = path.stat()
    return {"file": path.name, "path": str(path), "size_bytes": stat.st_size,
            "mtime_ns": stat.st_mtime_ns, "virtual_ns": struct.unpack_from("<Q", header, 48)[0],
            "retired": struct.unpack_from("<Q", header, 56)[0]}


def clone(source: Path, dest: Path) -> None:
    """Use APFS copy-on-write cloning so the 64 GiB target stays sparse."""
    if dest.exists():
        raise RuntimeError(f"refusing to overwrite {dest}")
    proc = subprocess.run(["/bin/cp", "-c", str(source), str(dest)], capture_output=True, text=True)
    if proc.returncode:
        raise RuntimeError(f"APFS clone failed for {source}: {proc.stderr.strip()}")


def nice_value(pid: int) -> int | None:
    try:
        return os.getpriority(os.PRIO_PROCESS, pid)
    except ProcessLookupError:
        return None


def nice_prefix() -> list[str]:
    current = os.nice(0)
    delta = TARGET_NICE - current
    # Keep benchmark launches under `nice` even when the parent already runs at -5.
    return ["/usr/bin/nice", "-n", str(delta)]


def validate_template_argv(argv: list[str]) -> int:
    if argv[:2] == ["/usr/bin/nice", "-n"]:
        if len(argv) < 5 or not argv[2].lstrip("-").isdigit():
            raise RuntimeError("template nice wrapper must be '/usr/bin/nice -n <adjustment>'")
        argv = argv[3:]
    runner_index = next((i for i, value in enumerate(argv) if value.endswith("od-runner")), None)
    if runner_index is None or argv[runner_index + 1:runner_index + 2] != ["boot-firmware"]:
        raise RuntimeError("template must invoke od-runner boot-firmware")
    value_flags = {
        "--image", "--budget", "--nvram-in", "--com1-out", "--cpu-loop", "--guest", "--vcpus",
        "--ram-mib", "--disk", "--reset-restarts", "--phase-log", "--stop-snapshot",
        "--framebuffer-every", "--framebuffer-dir", "--framebuffer-max-files", "--framebuffer-max-bytes",
        "--disk-write-cache",
    }
    boolean_flags = {"--nvme-pci", "--tpm", "--parallel", "--turbo-stats"}
    seen: dict[str, int] = {}
    i = runner_index + 2
    while i < len(argv):
        flag = argv[i]
        if flag in value_flags:
            if i + 1 >= len(argv) or argv[i + 1].startswith("--"):
                raise RuntimeError(f"template flag {flag} is missing its value")
            seen[flag] = seen.get(flag, 0) + 1
            if flag != "--disk" and seen[flag] > 1:
                raise RuntimeError(f"template repeats {flag}")
            i += 2
        elif flag in boolean_flags:
            seen[flag] = seen.get(flag, 0) + 1
            if seen[flag] > 1:
                raise RuntimeError(f"template repeats {flag}")
            i += 1
        else:
            raise RuntimeError(f"unsupported template option {flag!r}; refusing unknown input/output paths")
    if seen.get("--disk") != 3:
        raise RuntimeError("template must attach exactly three --disk files")
    return runner_index


def host_facts() -> dict:
    def cmd(*args: str) -> str:
        return subprocess.run(args, check=True, capture_output=True, text=True).stdout.strip()

    return {
        "platform": platform.platform(), "architecture": platform.machine(),
        "python": sys.version.split()[0], "uid": os.getuid(),
        "macos_version": cmd("/usr/bin/sw_vers", "-productVersion"),
        "macos_build": cmd("/usr/bin/sw_vers", "-buildVersion"),
        "model": cmd("/usr/sbin/sysctl", "-n", "hw.model"),
        "cpu": cmd("/usr/sbin/sysctl", "-n", "machdep.cpu.brand_string"),
        "logical_cpus": int(cmd("/usr/sbin/sysctl", "-n", "hw.ncpu")),
        "memory_bytes": int(cmd("/usr/sbin/sysctl", "-n", "hw.memsize")),
        "loadavg_start": [round(value, 2) for value in os.getloadavg()],
        "rustc": cmd("rustc", "-Vv"),
    }


def summarize(values: list[float]) -> dict:
    ordered = sorted(values)
    return {"n": len(ordered), "min": ordered[0], "median": statistics.median(ordered),
            "max": ordered[-1], "spread": ordered[-1] - ordered[0]}


def run_one(tag: str, runner: Path, template: dict, media: Path, rom: Path, nvram: Path,
            target_template: Path, payload_template: Path, out: Path, budget: int,
            timeout: int, sample_seconds: int | None = None,
            sample_after_seconds: int = 0, window_start: int = 100_000_000_000,
            window_end: int = 115_000_000_000, od_overrides: dict[str, str] | None = None,
            expect_shutdown: bool = False, frame_seconds: int | None = None,
            frame_max_files: int | None = None, frame_max_bytes: int | None = None,
            measure_cpu: bool = True) -> dict:
    run_dir = out / tag
    run_dir.mkdir(parents=True, exist_ok=False)
    target, payload = run_dir / "target.raw", run_dir / "install-payload.raw"
    clone(target_template, target)
    clone(payload_template, payload)
    argv = list(template["argv"])
    validate_template_argv(argv)

    def replace_flag(flag: str, value: str) -> None:
        try:
            argv[argv.index(flag) + 1] = value
        except (ValueError, IndexError) as exc:
            raise RuntimeError(f"template is missing {flag}") from exc

    def replace_disk(ordinal: int, new: Path) -> None:
        indexes = [i + 1 for i, arg in enumerate(argv[:-1]) if arg == "--disk"]
        if len(indexes) != 3:
            raise RuntimeError(f"expected exactly three --disk entries in template, found {len(indexes)}")
        old = argv[indexes[ordinal]]
        read_only = ordinal == 0
        if ordinal in (1, 2) and old.endswith(",ro"):
            raise RuntimeError(f"writable disk ordinal {ordinal} is marked read-only in template")
        argv[indexes[ordinal]] = str(new) + (",ro" if read_only else "")

    replace_flag("--image", str(rom))
    replace_flag("--budget", str(budget))
    replace_flag("--nvram-in", str(nvram))
    replace_flag("--com1-out", str(run_dir / "com1.txt"))
    replace_flag("--phase-log", str(run_dir / "phase.jsonl"))
    replace_flag("--stop-snapshot", str(run_dir / "stop.json"))
    replace_flag("--framebuffer-dir", str(run_dir / "frames"))
    if frame_seconds is not None:
        replace_flag("--framebuffer-every", str(frame_seconds))
    if frame_max_files is not None:
        replace_flag("--framebuffer-max-files", str(frame_max_files))
    if frame_max_bytes is not None:
        replace_flag("--framebuffer-max-bytes", str(frame_max_bytes))
    replace_disk(0, media)
    replace_disk(1, target)
    replace_disk(2, payload)
    replace_flag("--disk-write-cache", str(target))
    # Normalize any template wrapper, then set the child's effective nice to -5.
    if argv[:2] == ["/usr/bin/nice", "-n"]:
        argv = argv[3:]
    argv = [*nice_prefix(), *argv]
    argv += ["--turbo-stats"] if "--turbo-stats" not in argv else []
    runner_index = next(i for i, x in enumerate(argv) if x.endswith("od-runner"))
    argv[runner_index] = str(runner)
    child_env = os.environ.copy()
    od_env = {key: value for key, value in child_env.items() if key.startswith("OD_")}
    allowed = {"OD_WINDOWS_2P_QUANTUM", "OD_WINDOWS_2P_SPIN_US", "OD_WINDOWS_VCPU_QOS",
               "OD_TURBO_POLL_SEGMENT", "OD_TURBO_RETAIN_UPPER_WATCHES", "OD_TURBO_WATCH_TABLES_ALL_HIT"}
    excluded = sorted(set(od_env) - allowed)
    child_env = {key: value for key, value in child_env.items() if not key.startswith("OD_") or key in allowed}
    for key, value in (od_overrides or {}).items():
        child_env[key] = value
    quantum_override = child_env.get("OD_WINDOWS_2P_QUANTUM")
    quantum_parse_error = None
    try:
        expected_quantum = int(quantum_override) if quantum_override is not None else template.get("quantum")
    except ValueError as exc:
        expected_quantum = None
        quantum_parse_error = f"invalid OD_WINDOWS_2P_QUANTUM value: {exc}"
    metadata = {"argv": argv, "quantum_template": template.get("quantum"),
                "quantum_expected_from_effective_environment": expected_quantum,
                "od_environment": {key: child_env[key] for key in sorted(allowed) if key in child_env},
                "excluded_od_environment_names": excluded, "created_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
                "expect_shutdown": expect_shutdown,
                "inputs": {"runner": file_facts(runner), "media": file_facts(media), "rom": file_facts(rom),
                           "nvram": file_facts(nvram), "target_template": file_facts(target_template),
                           "payload_template": file_facts(payload_template)}}
    (run_dir / "metadata.json").write_text(json.dumps(metadata, indent=2) + "\n")
    (run_dir / "config.json").write_text(json.dumps(metadata, indent=2) + "\n")
    children_before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.perf_counter_ns()
    seen = set()
    sampler = None
    sample_started_ns = None
    sample_returncode = None
    sample_file = run_dir / "sample.txt"
    sample_error = run_dir / "sample.stderr.txt"
    deadline = time.monotonic() + timeout
    proc = None
    sample_error_file = None
    with (run_dir / "stdout.json").open("w", encoding="utf-8") as stdout_file, \
            (run_dir / "stderr.txt").open("w", encoding="utf-8") as stderr_file:
        try:
            proc = subprocess.Popen(argv, cwd=ROOT, stdout=stdout_file, stderr=stderr_file, text=True, env=child_env)
            while proc.poll() is None:
                elapsed_s = (time.perf_counter_ns() - start) / 1e9
                if sample_seconds and sampler is None and elapsed_s >= sample_after_seconds:
                    sample_started_ns = time.perf_counter_ns() - start
                    sample_error_file = sample_error.open("w", encoding="utf-8")
                    sampler = subprocess.Popen(["/usr/bin/sample", str(proc.pid), str(sample_seconds), "-file", str(sample_file)],
                                               stdout=subprocess.DEVNULL, stderr=sample_error_file)
                value = nice_value(proc.pid)
                if value is not None:
                    seen.add(value)
                if time.monotonic() > deadline:
                    proc.kill()
                    break
                time.sleep(1)
            proc.wait()
        finally:
            if proc is not None and proc.poll() is None:
                proc.kill()
                proc.wait()
            if sampler is not None:
                try:
                    sample_returncode = sampler.wait(timeout=(sample_seconds or 0) + 10)
                except subprocess.TimeoutExpired:
                    sampler.terminate()
                    try:
                        sample_returncode = sampler.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        sampler.kill()
                        sample_returncode = sampler.wait()
            if sample_error_file is not None:
                sample_error_file.close()
    elapsed = time.perf_counter_ns() - start
    children_after = resource.getrusage(resource.RUSAGE_CHILDREN)
    if proc is None:
        raise RuntimeError(f"{tag}: runner did not start; see {run_dir}")
    invalid_reasons = []
    if quantum_parse_error:
        invalid_reasons.append(quantum_parse_error)
    try:
        report = json.loads((run_dir / "stdout.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        report = None
        invalid_reasons.append(f"runner report unavailable or invalid JSON: {exc}")
    if report is None:
        row = {"tag": tag, "runner": str(runner), "runner_exit": proc.returncode,
               "process_wall_ns": elapsed, "valid": False, "runner_terminal_valid": False,
               "workload_validation": {"status": "pending_external_read_only_check" if expect_shutdown else "not_applicable"},
               "invalid_reasons": invalid_reasons,
               "artifacts": {"stdout": (run_dir / "stdout.json").is_file(),
                             "stderr": (run_dir / "stderr.txt").is_file(),
                             "phase_log": (run_dir / "phase.jsonl").is_file(),
                             "stop_snapshot": (run_dir / "stop.json").is_file()}}
        (run_dir / "summary.json").write_text(json.dumps(row, indent=2) + "\n")
        return row
    actual_quantum = report.get("quantum_instructions")
    if expected_quantum is not None and actual_quantum != expected_quantum:
        invalid_reasons.append(f"runner quantum {actual_quantum} differs from effective expected quantum {expected_quantum}")
    if expect_shutdown:
        if proc.returncode != 0:
            invalid_reasons.append(f"expected clean guest Shutdown return code 0, got {proc.returncode}")
        if report.get("status") != "completed" or report.get("exit") != "stopped" or report.get("stop_reason") != "Shutdown":
            invalid_reasons.append("expected status=completed, exit=stopped, stop_reason=Shutdown")
        if report.get("retired", 0) <= 0:
            invalid_reasons.append("runner retired no instructions")
        if report.get("nvme_write_cache", {}).get("terminal_flush") != "ok":
            invalid_reasons.append("terminal write-cache flush is absent or unsuccessful")
        if report.get("host_stop"):
            invalid_reasons.append("runner reports a host stop")
        if report.get("page_fault") or report.get("memory_error"):
            invalid_reasons.append("runner reports a page fault or memory error")
    else:
        if proc.returncode != 5 or report.get("exit") != "budget_exhausted" or report.get("retired") != budget:
            invalid_reasons.append(f"expected budget stop at {budget} retired, rc=5")
        if report.get("page_fault") or report.get("memory_error"):
            invalid_reasons.append("runner reports a page fault or memory error")
    if sample_seconds and (sample_started_ns is None or sample_returncode != 0 or not sample_file.is_file()):
        invalid_reasons.append("/usr/bin/sample did not produce a successful profile file")
    frames_dir = run_dir / "frames"
    frames = [frame_facts(path) for path in sorted(frames_dir.glob("*.raw"))] if frames_dir.exists() else []
    frame_windows = []
    for first, second in zip(frames, frames[1:]):
        virtual_ns = second.get("virtual_ns", 0) - first.get("virtual_ns", 0)
        retired = second.get("retired", 0) - first.get("retired", 0)
        host_ns = second.get("mtime_ns", 0) - first.get("mtime_ns", 0)
        frame_windows.append({"from": first.get("file"), "to": second.get("file"),
                              "virtual_ns": virtual_ns, "retired": retired,
                              "host_frame_interval_ns": host_ns,
                              "ips_host_frame_interval": round(retired / (host_ns / 1e9), 2) if host_ns > 0 else None})
    selected_frames = [frame for frame in frames if window_start <= frame["retired"] <= window_end]
    setup_windows = []
    for first, second in zip(selected_frames, selected_frames[1:]):
        retired = second["retired"] - first["retired"]
        host_ns = second["mtime_ns"] - first["mtime_ns"]
        setup_windows.append({"from": first["file"], "to": second["file"], "retired": retired,
                              "virtual_ns": second["virtual_ns"] - first["virtual_ns"],
                              "host_frame_interval_ns": host_ns,
                              "ips_host_frame_interval": round(retired / (host_ns / 1e9), 2) if host_ns > 0 else None})
    phase_path = run_dir / "phase.jsonl"
    phase_events = [json.loads(line) for line in phase_path.read_text().splitlines() if line.strip()] if phase_path.exists() else []
    start_event = next((event for event in phase_events if event.get("event") == "start"), {})
    stop_event = next((event for event in reversed(phase_events) if event.get("event") == "stop"), {})
    phase_wall_ns = max(0, stop_event.get("host_elapsed_ns", 0) - start_event.get("host_elapsed_ns", 0))
    if not start_event or not stop_event or phase_wall_ns <= 0:
        invalid_reasons.append("phase journal does not contain matching start/stop events with a positive interval")
    frame_files = list((run_dir / "frames").glob("*")) if (run_dir / "frames").exists() else []
    com1_path = run_dir / "com1.txt"
    row = {
        "tag": tag, "runner": str(runner), "runner_sha256": sha256(runner),
        "valid": not invalid_reasons, "runner_terminal_valid": not invalid_reasons,
        "workload_validation": ({"status": "pending_external_read_only_check",
                                  "required_evidence": "workload status file and terminal marker are checked separately"}
                                 if expect_shutdown else {"status": "not_applicable"}),
        "invalid_reasons": invalid_reasons,
        "process_wall_ns": elapsed,
        "whole_prefix": {"retired": report["retired"], "quanta": report.get("quanta"),
                         "phase_wall_ns": phase_wall_ns,
                         "ips_phase_wall": round(report["retired"] / (phase_wall_ns / 1e9), 2) if phase_wall_ns else None,
                         "interpretation": "boot through terminal stop; includes firmware and all guest stages"},
        "setup_window": {"requested_retired": [window_start, window_end], "frames": selected_frames,
                         "windows": setup_windows,
                         "interpretation": "only intervals bounded by framebuffer captures in the requested retired range; verify same Setup screen/operation visually"},
        "retired": report["retired"], "quanta": report.get("quanta"),
        "quantum_instructions": actual_quantum, "quantum_expected": expected_quantum,
        "ips_wall": round(report["retired"] / (phase_wall_ns / 1e9), 2) if phase_wall_ns else None,
        "nvme_io": report.get("nvme_io"), "nvme_io_extra": report.get("nvme_io_extra"),
        "nvme_write_cache": report.get("nvme_write_cache"),
        "frames": frames, "frame_windows": frame_windows,
        "nice_seen": sorted(seen), "expected_nice": TARGET_NICE,
        "runner_exit": proc.returncode,
        "terminal": {"status": report.get("status"), "exit": report.get("exit"),
                     "stop_reason": report.get("stop_reason"), "host_stop": report.get("host_stop")},
        "cpu_user_s": round(children_after.ru_utime - children_before.ru_utime, 3) if measure_cpu else None,
        "cpu_sys_s": round(children_after.ru_stime - children_before.ru_stime, 3) if measure_cpu else None,
        "target_template": file_facts(target_template),
        "payload_template": file_facts(payload_template),
        "target_file_size_bytes": target.stat().st_size, "payload_file_size_bytes": payload.stat().st_size,
        "artifacts": {"phase_events": len(phase_events), "frame_files": len(frame_files),
                      "frame_bytes": sum(path.stat().st_size for path in frame_files),
                      "com1_bytes": com1_path.stat().st_size if com1_path.exists() else 0,
                      "stop_snapshot": (run_dir / "stop.json").is_file(),
                      "sample_file": sample_file.is_file()},
        "diagnostic_sample": bool(sample_seconds),
        "sample_after_seconds": sample_after_seconds if sample_seconds else None,
        "sample_started_elapsed_ns": sample_started_ns,
        "sample_returncode": sample_returncode,
    }
    (run_dir / "summary.json").write_text(json.dumps(row, indent=2) + "\n")
    if seen != {TARGET_NICE}:
        row["valid"] = False
        row["invalid_reasons"].append(f"effective runner nice values were {sorted(seen)}, expected -5")
        (run_dir / "summary.json").write_text(json.dumps(row, indent=2) + "\n")
    return row


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--template-config", type=Path, required=True)
    parser.add_argument("--base-runner", type=Path)
    parser.add_argument("--candidate-runner", type=Path)
    parser.add_argument("--diagnostic-runner", type=Path,
                        help="run exactly one profiled diagnostic instead of a paired A/B series")
    parser.add_argument("--media", type=Path, required=True)
    parser.add_argument("--rom", type=Path, required=True)
    parser.add_argument("--nvram", type=Path, required=True)
    parser.add_argument("--target-template", type=Path, required=True)
    parser.add_argument("--payload-template", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--budget", type=int, default=233_000_000_000,
                        help=f"retired-instruction ceiling (max {MAX_BUDGET})")
    parser.add_argument("--rounds", type=int, default=1, help="paired rounds; every arm starts from fresh disk clones")
    parser.add_argument("--timeout", type=int, default=1200, help="seconds per arm")
    parser.add_argument("--sample-seconds", type=int,
                        help="diagnostic-only mode: attach /usr/bin/sample for this many seconds")
    parser.add_argument("--sample-after-seconds", type=int, default=0,
                        help="diagnostic-only mode: wait this many host seconds before attaching sample")
    parser.add_argument("--window-start-retired", type=int, default=100_000_000_000)
    parser.add_argument("--window-end-retired", type=int, default=115_000_000_000)
    parser.add_argument("--expect-shutdown", action="store_true",
                        help="require completed/stopped/Shutdown, retired > 0, successful terminal flush, and no host stop")
    parser.add_argument("--frame-seconds", type=int,
                        help="override --framebuffer-every seconds from the template; defaults to template")
    parser.add_argument("--framebuffer-max-files", type=int,
                        help="override the template framebuffer file cap")
    parser.add_argument("--framebuffer-max-bytes", type=int,
                        help="override the template framebuffer byte cap")
    parser.add_argument("--experiment", choices=("runner", "spin-us", "retain-upper-watches", "watch-tables-all-hit",
                                                  "windows-2p-candidate"), default="runner",
                        help="A/B factor: one setting at a time, or the combined Windows 2p candidate bundle")
    parser.add_argument("--candidate-first", action="store_true",
                        help="start paired A/B runs with candidate, then alternate arm order")
    args = parser.parse_args()
    if args.budget <= 0 or args.budget > MAX_BUDGET:
        parser.error(f"--budget must be in 1..{MAX_BUDGET}; this harness is intentionally short")
    diagnostic = args.diagnostic_runner is not None
    if not diagnostic and (args.base_runner is None or args.candidate_runner is None):
        parser.error("A/B mode requires --base-runner and --candidate-runner")
    if diagnostic and args.experiment != "runner":
        parser.error("--experiment applies only to paired A/B mode")
    if diagnostic and args.candidate_first:
        parser.error("--candidate-first applies only to paired A/B mode")
    if args.rounds < 1 or args.timeout < 1 or (args.sample_seconds is not None and args.sample_seconds < 1):
        parser.error("rounds, timeout and sample-seconds must be positive")
    if args.sample_after_seconds < 0:
        parser.error("sample-after-seconds must not be negative")
    if args.window_start_retired < 0 or args.window_end_retired <= args.window_start_retired:
        parser.error("retired window end must be greater than a non-negative start")
    if args.frame_seconds is not None and args.frame_seconds < 1:
        parser.error("frame-seconds must be positive")
    if args.framebuffer_max_files is not None and args.framebuffer_max_files < 1:
        parser.error("framebuffer-max-files must be positive")
    if args.framebuffer_max_bytes is not None and args.framebuffer_max_bytes < 1:
        parser.error("framebuffer-max-bytes must be positive")
    if args.frame_seconds is not None and (args.framebuffer_max_files is None or args.framebuffer_max_bytes is None):
        parser.error("frame-seconds requires explicit framebuffer-max-files and framebuffer-max-bytes overrides")
    if diagnostic and args.sample_seconds is None:
        parser.error("--diagnostic-runner requires --sample-seconds")
    if not diagnostic and args.sample_seconds is not None:
        parser.error("--sample-seconds is only valid with --diagnostic-runner")
    runner_paths = [args.diagnostic_runner] if diagnostic else [args.base_runner, args.candidate_runner]
    args.template_config = args.template_config.resolve(strict=True)
    args.media = args.media.resolve(strict=True)
    args.rom = args.rom.resolve(strict=True)
    args.nvram = args.nvram.resolve(strict=True)
    args.target_template = args.target_template.resolve(strict=True)
    args.payload_template = args.payload_template.resolve(strict=True)
    runner_paths = [path.resolve(strict=True) for path in runner_paths]
    if not diagnostic:
        args.base_runner, args.candidate_runner = runner_paths
    else:
        args.diagnostic_runner = runner_paths[0]
    if args.experiment == "windows-2p-candidate" and not os.path.samefile(args.base_runner, args.candidate_runner):
        parser.error("windows-2p-candidate requires the same runner binary for both arms")
    if args.out.exists():
        parser.error(f"output directory already exists: {args.out}")
    args.out = args.out.resolve()
    paths = [args.template_config, *runner_paths, args.media, args.rom, args.nvram,
             args.target_template, args.payload_template]
    for path in paths:
        if not path.is_file():
            parser.error(f"input file does not exist: {path}")
    if args.media.stat().st_size >= 32 * 1024**3 or args.payload_template.stat().st_size >= 32 * 1024**3:
        parser.error("the read-only media and payload templates must each be smaller than 32 GiB")
    if args.target_template.stat().st_size != 64 * 1024**3:
        parser.error("target template must be exactly 64 GiB for the guarded Setup workload")
    config = json.loads(args.template_config.read_text())
    template = config
    template_argv = config.get("argv")
    if not isinstance(template_argv, list) or "boot-firmware" not in template_argv:
        parser.error("template config must contain a boot-firmware argv array")
    args.out.mkdir(parents=True, exist_ok=False)
    hash_inputs = [p for p in (args.base_runner, args.candidate_runner, args.diagnostic_runner, args.rom, args.nvram)
                   if p is not None]
    report = {"started_utc": dt.datetime.now(dt.timezone.utc).isoformat(), "host": host_facts(),
              "invocation": sys.argv, "budget": args.budget, "rounds": args.rounds,
              "candidate_first": args.candidate_first,
              "experiment": args.experiment,
              "experiment_settings": ({"mode": "combined bundle",
                                       "base": {"OD_WINDOWS_2P_QUANTUM": "4096", "OD_WINDOWS_2P_SPIN_US": "50",
                                                "OD_TURBO_RETAIN_UPPER_WATCHES": "0", "OD_TURBO_WATCH_TABLES_ALL_HIT": "0",
                                                "OD_TURBO_POLL_SEGMENT": "4096"},
                                       "candidate": {"OD_WINDOWS_2P_QUANTUM": "65536", "OD_WINDOWS_2P_SPIN_US": "0",
                                                     "OD_TURBO_RETAIN_UPPER_WATCHES": "1", "OD_TURBO_WATCH_TABLES_ALL_HIT": "1",
                                                     "OD_TURBO_POLL_SEGMENT": "4096"},
                                       "attribution": "all listed values change together; do not attribute an effect to any one setting"}
                                      if args.experiment == "windows-2p-candidate" else {"mode": "single factor or runner comparison"}),
              "expect_shutdown": args.expect_shutdown,
              "expect_shutdown_scope": ("runner terminal status/Shutdown/flush and phase journal only; workload success remains pending external artifact check"
                                        if args.expect_shutdown else "budget-stop throughput validity only"),
              "frame_capture": {"seconds": args.frame_seconds, "max_files": args.framebuffer_max_files,
                                "max_bytes": args.framebuffer_max_bytes,
                                "coverage": "explicit dense capture" if args.frame_seconds else "template cadence/caps",
                                "note": "null values preserve template settings"},
              "diagnostic_profile": diagnostic,
              "input_files": {str(p): file_facts(p) for p in paths},
              "input_sha256": {str(p): sha256(p) for p in hash_inputs}, "runs": []}
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    if diagnostic:
        row = run_one("diagnostic", args.diagnostic_runner, template, args.media.resolve(), args.rom.resolve(),
                      args.nvram.resolve(), args.target_template.resolve(), args.payload_template.resolve(),
                      args.out, args.budget, args.timeout, args.sample_seconds, args.sample_after_seconds,
                      args.window_start_retired, args.window_end_retired, measure_cpu=False,
                      expect_shutdown=args.expect_shutdown, frame_seconds=args.frame_seconds,
                      frame_max_files=args.framebuffer_max_files, frame_max_bytes=args.framebuffer_max_bytes)
        report["diagnostic"] = row
        (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(f"diagnostic: valid={row.get('valid')} retired={row.get('retired')} sample={args.out / 'diagnostic/sample.txt'}", flush=True)
        return 0
    for index in range(args.rounds):
        # Alternate order to reduce systematic drift; profiling is kept in a separate output folder.
        pair = [("base", args.base_runner), ("candidate", args.candidate_runner)]
        if bool(index % 2) ^ args.candidate_first:
            pair.reverse()
        round_record = {"round": index + 1, "order": [label for label, _ in pair],
                        "base": None, "candidate": None}
        report["runs"].append(round_record)
        (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        rows = {}
        for label, runner in pair:
            tag = f"round-{index+1:02d}-{label}" + ("-diagnostic" if args.sample_seconds else "")
            overrides = None
            if args.experiment == "spin-us":
                overrides = {"OD_WINDOWS_2P_SPIN_US": "50" if label == "base" else "0"}
            elif args.experiment == "retain-upper-watches":
                overrides = {"OD_TURBO_RETAIN_UPPER_WATCHES": "0" if label == "base" else "1"}
            elif args.experiment == "watch-tables-all-hit":
                overrides = {"OD_TURBO_WATCH_TABLES_ALL_HIT": "0" if label == "base" else "1"}
            elif args.experiment == "windows-2p-candidate":
                is_candidate = label == "candidate"
                overrides = {
                    "OD_WINDOWS_2P_QUANTUM": "65536" if is_candidate else "4096",
                    "OD_WINDOWS_2P_SPIN_US": "0" if is_candidate else "50",
                    "OD_TURBO_RETAIN_UPPER_WATCHES": "1" if is_candidate else "0",
                    "OD_TURBO_WATCH_TABLES_ALL_HIT": "1" if is_candidate else "0",
                    "OD_TURBO_POLL_SEGMENT": "4096",
                }
            try:
                rows[label] = run_one(tag, runner, template, args.media, args.rom, args.nvram,
                                      args.target_template, args.payload_template, args.out,
                                      args.budget, args.timeout, window_start=args.window_start_retired,
                                      window_end=args.window_end_retired, od_overrides=overrides,
                                      expect_shutdown=args.expect_shutdown, frame_seconds=args.frame_seconds,
                                      frame_max_files=args.framebuffer_max_files,
                                      frame_max_bytes=args.framebuffer_max_bytes)
            except Exception as exc:
                rows[label] = {"tag": tag, "valid": False, "invalid_reasons": [str(exc)]}
            round_record[label] = rows[label]
            (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(f"round {index+1}: base valid={rows['base'].get('valid')}; candidate valid={rows['candidate'].get('valid')}", flush=True)
    valid_pairs = [r for r in report["runs"] if r["base"] and r["candidate"]
                   and r["base"].get("valid") and r["candidate"].get("valid")]
    if args.expect_shutdown:
        base_values = [r["base"].get("whole_prefix", {}).get("phase_wall_ns") for r in valid_pairs]
        candidate_values = [r["candidate"].get("whole_prefix", {}).get("phase_wall_ns") for r in valid_pairs]
        ratios = [base / candidate for base, candidate in zip(base_values, candidate_values) if base and candidate]
        metric = "phase_wall_ns (lower is faster); paired speed factor = base/candidate"
    else:
        base_values = [r["base"].get("ips_wall") for r in valid_pairs]
        candidate_values = [r["candidate"].get("ips_wall") for r in valid_pairs]
        ratios = [candidate / base for base, candidate in zip(base_values, candidate_values) if base and candidate]
        metric = "phase IPS for the whole retired prefix; paired factor = candidate/base"
    report["comparison"] = {"valid_pairs": len(valid_pairs), "metric": metric,
                            "status": (("terminal_metrics_pending_workload_check" if args.expect_shutdown else "available")
                                       if valid_pairs else "no_valid_pairs"),
                            "scope": "runner terminal and phase timing only" if args.expect_shutdown else "budget-stop whole-prefix timing",
                            "workload_validation": "pending_external_read_only_check" if args.expect_shutdown else "not_applicable",
                            "speedup_claim_allowed": not args.expect_shutdown,
                            "note": ("Combined settings bundle: all listed values change together; no individual attribution. "
                                     if args.experiment == "windows-2p-candidate" else "") +
                                    ("Do not interpret this as workload speedup until an external read-only artifact check confirms DONE and absence of FAIL."
                                     if args.expect_shutdown else "")}
    if valid_pairs:
        report["comparison"].update({"base": summarize(base_values), "candidate": summarize(candidate_values),
                                     "paired_factor": summarize(ratios) if ratios else None})
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

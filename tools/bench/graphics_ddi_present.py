#!/usr/bin/env python3
"""Compare prebuilt signed VMHost binaries through the S10B DDI viewer path.

The benchmark process must already run as the logged-in user at nice -5. This
launcher never changes priority and never builds or signs either binary.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import pathlib
import platform
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parents[2]
SMOKE_PATH = ROOT / "tests/system/graphics_lab_smoke.py"
PROFILE = "graphics-x86-ddi"
SCENE = 8
CHILD_DISCOVERY_SECONDS = 3.0
VIEWER_TIMEOUT_SECONDS = 180
PROCESS_GROUP_CLEANUP_SECONDS = 5.0
STARTING_PROCESS = False
TERMINATION_REQUESTED = False


class BenchError(RuntimeError):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise BenchError(message)


def load_smoke() -> Any:
    sys.path.insert(0, str(SMOKE_PATH.parent))
    import graphics_lab_smoke
    return graphics_lab_smoke


def command(args: list[str], *, timeout: int = 30) -> subprocess.CompletedProcess[str]:
    try:
        result = subprocess.run(args, capture_output=True, text=True, timeout=timeout, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise BenchError(f"command {pathlib.Path(args[0]).name} failed: {error}") from error
    check(result.returncode == 0,
          f"{pathlib.Path(args[0]).name} exited {result.returncode}: {(result.stderr or result.stdout)[-1000:]}")
    return result


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    try:
        with path.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
    except OSError as error:
        raise BenchError(f"cannot hash {path.name}: {error}") from error
    return digest.hexdigest()


def binary_fingerprint(path: pathlib.Path) -> dict[str, Any]:
    check(path.is_file() and os.access(path, os.X_OK), f"not an executable file: {path}")
    check(not path.is_symlink(), f"binary path must name the prebuilt file directly: {path}")
    command(["codesign", "--verify", "--strict", str(path)])
    details = command(["codesign", "--display", "--verbose=4", str(path)])
    text = details.stdout + details.stderr
    fields: dict[str, str] = {}
    for key in ("Identifier", "TeamIdentifier", "CDHash", "Signature", "Runtime Version"):
        match = re.search(rf"^{re.escape(key)}=(.*)$", text, re.MULTILINE)
        if match:
            fields[key.lower().replace(" ", "_")] = match.group(1).strip()
    stat = path.stat()
    return {"sha256": sha256_file(path), "size_bytes": stat.st_size, "signature": fields}


def process_snapshot() -> dict[int, tuple[int, int, int, str]]:
    result = command(["ps", "-axo", "pid=,ppid=,uid=,ni=,comm="])
    rows: dict[int, tuple[int, int, int, str]] = {}
    for line in result.stdout.splitlines():
        parts = line.strip().split(None, 4)
        if len(parts) != 5:
            continue
        try:
            pid, ppid, uid, nice = map(int, parts[:4])
        except ValueError:
            continue
        rows[pid] = (ppid, uid, nice, parts[4])
    return rows


def process_identity(pid: int, ppid: int, executable_name: str,
                     rows: dict[int, tuple[int, int, int, str]]) -> dict[str, int]:
    row = rows.get(pid)
    check(row is not None, f"process {executable_name} pid {pid} disappeared before priority check")
    observed_ppid, uid, nice, comm = row
    check(observed_ppid == ppid, f"{executable_name} pid {pid} parent is {observed_ppid}, expected {ppid}")
    check(pathlib.Path(comm).name == executable_name,
          f"pid {pid} executable is {comm!r}, expected {executable_name}")
    check(uid == os.getuid(), f"{executable_name} pid {pid} uid is {uid}, expected benchmark uid {os.getuid()}")
    check(nice == -5, f"{executable_name} pid {pid} nice is {nice}, expected -5")
    return {"uid": uid, "nice": nice}


def collect_process_output(process: subprocess.Popen[bytes], started_ns: int) -> tuple[int, Any, int]:
    """Wait with wait4 and retain the viewer process's own usage record."""
    def timeout_handler(_signum: int, _frame: Any) -> None:
        raise BenchError(f"viewer timed out after {VIEWER_TIMEOUT_SECONDS}s")

    previous_handler = signal.signal(signal.SIGALRM, timeout_handler)
    signal.setitimer(signal.ITIMER_REAL, VIEWER_TIMEOUT_SECONDS)
    try:
        pid, status, usage = os.wait4(process.pid, 0)
        elapsed_ns = time.perf_counter_ns() - started_ns
    except OSError as error:
        raise BenchError(f"wait4 viewer failed: {error}") from error
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous_handler)
    check(pid == process.pid, f"wait4 returned unexpected pid {pid}")
    process.returncode = os.waitstatus_to_exitcode(status)
    return process.returncode, usage, elapsed_ns


def terminate_process_group(process: subprocess.Popen[bytes]) -> None:
    if process.returncode is not None:
        return
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    if process.returncode is None:
        try:
            _, status, _ = os.wait4(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)
        except ChildProcessError:
            process.returncode = 1
    deadline = time.monotonic() + PROCESS_GROUP_CLEANUP_SECONDS
    while True:
        try:
            os.killpg(process.pid, 0)
        except ProcessLookupError:
            return
        if time.monotonic() >= deadline:
            raise BenchError(f"process group {process.pid} survived termination")
        time.sleep(0.01)


def run_once(label: str, vmhost: pathlib.Path, viewer: pathlib.Path, run_index: int,
             smoke: Any, scratch: pathlib.Path) -> dict[str, Any]:
    global STARTING_PROCESS
    dump = scratch / f"{label}-{run_index}.bgrx"
    log_out = scratch / f"{label}-{run_index}.stdout"
    log_err = scratch / f"{label}-{run_index}.stderr"
    args = [str(viewer), "--vmhost", str(vmhost), "--profile", PROFILE, "--dump-frame", str(dump)]
    env = os.environ.copy()
    env.pop("OD_GRAPHICS_LAB_DDI_IMAGE", None)
    with log_out.open("wb") as stdout_file, log_err.open("wb") as stderr_file:
        STARTING_PROCESS = True
        process: subprocess.Popen[bytes] | None = None
        try:
            started = time.perf_counter_ns()
            process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=stdout_file, stderr=stderr_file,
                                       env=env, start_new_session=True)
            STARTING_PROCESS = False
            check(not TERMINATION_REQUESTED, "benchmark interrupted by SIGTERM during viewer launch")
            deadline = time.monotonic() + CHILD_DISCOVERY_SECONDS
            rows = {}
            vmhost_pid = None
            while time.monotonic() < deadline:
                rows = process_snapshot()
                children = [pid for pid, row in rows.items()
                            if row[0] == process.pid and pathlib.Path(row[3]).name == "od-vmhost"]
                if len(children) == 1:
                    vmhost_pid = children[0]
                    break
                if len(children) > 1:
                    break
                time.sleep(0.01)
            if vmhost_pid is None:
                raise BenchError(f"viewer pid {process.pid} did not expose exactly one od-vmhost child")
            viewer_identity = process_identity(process.pid, os.getpid(), viewer.name, rows)
            vmhost_identity = process_identity(vmhost_pid, process.pid, "od-vmhost", rows)
            returncode, usage, elapsed_ns = collect_process_output(process, started)
        except BaseException:
            STARTING_PROCESS = False
            if process is not None:
                terminate_process_group(process)
            raise
    stdout = log_out.read_text(errors="replace")
    stderr = log_err.read_text(errors="replace")
    log = (stderr + "\n" + stdout)[-6000:]
    check(returncode == 0, f"{label}: viewer exit {returncode}: {log[-2000:]}")

    lines = stderr.splitlines()
    ddi = smoke.check_ddi_trace(lines, f"{label}/{run_index}", scene=SCENE)
    lab = smoke.check_ddi_lab_trace(lines, f"{label}/{run_index}", scene=SCENE)
    viewer_lines = [line for line in lines if line.startswith("OD_GRAPHICS_VIEWER ")]
    check(len(viewer_lines) == 1, f"{label}: expected exactly one viewer trace, got {viewer_lines!r}")
    viewer_trace = smoke.parse_fields(viewer_lines[0], "OD_GRAPHICS_VIEWER", f"{label}/{run_index}")
    smoke.check_ddi_viewer_trace(viewer_trace, lab, f"{label}/{run_index}", scene=SCENE)
    frame_bytes = smoke.compare_graphics_dump(dump, SCENE, f"{label}/{run_index}")
    digest = sha256_file(dump)
    check(frame_bytes == 800 * 600 * 4, f"{label}: unexpected frame length {frame_bytes}")

    # macOS reports ru_maxrss in bytes. These values are the wait4 record for
    # the viewer process; the child's UID/nice is checked separately.
    return {
        "order": run_index,
        "variant": label,
        "timestamp_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "elapsed_ns": elapsed_ns,
        "wait4_cpu_user_seconds": usage.ru_utime,
        "wait4_cpu_system_seconds": usage.ru_stime,
        "wait4_peak_rss_bytes": usage.ru_maxrss,
        "processes": {"viewer": viewer_identity, "vmhost": vmhost_identity},
        "ddi_steps": ddi["steps"],
        "frame_sha256": digest,
        "frame_bytes": frame_bytes,
    }


def main() -> int:
    def handle_sigterm(_signum: int, _frame: Any) -> None:
        global TERMINATION_REQUESTED
        TERMINATION_REQUESTED = True
        if STARTING_PROCESS:
            return
        raise BenchError("benchmark interrupted by SIGTERM")

    signal.signal(signal.SIGTERM, handle_sigterm)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=pathlib.Path, help="absolute path to signed prebuilt od-vmhost")
    parser.add_argument("--candidate", required=True, type=pathlib.Path, help="absolute path to signed prebuilt od-vmhost")
    parser.add_argument("--viewer", required=True, type=pathlib.Path, help="absolute path to signed prebuilt display viewer")
    parser.add_argument("--repeats", type=int, default=3, help="number of balanced AB/BA pairs (minimum 3)")
    parser.add_argument("--output", required=True, type=pathlib.Path, help="new JSON output file; existing files are rejected")
    args = parser.parse_args()
    try:
        check(sys.platform == "darwin", "this benchmark only supports macOS")
        check(os.getuid() != 0, "benchmark must run as an ordinary logged-in user, never root")
        nice = os.getpriority(os.PRIO_PROCESS, 0)
        check(nice == -5, f"Python benchmark process nice is {nice}, expected -5")
        check(args.repeats >= 3, "--repeats must be at least 3")
        for path in (args.baseline, args.candidate, args.viewer):
            check(path.is_absolute(), f"binary path must be absolute: {path}")
        check(args.baseline.resolve() != args.candidate.resolve(), "baseline and candidate must be different files")
        check(not args.output.exists(), f"output already exists: {args.output}")
        args.output.parent.mkdir(parents=True, exist_ok=True)
        fingerprints = {"baseline": binary_fingerprint(args.baseline),
                        "candidate": binary_fingerprint(args.candidate),
                        "viewer": binary_fingerprint(args.viewer)}
        smoke = load_smoke()
        environment = {
            "macos_version": command(["sw_vers", "-productVersion"]).stdout.strip(),
            "macos_build": command(["sw_vers", "-buildVersion"]).stdout.strip(),
            "machine": platform.machine(),
            "cpu_model": command(["sysctl", "-n", "machdep.cpu.brand_string"]).stdout.strip(),
            "python": platform.python_version(),
            "uid": os.getuid(),
            "nice": nice,
            "benchmark_sha256": sha256_file(pathlib.Path(__file__).resolve()),
            "smoke_sha256": sha256_file(SMOKE_PATH),
        }
        samples: list[dict[str, Any]] = []
        with tempfile.TemporaryDirectory(prefix="od-graphics-ddi-present-") as temp_dir:
            scratch = pathlib.Path(temp_dir)
            # One discarded, fully validated warmup for each VMHost.
            run_once("baseline-warmup", args.baseline, args.viewer, 0, smoke, scratch)
            run_once("candidate-warmup", args.candidate, args.viewer, 0, smoke, scratch)
            sequence = []
            for pair in range(args.repeats):
                sequence.extend((("baseline", args.baseline), ("candidate", args.candidate))
                                if pair % 2 == 0 else
                                (("candidate", args.candidate), ("baseline", args.baseline)))
            for index, (label, vmhost) in enumerate(sequence, 1):
                sample = run_once(label, vmhost, args.viewer, index, smoke, scratch)
                samples.append(sample)
                print(f"{index}/{len(sequence)} {label}: {sample['elapsed_ns']} ns, steps={sample['ddi_steps']}")
        payload = {
            "schema": "open-desktop.graphics-ddi-present-bench.v1",
            "scenario": {"profile": PROFILE, "scene": SCENE, "frame": "800x600 BGRX", "warmups_per_variant": 1,
                         "repeats": args.repeats,
                         "measured_order": [sample["variant"] for sample in samples]},
            "environment": environment,
            "binaries": fingerprints,
            "samples": samples,
            "metrics": {
                label: {"median_elapsed_ns": statistics.median(
                            sample["elapsed_ns"] for sample in samples if sample["variant"] == label),
                        "sample_count": sum(sample["variant"] == label for sample in samples)}
                for label in ("baseline", "candidate")
            },
            "measurement_notes": "elapsed is viewer launch through exit; resource fields are the macOS wait4 usage record for viewer. VMHost is verified as a direct child at nice -5. Trace and frame validation run after elapsed timing.",
        }
        encoded = json.dumps(payload, indent=2, sort_keys=True) + "\n"
        try:
            with args.output.open("x", encoding="utf-8") as output:
                output.write(encoded)
        except FileExistsError as error:
            raise BenchError(f"output appeared during run; refusing to overwrite: {args.output}") from error
        print(f"wrote {args.output} (baseline median {payload['metrics']['baseline']['median_elapsed_ns']} ns; "
              f"candidate median {payload['metrics']['candidate']['median_elapsed_ns']} ns)")
        return 0
    except Exception as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())

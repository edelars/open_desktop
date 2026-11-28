#!/usr/bin/env python3
"""S10-10 opt-in measurement of the real guest-memory -> ODFT -> Metal path.

Run as the logged-in ordinary user at nice -5, for example through the approved
passwordless priority wrapper. The viewer/VMHost benchmark profile is test-only.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import pathlib
import re
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[2]
VIEWER = ROOT / "apps/.build/release/open-desktop-display-viewer"
VMHOST = ROOT / "apps/.build/release/od-vmhost"
GENERATOR = ROOT / "tools/build/build_stage10_display_probe.py"
MAX_JSON = 100 * 1024
DEFAULT_OUT = ROOT / "docs/reports/data/stage10"
BENCHMARK_SOURCES = (
    "apps/Package.swift", "apps/vmhost/Sources/DisplayFrameBenchmark.swift", "apps/vmhost/Sources/FrameTransport.swift",
    "apps/vmhost/Sources/VMHostMain.swift", "apps/macos/Sources/DisplayWindow.swift",
    "apps/macos/Sources/MetalPresenter.swift", "apps/macos/Sources/Shared/FrameReader.swift",
    "apps/macos/Sources/Shared/VMHostLaunch.swift", "apps/macos/Sources/display_viewer_main.swift",
    "tools/build/build_stage10_display_probe.py", "tools/bench/display_frame_bench.py",
)
KV = re.compile(r"([a-zA-Z0-9_]+)=([^|\s]+)")


def benchmark_source_hash() -> str:
    digest = hashlib.sha256()
    for relative in BENCHMARK_SOURCES:
        digest.update(relative.encode("utf-8") + b"\0")
        digest.update((ROOT / relative).read_bytes())
        digest.update(b"\0")
    return digest.hexdigest()


class BenchmarkError(RuntimeError):
    pass


def check(ok: bool, message: str) -> None:
    if not ok:
        raise BenchmarkError(message)


def command(*args: str) -> str:
    result = subprocess.run(args, capture_output=True, text=True, timeout=60)
    if result.returncode:
        raise BenchmarkError(f"{args[0]} exit {result.returncode}: {(result.stdout + result.stderr)[:500]}")
    return result.stdout.strip()


def model_identifier() -> str:
    text = command("system_profiler", "SPHardwareDataType")
    for line in text.splitlines():
        if "Model Identifier:" in line:
            return line.split(":", 1)[1].strip()
    return "unknown"


def fingerprint(viewer: pathlib.Path, vmhost: pathlib.Path, build_mode: str) -> dict:
    uid = os.getuid()
    nice = os.getpriority(os.PRIO_PROCESS, 0)
    check(uid != 0, "benchmark must run as the ordinary logged-in user, never root")
    check(nice == -5, f"benchmark process nice is {nice}, expected -5")
    return {
        "mac_model": model_identifier(),
        "macos_build": command("sw_vers", "-buildVersion"),
        "macos_version": command("sw_vers", "-productVersion"),
        "uid": uid,
        "nice": nice,
        "benchmark_pid": os.getpid(),
        "build_mode": build_mode,
        "viewer": str(viewer),
        "vmhost": str(vmhost),
        "display_refresh_and_physical_mode": "reported by CGDisplayCopyDisplayMode in each run log",
        "clock": "Mach absolute time converted to nanoseconds with mach_timebase_info; MTLDrawable.presentedTime host seconds converted to nanoseconds",
        "frame_reader_poll_timeout_ms": 100,
        "benchmark_sources_sha256": benchmark_source_hash(),
        "git_revision": command("git", "rev-parse", "--short", "HEAD"),
        "conditions": "ordinary interactive macOS session; other host processes not controlled",
    }


def parse_lines(log: str) -> tuple[dict[str, list[dict]], dict[str, str]]:
    records: dict[str, list[dict]] = {}
    summaries: dict[str, str] = {}
    for line in log.splitlines():
        marker = "S10_BENCH|"
        if marker not in line:
            continue
        rest = line.split(marker, 1)[1]
        kind, _, suffix = rest.partition("|")
        values = {key: value for key, value in KV.findall(suffix)}
        records.setdefault(kind, []).append(values)
        if kind == "complete":
            summaries["complete"] = suffix
    return records, summaries


def percentile(values: list[float], q: float) -> float:
    ordered = sorted(values)
    if len(ordered) == 1:
        return ordered[0]
    position = (len(ordered) - 1) * q
    lower = int(position)
    upper = min(lower + 1, len(ordered) - 1)
    return ordered[lower] + (ordered[upper] - ordered[lower]) * (position - lower)


def summarize(values: list[int]) -> dict:
    check(bool(values), "cannot summarize an empty metric")
    floats = [float(value) for value in values]
    return {
        "unit": "ns",
        "average": statistics.fmean(floats),
        "p50": percentile(floats, 0.50),
        "p95": percentile(floats, 0.95),
        "spread_max_minus_min": max(values) - min(values),
        "samples": values,
    }


def pid_identity(pid: int) -> tuple[int, int]:
    uid, nice = command("ps", "-o", "uid=,ni=", "-p", str(pid)).split()
    return int(uid), int(nice)


def child_vmhost_pid(viewer_pid: int) -> tuple[int, int, int]:
    for _ in range(30):
        table = command("ps", "-axo", "pid=,ppid=,uid=,ni=,command=")
        for line in table.splitlines():
            parts = line.strip().split(None, 4)
            if len(parts) == 5 and parts[1] == str(viewer_pid) and pathlib.Path(parts[4].split()[0]).name == "od-vmhost":
                pid = int(parts[0])
                uid, nice = pid_identity(pid)
                check((uid, nice) == (os.getuid(), -5), f"VMHost pid {pid} uid/nice={(uid, nice)}, expected {(os.getuid(), -5)}")
                return pid, uid, nice
        time.sleep(0.1)
    raise BenchmarkError(f"VMHost child of viewer pid {viewer_pid} was not found")


def run_once(viewer: pathlib.Path, vmhost: pathlib.Path, width: int, height: int, repeat: int,
             image: pathlib.Path, manifest: dict, samples: int) -> dict:
    args = [str(viewer), "--vmhost", str(vmhost), "--profile", "benchmark", "--benchmark-image", str(image),
            "--benchmark-width", str(width), "--benchmark-height", str(height), "--benchmark-samples", str(samples),
            "--timeout-ms", "120000"]
    if samples == 20 and repeat == 1 and width == 1920 and height == 1080:
        # The explicit pilot-only probe emits 16-chunk guest progress. The normal measured path is silent.
        # It is enabled by an environment switch only for a discarded pilot.
        if os.environ.get("OD_S10_BENCH_PROGRESS") == "1":
            args.append("--benchmark-progress")
    process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    viewer_uid, viewer_nice = pid_identity(process.pid)
    check((viewer_uid, viewer_nice) == (os.getuid(), -5), f"viewer pid {process.pid} uid/nice={(viewer_uid, viewer_nice)}")
    vmhost_pid, vmhost_uid, vmhost_nice = child_vmhost_pid(process.pid)
    try:
        stdout, stderr = process.communicate(timeout=240)
    except subprocess.TimeoutExpired:
        process.terminate()
        try:
            stdout, stderr = process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
        raise BenchmarkError(f"viewer timed out; log tail={(stderr or '')[-2000:]}")
    log = (stdout or "") + "\n" + (stderr or "")
    check(process.returncode == 0, f"viewer exit {process.returncode}; log tail={log[-3000:]}")
    records, summaries = parse_lines(log)
    check("complete" in summaries, f"missing benchmark completion record; log tail={log[-2000:]}")
    display = records.get("display", [{}])[0]
    window = records.get("window", [{}])[0]
    check(float(display.get("refresh_hz", "0")) > 0, f"display refresh rate unavailable: {display}")
    check(int(window.get("guest_width", "0")) == width and int(window.get("guest_height", "0")) == height and
          int(window.get("drawable_width", "0")) == width and int(window.get("drawable_height", "0")) == height,
          f"benchmark window drawable did not match guest mode {width}x{height}: {window}")
    published = {int(row["gen"]): row for row in records.get("publish", [])}
    copied = {int(row["gen"]): row for row in records.get("slot_texture", [])}
    presented = {int(row["gen"]): row for row in records.get("present", []) if int(row["present_mach_ns"]) > 0}
    measured = [row for row in records.get("sample", [])]
    check(len(measured) == samples, f"expected {samples} measured presentation rows, found {len(measured)}")
    matched = []
    for sample in measured:
        generation = int(sample["gen"])
        check(generation in published and generation in copied and generation in presented,
              f"generation {generation} lacks publication, texture-copy, or presentation observation")
        pub, texture, present = published[generation], copied[generation], presented[generation]
        latency = int(present["present_mach_ns"]) - int(pub["publish_mach_ns"])
        check(latency >= 0, f"clock-domain mismatch for generation {generation}: latency={latency}")
        matched.append({
            "generation": generation,
            "device_memory_to_slot_ns": int(pub["device_to_slot_ns"]),
            "slot_to_metal_texture_ns": int(texture["slot_to_texture_ns"]),
            "publish_to_present_ns": latency,
            "vmhost_cpu_ns": int(pub["vmhost_cpu_ns"]),
            "ui_copy_cpu_ns": int(texture["ui_copy_cpu_ns"]),
            "ui_render_cpu_ns": int(present["ui_render_cpu_ns"]),
            "ui_cpu_ns": int(texture["ui_copy_cpu_ns"]) + int(present["ui_render_cpu_ns"]),
        })
    complete = dict(KV.findall(summaries["complete"]))
    return {
        "repeat": repeat,
        "width": width,
        "height": height,
        "viewer_pid": process.pid,
        "vmhost_pid": vmhost_pid,
        "process_uid_nice": {"viewer": [viewer_uid, viewer_nice], "vmhost": [vmhost_uid, vmhost_nice]},
        "display": display,
        "window_drawable": window,
        "probe_image_sha256": manifest["image_sha256"],
        "guest_frame_sha256": manifest["expected_frame_sha256"],
        "guest_expected_instructions": manifest["expected_retired"],
        "warmup_generation": int(records.get("warmup", [{}])[0].get("gen", "0")),
        "attempts": int(complete.get("attempts", "0")),
        "dropped_presentations": int(complete.get("dropped", "0")),
        "coalesced_transport_stats": summaries["complete"].split("coalesced=", 1)[-1],
        "matched_samples": matched,
        "metrics": {
            key: summarize([sample[field] for sample in matched])
            for key, field in {
                "device_memory_to_slot": "device_memory_to_slot_ns",
                "slot_to_metal_texture": "slot_to_metal_texture_ns",
                "publish_to_present": "publish_to_present_ns",
                "vmhost_cpu_per_frame": "vmhost_cpu_ns",
                "ui_cpu_per_frame": "ui_cpu_ns",
            }.items()
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--out-dir", type=pathlib.Path, default=DEFAULT_OUT)
    parser.add_argument("--date", default=dt.date.today().isoformat())
    parser.add_argument("--viewer", type=pathlib.Path, default=VIEWER)
    parser.add_argument("--vmhost", type=pathlib.Path, default=VMHOST)
    parser.add_argument("--build-mode", default="release")
    parser.add_argument("--presentation-pilot", action="store_true",
                        help="one 1920x1080 run with 20 presented frames; discard output, protocol validation only")
    args = parser.parse_args()
    try:
        if args.presentation_pilot:
            check(args.samples == 20 and args.repeats == 3,
                  "presentation pilot uses 20 measured frames; its fixed one-run count is internal")
            run_repeats = 1
            resolutions = ((1920, 1080),)
        else:
            check(args.samples == 20 and args.repeats == 3,
                  "S10-10 requires 20 measured frames per condition and exactly 3 repeats")
            run_repeats = args.repeats
            resolutions = ((1920, 1080), (2560, 1600))
        check(args.viewer.is_file() and args.vmhost.is_file(), "build viewer and VMHost before measuring")
        env = fingerprint(args.viewer, args.vmhost, args.build_mode)
        conditions = []
        with tempfile.TemporaryDirectory(prefix="od-s10-10-") as temporary:
            temp = pathlib.Path(temporary)
            for width, height in resolutions:
                output = temp / f"{width}x{height}"
                subprocess.run([sys.executable, str(GENERATOR), "--pattern", "bars", "--width", str(width),
                                "--height", str(height), "--seed", "0", "--benchmark-loop", "--output-dir", str(output)],
                               check=True, timeout=120)
                manifest = json.loads((output / next(output.glob("*.json")).name).read_text())
                image = output / manifest["image"]
                for repeat in range(1, run_repeats + 1):
                    conditions.append(run_once(args.viewer, args.vmhost, width, height, repeat, image, manifest, args.samples))
        if args.presentation_pilot:
            condition = conditions[0]
            check(len(condition["matched_samples"]) == 20, "pilot did not receive 20 distinct matched presentations")
            print("discarded presentation pilot: 1920x1080, 1 warm-up + 20 matched presentations, all process nice checks passed")
            return 0
        payload = {
            "schema": "open-desktop-stage10-frame-benchmark-v1",
            "date_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
            "task": "S10-10",
            "profile": "test-only guest ODFW benchmark loop; one LoadedFirmwareBoard owner, one ODFT writer, one Metal viewer",
            "warmup": "one presentation per run, excluded from all metrics",
            "samples_per_condition": args.samples,
            "repeats_per_resolution": args.repeats,
            "fingerprint": env,
            "conditions": conditions,
            "interpretation": "Descriptive measurements only; no optimization or speedup claim. Publication-to-present uses matching generations and converted host clock timestamps.",
        }
        args.out_dir.mkdir(parents=True, exist_ok=True)
        path = args.out_dir / f"s10-10-display-frame-{args.date}.json"
        encoded = json.dumps(payload, indent=2, sort_keys=True) + "\n"
        check(len(encoded.encode()) <= MAX_JSON, f"raw JSON would be {len(encoded.encode())} bytes, limit {MAX_JSON}")
        path.write_text(encoded)
        print(f"wrote {path} ({len(encoded.encode())} bytes)")
        for condition in conditions:
            print(f"{condition['width']}x{condition['height']} repeat {condition['repeat']}: " +
                  ", ".join(f"{name} avg={metric['average']:.0f}ns p50={metric['p50']:.0f}ns p95={metric['p95']:.0f}ns spread={metric['spread_max_minus_min']}ns"
                            for name, metric in condition["metrics"].items()))
        return 0
    except (BenchmarkError, OSError, subprocess.SubprocessError, json.JSONDecodeError) as error:
        print(f"display_frame_bench: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())

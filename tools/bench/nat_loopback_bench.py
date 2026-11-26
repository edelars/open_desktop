#!/usr/bin/env python3
"""S11-31e: NAT backend on the host loopback (preliminary: no NIC model, no guest).

Builds the od-host unit-test binary in release mode, runs the ignored test
`nat::loopback_bench::nat_loopback_bench` under nice (target -5, through `sudo -n nice ... sudo -n -u $USER`),
then adds the fingerprint, the conditions and the statistics to the raw values and writes
docs/reports/data/stage11/s11-31e-nat-loopback-<date>.json (at most 100 KiB).

The generator and the scenarios are in crates/od-host/src/nat/loopback_bench.rs (test-only: the guest may
reach the host loopback only with the test policy, NETWORK.md section 14, item 4). The first run of every
series is the warm-up and is not in min/median/max/stdev.
"""

from __future__ import annotations

import argparse
import datetime as dt
import getpass
import hashlib
import json
import os
import shlex
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET_NICE = -5
MAX_JSON = 100 * 1024
TEST_NAME = "nat::loopback_bench::nat_loopback_bench"
BUILD = ["cargo", "test", "-p", "od-host", "--release", "--lib", "--offline", "--no-run", "--message-format=json"]
SYSCTLS = ["net.inet.udp.recvspace", "net.inet.udp.maxdgram", "net.inet.tcp.sendspace", "net.inet.tcp.recvspace",
           "kern.ipc.maxsockbuf", "net.inet.icmp.icmplim"]


def command_output(*command: str, cwd: Path | None = None) -> str:
    try:
        return subprocess.run(command, cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


def build() -> Path:
    """Builds the test binary of the od-host library (profile bench = release settings) and returns it."""
    result = subprocess.run(BUILD, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True)
    executable = None
    for line in result.stdout.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (message.get("reason") == "compiler-artifact" and message.get("target", {}).get("name") == "od_host"
                and message.get("profile", {}).get("test") and message.get("executable")):
            executable = Path(message["executable"])
    if executable is None:
        sys.exit("no od-host test executable in the cargo output")
    return executable


def nice_prefix() -> tuple[list[str], str]:
    """The command prefix that gives the bench the target niceness, and how it was obtained."""
    current = os.getpriority(os.PRIO_PROCESS, 0)
    if current == TARGET_NICE:
        return [], f"shell already at {TARGET_NICE}"
    delta = TARGET_NICE - current
    prefix = ["sudo", "-n", "nice", "-n", str(delta), "sudo", "-n", "-u", getpass.getuser()]
    # Only this form may be allowed without a password: probe it, not a bare `sudo -n true`.
    probe = subprocess.run(prefix + ["true"], capture_output=True)
    if probe.returncode != 0:
        return [], f"sudo -n nice refused (shell niceness {current}); run at the shell niceness"
    return prefix, f"sudo -n nice -n {delta} sudo -n -u $USER (shell niceness {current})"


def stats(values: list[float]) -> dict:
    out = {"min": min(values), "median": statistics.median(values), "max": max(values),
           "mean": statistics.fmean(values)}
    out["stdev"] = statistics.stdev(values) if len(values) > 1 else 0.0
    out["stdev_percent_of_mean"] = 100.0 * out["stdev"] / out["mean"] if out["mean"] else 0.0
    return out


def rounded(value):
    if isinstance(value, float):
        return float(f"{value:.6g}")
    if isinstance(value, dict):
        return {k: rounded(v) for k, v in value.items()}
    if isinstance(value, list):
        return [rounded(v) for v in value]
    return value


def series_of(raw: dict) -> dict:
    out = {"unit": raw["unit"], "description": raw["description"]}
    runs = raw["runs"]
    if raw.get("error"):
        out["error"] = raw["error"]
    if not runs:
        out["measured"] = False
        return out
    warmup, counted = runs[0], runs[1:]
    out["warmup"] = {"value": warmup["value"], "counted": False, "note": "warm-up run, discarded from statistics"}
    out["samples"] = [r["value"] for r in counted]
    if counted:
        out.update(stats(out["samples"]))
    out["extra_per_counted_run"] = [r["extra"] for r in counted]
    return rounded(out)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def shown_path(path: Path) -> str:
    """A path for the evidence: relative to the repository, or only the file name (no home directory)."""
    path = path.resolve()
    return str(path.relative_to(ROOT)) if path.is_relative_to(ROOT) else f"<outside the repository>/{path.name}"


def shown_command() -> str:
    """The command line as given, with paths outside the repository reduced to their file names."""
    def arg(a: str) -> str:
        key, eq, value = a.partition("=") if a.startswith("--") else ("", "", a)
        if value.startswith(("/", "~", ".")) and Path(value).expanduser().exists():
            value = shown_path(Path(value).expanduser())
        return f"{key}{eq}{value}"
    return shlex.join(["python3", shown_path(Path(sys.argv[0]))] + [arg(a) for a in sys.argv[1:]])


def source_state() -> dict:
    """Hashes that pin the sources the binary was built from (git HEAD plus what differs from it)."""
    diff = subprocess.run(["git", "diff", "--binary", "HEAD"], cwd=ROOT, check=True, capture_output=True).stdout
    untracked = subprocess.run(["git", "ls-files", "--others", "--exclude-standard", "--", "crates/od-host/src/nat/"],
                               cwd=ROOT, check=True, capture_output=True, text=True).stdout.split()
    digest = hashlib.sha256()
    for name in sorted(untracked):
        digest.update(name.encode() + b"\0" + (ROOT / name).read_bytes() + b"\0")
    return {
        "git_diff_head_sha256": hashlib.sha256(diff).hexdigest(),
        "git_diff_head_bytes": len(diff),
        "untracked_od_host_nat_files": sorted(untracked),
        "untracked_od_host_nat_sha256": digest.hexdigest(),
    }


def fingerprint(executable: Path, built: bool, nice_how: str, niceness: int) -> dict:
    tracked = command_output("git", "status", "--porcelain", "--untracked-files=no", cwd=ROOT)
    return {
        "mac_model": command_output("sysctl", "-n", "hw.model"),
        "chip": command_output("sysctl", "-n", "machdep.cpu.brand_string"),
        "cpu_cores_performance_efficiency": [command_output("sysctl", "-n", "hw.perflevel0.physicalcpu"),
                                             command_output("sysctl", "-n", "hw.perflevel1.physicalcpu")],
        "macos_version": command_output("sw_vers", "-productVersion"),
        "macos_build": command_output("sw_vers", "-buildVersion"),
        "host_page_size": command_output("sysctl", "-n", "hw.pagesize"),
        "build_mode": ("release: cargo test --release (profile bench, inherits [profile.release]: lto=fat, codegen-units=1, "
                       "debug-assertions off); the od-host lib unit-test binary") if built
                      else "build skipped, binary supplied (--executable): its build mode is not known to this script",
        "build_command": " ".join(BUILD) if built else None,
        "executable": shown_path(executable),
        "executable_sha256": sha256_file(executable),
        "sources": source_state(),
        "rustc": command_output("rustc", "-V"),
        "cargo": command_output("cargo", "-V"),
        "git_revision": command_output("git", "rev-parse", "--short", "HEAD", cwd=ROOT),
        "git_branch": command_output("git", "rev-parse", "--abbrev-ref", "HEAD", cwd=ROOT),
        "git_tracked_changes": 0 if tracked == "" else len(tracked.splitlines()),
        "nice": {"target": TARGET_NICE, "inside_bench_process": niceness, "how": nice_how},
        "sysctl": {name: command_output("sysctl", "-n", name) for name in SYSCTLS},
    }


def conditions() -> dict:
    battery = command_output("pmset", "-g", "batt")
    return {
        "power": battery.splitlines()[0] if battery else "unknown",
        "load_average_1_5_15_min_before": [round(x, 2) for x in os.getloadavg()],
        "python": sys.version.split()[0],
        "other_load": "not controlled: an ordinary interactive session; other builds and processes of the user may run",
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runs", type=int, default=8, help="runs per series including the warm-up (>= 6)")
    parser.add_argument("--only", help="comma-separated series names (default: all)")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "docs" / "reports" / "data" / "stage11")
    parser.add_argument("--date", default=dt.date.today().isoformat())
    parser.add_argument("--executable", type=Path, help="a test binary already built (skips the build)")
    parser.add_argument("--allow-nice-mismatch", action="store_true",
                        help=f"write the evidence even if the bench did not run at nice {TARGET_NICE}")
    args = parser.parse_args()
    if args.runs < 6:
        sys.exit("--runs must be at least 6: one warm-up and five counted")

    built = args.executable is None
    executable = build() if built else args.executable
    prefix, nice_how = nice_prefix()
    if not prefix and os.getpriority(os.PRIO_PROCESS, 0) != TARGET_NICE and not args.allow_nice_mismatch:
        sys.exit(f"cannot reach nice {TARGET_NICE} ({nice_how}); pass --allow-nice-mismatch to measure anyway")
    with tempfile.TemporaryDirectory(prefix="od-nat-bench-") as tmp:
        raw_path = Path(tmp) / "raw.json"
        env = [f"OD_NAT_BENCH_OUT={raw_path}", f"OD_NAT_BENCH_RUNS={args.runs}"]
        if args.only:
            env.append(f"OD_NAT_BENCH_ONLY={args.only}")
        command = prefix + ["env", *env, str(executable), TEST_NAME, "--exact", "--ignored", "--nocapture",
                            "--test-threads=1"]
        subprocess.run(command, cwd=ROOT, check=True)
        raw = json.loads(raw_path.read_text(encoding="utf-8"))

    niceness = raw["niceness_inside"]
    if niceness != TARGET_NICE and not args.allow_nice_mismatch:
        sys.exit(f"the bench ran at nice {niceness}, not {TARGET_NICE}; nothing written "
                 "(--allow-nice-mismatch writes it as preliminary)")
    preliminary_reasons = ["no NIC model and no guest: the generator calls transmit/run_at/poll_receive in one thread"]
    if niceness != TARGET_NICE:
        preliminary_reasons.append(f"niceness {niceness}, not {TARGET_NICE}")
    if raw["debug_assertions"]:
        preliminary_reasons.append("debug assertions were on")
    document = {
        "task": "S11-31e",
        "title": "NAT backend on the host loopback: TCP/UDP throughput, TCP/UDP/ICMP round trip, idle run_at cost",
        "status": "preliminary",
        "preliminary_reasons": preliminary_reasons,
        "runs_per_series": raw["runs_per_series"],
        "warmup_runs": 1,
        "repeats_counted": raw["runs_per_series"] - 1,
        "command": shown_command(),
        "only_series": args.only.split(",") if args.only else None,
        "units": {"MB/s": "10^6 bytes of payload per second", "us": "microseconds", "ns": "nanoseconds",
                  "fraction lost": "datagrams sent by the server and not delivered to the guest, 0..1",
                  "stalls per 64 MiB": "times the guest waited for its own 300 ms timer"},
        "fingerprint": fingerprint(executable, built, nice_how, niceness),
        "conditions": conditions(),
        "series": {s["name"]: series_of(s) for s in raw["series"]},
        "notes": [
            "Generator: crates/od-host/src/nat/loopback_bench.rs builds guest Ethernet frames in place; host side: "
            "real sockets on 127.0.0.1 served by threads of the same process.",
            "One thread runs the generator and the backend, so every number includes the generator "
            "(series generator_tcp_frame gives its cost per 1460-byte segment).",
            "Tight loop: run_at is called again at once; sleep_1ms: thread::sleep(1 ms) after each run_at "
            "(actual period in extra.mean_turn_us; it depends on the run, 1.27-1.52 ms seen). A sleep_1ms series is bounded by what one "
            "run_at moves divided by the period: TCP host->guest 65 535 B (guest window), TCP guest->host "
            "65 535 B (backend window), UDP host->guest UDP_RECV_BATCH 32 x 1472 B; each description gives "
            "the bound.",
            "Window update (ISSUE-706, fixed after the S11-31e baseline of 2026-11-26): the backend announces the "
            "window drained by the host socket in the same run_at when the guest has less than min(32 KiB, MSS) "
            "open and the right edge can move by that step; "
            "before the fix it did so only after a zero window that was never reached, and the guest->host series "
            "were understated about twofold. tcp_guest_to_host_full_segments counts the stalls, its MB/s "
            "(extra.mb_per_s) is set by the 300 ms timer of the bench, not by the backend.",
            "UDP throughput values are delivered rates; losses are in extra.delivered_fraction. udp_host_to_guest "
            "delivers every datagram, so its rate is set by the server: a lower bound of the backend. "
            "extra.system_udp_full_socket_buffer_drops is the system-wide delta of netstat -s -p udp "
            "'dropped due to full socket buffers' over the run (other traffic of the host adds to it).",
            "Round trips: the value of a run is its median; the p99 and extremes of each run are in extra; "
            "read them as the min..max of the medians with the p99 beside them.",
            "idle_run_at_* include one Instant::now() per call, as the I/O loop would take it.",
            "The FillWindow sender (fills the usable window with a short segment) is an assumption about a Linux "
            "guest, not checked against one.",
            "No comparison of variants is made here: the numbers are a baseline, not a choice of optimisation.",
        ],
    }
    args.out_dir.mkdir(parents=True, exist_ok=True)
    suffix = "-only-" + "-".join(n.replace("_", "-") for n in args.only.split(",")) if args.only else ""
    path = args.out_dir / f"s11-31e-nat-loopback-{args.date}{suffix}.json"
    text = json.dumps(document, indent=1, ensure_ascii=False) + "\n"
    size = len(text.encode("utf-8"))
    if size > MAX_JSON:
        sys.exit(f"{path.name}: {size} bytes exceed {MAX_JSON}")
    path.write_text(text, encoding="utf-8")
    print(f"{path.relative_to(ROOT) if path.is_relative_to(ROOT) else path}: {size} bytes, nice {niceness}")
    for name, s in document["series"].items():
        if "median" in s:
            print(f"  {name:34} {s['unit']:5} median {s['median']:<10} min {s['min']:<10} max {s['max']:<10} "
                  f"stdev {s['stdev_percent_of_mean']:.1f}%")
        else:
            print(f"  {name:32} not measured: {s.get('error', '')}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

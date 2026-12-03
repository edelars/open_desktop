#!/usr/bin/env python3
"""S11-61 product-app phys_footprint companion run (test-only, no guest or disk).

Run beside `desktop_soak.py`: this driver keeps one VMHost owned by the signed OpenDesktop executable for a fixed 5 minute warm-up and
the requested scored duration (60 minutes by default). It samples the app and that VMHost every 12 seconds, verifies PID generation/UID/NI
before and after each slow `footprint` read, and scores the first/last 10 minutes in matching running phases. No RSS fallback is allowed.

The app test mode exercises HostConditions.simulate for sleep, wake, screens, memory and low-space; low-space is restored before explicit
resume. The app owns STOP/reap. This driver writes a compact JSON <=100 KiB plus a complete temporary app event log and stderr sidecar.

Build the signed app bundle and odctl first. Run at normal UID with final NI -5, for example:
  sudo -n nice -n -5 python3 tools/bench/desktop_app_soak.py --drop-to-user senya
The drop-to-user option removes root while preserving the already-set nice value.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import pwd
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "bench"))
import desktop_lifecycle_bench as bench  # noqa: E402

DEFAULT_BUNDLE = ROOT / "target" / "app-bundle" / "OpenDesktop.app"
DEFAULT_ODCTL = ROOT / "apps" / ".build" / "debug" / "odctl"
DEFAULT_OUT = ROOT / "docs" / "reports" / "data" / "stage11"
MIB = 1 << 20
SAMPLE_INTERVAL = 12.0
WARMUP = 300.0
WINDOW = 600.0
STOP_GRACE = 30.0
FOOTPRINT_TIMEOUT = 10.0
LIMIT_ABSOLUTE = 8 * MIB
LIMIT_RELATIVE = 0.05
FOOTPRINT_RE = re.compile(r"(?m)^\s*phys_footprint:\s*([0-9]+)\s+B\s*$")
ERROR_RE = re.compile(r"(?i)(\berror\b|\bfailed\b|unrecognized|unknown frame|protocol error|ошиб|не удалось|неизвестн|не распозн|нарушен протокол|crash)")
EVENT_CODES = {"launch": 1, "state_changed": 2, "frame_accepted": 3, "ready": 4, "host_event": 5,
               "low_space_pause_observed": 6, "low_space_restored": 7, "low_space_resume_observed": 8,
               "stop_requested": 9, "stopped": 10, "failed": 11, "machine_notice": 12,
               "activation_policy": 13, "activation_snapshot": 14}
STATE_CODES = {"stopped": 0, "starting": 1, "running": 2, "paused": 3, "shuttingDown": 4, "failed": 5}
KIND_CODES = {"sleep": 1, "wake": 2, "screens": 3, "memory": 4, "low-space": 5}
STATE_AFFECTING_HOST_KINDS = {"sleep", "wake", "low-space"}


class Failure(RuntimeError):
    pass


class Terminated(BaseException):
    def __init__(self, signum: int):
        super().__init__(f"signal {signum}")
        self.signum = signum


def on_signal(signum: int, frame) -> None:  # noqa: ARG001
    for caught in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(caught, signal.SIG_IGN)
    raise Terminated(signum)


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def command(argv: list[str], timeout: float = 30.0, env: dict[str, str] | None = None) -> str:
    try:
        done = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, env=env)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Failure(f"{argv!r}: {error}") from error
    check(done.returncode == 0, f"{argv!r}: exit {done.returncode}: {(done.stderr or done.stdout).strip()[:500]}")
    return done.stdout


def drop_to_user(username: str) -> None:
    if os.geteuid() == 0:
        account = pwd.getpwnam(username)
        os.setgroups(os.getgrouplist(username, account.pw_gid))
        os.setgid(account.pw_gid)
        os.setuid(account.pw_uid)
        check(os.geteuid() == account.pw_uid, f"failed to drop to {username}")


def process_identity(pid: int, uid: int, nice: int) -> dict:
    raw = command(["/bin/ps", "-o", "pid=,uid=,ni=,lstart=,comm=", "-p", str(pid)], timeout=5).strip()
    fields = raw.split(None, 8)
    check(len(fields) == 9, f"incomplete ps identity for PID {pid}: {raw!r}")
    found_pid, found_uid, found_nice = map(int, fields[:3])
    check(found_pid == pid, f"PID changed: expected {pid}, got {found_pid}")
    check(found_uid == uid, f"PID {pid} UID {found_uid}; expected {uid}")
    check(found_nice == nice, f"PID {pid} NI {found_nice}; expected {nice}")
    return {"pid": pid, "uid": found_uid, "nice": found_nice, "started": " ".join(fields[3:8]), "command": fields[8]}


def footprint(pid: int) -> int:
    try:
        done = subprocess.run(["/usr/bin/footprint", "--pid", str(pid), "--format", "bytes"],
                              capture_output=True, text=True, timeout=FOOTPRINT_TIMEOUT)
    except subprocess.TimeoutExpired as error:
        raise Failure(f"footprint timed out for PID {pid} after {FOOTPRINT_TIMEOUT}s") from error
    except OSError as error:
        raise Failure(f"could not run footprint: {error}") from error
    check(done.returncode == 0, f"footprint PID {pid} exited {done.returncode}: {(done.stderr or done.stdout).strip()[:400]}")
    matches = FOOTPRINT_RE.findall(done.stdout)
    check(len(matches) == 1, f"footprint PID {pid} returned {len(matches)} exact phys_footprint byte fields, expected one")
    value = int(matches[0])
    check(value > 0, f"footprint PID {pid} returned non-positive phys_footprint")
    return value


def sample_process(pid: int, uid: int, nice: int, generation: str) -> dict:
    before = process_identity(pid, uid, nice)
    check(before["started"] == generation, f"PID {pid} generation changed before footprint read")
    began = time.monotonic()
    value = footprint(pid)
    ended = time.monotonic()
    after = process_identity(pid, uid, nice)
    check(before == after, f"PID {pid} identity/UID/NI changed during footprint read")
    return {"bytes": value, "start": began, "end": ended}


def footprint_preflight(uid: int) -> dict:
    version = command(["/usr/bin/sw_vers", "-productVersion"], timeout=5).strip()
    build = command(["/usr/bin/sw_vers", "-buildVersion"], timeout=5).strip()
    help_text = command(["/usr/bin/footprint", "--help"], timeout=5)
    check("--pid" in help_text and "--format" in help_text, "footprint lacks required PID/format options")
    child = subprocess.Popen(["/bin/sleep", "3"])
    try:
        first = process_identity(child.pid, uid, -5)
        values = [footprint(child.pid), footprint(child.pid)]
        second = process_identity(child.pid, uid, -5)
        check(first["started"] == second["started"] and all(value > 0 for value in values), "footprint smoke/PID generation failed")
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=5)
    return {"binary": "/usr/bin/footprint", "options": ["--pid", "--format bytes"], "timeout_s": FOOTPRINT_TIMEOUT,
            "macos_version": version, "macos_build": build, "smoke_pid": first, "smoke_values_bytes": values,
            "parser": "exactly one positive `phys_footprint: N B` line"}


def read_events(path: Path, offset: int) -> tuple[int, list[dict]]:
    if not path.exists():
        return offset, []
    with path.open("rb") as stream:
        stream.seek(offset)
        data = stream.read()
    last_newline = data.rfind(b"\n")
    if last_newline < 0:
        return offset, []
    complete = data[:last_newline + 1]
    rows = []
    for line in complete.splitlines():
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError as error:
            raise Failure(f"invalid app trace JSONL: {error}") from error
    return offset + len(complete), rows


def state_at(events: list[dict], when: float) -> tuple[str, float]:
    state, last_change = "stopped", 0.0
    for event in events:
        at = event.get("elapsed_s")
        if not isinstance(at, (int, float)):
            continue
        if event.get("event") in ("ready", "state_changed"):
            if at <= when:
                state = event.get("to", event.get("state", state))
                last_change = float(at)
        elif (event.get("event") == "host_event" and event.get("kind") in STATE_AFFECTING_HOST_KINDS
              and at <= when):
            last_change = float(at)
    return state, last_change


def eligible_running_sample(events: list[dict], sample_start: float, sample_end: float) -> bool:
    state, changed_at = state_at(events, sample_end)
    crossed = any((item.get("event") == "state_changed" or
                   (item.get("event") == "host_event" and item.get("kind") in STATE_AFFECTING_HOST_KINDS))
                  and sample_start < item.get("elapsed_s", -1) <= sample_end for item in events)
    return state == "running" and sample_end - changed_at >= 30 and not crossed


def classify_samples(rows: list[dict], events: list[dict], ready_elapsed: float, warmup: float = WARMUP) -> None:
    """Recompute every sample from the complete event timeline after trace ingestion."""
    timeline = sorted(events, key=lambda item: item.get("elapsed_s", -1))
    for row in rows:
        start = ready_elapsed + row["sample_start_s"] + warmup
        end = ready_elapsed + row["sample_end_s"] + warmup
        state, _ = state_at(timeline, end)
        transition = any(
            (item.get("event") == "state_changed" or
             (item.get("event") == "host_event" and item.get("kind") in STATE_AFFECTING_HOST_KINDS))
            and start < item.get("elapsed_s", -1) <= end
            for item in timeline
        )
        row["state_code"] = STATE_CODES.get(state, 255)
        row["eligible"] = eligible_running_sample(timeline, start, end)
        row["transition_bracketed"] = transition


def has_sleep_wake_cycle(events: list[dict]) -> bool:
    sleeps = [item for item in events if item.get("event") == "host_event" and item.get("kind") == "sleep"]
    for sleep_event in sleeps:
        sleep_at = sleep_event.get("elapsed_s", -1)
        paused = next((item for item in events if item.get("event") == "state_changed"
                       and item.get("from") == "running" and item.get("to") == "paused"
                       and item.get("pause_reason") == "systemSleep"
                       and sleep_at < item.get("elapsed_s", -1) <= sleep_at + 15), None)
        if paused is None:
            continue
        paused_at = paused["elapsed_s"]
        wake_event = next((item for item in events if item.get("event") == "host_event" and item.get("kind") == "wake"
                           and paused_at < item.get("elapsed_s", -1) <= paused_at + 120), None)
        if wake_event is None:
            continue
        wake_at = wake_event["elapsed_s"]
        resumed = next((item for item in events if item.get("event") == "state_changed"
                        and item.get("from") == "paused" and item.get("to") == "running"
                        and wake_at < item.get("elapsed_s", -1) <= wake_at + 15), None)
        if resumed is not None:
            return True
    return False


def score(rows: list[dict], duration: float) -> dict:
    first = [row["bytes"] for row in rows if 0 <= row["t_s"] < WINDOW and row["eligible"]]
    last_start = duration - WINDOW
    last = [row["bytes"] for row in rows if last_start <= row["t_s"] < duration and row["eligible"]]
    check(len(first) >= 10, f"first 10 minute running window has {len(first)} settled samples; need 10")
    check(len(last) >= 10, f"last 10 minute running window has {len(last)} settled samples; need 10")
    begin, end = int(statistics.median(first)), int(statistics.median(last))
    delta = end - begin
    limit = max(LIMIT_ABSOLUTE, int(begin * LIMIT_RELATIVE))
    points = [(row["t_s"], row["bytes"]) for row in rows if 0 <= row["t_s"] < duration and row["eligible"]]
    slopes = [(b - a) / (y - x) * 3600 for index, (x, a) in enumerate(points)
              for y, b in points[index + 1:] if y > x]
    series = [[row["sample_start_s"], row["sample_end_s"], row["bytes"], row["state_code"], int(row["eligible"])] for row in rows]
    return {"first_10m": {"n": len(first), "median_bytes": begin}, "last_10m": {"n": len(last), "median_bytes": end},
            "delta_bytes": delta, "limit_bytes": limit, "passed": delta <= limit,
            "robust_slope_bytes_per_hour": int(statistics.median(slopes)) if slopes else None,
            "robust_slope_method": "Theil-Sen median pairwise slope over eligible running samples",
            "series_columns": ["score_start_s", "score_end_s", "phys_footprint_bytes", "machine_state_code", "eligible_running"],
            "series": series}


def parse_process_group_members(raw: str, pgid: int, self_pid: int) -> list[dict]:
    found = []
    for line in raw.splitlines():
        fields = line.split(None, 9)
        if len(fields) != 10:
            continue
        try:
            pid, group, uid, nice = map(int, fields[:4])
        except ValueError:
            continue
        if group == pgid and pid != self_pid:
            found.append({"pid": pid, "pgid": group, "uid": uid, "nice": nice,
                          "started": " ".join(fields[4:9]), "command": fields[9]})
    return found


def process_group_members(pgid: int) -> list[dict]:
    raw = command(["/bin/ps", "-axo", "pid=,pgid=,uid=,ni=,lstart=,comm="], timeout=5)
    return parse_process_group_members(raw, pgid, os.getpid())


def reported_path(path: Path) -> str:
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return "<external-path>"


def reported_invocation(args: argparse.Namespace, uid: int, nice: int) -> dict:
    return {"script": "tools/bench/desktop_app_soak.py",
            "provided_args": ["--drop-to-user", "<redacted>"] if args.drop_to_user else [],
            "effective_options": {"duration_minutes": args.duration_minutes,
                                  "bundle": reported_path(args.bundle),
                                  "configuration": args.configuration,
                                  "odctl": reported_path(args.odctl),
                                  "out_dir": reported_path(args.out_dir),
                                  "date": args.date},
            "runner_identity": {"uid": uid, "nice": nice}}


def cleanup_process_group(app: subprocess.Popen | None, pgid: int | None, stop_path: Path | None, work: Path,
                          preserve_work: list[bool]) -> list[dict]:
    if app is not None and app.poll() is None and stop_path is not None:
        stop_path.touch(exist_ok=True)
        try:
            app.wait(timeout=45)
        except subprocess.TimeoutExpired:
            pass
    members = process_group_members(pgid) if pgid is not None else []
    if members and pgid is not None:
        try:
            os.killpg(pgid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        if app is not None:
            try:
                app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process_group_members(pgid):
            time.sleep(0.1)
        members = process_group_members(pgid)
    if members and pgid is not None:
        try:
            os.killpg(pgid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        if app is not None:
            try:
                app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
        time.sleep(0.5)
        members = process_group_members(pgid)
    if members:
        preserve_work[0] = True
    return members


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--duration-minutes", type=float, default=60, help="scored phase after fixed 5 minute warm-up")
    parser.add_argument("--bundle", type=Path, default=DEFAULT_BUNDLE)
    parser.add_argument("--configuration", choices=("debug", "release"), default="release")
    parser.add_argument("--odctl", type=Path, default=DEFAULT_ODCTL)
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--date", default=datetime.date.today().isoformat())
    parser.add_argument("--drop-to-user", metavar="USER", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.duration_minutes < 20 and args.duration_minutes != 1:
        parser.error("scored soak needs 20 minutes for both 10 minute windows; use 1 minute for harness smoke")
    if args.drop_to_user:
        account = pwd.getpwnam(args.drop_to_user)
        if os.geteuid() == 0:
            drop_to_user(args.drop_to_user)
        check(os.geteuid() == account.pw_uid, "drop-to-user did not produce the requested UID")
    uid = os.geteuid()
    nice = os.getpriority(os.PRIO_PROCESS, 0)
    check(sys.platform == "darwin" and uid != 0 and nice == -5, f"requires macOS ordinary UID and NI -5; got UID={uid}, NI={nice}")
    args.out_dir.mkdir(parents=True, exist_ok=True)
    result_path = args.out_dir / f"s11-61-app-footprint-{args.date}.json"
    stderr_path = args.out_dir / f"s11-61-app-footprint-{args.date}.stderr.txt"
    trace_path = args.out_dir / f"s11-61-app-footprint-{args.date}.events.jsonl"
    failed_path = args.out_dir / f"s11-61-app-footprint-{args.date}-failed.json"
    check(not any(path.exists() for path in (result_path, stderr_path, trace_path, failed_path)),
          "output path already contains artifacts; choose a unique --date or --out-dir")
    work = Path(tempfile.mkdtemp(prefix="desktop-app-soak-"))
    preserve_work = [False]
    app: subprocess.Popen | None = None
    caffeinate: subprocess.Popen | None = None
    app_pgid: int | None = None
    stop_path: Path | None = None
    app_stderr = None
    event_log: Path | None = None
    failure: str | None = None
    group_orphans: list[dict] = []
    launch_evidence: dict | None = None
    metrics = {"application": [], "vmhost": []}
    events: list[dict] = []
    return_code = 1
    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGHUP, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    try:
        require_platform = sys.platform == "darwin"
        check(require_platform, "macOS only")
        executable = args.bundle / "Contents/MacOS/OpenDesktop"
        helper = args.bundle / "Contents/Helpers/od-vmhost"
        check(executable.is_file() and helper.is_file() and args.odctl.is_file(), "signed bundle or odctl is missing")
        account = pwd.getpwuid(uid)
        real_dirs = [Path(account.pw_dir) / "Library/Application Support/OpenDesktop", Path(account.pw_dir) / "Documents/Open Desktop"]
        real_dirs_before = [path.exists() for path in real_dirs]
        preflight = footprint_preflight(uid)
        fingerprint = bench.fingerprint(args.bundle, args.odctl, args.configuration)
        conditions_before = bench.conditions(Path(tempfile.gettempdir()))
        home = work / "home"
        home.mkdir()
        library = work / "library"
        env = dict(os.environ, HOME=str(home), CFFIXED_USER_HOME=str(home), ODCTL_VMHOST=str(helper))
        created = command([str(args.odctl), "create", "--name", "s11-61-app", "--profile", "display-test-pattern",
                           "--memory-mib", "256", "--library", str(library), "--json"], timeout=60, env=env)
        bundle = Path(json.loads(created)["path"])
        event_log = work / "app-events.jsonl"
        stop_path = event_log.with_suffix(event_log.suffix + ".stop")
        app_stderr = (work / "app.stderr").open("w", encoding="utf-8")
        started_at = datetime.datetime.now(datetime.timezone.utc).isoformat()
        app_argv = [str(executable), "--open", str(bundle), "--desktop-soak-test", str(event_log),
                    str(args.duration_minutes)]
        launch_evidence = {"argv": app_argv, "cwd": str(Path.cwd()),
                           "environment": {key: env[key] for key in ("HOME", "CFFIXED_USER_HOME", "ODCTL_VMHOST")},
                           "uid": uid, "nice": nice}
        app = subprocess.Popen(app_argv, env=env, stdout=subprocess.DEVNULL, stderr=app_stderr,
                               cwd=Path.cwd(),
                               text=True, start_new_session=True)
        launch_evidence["pid"] = app.pid
        app_pgid = app.pid
        app_generation = process_identity(app.pid, uid, nice)
        caffeinate = subprocess.Popen(["/usr/bin/caffeinate", "-i", "-w", str(app.pid)], env=env,
                                      stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        check(caffeinate.poll() is None, "caffeinate did not stay active for the app-owned soak")
        offset = 0
        app_ready_elapsed: float | None = None
        vmhost_generation: dict | None = None
        ready_at = time.monotonic()
        score_end = WARMUP + args.duration_minutes * 60
        total_end = score_end + STOP_GRACE
        next_sample: float | None = None
        sampling_done = False
        score_survival_check: dict | None = None
        while app.poll() is None:
            offset, new_events = read_events(event_log, offset)
            events.extend(new_events)
            ready_event = next((item for item in new_events if item.get("event") == "ready"), None)
            if ready_event is not None and app_ready_elapsed is None:
                app_ready_elapsed = float(ready_event["elapsed_s"])
                ready_at = time.monotonic()
                next_sample = ready_at
                vmhost_pid = ready_event.get("pid")
                check(isinstance(vmhost_pid, int) and vmhost_pid > 0, "ready event did not identify app-owned VMHost PID")
                vmhost_generation = process_identity(vmhost_pid, uid, nice)
            if app_ready_elapsed is None and time.monotonic() - ready_at > 120:
                raise Failure("app did not start a running machine with accepted frame and active key window within 120 seconds")
            if app_ready_elapsed is not None and next_sample is not None and not sampling_done and time.monotonic() >= next_sample:
                elapsed_start = time.monotonic() - ready_at
                if elapsed_start >= score_end:
                    app_at_score_end = process_identity(app.pid, uid, nice)
                    vmhost_at_score_end = process_identity(vmhost_pid, uid, nice)
                    check(app_at_score_end["started"] == app_generation["started"],
                          "application PID generation changed before score end")
                    check(vmhost_at_score_end["started"] == vmhost_generation["started"],
                          "permanent app-owned VMHost PID generation changed before score end")
                    score_survival_check = {"elapsed_s": elapsed_start,
                                            "application": app_at_score_end,
                                            "vmhost": vmhost_at_score_end}
                    sampling_done = True
                else:
                    app_elapsed_start = app_ready_elapsed + elapsed_start
                    app_sample = sample_process(app.pid, uid, nice, app_generation["started"])
                    vmhost_sample = sample_process(vmhost_pid, uid, nice, vmhost_generation["started"])
                    elapsed_end = time.monotonic() - ready_at
                    offset, fresh = read_events(event_log, offset)
                    events.extend(fresh)
                    app_elapsed_end = app_ready_elapsed + elapsed_end
                    state, _ = state_at(events, app_elapsed_end)
                    transition_during_sample = any(
                        (item.get("event") == "state_changed" or
                         (item.get("event") == "host_event" and item.get("kind") in STATE_AFFECTING_HOST_KINDS))
                        and app_elapsed_start < item.get("elapsed_s", -1) <= app_elapsed_end
                        for item in events)
                    settled = eligible_running_sample(events, app_elapsed_start, app_elapsed_end)
                    sample_mid = (elapsed_start + elapsed_end) / 2
                    row = {"t_s": sample_mid - WARMUP, "sample_start_s": elapsed_start - WARMUP,
                           "sample_end_s": elapsed_end - WARMUP, "bytes": app_sample["bytes"],
                           "state_code": STATE_CODES.get(state, 255), "eligible": settled,
                           "identity": app_generation, "transition_bracketed": transition_during_sample}
                    metrics["application"].append(row)
                    vmhost_row = dict(row, bytes=vmhost_sample["bytes"], identity=vmhost_generation)
                    metrics["vmhost"].append(vmhost_row)
                    print(f"sample {sample_mid:7.1f}s state={state} app={app_sample['bytes']} B vmhost={vmhost_sample['bytes']} B", flush=True)
                    next_sample += SAMPLE_INTERVAL
            if app.poll() is not None:
                break
            if app_ready_elapsed is not None and time.monotonic() - ready_at > total_end + 45:
                raise Failure("app did not finish STOP/reap within 45 seconds after the cleanup grace")
            time.sleep(0.1)
        if app.returncode != 0:
            raise Failure(f"OpenDesktop exited with status {app.returncode}")
        offset, final_events = read_events(event_log, offset)
        events.extend(final_events)
        app_stderr.close()
        app_stderr = None
        stderr_text = (work / "app.stderr").read_text(encoding="utf-8", errors="replace")
        notices_text = "\n".join(item.get("text", "") + " " + item.get("details", "") for item in events
                                   if item.get("event") == "machine_notice")
        check(not ERROR_RE.search(stderr_text),
              f"app stderr contains error/unrecognized output: {stderr_text[:500]}")
        check(not ERROR_RE.search(notices_text), f"app machine notice contains error/unrecognized text: {notices_text[:500]}")
        check(not any(item.get("event") == "failed" for item in events), "app soak event trace contains failure")
        check(any(item.get("event") == "stopped" and item.get("graceful") is True for item in events), "no clean STOP exit-0/reap event")
        group_orphans = process_group_members(app_pgid)
        check(not group_orphans, f"app process group still has live VMHost/helper processes: {group_orphans}")
        require_no_user_directories = all(existed or not path.exists() for path, existed in zip(real_dirs, real_dirs_before))
        duration = args.duration_minutes * 60
        check(metrics["application"] and metrics["vmhost"], "no process samples")
        check(app_ready_elapsed is not None, "cannot classify samples without the READY event timeline origin")
        for rows in metrics.values():
            classify_samples(rows, events, app_ready_elapsed)
        for process_name, rows in metrics.items():
            check(rows[0]["sample_start_s"] <= -WARMUP + SAMPLE_INTERVAL, f"{process_name} missing warm-up start samples")
            check(rows[-1]["sample_end_s"] >= duration - SAMPLE_INTERVAL - 2, f"{process_name} did not survive through score end")
            check(all(row["identity"]["pid"] == rows[0]["identity"]["pid"] for row in rows), f"{process_name} PID generation changed")
        scored = {name: score(rows, duration) for name, rows in metrics.items()} if duration >= 2 * WINDOW else {
            name: {"scored": False, "series_columns": ["score_start_s", "score_end_s", "phys_footprint_bytes", "machine_state_code", "eligible_running"],
                  "series": [[r["sample_start_s"], r["sample_end_s"], r["bytes"], r["state_code"], int(r["eligible"])] for r in rows],
                  "eligible_samples": sum(r["eligible"] for r in rows)} for name, rows in metrics.items()}
        stop_event = next(item for item in events if item.get("event") == "stopped")
        active_ready = next((item for item in events if item.get("event") == "ready"), {})
        score_end_app_elapsed = float(active_ready.get("elapsed_s", -1)) + WARMUP + duration
        survived_score = (score_survival_check is not None and
                          score_survival_check["elapsed_s"] >= WARMUP + duration and
                          score_survival_check["application"]["started"] == app_generation["started"] and
                          score_survival_check["vmhost"]["started"] == vmhost_generation["started"] and
                          stop_event.get("elapsed_s", -1) >= score_end_app_elapsed and
                          all(rows[-1]["sample_end_s"] >= duration - SAMPLE_INTERVAL - 2 for rows in metrics.values()) and
                          not any(item.get("event") == "state_changed" and item.get("to") == "stopped" and
                                  item.get("elapsed_s", -1) < score_end_app_elapsed for item in events))
        conditions_after = bench.conditions(work)
        required_kinds = {"sleep", "wake", "screens", "memory", "low-space"}
        kind_counts = {kind: sum(item.get("event") == "host_event" and item.get("kind") == kind for item in events)
                       for kind in sorted(required_kinds)}
        transitions = [{"from": item.get("from"), "to": item.get("to"), "pause_reason": item.get("pause_reason")}
                       for item in events if item.get("event") == "state_changed"]
        checks = [
            {"name": "app and permanent VMHost stayed alive through warm-up and full score", "passed": survived_score},
            {"name": "visible accepted-frame machine window", "passed": active_ready.get("window_visible") is True and active_ready.get("frame_count", 0) > 0},
            {"name": "NSApp active with selected machine key window", "passed": active_ready.get("app_is_active") is True and active_ready.get("key_window_is_machine") is True},
            {"name": "simulation covered sleep/wake/screens/memory/low-space", "passed": set(kind_counts) == required_kinds and all(kind_counts.values())},
            {"name": "simulated sleep paused with systemSleep and paired wake resumed running",
             "passed": has_sleep_wake_cycle(events)},
            {"name": "low-space pause restored and explicitly resumed", "passed": any(item.get("event") == "low_space_pause_observed" for item in events) and
             any(item.get("event") == "low_space_restored" for item in events) and any(item.get("event") == "low_space_resume_observed" for item in events)},
            {"name": "STOP returned exit 0 and VMHost reaped", "passed": stop_event.get("graceful") is True},
            {"name": "no app/VMHost/helper orphan in dedicated process group", "passed": not group_orphans},
            {"name": "no app error/unrecognized stderr or machine notice",
             "passed": not ERROR_RE.search(stderr_text) and not ERROR_RE.search(notices_text)},
            {"name": "no real user library directories created", "passed": require_no_user_directories},
            {"name": "all process samples have UID normal/Nice -5 and identity brackets", "passed": all(
                row["identity"]["uid"] == uid and row["identity"]["nice"] == -5 for rows in metrics.values() for row in rows)},
        ]
        if duration >= 2 * WINDOW:
            checks.extend([{"name": "application phys_footprint threshold", "passed": scored["application"]["passed"]},
                           {"name": "permanent app-owned VMHost phys_footprint threshold", "passed": scored["vmhost"]["passed"]}])
        preflight["app_pid"] = app_generation
        preflight["vmhost_pid"] = vmhost_generation
        result = {"task": "S11-61", "kind": "harness_smoke" if duration < 2 * WINDOW else "scored_soak",
                  "metric": "phys_footprint", "label": "test-only, no guest or disk", "configuration": args.configuration,
                  "command": reported_invocation(args, uid, nice),
                  "app_launch": launch_evidence,
                  "fingerprint": fingerprint, "footprint": preflight,
                  "conditions": {"before": conditions_before, "after": conditions_after},
                  "started_at": started_at, "warmup_s": WARMUP,
                  "scored_duration_s": duration, "stop_grace_s": STOP_GRACE, "sample_interval_s": SAMPLE_INTERVAL,
                  "threshold": "E - B <= max(8 MiB, 5% * B)", "process_metrics": scored,
                  "event_codes": {"event": EVENT_CODES, "state": STATE_CODES, "host_kind": KIND_CODES},
                  "events_summary": {"counts": {name: sum(item.get("event") == name for item in events) for name in EVENT_CODES},
                                     "host_event_counts": kind_counts, "state_transitions": transitions,
                                     "score_end_process_identity": score_survival_check,
                                     "active_ready": {key: active_ready.get(key) for key in
                                                      ("app_is_active", "key_window_is_machine", "window_visible", "window_is_key", "window_is_active", "frame_count", "state", "pid")},
                                     "low_space_evidence": [item.get("event") for item in events if "low_space" in item.get("event", "")]},
                  "pids": {"app": app_generation, "app_owned_vmhost": vmhost_generation},
                  "checks": checks, "passed": all(item["passed"] for item in checks),
                  "sidecars": {"events": trace_path.name, "app_stderr": stderr_path.name},
                  "notes": ["Scored windows require at least 10 settled running samples each; samples crossing transitions are excluded.",
                            "Theil-Sen slope and full 12-second phys_footprint sample series are retained.",
                            "No RSS fallback; parser requires exactly one positive phys_footprint byte field."]}
        for item in events:
            event_code = EVENT_CODES.get(item.get("event"), 0)
            item["event_code"] = event_code
        trace_path.write_text("\n".join(json.dumps(item, separators=(",", ":"), ensure_ascii=False) for item in events) + "\n", encoding="utf-8")
        stderr_path.write_text(stderr_text, encoding="utf-8")
        check(trace_path.stat().st_size <= 1024 * 1024, f"app event trace exceeds 1 MiB: {trace_path.stat().st_size}")
        result["passed"] = all(item["passed"] for item in checks)
        result_text = json.dumps(result, separators=(",", ":"), ensure_ascii=False) + "\n"
        check(len(result_text.encode("utf-8")) <= 100 * 1024, f"result JSON exceeds 100 KiB: {len(result_text.encode('utf-8'))}")
        result_path.write_text(result_text, encoding="utf-8")
        for item in checks:
            print(f"{'PASS' if item['passed'] else 'FAIL'} {item['name']}", flush=True)
        print(f"{result_path} ({result_path.stat().st_size} bytes); passed={result['passed']}", flush=True)
        return 0 if result["passed"] else 1
    except Terminated as error:
        failure = f"controlled termination: {error}"
        return_code = 128 + error.signum
        print(f"FAIL: {failure}", file=sys.stderr, flush=True)
    except Exception as error:
        failure = str(error)
        print(f"FAIL: {failure}", file=sys.stderr, flush=True)
        return_code = 1
    finally:
        if app_stderr is not None:
            app_stderr.close()
        if caffeinate is not None:
            caffeinate.terminate()
            try:
                caffeinate.wait(timeout=5)
            except subprocess.TimeoutExpired:
                caffeinate.kill()
                caffeinate.wait(timeout=5)
        group_orphans = cleanup_process_group(app, app_pgid, stop_path, work, preserve_work)
        if group_orphans:
            print(f"FAIL: process group still alive after cleanup: {group_orphans}; preserving {work}", file=sys.stderr, flush=True)
        if failure:
            if event_log is not None and event_log.exists() and not trace_path.exists():
                shutil.copyfile(event_log, trace_path)
            raw_stderr = work / "app.stderr"
            if raw_stderr.exists() and not stderr_path.exists():
                shutil.copyfile(raw_stderr, stderr_path)
            failed_path.write_text(json.dumps({"task": "S11-61", "passed": False, "failure": failure,
                                            "process_group_orphans": group_orphans, "sample_counts": {name: len(rows) for name, rows in metrics.items()},
                                            "app_launch": launch_evidence,
                                            "trace_sidecar": trace_path.name, "stderr_sidecar": stderr_path.name,
                                            "work_directory": str(work)}, indent=2) + "\n")
        if not preserve_work[0]:
            shutil.rmtree(work, ignore_errors=True)
    return return_code


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Run the signed-app S11-24 foreground clipboard polling CPU gate (test-only; no guest clipboard data).

Build the signed OpenDesktop.app and `apps/.build/debug/odctl` first. Launch under an ordinary user with effective NI -5, for example:
  sudo -n /usr/bin/nice -n -5 python3 tools/bench/clipboard_cpu_gate.py --drop-to-user senya
The runner verifies its own and both child processes' UID/NI, signed identities and executable hashes before accepting evidence.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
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
import desktop_app_soak as soak  # noqa: E402 (process lifecycle helpers)

DEFAULT_BUNDLE = ROOT / "target" / "app-bundle" / "OpenDesktop.app"
DEFAULT_ODCTL = ROOT / "apps" / ".build" / "debug" / "odctl"
DEFAULT_OUT = ROOT / "docs" / "reports" / "data" / "stage11"
HELPER_RELATIVE = Path("Contents/Helpers/od-vmhost")
EXECUTABLE_RELATIVE = Path("Contents/MacOS/OpenDesktop")
EXPECTED_INTERVALS = [(1, "baseline"), (1, "active"), (2, "active"),
                      (2, "baseline"), (3, "baseline"), (3, "active")]
PRIVATE_CLIPBOARD_KEYS = {"text", "clipboard_value", "clipboard_payload", "clipboard_contents", "clipboard_body"}
CPU_TIME_RE = re.compile(r"^(?:(\d+)-)?(?:(\d+):)?(\d+):(\d+(?:\.\d+)?)$")
MAX_JSON_BYTES = 1 << 20
MAX_BOUNDARY_LAG_SECONDS = 2.0


def parse_cputime(value: str) -> float:
    """Parse ps cputime in [[days-]hours:]minutes:seconds; keep raw value in evidence."""
    match = CPU_TIME_RE.fullmatch(value.strip())
    if not match:
        raise soak.Failure(f"unrecognized ps cputime field: {value!r}")
    days, hours, minutes = (int(part or 0) for part in match.groups()[:3])
    seconds = float(match.group(4))
    total_minutes = minutes + (hours or 0) * 60 + days * 24 * 60
    if seconds >= 60 or minutes >= 60 or (hours is not None and hours >= 24):
        raise soak.Failure(f"out-of-range ps cputime field: {value!r}")
    return total_minutes * 60 + seconds


def check_no_clipboard_text(events: list[dict]) -> None:
    def visit(value: object, path: str) -> None:
        if isinstance(value, dict):
            for key, child in value.items():
                folded = str(key).casefold()
                if folded in PRIVATE_CLIPBOARD_KEYS:
                    raise soak.Failure(f"private clipboard field present in event trace at {path}.{key}")
                visit(child, f"{path}.{key}")
        elif isinstance(value, list):
            for index, child in enumerate(value):
                visit(child, f"{path}[{index}]")
    visit(events, "events")


def validate_event_trace(events: list[dict]) -> dict:
    """Validate app-side completion and compute paired deltas from raw getrusage interval rows."""
    check_no_clipboard_text(events)
    failure_events = [item for item in events if item.get("event") in (
        "failed", "clipboard_cpu_gate_failed", "clipboard_cpu_gate_runner_stop_timeout")]
    if failure_events:
        raise soak.Failure(f"app trace contains failure event {failure_events[0].get('event')!r}: "
                           f"{failure_events[0].get('reason', 'generic failure')}")
    ready = [item for item in events if item.get("event") == "ready"]
    if len(ready) != 1 or ready[0].get("clipboard_poll_cpu_gate") is not True:
        raise soak.Failure("expected exactly one ready event for --clipboard-poll-cpu-gate mode")
    if ready[0].get("state") != "running" or ready[0].get("app_is_active") is not True \
            or ready[0].get("key_window_is_machine") is not True:
        raise soak.Failure("ready event did not establish a running active machine key window")

    intervals = [item for item in events if item.get("event") == "clipboard_cpu_interval_end"]
    order = [(row.get("pair"), row.get("condition")) for row in intervals]
    if order != EXPECTED_INTERVALS:
        raise soak.Failure(f"expected exactly six BAABBA interval rows, got {order!r}")
    starts = [item for item in events if item.get("event") == "clipboard_cpu_interval_start"]
    if [(row.get("pair"), row.get("condition")) for row in starts] != EXPECTED_INTERVALS:
        raise soak.Failure("expected exactly six matching interval start records in BAABBA order")
    for row in starts:
        if row.get("state") != "running" or row.get("app_is_active") is not True \
                or row.get("key_window_is_machine") is not True or row.get("window_is_key") is not True:
            raise soak.Failure(f"pair {row.get('pair')} {row.get('condition')} interval start lost foreground/key-window gate")
    for row in intervals:
        pair, condition = row["pair"], row["condition"]
        if row.get("valid") is not True or row.get("state") != "running":
            raise soak.Failure(f"pair {pair} {condition} interval is not valid/running")
        if row.get("app_is_active") is not True or row.get("key_window_is_machine") is not True \
                or row.get("window_is_key") is not True:
            raise soak.Failure(f"pair {pair} {condition} interval did not preserve foreground/key-window gate")
        if row.get("pasteboard_change_count_start") != row.get("pasteboard_change_count_end"):
            raise soak.Failure(f"pair {pair} {condition} interval changed NSPasteboard changeCount")
        if any(row.get(key) != 0 for key in ("text_read_attempts", "text_write_attempts", "clipboard_send_attempts")):
            raise soak.Failure(f"pair {pair} {condition} attempted clipboard text access or control send")
        if condition == "baseline":
            if row.get("synthetic_clipboard_capability") is not False or row.get("clipboard_timer_callbacks") != 0:
                raise soak.Failure(f"pair {pair} baseline unexpectedly enabled clipboard polling")
        else:
            ticks = row.get("clipboard_timer_callbacks")
            if row.get("synthetic_clipboard_capability") is not True or not isinstance(ticks, int) or not 56 <= ticks <= 64:
                raise soak.Failure(f"pair {pair} active interval lacks synthetic capability/expected timer firings")
        wall = row.get("wall_s")
        user = row.get("app_user_cpu_s")
        system = row.get("app_system_cpu_s")
        if not all(isinstance(value, (int, float)) for value in (wall, user, system)) \
                or not 29.9 <= wall <= 33.5 or user < 0 or system < 0:
            raise soak.Failure(f"pair {pair} {condition} has invalid getrusage/wall values")
        delta_percent = 100.0 * (user + system) / wall
        if abs(delta_percent - row.get("app_one_core_percent", -1000)) > 0.02:
            raise soak.Failure(f"pair {pair} {condition} CPU percent disagrees with raw CPU deltas")
        for stream in ("user", "system"):
            raw_delta = row.get(f"app_{stream}_cpu_s_end", 0) - row.get(f"app_{stream}_cpu_s_start", 0)
            logged_delta = row.get(f"app_{stream}_cpu_s", -1)
            if not isinstance(raw_delta, (int, float)) or abs(raw_delta - logged_delta) > 0.00001:
                raise soak.Failure(f"pair {pair} {condition} raw getrusage {stream} delta is inconsistent")

    complete = [item for item in events if item.get("event") == "clipboard_cpu_gate_complete"]
    if len(complete) != 1:
        raise soak.Failure("expected one clipboard_cpu_gate_complete event")
    gate = complete[0]
    if gate.get("valid") is not True or gate.get("intervals") != 6 or gate.get("pairs") != 3:
        raise soak.Failure("clipboard_cpu_gate_complete does not confirm six valid intervals and three pairs")
    if events.index(gate) < events.index(intervals[-1]):
        raise soak.Failure("clipboard_cpu_gate_complete precedes the last interval row")
    stopped = [item for item in events if item.get("event") == "stopped" and item.get("graceful") is True]
    if len(stopped) != 1:
        raise soak.Failure("expected exactly one graceful app-owned STOP/reap event")
    if events.index(stopped[0]) < events.index(gate):
        raise soak.Failure("graceful stop event precedes clipboard CPU gate completion")

    pairs = []
    for pair in range(1, 4):
        baseline = next(item for item in intervals if item["pair"] == pair and item["condition"] == "baseline")
        active = next(item for item in intervals if item["pair"] == pair and item["condition"] == "active")
        baseline_percent = float(baseline["app_one_core_percent"])
        active_percent = float(active["app_one_core_percent"])
        pairs.append({"pair": pair, "baseline_one_core_percent": baseline_percent,
                      "active_one_core_percent": active_percent,
                      "delta_one_core_percent_points": active_percent - baseline_percent})
    deltas = [row["delta_one_core_percent_points"] for row in pairs]
    return {"intervals": intervals, "pairs": pairs,
            "paired_delta_summary": {"unit": "one_core_percent_points", "raw": deltas,
                                     "median": statistics.median(deltas), "min": min(deltas), "max": max(deltas),
                                     "range": max(deltas) - min(deltas),
                                     "stdev_sample": statistics.stdev(deltas)}}


def command(argv: list[str], timeout: float = 30, env: dict[str, str] | None = None) -> str:
    try:
        done = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, env=env)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise soak.Failure(f"{argv!r}: {error}") from error
    if done.returncode != 0:
        raise soak.Failure(f"{argv!r}: exit {done.returncode}: {(done.stderr or done.stdout).strip()[:500]}")
    return done.stdout


def process_identity(pid: int, uid: int, nice: int, expected_executable: Path) -> dict:
    raw = command(["/bin/ps", "-o", "pid=,uid=,ni=,lstart=,command=", "-p", str(pid)], timeout=5).strip()
    fields = raw.split(None, 8)
    if len(fields) != 9:
        raise soak.Failure(f"incomplete process identity for PID {pid}: {raw!r}")
    found_pid, found_uid, found_nice = map(int, fields[:3])
    start = " ".join(fields[3:8])
    full_command = fields[8]
    expected = str(expected_executable.resolve())
    if found_pid != pid or found_uid != uid or found_nice != nice:
        raise soak.Failure(f"PID {pid} identity mismatch: pid={found_pid} UID={found_uid} NI={found_nice}")
    if not (full_command == expected or full_command.startswith(expected + " ")):
        raise soak.Failure(f"PID {pid} command does not start with expected executable: {full_command!r}")
    return {"pid": pid, "uid": found_uid, "nice": found_nice, "started": start,
            "executable": expected, "command": full_command}


def process_cputime(pid: int) -> dict:
    raw = command(["/bin/ps", "-o", "cputime=", "-p", str(pid)], timeout=5).strip()
    cumulative_seconds = parse_cputime(raw)
    seconds_field = raw.rsplit(":", 1)[-1]
    fraction = seconds_field.partition(".")[2]
    decimals = len(fraction) if fraction.isdigit() else 0
    return {"raw_cputime": raw, "cumulative_cpu_seconds": cumulative_seconds,
            "resolution_seconds": 10 ** -decimals if decimals else 1,
            "source": "/bin/ps -o cputime="}


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def parse_codesign_metadata(raw: str, path: str = "code object") -> dict:
    metadata = {}
    for line in raw.splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            if key in {"Identifier", "TeamIdentifier", "CDHash", "Authority", "Format", "Signature"}:
                metadata.setdefault(key, []).append(value.strip())
    for key in ("Identifier", "TeamIdentifier", "CDHash"):
        if not metadata.get(key):
            raise soak.Failure(f"codesign metadata for {path} lacks {key}")
    cdhash = metadata["CDHash"][0]
    if not re.fullmatch(r"[0-9a-fA-F]{40}", cdhash):
        raise soak.Failure(f"codesign metadata for {path} has malformed CDHash")
    team_identifier = metadata["TeamIdentifier"][0]
    signature_kind = metadata.get("Signature", [""])[0].casefold()
    if team_identifier == "not set":
        if signature_kind != "adhoc":
            raise soak.Failure(f"{path} has no TeamIdentifier and lacks explicit Signature=adhoc evidence")
        signing_class = "ad_hoc"
    else:
        if signature_kind == "adhoc":
            raise soak.Failure(f"{path} has contradictory ad-hoc signature and TeamIdentifier metadata")
        signing_class = "team_identified"
    result = {key: values[0] for key, values in metadata.items()}
    result["signing_class"] = signing_class
    result["trust_statement"] = ("ad-hoc code signature; no Developer ID or trusted team identity" if signing_class == "ad_hoc"
                                 else "team identifier present; Developer ID/notarization trust is not asserted")
    return result


def signature(path: Path, verify_deep: bool = False) -> dict:
    command(["/usr/bin/codesign", "--verify", "--strict", "--verbose=2",
             *( ["--deep"] if verify_deep else [] ), str(path)])
    try:
        details = subprocess.run(["/usr/bin/codesign", "-dv", "--verbose=4", str(path)],
                                 capture_output=True, text=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise soak.Failure(f"codesign detail query failed for {path}: {error}") from error
    if details.returncode != 0:
        raise soak.Failure(f"codesign detail query failed for {path}: {(details.stderr or details.stdout).strip()[:500]}")
    return parse_codesign_metadata(details.stdout + "\n" + details.stderr, str(path))


def capture_identity(pid: int, expected_executable: Path, uid: int, nice: int,
                     expected_start: str | None = None) -> dict:
    identity = process_identity(pid, uid, nice, expected_executable)
    if expected_start is not None and identity["started"] != expected_start:
        raise soak.Failure(f"PID {pid} start identity changed")
    identity["ps_cputime"] = process_cputime(pid)
    return identity


def boundary_sample(event: dict, ready_runner_monotonic: float, ready_app_elapsed: float,
                    app_pid: int, vmhost_pid: int, app_path: Path, helper_path: Path,
                    expected: dict, uid: int, nice: int) -> dict:
    sample_started = time.monotonic()
    app_identity = capture_identity(app_pid, app_path, uid, nice, expected["app"]["started"])
    helper_identity = capture_identity(vmhost_pid, helper_path, uid, nice, expected["vmhost"]["started"])
    sample_ended = time.monotonic()
    app_elapsed = event.get("elapsed_s")
    event_host_estimate = ready_runner_monotonic + max(0.0, float(app_elapsed) - ready_app_elapsed)
    return {"event": event["event"], "pair": event.get("pair"), "condition": event.get("condition"),
            "app_elapsed_s": app_elapsed, "runner_sample_start_monotonic_s": sample_started,
            "runner_observed_monotonic_s": sample_ended,
            "runner_observed_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
            "runner_sample_duration_s": sample_ended - sample_started,
            "runner_observation_lag_s": sample_ended - event_host_estimate,
            "app": app_identity, "vmhost": helper_identity}


def external_cpu_intervals(boundaries: list[dict], process: str) -> list[dict]:
    rows = []
    for index in range(0, len(boundaries), 2):
        start, end = boundaries[index:index + 2]
        if (start.get("event"), end.get("event")) != ("clipboard_cpu_interval_start", "clipboard_cpu_interval_end") \
                or (start.get("pair"), start.get("condition")) != (end.get("pair"), end.get("condition")):
            raise soak.Failure("external process CPU boundaries are not start/end pairs")
        for sample in (start, end):
            lag = sample.get("runner_observation_lag_s")
            if not isinstance(lag, (int, float)) or abs(lag) > MAX_BOUNDARY_LAG_SECONDS:
                raise soak.Failure(f"stale process CPU boundary observation: lag={lag!r}s")
        before = start[process]
        after = end[process]
        if before["started"] != after["started"]:
            raise soak.Failure(f"{process} process start identity changed inside an interval")
        first = before["ps_cputime"]["cumulative_cpu_seconds"]
        last = after["ps_cputime"]["cumulative_cpu_seconds"]
        elapsed = end["runner_observed_monotonic_s"] - start["runner_observed_monotonic_s"]
        event_start = start.get("app_elapsed_s")
        event_end = end.get("app_elapsed_s")
        if not isinstance(event_start, (int, float)) or not isinstance(event_end, (int, float)):
            raise soak.Failure("app interval boundary omitted elapsed time")
        event_elapsed = event_end - event_start
        if elapsed <= 0 or last < first:
            raise soak.Failure(f"invalid {process} cumulative CPU observation interval")
        if not 29.9 <= event_elapsed <= 33.5 or abs(elapsed - event_elapsed) > MAX_BOUNDARY_LAG_SECONDS:
            raise soak.Failure(f"{process} observed boundary span disagrees with app interval: "
                               f"runner={elapsed:.3f}s app={event_elapsed:.3f}s")
        rows.append({"pair": start["pair"], "condition": start["condition"],
                     "process_start_identity": before["started"],
                     "cumulative_cpu_start": before["ps_cputime"],
                     "cumulative_cpu_end": after["ps_cputime"],
                     "cumulative_cpu_delta_seconds": last - first,
                     "runner_observed_wall_seconds": elapsed,
                     "observation_resolution_seconds": max(before["ps_cputime"]["resolution_seconds"],
                                                             after["ps_cputime"]["resolution_seconds"]),
                     "one_core_percent_diagnostic": 100.0 * (last - first) / elapsed if elapsed > 0 else None})
    return rows


def require_clean_shutdown(orphans: list[dict], live_owned_generations: list[str]) -> dict:
    if orphans or live_owned_generations:
        raise soak.Failure(f"owned child processes remain after cleanup: group_orphans={orphans!r}, "
                           f"live_generations={live_owned_generations!r}")
    return {"process_group_orphans": 0, "live_owned_generations": [],
            "process_group": {"verified": True, "remaining_members": []}}


def install_cancellation_handlers() -> None:
    """Use the existing handler that ignores repeat signals and raises through finally cleanup."""
    signal.signal(signal.SIGTERM, soak.on_signal)
    signal.signal(signal.SIGHUP, soak.on_signal)
    signal.signal(signal.SIGINT, soak.on_signal)


def write_success_result(path: Path, result: dict, cleanup: dict) -> None:
    """A passing artifact is only writable after cleanup and PID-generation checks succeed."""
    process_group = cleanup.get("process_group", {})
    if cleanup.get("process_group_orphans") != 0 or cleanup.get("live_owned_generations") != [] \
            or process_group.get("verified") is not True or process_group.get("remaining_members") != []:
        raise soak.Failure("refusing success artifact without clean owned-process shutdown evidence")
    payload = dict(result)
    payload["cleanup"] = cleanup
    payload["passed"] = True
    encoded = json.dumps(payload, indent=2, ensure_ascii=False) + "\n"
    if len(encoded.encode()) > MAX_JSON_BYTES:
        raise soak.Failure("CPU gate evidence JSON exceeds 1 MiB")
    path.write_text(encoded, encoding="utf-8")


def same_process_generation_alive(pid: int, expected: dict) -> bool:
    try:
        done = subprocess.run(["/bin/ps", "-o", "pid=,lstart=,command=", "-p", str(pid)],
                              capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise soak.Failure(f"could not verify process cleanup for PID {pid}: {error}") from error
    raw = done.stdout.strip()
    if not raw:
        if done.returncode == 0 or (done.returncode == 1 and not done.stderr.strip()) \
                or "no such process" in done.stderr.casefold() or "no process" in done.stderr.casefold():
            return False
        raise soak.Failure(f"ps failed to verify cleanup for PID {pid}: {done.stderr.strip()[:300]}")
    fields = raw.split(None, 6)
    if len(fields) != 7:
        raise soak.Failure(f"incomplete post-cleanup process identity for PID {pid}: {raw!r}")
    start = " ".join(fields[1:6])
    command_text = fields[6]
    executable = expected["executable"]
    return start == expected["started"] and (command_text == executable or command_text.startswith(executable + " "))


def owned_generation_check(role: str, pid: int | None, generation: dict | None) -> dict | None:
    if pid is None or generation is None:
        return None
    row = {"role": role, "pid": pid, "started": generation["started"]}
    try:
        alive = same_process_generation_alive(pid, generation)
    except Exception as error:
        row.update(status="unverified", error=str(error))
    else:
        row["status"] = "alive" if alive else "gone"
    return row


def build_cleanup_outcome(app_returncode: int | None, process_group_id: int | None,
                          app_generation: dict | None, remaining_members: list[dict] | None,
                          owned_processes: list[dict], cleanup_errors: list[str], events: list[dict],
                          process_group_verified: bool = True) -> dict:
    live = [row["role"] for row in owned_processes if row["status"] == "alive"]
    unverified = [row["role"] for row in owned_processes if row["status"] == "unverified"]
    errors = list(cleanup_errors) + [row["error"] for row in owned_processes if row.get("error")]
    return {"app_returncode": app_returncode,
            "process_group": {"pgid": process_group_id,
                              "leader_started": app_generation.get("started") if app_generation else None,
                              "verified": process_group_verified,
                              "remaining_members": remaining_members},
            "owned_process_generations": owned_processes,
            "live_owned_generations": live,
            "unverified_owned_generations": unverified,
            "cleanup_errors": errors,
            "graceful_stop_event_seen": any(row.get("event") == "stopped" and row.get("graceful") is True
                                             for row in events)}


def append_cleanup_outcome(path: Path, outcome: dict, events: list[dict] | None = None) -> None:
    if not path.exists():
        return
    failed = json.loads(path.read_text(encoding="utf-8"))
    failed["cleanup_outcome"] = outcome
    if events is not None:
        check_no_clipboard_text(events)
        failed["events"] = events
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(failed, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    os.replace(temporary, path)


def write_events_sidecar(path: Path, events: list[dict]) -> None:
    check_no_clipboard_text(events)
    path.write_text("\n".join(json.dumps(row, ensure_ascii=False, separators=(",", ":"))
                              for row in events) + ("\n" if events else ""), encoding="utf-8")


def request_runner_stop_after_complete(event: dict, captured_boundaries: int, stop_path: Path) -> None:
    if event.get("event") != "clipboard_cpu_gate_complete":
        raise soak.Failure("runner stop requested before clipboard CPU gate completion")
    if event.get("valid") is not True or event.get("intervals") != 6 or event.get("pairs") != 3:
        raise soak.Failure("runner stop requested for an incomplete clipboard CPU gate")
    if captured_boundaries != 12:
        raise soak.Failure(f"runner stop requested before capturing all 12 process boundaries: {captured_boundaries}")
    try:
        stop_path.touch(exist_ok=False)
    except FileExistsError as error:
        raise soak.Failure("runner stop file already exists before clipboard CPU completion") from error


def finalize_cleanup_outcome(app: subprocess.Popen | None, app_pgid: int | None, stop_path: Path,
                             work: Path, preserve: list[bool], app_generation: dict | None,
                             vmhost_pid: int | None, vmhost_generation: dict | None,
                             events: list[dict]) -> dict:
    cleanup_errors = []
    remaining_members = None
    process_group_verified = False
    try:
        remaining_members = soak.cleanup_process_group(app, app_pgid, stop_path, work, preserve)
        process_group_verified = True
    except Exception as error:
        cleanup_errors.append(str(error))
    app_returncode = app.poll() if app is not None else None
    owned_processes = [row for row in (
        owned_generation_check("OpenDesktop", app.pid if app else None, app_generation),
        owned_generation_check("od-vmhost", vmhost_pid, vmhost_generation)) if row is not None]
    outcome = build_cleanup_outcome(app_returncode, app_pgid, app_generation, remaining_members,
                                    owned_processes, cleanup_errors, events, process_group_verified)
    outcome["process_group_orphans"] = len(remaining_members) if process_group_verified else None
    return outcome


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bundle", type=Path, default=DEFAULT_BUNDLE)
    parser.add_argument("--odctl", type=Path, default=DEFAULT_ODCTL)
    parser.add_argument("--configuration", choices=("debug", "release"), default="release")
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--date", default=datetime.date.today().isoformat())
    parser.add_argument("--drop-to-user", metavar="USER", help=argparse.SUPPRESS)
    args = parser.parse_args()
    args.bundle = args.bundle.resolve()
    args.odctl = args.odctl.resolve()
    if args.drop_to_user:
        account = pwd.getpwnam(args.drop_to_user)
        if os.geteuid() == 0:
            soak.drop_to_user(args.drop_to_user)
        if os.geteuid() != account.pw_uid:
            raise soak.Failure("drop-to-user did not produce the requested UID")
    uid = os.geteuid()
    nice = os.getpriority(os.PRIO_PROCESS, 0)
    if sys.platform != "darwin" or uid == 0 or nice != -5:
        raise soak.Failure(f"requires macOS ordinary UID and NI -5; got UID={uid}, NI={nice}")
    executable = args.bundle / EXECUTABLE_RELATIVE
    helper = args.bundle / HELPER_RELATIVE
    if not executable.is_file() or not helper.is_file() or not args.odctl.is_file():
        raise soak.Failure("signed app bundle, helper, or odctl is missing")

    args.out_dir.mkdir(parents=True, exist_ok=True)
    stem = f"s11-24-clipboard-cpu-{args.date}"
    result_path = args.out_dir / f"{stem}.json"
    failed_path = args.out_dir / f"{stem}-failed.json"
    events_path = args.out_dir / f"{stem}.events.jsonl"
    stderr_path = args.out_dir / f"{stem}.stderr.txt"
    if any(path.exists() for path in (result_path, failed_path, events_path, stderr_path)):
        raise soak.Failure("output artifact exists; choose a different --date or --out-dir")

    app_signature = signature(args.bundle, verify_deep=True)
    helper_signature = signature(helper)
    if app_signature["signing_class"] != helper_signature["signing_class"]:
        raise soak.Failure("signed app and od-vmhost helper have different signing classes")
    if app_signature["TeamIdentifier"] != helper_signature["TeamIdentifier"]:
        raise soak.Failure("signed app and od-vmhost helper have different TeamIdentifier values")
    signed_files = {"app_bundle": {"path": str(args.bundle), "codesign": app_signature},
                    "app_executable": {"path": str(executable), "sha256": file_sha256(executable),
                                        "codesign": signature(executable)},
                    "vmhost_helper": {"path": str(helper), "sha256": file_sha256(helper),
                                      "codesign": helper_signature}}
    if signed_files["app_executable"]["codesign"]["TeamIdentifier"] != app_signature["TeamIdentifier"]:
        raise soak.Failure("OpenDesktop executable signature does not match the containing app identity")

    work = Path(tempfile.mkdtemp(prefix="clipboard-cpu-gate-"))
    preserve = [False]
    app: subprocess.Popen | None = None
    caffeinate: subprocess.Popen | None = None
    app_stderr = None
    app_generation: dict | None = None
    app_pgid: int | None = None
    vmhost_generation: dict | None = None
    vmhost_pid: int | None = None
    cleanup_done = False
    cleanup_outcome: dict | None = None
    event_log = work / "app-events.jsonl"
    stop_path = event_log.with_suffix(event_log.suffix + ".stop")
    events: list[dict] = []
    boundaries: list[dict] = []
    failure: str | None = None

    def persist_failure(reason: str) -> None:
        nonlocal events, app_stderr
        if event_log.exists():
            try:
                _, current = soak.read_events(event_log, 0)
                events = current
                check_no_clipboard_text(events)
            except Exception:
                events = []
        failed = {"task": "S11-24 signed foreground clipboard polling CPU gate", "passed": False,
                  "failure": reason, "uid": uid, "nice": nice,
                  "signed_artifacts": signed_files, "boundary_process_samples": boundaries,
                  "events": events, "clipboard_text_logged": False}
        failed_path.write_text(json.dumps(failed, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        if events and not events_path.exists():
            write_events_sidecar(events_path, events)
        if app_stderr is not None:
            app_stderr.close()
            app_stderr = None
        if (work / "app.stderr").exists() and not stderr_path.exists():
            shutil.copyfile(work / "app.stderr", stderr_path)

    try:
        install_cancellation_handlers()
        machine_library = work / "library"
        home = work / "home"
        home.mkdir()
        env = dict(os.environ, HOME=str(home), CFFIXED_USER_HOME=str(home), ODCTL_VMHOST=str(helper))
        created = command([str(args.odctl), "create", "--name", "s11-24-clipboard-cpu", "--profile",
                           "display-test-pattern", "--memory-mib", "256", "--library", str(machine_library), "--json"],
                          timeout=90, env=env)
        machine_bundle = Path(json.loads(created)["path"])
        app_stderr = (work / "app.stderr").open("w", encoding="utf-8")
        launch = [str(executable), "--open", str(machine_bundle), "--desktop-soak-test", str(event_log),
                  "1", "--clipboard-poll-cpu-gate"]
        app = subprocess.Popen(launch, env=env, stdout=subprocess.DEVNULL, stderr=app_stderr,
                               cwd=ROOT, text=True, start_new_session=True)
        app_pgid = app.pid
        app_generation = process_identity(app.pid, uid, nice, executable)
        caffeinate = subprocess.Popen(["/usr/bin/caffeinate", "-di", "-w", str(app.pid)],
                                      stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        if caffeinate.poll() is not None:
            raise soak.Failure("caffeinate did not stay active for the foreground CPU gate")
        ready_runner_monotonic = None
        ready_app_elapsed = None
        offset = 0
        runner_stop_requested = False
        deadline = time.monotonic() + 420
        while app.poll() is None:
            offset, new_events = soak.read_events(event_log, offset)
            for event in new_events:
                events.append(event)
                if event.get("event") == "ready":
                    if ready_runner_monotonic is not None:
                        raise soak.Failure("duplicate ready event")
                    if event.get("pid") is None:
                        raise soak.Failure("ready event has no VMHost PID")
                    vmhost_pid = int(event["pid"])
                    ready_runner_monotonic = time.monotonic()
                    ready_app_elapsed = float(event["elapsed_s"])
                    vmhost_generation = process_identity(vmhost_pid, uid, nice, helper)
                    if not event.get("clipboard_poll_cpu_gate"):
                        raise soak.Failure("signed app did not enter clipboard CPU gate mode")
                if event.get("event") in ("clipboard_cpu_interval_start", "clipboard_cpu_interval_end"):
                    if ready_runner_monotonic is None or ready_app_elapsed is None or vmhost_pid is None:
                        raise soak.Failure("clipboard CPU boundary preceded VMHost ready")
                    if event.get("app_pid") != app.pid or event.get("vmhost_pid") != vmhost_pid:
                        raise soak.Failure("app/VMHost PID changed in interval boundary event")
                    expected = {"app": app_generation, "vmhost": vmhost_generation}
                    boundaries.append(boundary_sample(event, ready_runner_monotonic, ready_app_elapsed,
                                                      app.pid, vmhost_pid, executable, helper, expected, uid, nice))
                if event.get("event") == "clipboard_cpu_gate_complete":
                    if runner_stop_requested:
                        raise soak.Failure("duplicate clipboard CPU completion event")
                    request_runner_stop_after_complete(event, len(boundaries), stop_path)
                    runner_stop_requested = True
                if event.get("event") in (
                    "failed", "clipboard_cpu_gate_failed", "clipboard_cpu_gate_runner_stop_timeout"):
                    raise soak.Failure(f"app measurement failure: {event.get('reason', event.get('event'))}")
            if time.monotonic() >= deadline:
                raise soak.Failure("signed app did not finish the CPU gate within 420 seconds")
            time.sleep(0.1)
        offset, final_events = soak.read_events(event_log, offset)
        events.extend(final_events)
        app_stderr.close()
        app_stderr = None
        if app.returncode != 0:
            raise soak.Failure(f"OpenDesktop exited with status {app.returncode}")
        result = validate_event_trace(events)
        if len(boundaries) != 12:
            raise soak.Failure(f"expected process identities at 12 interval boundaries, got {len(boundaries)}")
        if vmhost_generation is None:
            raise soak.Failure("missing app-owned VMHost process identity")
        stderr_text = (work / "app.stderr").read_text(encoding="utf-8", errors="replace")
        if re.search(r"(?i)(\berror\b|\bfailed\b|protocol error|crash|ошиб|не удалось)", stderr_text):
            raise soak.Failure("app stderr contains error/failure output")
        if file_sha256(executable) != signed_files["app_executable"]["sha256"] \
                or file_sha256(helper) != signed_files["vmhost_helper"]["sha256"]:
            raise soak.Failure("signed app or helper executable changed during measurement")
        write_events_sidecar(events_path, events)
        stderr_path.write_text(stderr_text, encoding="utf-8")
        if caffeinate is not None:
            caffeinate.terminate()
            caffeinate.wait(timeout=5)
            caffeinate = None
        orphans = soak.cleanup_process_group(app, app.pid, stop_path, work, preserve)
        cleanup_done = True
        owned_processes = [row for row in (
            owned_generation_check("OpenDesktop", app.pid, app_generation),
            owned_generation_check("od-vmhost", vmhost_pid, vmhost_generation)) if row is not None]
        cleanup_outcome = build_cleanup_outcome(app.returncode, app_pgid, app_generation, orphans,
                                                owned_processes, [], events)
        require_clean_shutdown(orphans, cleanup_outcome["live_owned_generations"] +
                               cleanup_outcome["unverified_owned_generations"])
        cleanup_outcome["process_group_orphans"] = len(orphans)
        result["task"] = "S11-24 signed foreground clipboard polling CPU gate"
        result["execution"] = {"app": app_generation, "vmhost": vmhost_generation,
                                "uid": uid, "nice": nice,
                                "signed_artifacts": signed_files,
                                "cleanup": cleanup_outcome,
                                "boundary_process_samples": boundaries,
                                "application_ps_cpu_intervals": external_cpu_intervals(boundaries, "app"),
                                "vmhost_cpu_intervals": external_cpu_intervals(boundaries, "vmhost"),
                                "vmhost_cpu_note": "diagnostic only: cumulative ps cputime, raw value and observed resolution recorded per boundary/interval",
                                "started_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                                "clipboard_text_logged": False,
                                "profile": "display-test-pattern, injected host-only measurement capability; no guest clipboard delivery claim",
                                "macos_build": command(["/usr/bin/sw_vers", "-buildVersion"]).strip(),
                                "mac_model": command(["/usr/sbin/sysctl", "-n", "hw.model"]).strip(),
                                "macos_version": command(["/usr/bin/sw_vers", "-productVersion"]).strip(),
                                "python_version": sys.version.split()[0],
                                "declared_build_configuration": args.configuration,
                                "git_revision": command(["git", "rev-parse", "--short", "HEAD"]).strip(),
                                "git_tracked_changes": len(command(["git", "status", "--porcelain",
                                                                      "--untracked-files=no"]).splitlines()),
                                "git_untracked_entries": len([line for line in command(
                                    ["git", "status", "--porcelain"]).splitlines() if line.startswith("??")]),
                                "load_average_before": list(os.getloadavg())}
        result["sidecars"] = {"events": events_path.name, "stderr": stderr_path.name}
        write_success_result(result_path, result, cleanup_outcome)
        print(f"PASS: {result_path}", flush=True)
        return 0
    except soak.Terminated as error:
        failure = f"controlled termination: {error}"
        persist_failure(failure)
        return 128 + error.signum
    except Exception as error:
        failure = str(error)
        print(f"FAIL: {failure}", file=sys.stderr, flush=True)
        persist_failure(failure)
        return 1
    finally:
        if caffeinate is not None:
            caffeinate.terminate()
            try:
                caffeinate.wait(timeout=5)
            except subprocess.TimeoutExpired:
                caffeinate.kill()
                caffeinate.wait(timeout=5)
        if app_stderr is not None:
            app_stderr.close()
        if not cleanup_done:
            cleanup_outcome = finalize_cleanup_outcome(app, app_pgid, stop_path, work, preserve,
                                                       app_generation, vmhost_pid, vmhost_generation, events)
            if cleanup_outcome["process_group"]["remaining_members"]:
                print(f"FAIL: process group still alive after cleanup: "
                      f"{cleanup_outcome['process_group']['remaining_members']}", file=sys.stderr, flush=True)
            try:
                if event_log.exists():
                    _, final_events = soak.read_events(event_log, 0)
                    check_no_clipboard_text(final_events)
                    events = final_events
            except Exception as error:
                cleanup_outcome["cleanup_errors"].append(f"post-cleanup event read failed: {error}")
            try:
                if events_path.exists() or events:
                    write_events_sidecar(events_path, events)
            except Exception as error:
                cleanup_outcome["cleanup_errors"].append(f"event sidecar refresh failed: {error}")
            cleanup_outcome["graceful_stop_event_seen"] = any(
                row.get("event") == "stopped" and row.get("graceful") is True for row in events)
        if failed_path.exists() and cleanup_outcome is not None:
            try:
                append_cleanup_outcome(failed_path, cleanup_outcome, events)
            except Exception as error:
                print(f"FAIL: could not append cleanup outcome to failure artifact: {error}",
                      file=sys.stderr, flush=True)
        if not preserve[0]:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except soak.Failure as error:
        print(f"FAIL: {error}", file=sys.stderr)
        sys.exit(1)

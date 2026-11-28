#!/usr/bin/env python3
"""S10-15 test-only native AppKit window lifecycle smoke for the profile-4 viewer."""

from __future__ import annotations

import os
import re
import signal
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VIEWER = ROOT / "apps" / ".build" / "debug" / "open-desktop-display-viewer"
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
LOG = ROOT / "work" / "stage10" / "s10-15-2026-11-28" / "window_lifecycle.log"
TIMEOUT_SECONDS = 30


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def main(argv: list[str]) -> int:
    viewer = Path(argv[1]) if len(argv) > 1 else DEFAULT_VIEWER
    vmhost = Path(argv[2]) if len(argv) > 2 else DEFAULT_VMHOST
    check(viewer.is_file(), f"missing viewer binary: {viewer}")
    check(vmhost.is_file(), f"missing VMHost binary: {vmhost}")
    command = [str(viewer), "--vmhost", str(vmhost), "--profile", "pattern", "--screens", "2",
               "--window-lifecycle-smoke"]
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                               start_new_session=True)
    group = process.pid
    try:
        stdout, stderr = process.communicate(timeout=TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        os.killpg(group, signal.SIGKILL)
        stdout, stderr = process.communicate()
        LOG.parent.mkdir(parents=True, exist_ok=True)
        LOG.write_text(f"COMMAND {command!r}\nEXIT timeout\nSTDOUT\n{stdout}\nSTDERR\n{stderr}\n")
        raise Failure(f"viewer lifecycle timed out after {TIMEOUT_SECONDS}s; log: {LOG}")
    finally:
        leftover = True
        try:
            os.killpg(group, 0)
        except ProcessLookupError:
            leftover = False
        if leftover:
            os.killpg(group, signal.SIGKILL)
    LOG.parent.mkdir(parents=True, exist_ok=True)
    LOG.write_text(f"COMMAND {command!r}\nEXIT {process.returncode}\nSTDOUT\n{stdout}\nSTDERR\n{stderr}\n")
    text = stdout + stderr
    check(not leftover, f"viewer or VMHost remained in process group; log: {LOG}")
    check(process.returncode == 0, f"viewer exited {process.returncode}; log: {LOG}\n{stderr.strip()}")
    check("WINDOW_LIFECYCLE|ANNOUNCED|screens=0,1|screen1=true" in text,
          f"both ANNOUNCEs were not confirmed before windows; log: {LOG}")
    for screen in (0, 1):
        prefix = f"WINDOW_LIFECYCLE|CREATED_SHOWN|screen={screen}|id=org.opendesk.s10-15.window-lifecycle.screen{screen}|window_number="
        line = next((line for line in text.splitlines() if line.startswith(prefix)), "")
        check(line and "|visible=true|listed=true" in line, f"screen {screen} native window missing; log: {LOG}")
    showing = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|SHOWING|")), "")
    check(showing and "screen0_generation=1" in showing and "screen1_generation=1" in showing
          and "screen0_fnv64=a7e57409c99a3b25" in showing
          and "screen1_fnv64=9c1b4fa5897f2025" in showing,
          f"both windows did not receive their initial frames; log: {LOG}")
    check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=1|id=org.opendesk.s10-15.window-lifecycle.screen1|" in text,
          f"auxiliary NSWindow willClose was not observed; log: {LOG}")
    continued = next((line for line in text.splitlines()
                      if line.startswith("WINDOW_LIFECYCLE|AUX_DESTROYED_AND_READER_CONTINUED|")), "")
    close_ack = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|AUX_CLOSE_ACK|")), "")
    followup = next((line for line in text.splitlines()
                     if "fault-hook window-lifecycle: close trigger received_ns=" in line), "")
    times = {}
    for key, line in (("close", close_ack), ("host", followup), ("accept", continued)):
        if line:
            for field in ("close_event_ns", "trigger_send_started_ns", "received_ns", "published_ns", "accepted_ns"):
                match = re.search(rf"(?:^|[| ;]){field}=(\d+)", line)
                if match:
                    times[field] = int(match.group(1))
    check(continued and "|screen0_generation=2|" in continued
          and "|screen0_fnv64=bcb18a7dde24a325|" in continued
          and "|vmhost_alive=true|primary_visible=true|aux_listed=false|aux_released=true" in continued,
          f"reader/VMHost did not continue after auxiliary destruction; log: {LOG}")
    check(all(key in times for key in ("close_event_ns", "trigger_send_started_ns", "received_ns", "published_ns", "accepted_ns"))
          and times["close_event_ns"] <= times["trigger_send_started_ns"] < times["received_ns"]
          <= times["published_ns"] < times["accepted_ns"],
          f"follow-up frame was not causally published and accepted after auxiliary close: {times}; log: {LOG}")
    check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=0|id=org.opendesk.s10-15.window-lifecycle.screen0|" in text,
          f"primary NSWindow willClose was not observed; log: {LOG}")
    check("WINDOW_LIFECYCLE|LAST_WINDOW_TERMINATION_DECISION|return=true" in text,
          f"normal last-window termination callback did not approve termination; log: {LOG}")
    check("WINDOW_LIFECYCLE|PRIMARY_CLOSE_SETTLED|visible=false" in text,
          f"primary window did not become hidden after its close completed; log: {LOG}")
    teardown = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|TEARDOWN|")), "")
    check(teardown and "|reader_stopped=true|screen0_will_close=true|vmhost_exit=0|visible_closed_windows=0|" in teardown
          and "|display_wrappers_released=true|exit=0" in teardown,
          f"primary close did not stop the reader, hide closed windows, release wrappers, and reap VMHost; log: {LOG}")
    check("WINDOW_LIFECYCLE|FAIL|" not in text, f"window lifecycle assertion failed; log: {LOG}")
    print(f"AppKit two-screen window lifecycle PASS; log: {LOG.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main(sys.argv))
    except Failure as exc:
        print(f"window lifecycle smoke: {exc}", file=sys.stderr)
        raise SystemExit(1)

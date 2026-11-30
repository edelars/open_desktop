#!/usr/bin/env python3
"""S10-15 native AppKit lifecycle smoke for profile 4 and the guest-produced profile-16 path."""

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
LOG_DIR = ROOT / "work" / "stage10" / "s10-15-2026-11-28"
TIMEOUT_SECONDS = 30


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def main(argv: list[str]) -> int:
    viewer = Path(argv[1]) if len(argv) > 1 else DEFAULT_VIEWER
    vmhost = Path(argv[2]) if len(argv) > 2 else DEFAULT_VMHOST
    mode = argv[3] if len(argv) > 3 else "aux-first"
    check(mode in {"aux-first", "single", "primary-first", "probe"}, f"unknown lifecycle mode: {mode}")
    check(viewer.is_file(), f"missing viewer binary: {viewer}")
    check(vmhost.is_file(), f"missing VMHost binary: {vmhost}")
    profile = "probe" if mode == "probe" else "pattern"
    command = [str(viewer), "--vmhost", str(vmhost), "--profile", profile, "--window-lifecycle-smoke"]
    if mode != "single":
        command += ["--screens", "2"]
    if mode == "primary-first":
        command.append("--window-lifecycle-primary-first")
    log = LOG_DIR / f"window_lifecycle_{mode.replace('-', '_')}.log"
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                               start_new_session=True)
    group = process.pid
    try:
        stdout, stderr = process.communicate(timeout=TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        os.killpg(group, signal.SIGKILL)
        stdout, stderr = process.communicate()
        log.parent.mkdir(parents=True, exist_ok=True)
        log.write_text(f"COMMAND {command!r}\nMODE {mode}\nEXIT timeout\nSTDOUT\n{stdout}\nSTDERR\n{stderr}\n")
        raise Failure(f"viewer lifecycle timed out after {TIMEOUT_SECONDS}s; log: {log}")
    finally:
        leftover = True
        try:
            os.killpg(group, 0)
        except ProcessLookupError:
            leftover = False
        if leftover:
            os.killpg(group, signal.SIGKILL)
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text(f"COMMAND {command!r}\nMODE {mode}\nEXIT {process.returncode}\nSTDOUT\n{stdout}\nSTDERR\n{stderr}\n")
    text = stdout + stderr
    check(not leftover, f"viewer or VMHost remained in process group; log: {log}")
    check(process.returncode == 0, f"viewer exited {process.returncode}; log: {log}\n{stderr.strip()}")
    expected_screens = "0" if mode == "single" else "0,1"
    check(f"WINDOW_LIFECYCLE|ANNOUNCED|screens={expected_screens}" in text,
          f"expected ANNOUNCE set was not confirmed before windows; log: {log}")
    expected_window_screens = (0,) if mode == "single" else (0, 1)
    for screen in expected_window_screens:
        prefix = f"WINDOW_LIFECYCLE|CREATED_SHOWN|screen={screen}|id=org.opendesk.s10-15.window-lifecycle.screen{screen}|window_number="
        line = next((line for line in text.splitlines() if line.startswith(prefix)), "")
        check(line and "|visible=true|listed=true" in line, f"screen {screen} native window missing; log: {log}")
    if mode == "single":
        check("WINDOW_LIFECYCLE|SINGLE_SCREEN_ONLY|windows=1|visible_windows=1|screen0_generation=1|screen0_fnv64=a7e57409c99a3b25|screen1_windows=0" in text,
              f"single-screen window/frame oracle failed; log: {log}")
        check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=0|id=org.opendesk.s10-15.window-lifecycle.screen0|" in text,
              f"single-screen primary did not close natively; log: {log}")
    elif mode == "probe":
        check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=1|id=org.opendesk.s10-15.window-lifecycle.screen1|" in text,
              f"auxiliary native willClose was not observed: {log}")
        showing = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|SHOWING|")), "")
        check(showing and "screen0_generation=1" in showing and "screen1_generation=1" in showing
              and "screen0_fnv64=a7e57409c99a3b25" in showing
              and "screen1_fnv64=9c1b4fa5897f2025" in showing,
              f"guest-produced frames did not reach both native presenters: {log}")
        for screen, fingerprint in ((0, "a7e57409c99a3b25"), (1, "9c1b4fa5897f2025")):
            check(any(line.startswith(f"WINDOW_LIFECYCLE|READER_ACCEPTED|screen={screen}|generation=1|")
                      and f"fnv64={fingerprint}" in line for line in text.splitlines()),
                  f"reader did not accept guest-produced screen {screen} generation 1: {log}")
        auxiliary_closed = next((line for line in text.splitlines()
                                 if line.startswith("WINDOW_LIFECYCLE|PROBE_AUX_CLOSED_READER_LIVE|")), "")
        check(auxiliary_closed and "|aux_visible=false|" in auxiliary_closed
              and "|aux_wrapper_released=true|" in auxiliary_closed
              and "|primary_visible=true|vmhost_alive=true|reader_started=true" in auxiliary_closed,
              f"reader/VMHost did not survive auxiliary window teardown: {log}")
    else:
        showing = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|SHOWING|")), "")
        check(showing and "screen0_generation=1" in showing and "screen1_generation=1" in showing
              and "screen0_fnv64=a7e57409c99a3b25" in showing
              and "screen1_fnv64=9c1b4fa5897f2025" in showing,
              f"both windows did not receive their initial frames; log: {log}")
        if mode == "primary-first":
            check("WINDOW_LIFECYCLE|AUX_VISIBLE_BEFORE_PRIMARY_CLOSE|visible=true|listed=true" in text
                  and "WINDOW_LIFECYCLE|AUX_VISIBLE_AT_PRIMARY_CLOSE|visible=true" in text,
                  f"auxiliary was not visible while primary closed; log: {log}")
            check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=0|id=org.opendesk.s10-15.window-lifecycle.screen0|" in text,
                  f"primary NSWindow willClose was not observed; log: {log}")
            check("WINDOW_LIFECYCLE|PRIMARY_CLOSE_TERMINATE_OBSERVER|visible_auxiliary=true" in text,
                  f"normal primary-close observer did not terminate with auxiliary visible; log: {log}")
            check("WINDOW_LIFECYCLE|APPLICATION_SHOULD_TERMINATE|primary_will_close=true" in text
                  and "WINDOW_LIFECYCLE|APPLICATION_WILL_TERMINATE" in text,
                  f"AppKit did not invoke the native termination lifecycle; log: {log}")
            check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=1|" not in text,
                  f"auxiliary closed before primary teardown; log: {log}")
        else:
            check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=1|id=org.opendesk.s10-15.window-lifecycle.screen1|" in text,
                  f"auxiliary NSWindow willClose was not observed; log: {log}")
            continued = next((line for line in text.splitlines()
                              if line.startswith("WINDOW_LIFECYCLE|AUX_DESTROYED_AND_READER_CONTINUED|")), "")
            close_ack = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|AUX_CLOSE_ACK|")), "")
            followup = next((line for line in text.splitlines()
                             if "fault-hook window-lifecycle: close trigger received_ns=" in line), "")
            times = {}
            for line in (close_ack, followup, continued):
                if line:
                    for field in ("close_event_ns", "trigger_send_started_ns", "received_ns", "published_ns", "accepted_ns"):
                        match = re.search(rf"(?:^|[| ;]){field}=(\d+)", line)
                        if match:
                            times[field] = int(match.group(1))
            check(continued and "|screen0_generation=2|" in continued
                  and "|screen0_fnv64=bcb18a7dde24a325|" in continued
                  and "|vmhost_alive=true|primary_visible=true|" in continued
                  and "|aux_visible=false|" in continued
                  and "|aux_wrapper_released=true" in continued,
                  f"reader/VMHost did not continue after auxiliary destruction; log: {log}")
            check(all(key in times for key in ("close_event_ns", "trigger_send_started_ns", "received_ns", "published_ns", "accepted_ns"))
                  and times["close_event_ns"] <= times["trigger_send_started_ns"] < times["received_ns"]
                  <= times["published_ns"] < times["accepted_ns"],
                  f"follow-up frame was not causally published and accepted after auxiliary close: {times}; log: {log}")
            check("WINDOW_LIFECYCLE|LAST_WINDOW_TERMINATION_DECISION|return=true" in text,
                  f"normal last-window termination callback did not approve termination; log: {log}")
    check("WINDOW_LIFECYCLE|WILL_CLOSE|screen=0|id=org.opendesk.s10-15.window-lifecycle.screen0|" in text,
          f"primary NSWindow willClose was not observed; log: {log}")
    check("WINDOW_LIFECYCLE|PRIMARY_CLOSE_SETTLED|visible=false" in text,
          f"primary window did not become hidden after its close completed; log: {log}")
    teardown = next((line for line in text.splitlines() if line.startswith("WINDOW_LIFECYCLE|TEARDOWN|")), "")
    check(teardown and "|reader_stopped=true|screen0_will_close=true|vmhost_exit=0|visible_closed_windows=0|" in teardown
          and "|display_wrappers_released=true|exit=0" in teardown,
          f"primary close did not stop the reader, satisfy visibility checks, release wrappers, and reap VMHost; log: {log}")
    if mode == "primary-first":
        check("|aux_visible_at_primary_close=true|" in teardown,
              f"teardown did not preserve auxiliary-visible evidence; log: {log}")
    check("WINDOW_LIFECYCLE|FAIL|" not in text, f"window lifecycle assertion failed; log: {log}")
    print(f"AppKit {mode} window lifecycle PASS; log: {log.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main(sys.argv))
    except Failure as exc:
        print(f"window lifecycle smoke: {exc}", file=sys.stderr)
        raise SystemExit(1)

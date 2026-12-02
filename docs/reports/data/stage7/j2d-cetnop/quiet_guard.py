#!/usr/bin/env python3
"""S7-32 plan §13.4 quiet-host guard, using the timing.sh process checks."""
import re
import subprocess
import time
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
POLL_SECONDS = 30
MAX_WAIT_SECONDS = 4 * 60 * 60


def capture(argv: list[str]) -> str:
    return subprocess.check_output(argv, text=True, stderr=subprocess.STDOUT)


def blockers_for(load: float, runner: list[str], builds: list[str], busy: list[str]) -> list[str]:
    blockers = []
    if load >= 3:
        blockers.append(f"1-minute load {load:g} >= 3")
    if runner:
        blockers.append("active od-runner/od-bench: " + "; ".join(runner))
    if builds:
        blockers.append("active rustc/cargo: " + ", ".join(builds))
    if busy:
        blockers.append("other process above 20% CPU: " + "; ".join(busy))
    return blockers


def inspect_host() -> tuple[list[str], str, list[str]]:
    load_text = capture(["sysctl", "-n", "vm.loadavg"])
    values = re.findall(r"\d+(?:\.\d+)?", load_text)
    if len(values) < 3:
        raise RuntimeError(f"cannot parse 1-minute load average from sysctl: {load_text.strip()}")
    load = float(values[0])
    ps_names = capture(["ps", "-Ao", "pid=,comm="])
    runner = []
    for line in ps_names.splitlines():
        fields = line.strip().split(None, 1)
        if len(fields) != 2:
            continue
        name = fields[1].rsplit("/", 1)[-1]
        if "od-runner" in name or "od-bench" in name:
            runner.append(line.strip())

    builds = []
    for line in capture(["ps", "-Ao", "comm="]).splitlines():
        name = line.strip().rsplit("/", 1)[-1]
        if name in ("rustc", "cargo"):
            builds.append(name)

    busy = []
    for line in capture(["ps", "-Ao", "pcpu=,comm=", "-r"]).splitlines():
        fields = line.strip().split(None, 1)
        if len(fields) != 2:
            continue
        name = fields[1].rsplit("/", 1)[-1]
        try:
            pcpu = float(fields[0])
        except ValueError:
            continue
        if pcpu > 20:
            busy.append(f"{pcpu:g}% {name}")

    blockers = blockers_for(load, runner, builds, busy)
    return blockers, load_text.strip(), capture(["ps", "-Ao", "pid,pcpu,comm", "-r"])


def wait_for_quiet(label: str) -> None:
    started = time.monotonic()
    log_path = HERE / "timing" / "guard.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    while True:
        blockers, load, process_list = inspect_host()
        if not blockers:
            with log_path.open("a", encoding="utf-8") as log:
                log.write(f"{datetime.now().astimezone().isoformat()} {label} load {load}\n")
                log.write("\n".join(process_list.splitlines()[:6]) + "\n")
            print(f"QUIET_HOST_OK {label}: load {load}", flush=True)
            return
        elapsed = time.monotonic() - started
        message = f"quiet-host guard blocked {label}: {'; '.join(blockers)}"
        if elapsed >= MAX_WAIT_SECONDS:
            with log_path.open("a", encoding="utf-8") as log:
                log.write(f"{datetime.now().astimezone().isoformat()} STOP {message}\n")
            raise RuntimeError(message + "; timed out after 4 hours")
        with log_path.open("a", encoding="utf-8") as log:
            log.write(f"{datetime.now().astimezone().isoformat()} WAIT {message}\n")
        print(f"{message}; rechecking in {POLL_SECONDS}s", flush=True)
        time.sleep(POLL_SECONDS)


if __name__ == "__main__":
    import sys
    if len(sys.argv) == 2 and sys.argv[1] == "--self-test":
        assert blockers_for(2.9, [], [], []) == []
        assert len(blockers_for(3.0, ["od-runner"], ["cargo"], ["24% rustc"])) == 4
        print("QUIET_GUARD_MOCK_TEST_OK")
    else:
        wait_for_quiet("manual guard check")

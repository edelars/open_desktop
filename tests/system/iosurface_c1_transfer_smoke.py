#!/usr/bin/env python3
"""Private signed product app/helper IOSurface transfer and held-reference deaths."""
import argparse
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time


def wait_for(fn, timeout=12):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = fn()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError("timeout")


def launchctl(label):
    return subprocess.run(["/bin/launchctl", "print", f"gui/{os.getuid()}/{label}"],
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=6)


def gone(pid):
    try:
        os.kill(pid, 0)
        return False
    except ProcessLookupError:
        return True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("app", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    executable = args.app / "Contents/MacOS/OpenDesktop"
    records = []
    with tempfile.TemporaryDirectory(prefix="od-c1-", dir="/private/tmp") as temp:
        root = Path(temp)
        bundle = root / "dummy.odvm"
        bundle.mkdir()
        for mode in ("normal", "helper", "broker", "app"):
            path = root / (mode + ".log")
            with path.open("w+") as stream:
                argv = [str(executable), "--iosurface-relay-smoke-surface" + ("-hold" if mode != "normal" else ""), str(bundle)]
                p = subprocess.Popen(argv, stdout=stream, stderr=subprocess.STDOUT)
                label = None
                try:
                    if mode == "normal":
                        rc = p.wait(timeout=15)
                        data = path.read_text()
                        assert rc == 0 and "APP_IMPORTS=2 APP_DROPS=2 TEXTURES=0" in data and "RELEASE PASS HELPER_CREATED=1 HELPER_DROPPED=1 HELPER_RETURNED=1 HELPER_RETURNED_DROPPED=1 TEXTURES=0" in data and "EXIT0 REAP BOOTOUT PASS" in data, data
                    else:
                        def ready():
                            m = re.search(r"SURFACE HELD PID=(\d+) SERVICE=(dev\.opendesk\.s10-17\.\S+)", path.read_text())
                            return m.groups() if m else None
                        helper, label = wait_for(ready)
                        helper = int(helper)
                        if mode == "helper":
                            os.kill(helper, signal.SIGKILL)
                        elif mode == "broker":
                            details = launchctl(label).stdout
                            match = re.search(r"^\s*pid = (\d+)\s*$", details, re.MULTILINE)
                            assert match, details
                            os.kill(int(match.group(1)), signal.SIGKILL)
                        else:
                            os.kill(p.pid, signal.SIGKILL)
                        rc = p.wait(timeout=12)
                        wait_for(lambda: launchctl(label).returncode == 113)
                        wait_for(lambda: gone(helper))
                        data = path.read_text()
                        if mode != "app":
                            assert rc == 1 and "SURFACE APP_CLOSE IMPORTS=1 DROPS=1 TEXTURES=0" in data and "BOOTOUT REAP PASS" in data, data
                        else:
                            assert rc == -signal.SIGKILL
                        data += f"\nJOB_ABSENT HELPER_GONE mode={mode} exit={rc}\n"
                    records.append(f"MODE {mode} exit={rc}\n{data.strip()}")
                finally:
                    if p.poll() is None:
                        p.kill(); p.wait(timeout=3)
                    if label and launchctl(label).returncode == 0:
                        subprocess.run(["/bin/launchctl", "bootout", f"gui/{os.getuid()}/{label}"], timeout=5)
    args.output.write_text("\n".join(records) + "\nC1 PROCESS MATRIX PASS\n")
    print("C1 PROCESS MATRIX PASS")


if __name__ == "__main__":
    main()

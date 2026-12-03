#!/usr/bin/env python3
"""S10-17 opt-in XPC lifetime proof with a signed packaged OpenDesktop.app.

Run on a macOS GUI user session, outside a sandbox that blocks launchctl.
Only the test-owned app/helper/broker PIDs and labels are terminated.
"""
import argparse
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time

PREFIX = "dev.opendesk.s10-17."


def command(*args):
    return subprocess.run(args, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=6)


def wait_for(predicate, seconds=12):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError("timed out waiting for state")


def job(label):
    assert label.startswith(PREFIX)
    return command("/bin/launchctl", "print", f"gui/{os.getuid()}/{label}")


def child_of(pid):
    result = command("/usr/bin/pgrep", "-P", str(pid))
    pids = [int(line) for line in result.stdout.splitlines() if line.isdigit()]
    return pids[0] if len(pids) == 1 else None


def gone(pid):
    try:
        os.kill(pid, 0)
        return False
    except ProcessLookupError:
        return True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("app", type=Path, help="signed OpenDesktop.app from build_app_bundle.py")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    executable = args.app / "Contents/MacOS/OpenDesktop"
    assert executable.is_file(), "app executable missing"
    records = []
    processes = []
    labels = set()

    def add(line):
        print(line, flush=True)
        records.append(line)

    with tempfile.TemporaryDirectory(prefix="od-s1017-b2-", dir="/private/tmp") as root:
        root = Path(root)

        def launch(mode, name, extra=None):
            bundle = root / (name + ".odvm")
            bundle.mkdir()
            log = root / (name + ".log")
            stream = log.open("w+")
            argv = [str(executable), "--iosurface-relay-smoke" + ("-" + mode if mode else ""), str(bundle)]
            if extra:
                argv.append(extra)
            process = subprocess.Popen(argv, stdout=stream, stderr=subprocess.STDOUT)
            processes.append((process, stream, log))
            return process, log

        def text(log):
            return log.read_text(errors="replace")

        def start_hold(name):
            process, log = launch("hold", name)
            def ready():
                content = text(log)
                match = re.search(r"ACTIVE SERVICE (dev\.opendesk\.s10-17\.\S+)", content)
                return match.group(1) if match and "HOLD ACTIVE" in content else None
            label = wait_for(ready)
            labels.add(label)
            return process, log, label

        def ensure_closed(label):
            wait_for(lambda: job(label).returncode == 113)

        try:
            for mode in ("broker-timeout", "direct-timeout", "stale", "adversary", "interrupt"):
                process, log = launch(mode, mode)
                started = time.monotonic()
                rc = process.wait(timeout=30)
                elapsed = time.monotonic() - started
                content = text(log)
                expected = {"stale": "STALE ENDPOINT RESTART PASS", "adversary": "WRONG HELPER PID REJECTED",
                            "interrupt": "INTERRUPTION CLOSED AND REAPED", "broker-timeout": "broker-timeout CLOSED AND REAPED",
                            "direct-timeout": "direct-timeout CLOSED AND REAPED"}[mode]
                assert rc == 0 and expected in content, f"{mode} rc={rc}\n{content}"
                if mode in ("broker-timeout", "direct-timeout"):
                    marker = "BROKER GET TIMEOUT" if mode == "broker-timeout" else "DIRECT CHALLENGE TIMEOUT"
                    assert marker in content and elapsed >= 4.5, f"{mode}: phase/deadline absent ({elapsed:.2f}s)\n{content}"
                if mode == "stale":
                    assert "STALE OLD AUTHENTICATED PING PASS" in content and "STALE FORMERLY AUTHENTICATED ENDPOINT REJECTED" in content, content
                    before = re.search(r"PRE_CLOSE PID=(\d+) AUTHENTICATED_PING PASS", content)
                    after = re.search(r"POST_CLOSE PID=(\d+) OLD_PING REJECTED OLD_ENDPOINT AUTH REJECTED", content)
                    assert before and after and before.group(1) == after.group(1), content
                    assert "SAME_PID CLOSE BOOTOUT REAP PASS" in content, content
                add(f"MODE {mode} exit={rc} elapsed={elapsed:.2f}s\n{content.rstrip()}")

            app, log, label = start_hold("broker-death")
            output = job(label).stdout
            match = re.search(r"^\s*pid = (\d+)\s*$", output, re.MULTILINE)
            assert match, output
            broker_pid = int(match.group(1))
            started = time.monotonic()
            os.kill(broker_pid, signal.SIGKILL)
            rc = app.wait(timeout=6)
            elapsed = time.monotonic() - started
            ensure_closed(label)
            content = text(log)
            assert rc == 0 and elapsed < 6 and "BOOTOUT_AND_ABSENCE PASS" in content and "REAP PASS" in content, content
            add(f"BROKER_DEATH broker={broker_pid} app={app.pid} label={label} elapsed={elapsed:.2f}s exit={rc}\n{content.rstrip()}")

            app, log, label = start_hold("helper-death")
            helper = wait_for(lambda: child_of(app.pid))
            os.kill(helper, signal.SIGKILL)
            rc = app.wait(timeout=10)
            ensure_closed(label)
            content = text(log)
            assert rc == 1 and "signaled(9)" in content and "BOOTOUT_AND_ABSENCE PASS" in content, content
            add(f"HELPER_DEATH helper={helper} app={app.pid} label={label} exit={rc}\n{content.rstrip()}")

            app, log, label = start_hold("app-death")
            helper = wait_for(lambda: child_of(app.pid))
            os.kill(app.pid, signal.SIGKILL)
            rc = app.wait(timeout=5)
            ensure_closed(label)
            wait_for(lambda: gone(helper))
            assert rc == -signal.SIGKILL
            add(f"APP_DEATH app={app.pid} helper={helper} label={label} exit={rc} JOB_ABSENT HELPER_EXITED (OS adopts/reaps helper)")

            first, first_log, first_label = start_hold("cross-a")
            second, second_log = launch("cross", "cross-b", first_label)
            rc_b = second.wait(timeout=20)
            rc_a = first.wait(timeout=20)
            a, b = text(first_log), text(second_log)
            assert rc_a == rc_b == 0 and "CROSS-RUN GET REJECTED" in b, f"{a}\n{b}"
            ensure_closed(first_label)
            add(f"CONCURRENT cross-run rejected A={rc_a} B={rc_b}\n{a.rstrip()}\n{b.rstrip()}")
            add("B2 PROCESS MATRIX PASS")
        finally:
            for process, stream, log in processes:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)
                stream.close()
            for label in labels:
                if job(label).returncode == 0:
                    command("/bin/launchctl", "bootout", f"gui/{os.getuid()}/{label}")
            args.output.write_text("\n".join(records) + "\n")


if __name__ == "__main__":
    main()

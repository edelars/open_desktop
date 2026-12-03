#!/usr/bin/env python3
"""Signed product app/helper, same guest owner and bounded C2 CPU frame pool."""
import argparse
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time

EXPECTED = {
    (0, 2, 1): "5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279",
    (1, 3, 2): "c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27",
    (0, 4, 3): "ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1",
}


def wait_for(predicate, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = predicate()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError("timed out")


def job(label):
    assert label.startswith("dev.opendesk.s10-17.")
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
    parser.add_argument("image", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    executable = args.app / "Contents/MacOS/OpenDesktop"
    assert executable.is_file() and args.image.is_file()
    records = []
    with tempfile.TemporaryDirectory(prefix="od-c2-", dir="/private/tmp") as tmp:
        for mode in ("invalid-image", "during-guest", "normal", "helper", "broker", "app", "fresh"):
            path = Path(tmp) / (mode + ".log")
            with path.open("w+") as stream:
                hold = mode in ("helper", "broker", "app")
                image = Path(tmp) / "missing.odfw" if mode == "invalid-image" else args.image
                p = subprocess.Popen([str(executable), "--iosurface-relay-smoke-frame" + ("-hold" if hold else ""),
                                      str(image)], stdout=stream, stderr=subprocess.STDOUT)
                label = None
                started = time.monotonic()
                try:
                    if mode == "invalid-image":
                        rc = p.wait(timeout=15)
                        data = path.read_text()
                        match = re.search(r"C2 SERVICE (dev\.opendesk\.s10-17\.\S+) HELPER=(\d+)", data)
                        assert rc == 1 and match and "C2 OWNER ERROR" in data and "C2 FAIL:" in data, data
                        label, helper = match.group(1), int(match.group(2))
                        wait_for(lambda: job(label).returncode == 113, 8)
                        wait_for(lambda: gone(helper), 8)
                        data += f"\nJOB_ABSENT HELPER_GONE elapsed={time.monotonic() - started:.2f}s\n"
                    elif mode == "during-guest":
                        def started_guest():
                            text = path.read_text()
                            match = re.search(r"C2 SERVICE (dev\.opendesk\.s10-17\.\S+) HELPER=(\d+)", text)
                            return match.groups() if match and "waiting_for=READY chunks=8" in text else None
                        label, helper = wait_for(started_guest, 90)
                        helper = int(helper)
                        match = re.search(r"^\s*pid = (\d+)\s*$", job(label).stdout, re.MULTILINE)
                        assert match
                        os.kill(int(match.group(1)), signal.SIGKILL)
                        rc = p.wait(timeout=20)
                        wait_for(lambda: job(label).returncode == 113, 8)
                        wait_for(lambda: gone(helper), 8)
                        data = path.read_text()
                        assert rc == 1 and "C2 PRODUCER slot=" not in data and "cancelled after transport loss" in data, data
                        data += f"\nJOB_ABSENT HELPER_GONE mode={mode} exit={rc}\n"
                    elif hold:
                        def ready():
                            match = re.search(r"C2 HELD SERVICE=(dev\.opendesk\.s10-17\.\S+) HELPER=(\d+) PENDING=3", path.read_text())
                            return match.groups() if match else None
                        label, helper = wait_for(ready, 180)
                        helper = int(helper)
                        if mode == "helper":
                            os.kill(helper, signal.SIGKILL)
                        elif mode == "broker":
                            match = re.search(r"^\s*pid = (\d+)\s*$", job(label).stdout, re.MULTILINE)
                            assert match
                            os.kill(int(match.group(1)), signal.SIGKILL)
                        else:
                            os.kill(p.pid, signal.SIGKILL)
                        rc = p.wait(timeout=20)
                        wait_for(lambda: job(label).returncode == 113, 8)
                        wait_for(lambda: gone(helper), 15)
                        data = path.read_text()
                        if mode != "app":
                            assert rc == 1 and "C2 HELD CLEANUP REAP BOOTOUT PASS" in data, data
                        else:
                            assert rc == -signal.SIGKILL
                        data += f"\nJOB_ABSENT HELPER_GONE mode={mode} exit={rc}\n"
                    else:
                        rc = p.wait(timeout=180)
                        data = path.read_text()
                        assert rc == 0, data
                        identities = []
                        for role in ("PRODUCER", "CONSUMER"):
                            found = re.findall(rf"C2 {role} slot=(\d+) generation=(\d+) lease=(\d+) sha256=([0-9a-f]{{64}}) surface=(\d+) token=([0-9a-f]{{160}})", data)
                            actual = {(int(s), int(g), int(l)): digest for s, g, l, digest, _, _ in found}
                            assert len(found) == 3 and actual == EXPECTED, (role, found)
                            observed = {}
                            for slot, generation, lease, digest, surface, encoded in found:
                                raw = bytes.fromhex(encoded)
                                assert raw[:8] == b"ODIS\x00\x01\x02\x00" and int.from_bytes(raw[48:56], "big") == 1
                                assert int.from_bytes(raw[56:60], "big") == 0
                                assert (int.from_bytes(raw[60:64], "big"), int.from_bytes(raw[64:72], "big"), int.from_bytes(raw[72:80], "big")) == (int(slot), int(generation), int(lease))
                                observed[(int(slot), int(generation), int(lease))] = (encoded, int(surface), digest)
                            assert len({value[0][16:112] for value in observed.values()}) == 1
                            assert observed[(0, 2, 1)][1] == observed[(0, 4, 3)][1] != observed[(1, 3, 2)][1]
                            identities.append(observed)
                        assert identities[0] == identities[1], identities
                        creator = re.search(r"C2 PRODUCER CREATES=2 SLOT0=(\d+) SLOT1=(\d+)", data)
                        importer = re.search(r"C2 CONSUMER IMPORTS=2 SLOT0=(\d+) SLOT1=(\d+)", data)
                        assert creator and importer and creator.groups() == importer.groups()
                        assert (int(creator.group(1)), int(creator.group(2))) == (identities[0][(0, 2, 1)][1], identities[0][(1, 3, 2)][1])
                        for marker in ("C2 BOTH_HELD NO_READ=2", "C2 REUSED_SLOT=0 GENERATION=4 READS=3",
                                       "C2 OWNER COMPLETE RELEASES=3 CLOSE PASS", "C2 CONSUMER DROPS=2 RELEASES=3 TEXTURES=0",
                                       "C2 PRODUCER DROPS=2 TEXTURES=0", "EXIT0 REAP BOOTOUT PASS"):
                            assert marker in data, (marker, data)
                        match = re.search(r"C2 SERVICE (dev\.opendesk\.s10-17\.\S+)", data)
                        assert match and job(match.group(1)).returncode == 113
                    records.append(f"MODE {mode} exit={rc}\n{data.strip()}")
                finally:
                    if p.poll() is None:
                        p.kill(); p.wait(timeout=3)
                    if label and job(label).returncode == 0:
                        subprocess.run(["/bin/launchctl", "bootout", f"gui/{os.getuid()}/{label}"], timeout=5)
    args.output.write_text("\n".join(records) + "\nC2 PROCESS MATRIX PASS\n")
    print("C2 PROCESS MATRIX PASS")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Input channel smoke: `od-runner boot-firmware --xhci --input-fd N` (EXECUTOR_CHANNELS_V1 section 2).

Python plays VMHost: it writes the `ODEI` header and 64-byte `od_input_event_v1` records into a
pipe and passes the read end to the runner as an inherited descriptor. The guest is the
interactive mode of the `install-fixture` UEFI application (no answer file on the media): it reads
ConIn through the firmware's USB keyboard driver, prints `OD8 key <scan> <char>` per key to COM1
and, on Enter, runs the fixture installation (the installed system is the `echo` application).
The board is the production topology of `windows-install`: `--guest windows --vcpus 2
--nvme-pci --xhci`, three disks, interleaved and parallel.

Asserts: exact text with Shift and CapsLock; `FOCUS_LOST` in the middle of a held Shift; 1000
records in order without a loss; records sent before the guest's USB driver runs are dropped
(counted); the channel survives a guest reset (`--reset-restarts`) and the adapter rebinds; EOF
releases once, does not stop the guest, and is reported; a bad or truncated header is refused
with code 3 before the guest starts; counters in the report.

    CARGO_TARGET_DIR=... python3 tests/system/runner_input_pipe_smoke.py [--scratch <new dir>]
        [--only interleaved|parallel]
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import re
import secrets
import signal
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from firmware_esp_boot_smoke import DISK, ROOT, require
from install_fixture_route_smoke import FIXTURE_ISO, build, run, tool_fields

HEADER = b"ODEI" + struct.pack("<HHII", 1, 64, 0, 0)
KIND_KEY, KIND_FOCUS_LOST = 1, 4
LSHIFT, CAPS, ENTER, ESC, SPACE = 0xE1, 0x39, 0x28, 0x29, 0x2C
KEY_LINE = re.compile(rb"^OD8 key ([0-9a-f]{4}) ([0-9a-f]{4})$")
READY = "OD8 interactive ready"


def record(kind: int, usage: int = 0, value: int = 0) -> bytes:
    page = 7 if kind == KIND_KEY else 0
    return struct.pack("<IIIIQHHIHHii20x", 0x00010000, 64, kind, 0, 0, page, usage, value, 0, 0, 0, 0)


assert len(record(KIND_KEY, 4, 1)) == 64


def key(usage: int, down: bool) -> bytes:
    return record(KIND_KEY, usage, int(down))


def tap(usage: int) -> list[bytes]:
    return [key(usage, True), key(usage, False)]


def letter(char: str) -> int:
    return 0x04 + ord(char) - ord("a")


def text(chars: str) -> list[bytes]:
    return [r for char in chars for r in tap(SPACE if char == " " else letter(char))]


def key_lines(com1: bytes) -> list[tuple[int, int]]:
    found = []
    for line in com1.split(b"\n"):
        match = KEY_LINE.match(line.rstrip(b"\r"))
        if match:
            found.append((int(match.group(1), 16), int(match.group(2), 16)))
    return found


def typed(com1: bytes) -> str:
    """The characters of the keys the application read (keys with no character are marked)."""
    return "".join(chr(char) if char else f"<{scan:02x}>" for scan, char in key_lines(com1))


def prepare(scratch: Path, tool: Path, app_dir: Path):
    iso = scratch / "interactive.iso"
    run([sys.executable, FIXTURE_ISO, "--installer", app_dir / "install-fixture.efi",
         "--system-app", app_dir / "echo.efi", "--out", iso])
    media = scratch / "media.raw"
    require(tool_fields(tool, "import-install-media", iso, media)["published"] == "true", "import")
    nonce = secrets.token_hex(16)
    manifest = scratch / "payload.json"
    manifest.write_text(json.dumps({"version": 1, "spare_mib": 4, "files": []}))
    payload = scratch / "payload.raw"
    require(tool_fields(tool, "make-data-disk", manifest, payload, "--nonce", nonce)["volume_label"] == "OD8PAYLOAD", "payload")
    expected = scratch / "expected-system.raw"
    run([sys.executable, DISK, "--esp-fat32", "--bootx64", app_dir / "echo.efi", "--out", expected])
    return media, payload, expected.stat().st_size, nonce


class Session:
    """One runner process with an input pipe (or, for the refusal tests, another descriptor)."""

    def __init__(self, env, name: str, extra: list[str] = (), header: bytes | None = HEADER, close_header_writer=False,
                 frame=None, input_file=None, phase_log=False):
        self.env, self.name = env, name
        scratch = env["scratch"]
        target = scratch / f"{name}.target"
        with target.open("wb") as file:
            file.truncate(env["target_size"])
        self.com1 = scratch / f"{name}.com1"
        self.live = scratch / f"{name}.live"
        self.phase = scratch / f"{name}.phase"
        self.writer = None
        if input_file is not None:
            reader = input_file
        else:
            reader, self.writer = os.pipe()
            fcntl.fcntl(self.writer, fcntl.F_SETFL, fcntl.fcntl(self.writer, fcntl.F_GETFL) | os.O_NONBLOCK)
            if header:
                os.write(self.writer, header)
            if close_header_writer:
                os.close(self.writer)
                self.writer = None
        # What VMHost passes: both stop options, the live COM1 journal, the input pipe.
        args = [env["runner"], "boot-firmware", "--image", env["rom"], "--com1-out", self.com1,
                "--com1-live", self.live, "--budget", "unlimited", "--stop-on-sigterm", "--stop-on-parent-exit",
                "--cpu-loop", "unified", "--guest", "windows",
                "--vcpus", "2", "--ram-mib", "4096", "--nvme-pci", "--xhci", "--input-fd", str(reader),
                "--disk", f"{env['media']},ro", "--disk", target,
                "--disk", env["payload"], *env["mode"], *extra]
        if phase_log:
            args += ["--phase-log", self.phase]
        fds = [reader]
        if frame is not None:
            args += ["--frame-shm-fd", str(frame.fd)]
            fds.append(frame.fd)
        self.process = subprocess.Popen([str(a) for a in args], pass_fds=tuple(fds), stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, cwd=ROOT, text=True)
        if input_file is None:
            os.close(reader)

    def ready_count(self) -> int:
        """How many times the guest said it is ready for keys (the live COM1 file, both loops)."""
        return self.live.read_bytes().count(READY.encode()) if self.live.exists() else 0

    def wait_ready(self, count: int = 1, timeout: float = 180.0):
        deadline = time.monotonic() + timeout
        while self.ready_count() < count:
            require(self.process.poll() is None, f"{self.name}: the runner ended before the guest was ready")
            require(time.monotonic() < deadline, f"{self.name}: the guest never became ready")
            time.sleep(0.01)

    def send(self, records: list[bytes]):
        """One `write(2)` per record, as VMHost does: all 64 bytes or EAGAIN (then the same record again)."""
        for item in records:
            while True:
                try:
                    written = os.write(self.writer, item)
                except BlockingIOError:
                    require(self.process.poll() is None, f"{self.name}: the runner died")
                    time.sleep(0.002)
                    continue
                require(written == 64, f"{self.name}: partial record write ({written} bytes)")
                break

    def send_split(self, records: list[bytes], piece: int = 13, pause: float = 0.025):
        """Every record in pieces of `piece` bytes with `pause` between them (longer than the runner's
        10 ms poll): the runner reads a record that is not whole and keeps its start."""
        for item in records:
            for start in range(0, 64, piece):
                chunk = item[start : start + piece]
                while True:
                    try:
                        written = os.write(self.writer, chunk)
                    except BlockingIOError:
                        time.sleep(0.002)
                        continue
                    except BrokenPipeError:
                        return  # the guest ended on Enter and the runner closed the pipe
                    require(written == len(chunk), "partial write of a piece")
                    break
                time.sleep(pause)

    def close_input(self):
        if self.writer is not None:
            os.close(self.writer)
            self.writer = None

    def finish(self, sigterm: bool = False, timeout: float = 300.0):
        if sigterm:
            self.process.send_signal(signal.SIGTERM)
        try:
            stdout, stderr = self.process.communicate(timeout=timeout)
        finally:
            self.close_input()
        report = json.loads(stdout) if stdout.strip() else {}
        return report, self.process.returncode, stderr, (self.com1.read_bytes() if self.com1.exists() else b"")


def check_text(env, label):
    session = Session(env, f"{label}-text")
    # Records sent before the guest's USB driver runs are dropped, not queued.
    session.send(text("zzz"))
    session.wait_ready()
    session.send(text("hello") + tap(SPACE) + [key(LSHIFT, True)] + tap(letter("w")) + [key(LSHIFT, False)]
                 + tap(0x1E) + tap(CAPS) + tap(letter("a")) + tap(CAPS) + tap(letter("a")) + tap(ENTER))
    report, code, stderr, com1 = session.finish()
    require(code == 0 and report.get("stop_reason") == "Shutdown", f"{label}-text: exit {code}: {stderr[-400:]} {report}")
    require(typed(com1) == "hello W1Aa\r", f"{label}-text: typed {typed(com1)!r}")
    counters = report["input"]
    # The three presses of "zzz" were dropped; the three releases are never dropped (a release the
    # guest may need must reach it), so they were accepted.
    require(counters["dropped_not_ready"] == 3 and counters["invalid"] == 0 and counters["eof"] is False,
            f"{label}-text: counters {counters}")
    require(counters["records_read"] == counters["accepted"] + 3, f"{label}-text: counters {counters}")
    print(f"{label}: exact text with Shift and CapsLock: {typed(com1)!r}; counters {counters}", flush=True)


def check_focus_lost(env, label):
    session = Session(env, f"{label}-focus")
    session.wait_ready()
    session.send([key(LSHIFT, True)] + tap(letter("a")) + [record(KIND_FOCUS_LOST)] + tap(letter("a")) + tap(ENTER))
    report, code, stderr, com1 = session.finish()
    require(code == 0, f"{label}-focus: exit {code}: {stderr[-400:]}")
    # Shift held: 'A'. After FOCUS_LOST the Shift is released although its key-up never came: 'a'.
    require(typed(com1) == "Aa\r", f"{label}-focus: typed {typed(com1)!r}")
    print(f"{label}: FOCUS_LOST in the middle of a held Shift released it: {typed(com1)!r}", flush=True)


def check_thousand(env, label):
    session = Session(env, f"{label}-1000")
    session.wait_ready()
    chars = "abcdefghij"
    sequence = "".join(chars[index % len(chars)] for index in range(498))
    records = [r for char in sequence for r in tap(letter(char))] + tap(ENTER)
    require(len(records) == 998, "the sequence must be 998 records")
    records += tap(SPACE)  # 1000 records: the last two come after Enter and are never read by the application
    started = time.monotonic()
    session.send(records)
    report, code, stderr, com1 = session.finish()
    require(code == 0, f"{label}-1000: exit {code}: {stderr[-400:]}")
    counters = report["input"]
    got = typed(com1)
    require(got == sequence + "\r", f"{label}-1000: lost or reordered keys: got {len(got)} of {len(sequence) + 1}, "
            f"first difference at {next((i for i, (a, b) in enumerate(zip(got, sequence + chr(13))) if a != b), None)}; {counters}")
    require(counters["invalid"] == 0 and counters["dropped"] == 0 and counters["stale"] == 0, f"{label}-1000: {counters}")
    print(f"{label}: 1000 records, {len(sequence)} keys in order in {time.monotonic() - started:.1f} s; counters {counters}", flush=True)


def check_reset(env, label):
    """Two guest resets in a row with input between them: every board gets its own keys."""
    session = Session(env, f"{label}-reset", ["--reset-restarts", "3"])
    session.wait_ready(1)
    session.send(text("ab") + tap(ESC))
    session.wait_ready(2)
    session.send(text("cd") + tap(ESC))
    session.wait_ready(3)
    session.send(text("ef") + tap(ENTER))
    report, code, stderr, com1 = session.finish()
    require(code == 0 and report.get("stop_reason") == "Shutdown", f"{label}-reset: exit {code}: {stderr[-400:]} {report}")
    counters = report["input"]
    require(report["reset_restarts"] == 2 and counters["boards"] == 3, f"{label}-reset: {report.get('reset_restarts')} {counters}")
    require(typed(com1) == "ab<17>cd<17>ef\r", f"{label}-reset: typed {typed(com1)!r}")
    print(f"{label}: input survived two guest resets in a row ({counters['boards']} boards): {typed(com1)!r}; counters {counters}", flush=True)


def check_eof(env, label):
    session = Session(env, f"{label}-eof")
    session.wait_ready()
    session.send([key(LSHIFT, True)])
    session.close_input()
    # "Does not stop" can only be seen by waiting: the guest must still run a second after the end
    # (the final report then shows that the guest took the release).
    time.sleep(1.0)
    require(session.process.poll() is None, f"{label}-eof: EOF stopped the guest")
    report, code, stderr, com1 = session.finish(sigterm=True)
    require(code == 0 and report.get("host_stop") is True, f"{label}-eof: exit {code}: {stderr[-300:]} {report}")
    counters = report["input"]
    require(counters["eof"] is True and counters["focus_lost_synthesized"] == 1 and counters["accepted"] == 1,
            f"{label}-eof: counters {counters}")
    require(counters["hid_queued_reports"] == 0 and counters["pending"] == 0,
            f"{label}-eof: the guest did not take the release: {counters}")
    print(f"{label}: EOF released the held Shift once, the guest took the release and kept running; counters {counters}", flush=True)


def check_misaligned_stream(env, label):
    """Records that arrive in pieces (the writer is alive, the pipe holds half a record at a poll)."""
    session = Session(env, f"{label}-pieces")
    session.wait_ready()
    session.send_split(text("pq") + tap(ENTER))
    report, code, stderr, com1 = session.finish()
    require(code == 0 and typed(com1) == "pq\r", f"{label}-pieces: exit {code}, typed {typed(com1)!r}: {stderr[-300:]}")
    counters = report["input"]
    # The guest ends on Enter's press; its release may arrive after the end of the run.
    require(counters["invalid"] == 0 and counters["records_read"] in (5, 6), f"{label}-pieces: {counters}")
    print(f"{label}: records delivered in 13-byte pieces by a live writer arrive whole: {typed(com1)!r}", flush=True)


def check_not_a_pipe(env, label):
    """`--input-fd` takes only a pipe: a regular file (or a terminal) is refused with code 3 before the
    guest starts and without touching the descriptor's flags."""
    path = env["scratch"] / f"{label}-regular"
    path.write_bytes(HEADER)
    handle = os.open(path, os.O_RDONLY)
    try:
        before = fcntl.fcntl(handle, fcntl.F_GETFL)
        session = Session(env, f"{label}-regular", input_file=handle)
        report, code, stderr, _ = session.finish(timeout=60)
        require(code == 3 and report.get("error", {}).get("kind") == "input_fd", f"{label}-regular: exit {code}: {report}")
        require(not session.com1.exists(), f"{label}-regular: the guest started")
        require(fcntl.fcntl(handle, fcntl.F_GETFL) == before, f"{label}-regular: the descriptor's flags changed")
    finally:
        os.close(handle)
    print(f"{label}: a descriptor that is not a pipe is refused with code 3 (flags untouched)", flush=True)


def check_no_header(env, label):
    """The writer keeps the pipe open and sends no header: refused after the 5 s wait, code 3."""
    session = Session(env, f"{label}-no-header", header=None)
    started = time.monotonic()
    report, code, stderr, _ = session.finish(timeout=60)
    waited = time.monotonic() - started
    require(code == 3 and report.get("error", {}).get("kind") == "input_fd", f"{label}-no-header: exit {code}: {report}")
    require(4.0 < waited < 30.0, f"{label}-no-header: refused after {waited:.1f} s")
    require(not session.com1.exists(), f"{label}-no-header: the guest started")
    print(f"{label}: a missing header is refused with code 3 after {waited:.1f} s", flush=True)


def virtual_ns_of(phase: Path, marker: str) -> list[int]:
    """The virtual times (ns) of the phase-log events whose COM1 line contains `marker`."""
    found = []
    for line in phase.read_text().splitlines():
        if marker in line:
            found.append(json.loads(line)["virtual_ns"])
    return found


def cpu_seconds(pid: int) -> float:
    """User + system CPU time of a process (`ps -o time`, a hundredth of a second)."""
    text = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True, check=True).stdout.strip()
    minutes, seconds = text.split(":")
    return int(minutes) * 60 + float(seconds)


def check_idle_pacing(env, label):
    """With `--idle-pacing realtime` the virtual clock of an idle guest goes no faster than the real
    one: a held key lasts as long for the guest as for the person (instant pacing jumps the idle time,
    a held key would look like seconds and start the guest's auto-repeat). With this smoke's guest the
    virtual gap between two keys 150 ms of real time apart and the CPU time over 2 s of idling are
    only reported (see the notes below: the guest polls without `HLT`, so neither tells the modes
    apart); the check proves that the realtime option is accepted and keys flow through it."""
    probe = Session(env, f"{label}-pacing", ["--idle-pacing", "realtime"], phase_log=True)
    probe.wait_ready()
    time.sleep(0.5)  # let the guest settle into its wait for keys
    before, started = cpu_seconds(probe.process.pid), time.monotonic()
    time.sleep(2.0)
    used, elapsed = cpu_seconds(probe.process.pid) - before, time.monotonic() - started
    # NOT asserted: the guest of this smoke (the `install-fixture` application) waits for keys in the
    # firmware's `WaitForEvent`, which polls and never executes `HLT`, so its vCPUs are never idle and
    # the host core is busy in both pacing modes. The measurement stays as a number; an assertion
    # needs a guest that really sleeps in `HLT` (a Windows idle thread, or a small test application).
    idle_note = "" if used < 0.5 * elapsed else " (not asserted: the fixture guest polls without HLT)"
    probe.send(tap(letter("a")))
    time.sleep(0.15)
    probe.send(tap(letter("b")) + tap(ENTER))
    report, code, stderr, com1 = probe.finish()
    require(code == 0 and typed(com1) == "ab\r", f"{label}-pacing: exit {code}, typed {typed(com1)!r}")
    if "--parallel" in env["mode"]:
        # The phase log of the parallel loop carries COM1 only at the end of the run, with no virtual
        # time per key line: the gap cannot be read there (the interleaved loop checks it).
        print(f"{label}: realtime idle pacing: text typed, the virtual gap is read in the interleaved loop only; "
              f"a guest waiting for keys used {used:.2f} s of CPU in {elapsed:.2f} s{idle_note}", flush=True)
        return
    times = virtual_ns_of(probe.phase, "OD8 key")
    require(len(times) >= 2, f"{label}-pacing: phase log has {len(times)} key lines")
    gap = (times[1] - times[0]) / 1e9
    # NOT asserted against 1 s: the guest of this smoke polls (see above), so its virtual time runs
    # with the instructions it executes, in `instant` pacing as well as in `realtime`: the number
    # does not tell the modes apart. Only its sanity is checked (the second key came later).
    require(gap > 0, f"{label}-pacing: the keys came out of order ({gap:.3f} s)")
    print(f"{label}: realtime idle pacing: 150 ms of real time = {gap:.3f} s of virtual time; "
          f"a guest waiting for keys used {used:.2f} s of CPU in {elapsed:.2f} s{idle_note}", flush=True)


def check_headers(env, label):
    for name, header, close in (("bad-magic", b"XXXX" + HEADER[4:], False), ("version", HEADER[:4] + b"\x02\x00" + HEADER[6:], False),
                                ("record-size", HEADER[:6] + b"\x20\x00" + HEADER[8:], False),
                                ("flags", HEADER[:8] + b"\x01" + HEADER[9:], False),
                                ("truncated", HEADER[:9], True)):
        session = Session(env, f"{label}-header-{name}", header=header, close_header_writer=close)
        report, code, stderr, com1 = session.finish(timeout=60)
        require(code == 3 and report.get("error", {}).get("kind") == "input_fd", f"{label}-{name}: exit {code}: {report}")
        require(not session.com1.exists(), f"{label}-{name}: the guest started")
    print(f"{label}: a bad or truncated header is refused with code 3 before the guest starts", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--scratch", type=Path, help="keep the artifacts in this new directory")
    parser.add_argument("--only", choices=["interleaved", "parallel"], help="one execution mode only")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="od-input-pipe-") as name:
        scratch = options.scratch or Path(name)
        scratch.mkdir(parents=True, exist_ok=options.scratch is None)
        runner, tool, rom, app_dir = build(scratch)
        media, payload, target_size, nonce = prepare(scratch, tool, app_dir)
        env = {"scratch": scratch, "runner": runner, "rom": rom, "media": media, "payload": payload,
               "target_size": target_size}
        for label, mode in (("interleaved", []), ("parallel", ["--parallel", "--turbo-order", "tso"])):
            if options.only and options.only != label:
                continue
            env["mode"] = mode
            if label == "interleaved":
                check_headers(env, label)
                check_not_a_pipe(env, label)
                check_no_header(env, label)
            check_text(env, label)
            check_focus_lost(env, label)
            check_thousand(env, label)
            check_misaligned_stream(env, label)
            check_reset(env, label)
            check_eof(env, label)
            check_idle_pacing(env, label)
        print("runner input pipe smoke: ok")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f"runner input pipe smoke: {error}", file=sys.stderr)
        raise SystemExit(1) from error

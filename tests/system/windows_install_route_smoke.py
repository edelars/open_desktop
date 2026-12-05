#!/usr/bin/env python3
"""Route smoke of `od-runner windows-install` on the ISO fixture (no Windows image, minutes at most).

Plays VMHost: builds a bundle (`Win.odvm` with a 64 GiB sparse `disks/system.raw`), hands the fixture
ISO (`tools/build/make_install_fixture_iso.py --disk-gib 64`) over as an inherited descriptor, a
password through a pipe, and for a manual installation the input pipe and the frame object
(EXECUTOR_CHANNELS_V1). Every call is the real subcommand (CLI.md 9.3); the guest is the `install-fixture`
UEFI application (not Windows: it proves the glue, not Setup).

Automatic mode (`--completion-source com1`, the fixture's evidence; the plan runs it `--parallel`, the
option itself is accepted and ignored): prepare (lines, steps, progress, state, `status` incl. the
`start` decision), run to `completed`, the
second `prepare` is `install_exists`, the installed system runs (its application prints its line), and
a failure between prepare and the end (SIGTERM during the run: `failed`, `host_stop`) is retried with
`--discard-target`, which completes; the installed system (`installed-fixture`) prints a line and shuts down.
The lock is handed over the way VMHost does it: a descriptor of `<bundle>/lock` that the caller holds
(`--lock-fd`), with a second process refused as `busy` (code 4) meanwhile.

Manual mode (interactive fixture, input pipe and frame object; it runs in the parallel loop with the xHCI, as the plan decides): prepare, a run stopped by SIGTERM
(phase stays `installing`, `finish` says `no_gpt`), a resumed run in which the keys of the user start the
installation of the fixture (`guest_shutdown`), `finish` (the fixture has no `bootmgfw.efi`: `no_bootmgfw`,
nothing changes), and a new preparation with `--discard-target` (attempt 2, a blank disk).

    CARGO_TARGET_DIR=... python3 tests/system/windows_install_route_smoke.py [--scratch <new dir>]
        [--only unattended|manual]
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import signal
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from firmware_esp_boot_smoke import ROOT, require
from install_fixture_route_smoke import FIXTURE_ISO, HELLO, build, run
from runner_frame_shm_smoke import FrameObject
from runner_input_pipe_smoke import ENTER, HEADER, READY, tap, text, typed

GIB = 1 << 30
PASSWORD = "Pw-NeverInState-9"


class Env:
    def __init__(self, scratch: Path, runner: Path, rom: Path, iso: Path, setup_nvram: Path):
        self.scratch, self.runner, self.rom, self.iso, self.setup_nvram = scratch, runner, rom, iso, setup_nvram
        self.count = 0

    def bundle(self, label: str) -> Path:
        self.count += 1
        root = self.scratch / f"{label}-{self.count}" / "Win.odvm"
        for sub in ("disks", "logs"):
            (root / sub).mkdir(parents=True, mode=0o700)
        with (root / "disks" / "system.raw").open("wb") as disk:
            disk.truncate(64 * GIB)
        return root


class Result:
    def __init__(self, process: subprocess.CompletedProcess):
        self.code, self.stderr = process.returncode, process.stderr
        self.stdout = process.stdout
        self.lines = [json.loads(line) for line in process.stdout.splitlines() if line.strip()]

    @property
    def last(self) -> dict:
        return self.lines[-1]


def environment(env: Env) -> dict:
    return dict(os.environ, OD_FIRMWARE_IMAGE=str(env.rom))


def windows_install(env: Env, verb: str, *args, fds=(), password: str | None = None, timeout: float = 600) -> Result:
    """One call of the subcommand; `password` goes through a pipe the way VMHost passes it."""
    arguments = [str(env.runner), "windows-install", verb, *map(str, args)]
    holders = list(fds)
    if password is not None:
        read, write = os.pipe()
        os.write(write, password.encode())
        os.close(write)
        holders.append(read)
        arguments += ["--password-fd", str(read)]
    try:
        process = subprocess.run(arguments, capture_output=True, text=True, cwd=ROOT, env=environment(env),
                                 pass_fds=tuple(holders), timeout=timeout, check=False)
    finally:
        if password is not None:
            os.close(holders[-1])
    return Result(process)


def prepare(env: Env, bundle: Path, mode: str, *extra, user: bool = True) -> Result:
    iso = os.open(env.iso, os.O_RDONLY)
    try:
        args = ["--bundle", bundle, "--iso-fd", iso, "--mode", mode, *extra]
        if user:
            args += ["--user", "od8"]
        return windows_install(env, "prepare", *args, fds=[iso], password=PASSWORD if user else None)
    finally:
        os.close(iso)


def status(env: Env, bundle: Path, boot_media: int | None = None) -> dict:
    args = ["--bundle", bundle] + (["--boot-media", boot_media] if boot_media is not None else [])
    result = windows_install(env, "status", *args)
    require(result.code == 0 and result.last["event"] == "status", f"status: {result.stdout} {result.stderr}")
    return result.last


def state_file(bundle: Path) -> dict:
    return json.loads((bundle / "install" / "state.json").read_text())


def use_setup_nvram(env: Env, bundle: Path) -> None:
    """The fixture's EFI applications are not signed: the platform boots them in Setup mode."""
    target = bundle / "firmware" / "nvram.bin"
    temporary = target.with_name("nvram.setup")
    temporary.write_bytes(env.setup_nvram.read_bytes())
    temporary.chmod(0o600)
    os.replace(temporary, target)


def check_prepare(result: Result, attempt: int, mode: str, label: str) -> None:
    require(result.code == 0 and result.last["event"] == "result" and result.last["ok"] is True
            and result.last["phase"] == "prepared", f"{label}: prepare: {result.stdout[-800:]} {result.stderr[-400:]}")
    phases = [line for line in result.lines if line["event"] == "phase"]
    require(phases and all(line["attempt"] == attempt for line in phases), f"{label}: attempt in every phase line")
    steps = [line["step"] for line in phases if line["phase"] == "preparing"]
    wanted = [1, 2, 3, 4, 5, 6] if mode == "unattended" else [1, 2, 3, 5, 6]
    require(steps == wanted, f"{label}: steps {steps}")
    require(phases[-1]["phase"] == "prepared", f"{label}: last phase line")
    for step in (2, 3):
        progress = [line for line in result.lines if line["event"] == "progress" and line["step"] == step]
        require(progress, f"{label}: no progress of step {step}")
        completed = [line["completed"] for line in progress]
        require(completed == sorted(completed) and progress[-1]["completed"] == progress[-1]["total"] > 0,
                f"{label}: progress of step {step}: {completed}")
    require(PASSWORD not in result.stdout + result.stderr, f"{label}: the password was printed")


def check_files_private(bundle: Path, label: str) -> None:
    for relative in ("install/state.json", "install/media.raw", "firmware/nvram.bin"):
        mode = stat.S_IMODE((bundle / relative).stat().st_mode)
        require(mode == 0o600, f"{label}: {relative} has mode {mode:o}")
    state = (bundle / "install" / "state.json").read_bytes()
    require(PASSWORD.encode() not in state, f"{label}: the password is in the state file")


def read_lines_until(process: subprocess.Popen, predicate, timeout: float = 120) -> list[dict]:
    lines = []
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        text_ = process.stdout.readline()
        require(text_ != "", "the runner ended before the awaited line")
        lines.append(json.loads(text_))
        if predicate(lines[-1]):
            return lines
    raise RuntimeError("the awaited line never came")


# ---------------------------------------------------------------------------------------------------------------
# automatic mode


class HeldLock:
    """The lock of a bundle as VMHost holds it: `<bundle>/lock` open with `LOCK_EX`; its descriptor is
    handed to the subcommand (`--lock-fd N`, inherited), which must adopt it."""

    def __init__(self, bundle: Path):
        self.fd = os.open(bundle / "lock", os.O_RDWR | os.O_CREAT, 0o600)
        fcntl.flock(self.fd, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def __enter__(self) -> "HeldLock":
        return self

    def __exit__(self, *_exc) -> None:
        os.close(self.fd)


def scenario_unattended(env: Env, label: str) -> None:
    bundle = env.bundle(label)
    require(status(env, bundle)["phase"] == "none", f"{label}: a fresh bundle has no state")
    fresh = status(env, bundle, 1)
    require(fresh["target_pristine"] is True and fresh["start"]["action"] == "not_prepared" and fresh["start"]["aux0"] == 0,
            f"{label}: fresh bundle: {fresh}")

    result = prepare(env, bundle, "unattended")
    check_prepare(result, 1, "unattended", label)
    check_files_private(bundle, label)
    require((bundle / "install" / "payload.raw").exists(), f"{label}: no payload disk")
    state = state_file(bundle)
    require(state["mode"] == "unattended" and state["phase"] == "prepared" and state["edition"]["name"].endswith("Pro"),
            f"{label}: state {state}")
    shown = status(env, bundle, 1)
    require(shown["phase"] == "prepared" and "nonce" not in shown and shown["start"]["action"] == "install",
            f"{label}: status {shown}")
    print(f"{label}: prepared (attempt 1), edition {state['edition']}", flush=True)

    # A second preparation from `prepared` starts attempt 2 (no confirmation needed).
    again = prepare(env, bundle, "unattended")
    check_prepare(again, 2, "unattended", label)
    require(state_file(bundle)["nonce"] != state["nonce"], f"{label}: the nonce is new")

    use_setup_nvram(env, bundle)
    arguments = ["--bundle", bundle, "--stop-on-sigterm", "--stop-on-parent-exit", "--completion-source", "com1"]
    # The failure between prepare and the end: SIGTERM while the guest runs.
    # (`--parallel` is the old caller's flag: accepted, ignored; the plan decides the execution mode.)
    process = subprocess.Popen([str(env.runner), "windows-install", "run", *map(str, arguments), "--parallel"], stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True, cwd=ROOT, env=environment(env))
    first = read_lines_until(process, lambda line: line["event"] == "phase" and line["phase"] == "installing")
    require(first[-1]["attempt"] == 2, f"{label}: installing attempt {first[-1]}")
    process.send_signal(signal.SIGTERM)
    time.sleep(0.05)
    process.send_signal(signal.SIGTERM)  # VMHost and its watchdog both send it: the second one changes nothing
    out, err = process.communicate(timeout=120)
    rest = [json.loads(line) for line in out.splitlines() if line.strip()]
    require(process.returncode == 5 and rest[-1]["ok"] is False and rest[-1]["error"]["code"] == "host_stop"
            and rest[-1]["outcome"] == "sigterm", f"{label}: SIGTERM: {process.returncode} {rest[-2:]} {err[-300:]}")
    failed = state_file(bundle)
    require(failed["phase"] == "failed" and failed["failure"]["code"] == "host_stop", f"{label}: state {failed}")
    shown = status(env, bundle, 1)
    require(shown["phase"] == "failed" and shown["start"]["action"] == "not_prepared" and shown["start"]["aux0"] == 5,
            f"{label}: after the stop {shown}")
    print(f"{label}: SIGTERM during the run: failed/host_stop, exit 5", flush=True)

    # `run` and an unconfirmed `prepare` are refused; a confirmed one starts attempt 3.
    refused = windows_install(env, "run", "--bundle", bundle)
    require(refused.code == 1 and refused.last["error"]["code"] == "install_not_prepared"
            and refused.last["error"]["phase"] == 5, f"{label}: run after failure {refused.last}")
    refused = prepare(env, bundle, "unattended")
    require(refused.code == 1 and refused.last["error"]["code"] == "install_exists"
            and refused.last["error"]["phase"] == 5, f"{label}: unconfirmed retry {refused.last}")
    require(state_file(bundle)["phase"] == "failed", f"{label}: the refusal changed the state")
    # The lock the way VMHost hands it over: held by this process, adopted through `--lock-fd`; a second
    # process meanwhile is `busy` (code 4), changes nothing.
    with HeldLock(bundle) as lock:
        busy = windows_install(env, "prepare", "--bundle", bundle, "--iso", env.iso, "--mode", "manual", "--discard-target")
        require(busy.code == 4 and busy.last["error"]["code"] == "busy", f"{label}: second holder {busy.last}")
        iso = os.open(env.iso, os.O_RDONLY)
        try:
            retry = windows_install(env, "prepare", "--bundle", bundle, "--iso-fd", iso, "--mode", "unattended",
                                    "--user", "od8", "--discard-target", "--lock-fd", lock.fd, fds=[iso, lock.fd],
                                    password=PASSWORD)
        finally:
            os.close(iso)
    check_prepare(retry, 3, "unattended", label)
    use_setup_nvram(env, bundle)

    with HeldLock(bundle) as lock:
        done = windows_install(env, "run", *arguments, "--lock-fd", lock.fd, fds=[lock.fd])
    require(done.code == 0 and done.last["ok"] is True and done.last["phase"] == "completed"
            and done.last["outcome"] == "guest_shutdown", f"{label}: run: {done.stdout[-700:]} {done.stderr[-400:]}")
    phases = [line["phase"] for line in done.lines if line["event"] == "phase"]
    require(phases == ["installing", "completed"], f"{label}: phases {phases}")
    completed = state_file(bundle)
    require(completed["phase"] == "completed" and completed["completion"]["source"] == "com1_marker"
            and completed["attempt"] == 3, f"{label}: {completed}")
    report = json.loads((bundle / "logs" / "runner-report.json").read_text())
    require(report["stop_reason"] == "Shutdown", f"{label}: runner report")
    require((bundle / "tpm" / "state.bin").exists(), f"{label}: no TPM state")
    print(f"{label}: completed (attempt 3, com1_marker)", flush=True)

    shown = status(env, bundle, 1)
    require(shown["phase"] == "completed" and shown["start"] == {"action": "installed", "aux0": 0,
            "clear_install_dir": True, "drop_boot_media": True}, f"{label}: {shown}")
    exists = prepare(env, bundle, "unattended", "--discard-target")
    require(exists.code == 1 and exists.last["error"]["code"] == "install_exists" and exists.last["error"]["phase"] == 4,
            f"{label}: prepare after completion {exists.last}")

    # The installed system: install/ is removed, the application of the fixture prints its line.
    # The fixture's system application (`installed-fixture`) prints a line and powers the machine off.
    with HeldLock(bundle) as lock:
        boot = windows_install(env, "run", "--bundle", bundle, "--stop-on-sigterm", "--stop-on-parent-exit",
                               "--lock-fd", lock.fd, fds=[lock.fd], timeout=180)
    require(boot.code == 0 and boot.last["ok"] is True and boot.last["outcome"] == "guest_shutdown"
            and boot.last["phase"] == "none", f"{label}: installed run: {boot.stdout[-600:]} {boot.stderr[-400:]}")
    require(not (bundle / "install").exists(), f"{label}: install/ is still there")
    require(HELLO in (bundle / "logs" / "com1.txt").read_bytes(), f"{label}: the installed system did not print")
    require((bundle / "logs" / "com1.txt.prev").exists(), f"{label}: the previous log was not kept")
    shown = status(env, bundle, 1)
    require(shown["phase"] == "none" and shown["target_pristine"] is False and shown["start"]["action"] == "installed"
            and shown["start"]["drop_boot_media"] is True and shown["start"]["clear_install_dir"] is False, f"{label}: {shown}")
    print(f"{label}: the installed system booted from the target alone; install/ removed", flush=True)


# ---------------------------------------------------------------------------------------------------------------
# manual mode


class ManualRun:
    """`windows-install run` of a manual installation with the input pipe and the frame object."""

    def __init__(self, env: Env, bundle: Path, name: str):
        self.env, self.bundle = env, bundle
        self.live = env.scratch / f"{name}.live"
        reader, self.writer = os.pipe()
        fcntl.fcntl(self.writer, fcntl.F_SETFL, fcntl.fcntl(self.writer, fcntl.F_GETFL) | os.O_NONBLOCK)
        os.write(self.writer, HEADER)
        self.frame = FrameObject(env.scratch, name)
        self.process = subprocess.Popen(
            [str(env.runner), "windows-install", "run", "--bundle", str(bundle), "--stop-on-sigterm", "--stop-on-parent-exit",
             "--input-fd", str(reader), "--frame-shm-fd", str(self.frame.fd), "--com1-live", str(self.live)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=ROOT, env=environment(env),
            pass_fds=(reader, self.frame.fd))
        os.close(reader)
        self.lines = read_lines_until(self.process, lambda line: line["event"] == "result"
                                      or (line["event"] == "phase" and line["phase"] == "installing"))
        if self.lines[-1]["event"] == "result":
            self.process.wait(timeout=30)
            os.close(self.writer)
            raise RuntimeError(f"the manual run did not start: {self.lines[-1]}")

    def wait_ready(self, timeout: float = 180) -> None:
        deadline = time.monotonic() + timeout
        while not (self.live.exists() and READY.encode() in self.live.read_bytes()):
            require(self.process.poll() is None, "the run ended before the guest was ready")
            require(time.monotonic() < deadline, "the guest never became ready")
            time.sleep(0.01)

    def send(self, records: list[bytes]) -> None:
        for record in records:
            while True:
                try:
                    os.write(self.writer, record)
                    break
                except BlockingIOError:
                    time.sleep(0.002)

    def finish(self, sigterm: bool = False) -> tuple[int, list[dict], str]:
        if sigterm:
            self.process.send_signal(signal.SIGTERM)
            time.sleep(0.05)
            self.process.send_signal(signal.SIGTERM)
        out, err = self.process.communicate(timeout=180)
        os.close(self.writer)
        return self.process.returncode, self.lines + [json.loads(x) for x in out.splitlines() if x.strip()], err


def scenario_manual(env: Env) -> None:
    # The execution mode is the plan's: the manual installation runs in `--parallel`, with the xHCI.
    label = "manual"
    bundle = env.bundle(label)
    result = prepare(env, bundle, "manual", user=False)
    check_prepare(result, 1, "manual", label)
    check_files_private(bundle, label)
    require(not (bundle / "install" / "payload.raw").exists(), f"{label}: a payload disk in manual mode")
    state = state_file(bundle)
    require(state["mode"] == "manual" and "nonce" not in state and "edition" not in state, f"{label}: {state}")
    use_setup_nvram(env, bundle)
    print(f"{label}: prepared without an account (attempt 1)", flush=True)

    # Refusals of the arguments: manual needs the input channel (code 3), and no completion source.
    refused = windows_install(env, "run", "--bundle", bundle)
    require(refused.code == 3 and refused.last["error"]["code"] == "invalid_argument", f"{label}: no --input-fd {refused.last}")
    require(state_file(bundle)["phase"] == "prepared", f"{label}: the refusal changed the state")

    # Run 1: the guest is ready, the user types, the host stops the machine.
    first = ManualRun(env, bundle, "m1")
    first.wait_ready()
    first.send(text("ab"))
    code, lines, err = first.finish(sigterm=True)
    require(code == 5 and lines[-1]["outcome"] == "sigterm" and lines[-1]["phase"] == "installing", f"{label}: stop {lines[-2:]} {err[-300:]}")
    require(state_file(bundle)["phase"] == "installing", f"{label}: manual stays installing")
    report = json.loads((bundle / "logs" / "runner-report.json").read_text())
    require(report["host_stop"] is True and report["host_stop_reason"] == "sigterm" and report["input"]["accepted"] >= 4,
            f"{label}: report {report.get('input')}")
    shown = status(env, bundle, 1)
    require(shown["phase"] == "installing" and shown["start"]["action"] == "resume_install", f"{label}: {shown}")
    early = windows_install(env, "finish", "--bundle", bundle)
    require(early.code == 1 and early.last["error"]["code"] == "install_incomplete" and early.last["error"]["check"] == "no_gpt",
            f"{label}: early finish {early.last}")
    print(f"{label}: stopped by SIGTERM while installing; finish says no_gpt", flush=True)

    # Run 2 resumes: Enter runs the installation of the fixture, the guest powers off.
    second = ManualRun(env, bundle, "m2")
    second.wait_ready()
    second.send(text("cd") + tap(ENTER))
    code, lines, err = second.finish()
    require(code == 0 and lines[-1]["ok"] is True and lines[-1]["outcome"] == "guest_shutdown" and lines[-1]["phase"] == "installing",
            f"{label}: resume {lines[-3:]} {err[-300:]}")
    com1 = (bundle / "logs" / "com1.txt").read_bytes()
    require(typed(com1) == "cd\r", f"{label}: typed {typed(com1)!r}")
    require(state_file(bundle)["phase"] == "installing", f"{label}: still installing after a guest shutdown")
    print(f"{label}: resumed run typed {typed(com1)!r} and ended with guest_shutdown (phase stays installing)", flush=True)

    # finish: the fixture's system has a GPT, an ESP and FAT, but no `bootmgfw.efi`.
    before = (bundle / "install" / "state.json").read_bytes()
    nothing = windows_install(env, "finish", "--bundle", bundle)
    require(nothing.code == 1 and nothing.last["error"]["code"] == "install_incomplete"
            and nothing.last["error"]["check"] == "no_bootmgfw", f"{label}: finish {nothing.last}")
    require((bundle / "install" / "state.json").read_bytes() == before and (bundle / "install" / "media.raw").exists(),
            f"{label}: a refused finish changed something")
    print(f"{label}: finish on the fixture's disk: no_bootmgfw, nothing changed", flush=True)

    # Start over: needs the confirmation, then attempt 2 on a blank disk.
    refused = prepare(env, bundle, "manual", user=False)
    require(refused.code == 1 and refused.last["error"]["code"] == "install_exists" and refused.last["error"]["phase"] == 3,
            f"{label}: unconfirmed start over {refused.last}")
    again = prepare(env, bundle, "manual", "--discard-target", user=False)
    check_prepare(again, 2, "manual", label)
    shown = status(env, bundle, 1)
    require(shown["phase"] == "prepared" and shown["attempt"] == 2 and shown["target_pristine"] is True, f"{label}: {shown}")
    print(f"{label}: started over with the confirmation (attempt 2, blank disk)", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--scratch", type=Path, help="keep the artifacts in this new directory")
    parser.add_argument("--only", choices=["unattended", "manual"])
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="od-windows-install-") as name:
        scratch = options.scratch or Path(name)
        scratch.mkdir(parents=True, exist_ok=options.scratch is None)
        scratch.chmod(0o700)
        runner, _tool, rom, app_dir = build(scratch)
        iso = scratch / "fixture.iso"
        run([sys.executable, FIXTURE_ISO, "--installer", app_dir / "install-fixture.efi", "--system-app",
             app_dir / "installed-fixture.efi", "--disk-gib", 64, "--out", iso])
        nvram = scratch / "setup.nvram"
        subprocess.run([str(runner), "prepare-secure-boot-nvram", "setup", "--out", str(nvram)], check=True, capture_output=True)
        env = Env(scratch, runner, rom, iso, nvram)
        scenarios = {
            "unattended": lambda: scenario_unattended(env, "unattended"),
            "manual": lambda: scenario_manual(env),
        }
        for key, scenario in scenarios.items():
            if options.only in (None, key):
                scenario()
        print("windows-install route smoke: ok")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f"windows-install route smoke: {error}", file=sys.stderr)
        raise SystemExit(1) from error

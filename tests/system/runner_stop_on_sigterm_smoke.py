#!/usr/bin/env python3
"""SIGTERM smoke of `od-runner boot-firmware --stop-on-sigterm` on the installation fixture.

Boots the synthetic installation (see `install_fixture_route_smoke.py`: three NVMe disks, two vCPUs,
`--budget unlimited`) and sends SIGTERM while the guest is still installing. For the interleaved
loop, the parallel loop and the interleaved loop with `--reset-restarts` it asserts: the process
ends by itself with exit code 0, the report says `host_stop: true` and a `Shutdown` stop before
the budget-free run would have finished, and `--nvram-out` (the same file as `--nvram-in`) and
`--tpm-state-out` exist, are private (0600) and can be read as input of the next run.

    CARGO_TARGET_DIR=... python3 tests/system/runner_stop_on_sigterm_smoke.py [--scratch <new dir>]
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from firmware_esp_boot_smoke import ROOT, digest, require
from install_fixture_route_smoke import build, prepare

LOOPS = (
    ("interleaved", []),
    ("parallel", ["--parallel", "--turbo-order", "tso"]),
    ("interleaved-reset", ["--reset-restarts", "3"]),
    # The target is cached in memory: the stop must still end with a flush (the report says
    # `terminal_flush: ok`) and leave no half-written sector (each is blank or equals the finished
    # installation's). The fixture writes its image in under a millisecond of guest time at the very
    # end of a 440M-instruction boot, so a signal cannot be aimed into the write from outside:
    # these loops stop in the firmware boot (an empty cache). A stop inside a write needs a guest
    # that writes continuously (not built; see the report of slice 4).
    ("interleaved-cache", ["--disk-write-cache", "TARGET"]),
    ("parallel-cache", ["--parallel", "--turbo-order", "tso", "--disk-write-cache", "TARGET"]),
)


def torn_sectors(path: Path, expected: bytes) -> int:
    """Sectors of `path` that are neither blank nor equal to the finished installation's."""
    finished = expected
    count = 0
    with path.open("rb") as handle:
        for index in range(0, len(finished) // 512):
            sector = handle.read(512)
            if sector != finished[index * 512:(index + 1) * 512] and any(sector):
                count += 1
    return count


def runner_args(runner: Path, rom: Path, disks: list[str], name: str, scratch: Path, extra: list[str],
                budget: str):
    args = [runner, "boot-firmware", "--image", rom, "--com1-out", scratch / f"{name}.com1",
            "--budget", budget, "--cpu-loop", "unified", "--guest", "windows", "--vcpus", "2",
            "--ram-mib", "4096", "--nvme-pci", "--tpm", *extra]
    for disk in disks:
        args += ["--disk", disk]
    return [str(a) for a in args]


def temporaries(directory: Path) -> list:
    """The temporary files a publication leaves while it is under way: `.<name>.tmp-<pid>-<n>`
    (`od_install::replace_file`), the pattern `reset_restart.rs` looks for too."""
    return [p.name for p in directory.iterdir() if ".tmp-" in p.name]


def check_the_temporaries_check_is_alive() -> None:
    """The mutation of the check: a leftover of the current naming must be seen."""
    with tempfile.TemporaryDirectory(prefix="od-tmp-check-") as name:
        directory = Path(name)
        require(not temporaries(directory), "an empty directory has no temporaries")
        (directory / ".nvram.bin.tmp-123-1").write_bytes(b"")
        require(temporaries(directory) == [".nvram.bin.tmp-123-1"], "the check does not see a leftover")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--scratch", type=Path, help="keep the artifacts in this new directory")
    options = parser.parse_args()
    check_the_temporaries_check_is_alive()
    with tempfile.TemporaryDirectory(prefix="od-sigterm-smoke-") as name:
        scratch = options.scratch or Path(name)
        scratch.mkdir(parents=True, exist_ok=options.scratch is None)
        scratch.chmod(0o700)
        runner, tool, rom, app_dir = build(scratch)
        media, payload, target, expected, nonce = prepare(scratch, tool, app_dir)
        base_target = target.read_bytes()
        expected_target = expected.read_bytes()
        nvram = scratch / "nvram.bin"
        # Setup mode: the fixture's EFI application is not signed, defaults mode would refuse it.
        subprocess.run([str(runner), "prepare-secure-boot-nvram", "setup", "--out", str(nvram)],
                       check=True, capture_output=True)
        disks = [f"{media},ro", str(target), str(payload)]

        # The reference: the same installation, no signal, no budget: its length in instructions.
        reference_nvram = scratch / "reference.nvram"
        shutil.copy(nvram, reference_nvram)
        started = time.monotonic()
        done = subprocess.run(
            runner_args(runner, rom, disks, "reference", scratch,
                        ["--nvram-in", reference_nvram, "--nvram-out", reference_nvram],
                        "unlimited"),
            capture_output=True, text=True, check=False, cwd=ROOT)
        seconds = time.monotonic() - started
        report = json.loads(done.stdout)
        require(done.returncode == 0 and report["stop_reason"] == "Shutdown"
                and report["budget"] == "unlimited" and report.get("host_stop") is None,
                f"reference run: {done.stdout[:500]}")
        total = report["retired"]
        print(f"reference: {total} instructions, {seconds:.1f} s", flush=True)

        for label, extra in LOOPS:
            target.write_bytes(base_target)
            state_dir = scratch / f"state-{label}"
            state_dir.mkdir(mode=0o700)
            state_nvram = state_dir / "nvram.bin"
            tpm_state = state_dir / "tpm.state"
            shutil.copy(nvram, state_nvram)
            live = scratch / f"{label}.live"
            extra = [str(target) if item == "TARGET" else item for item in extra]
            args = runner_args(runner, rom, disks, label, scratch,
                               ["--stop-on-sigterm", "--nvram-in", state_nvram, "--nvram-out", state_nvram,
                                "--tpm-state-out", tpm_state, "--com1-live", live, *extra], "unlimited")
            process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=ROOT, text=True)
            # The installation is only ~1.5 s long. The live COM1 file (both loops) says the guest
            # has started to print: the loop is running and the signal arrives while the firmware
            # boots, with no fixed wait.
            deadline = time.monotonic() + 120
            while not (live.exists() and live.stat().st_size > 0):
                require(process.poll() is None and time.monotonic() < deadline,
                        f"{label}: the run never started")
                time.sleep(0.002)
            signalled = time.monotonic()
            process.send_signal(signal.SIGTERM)
            stdout, stderr = process.communicate(timeout=120)
            stop_seconds = time.monotonic() - signalled
            report = json.loads(stdout)
            require(process.returncode == 0, f"{label}: exit {process.returncode}: {stdout[:600]} {stderr[-300:]}")
            require(report["exit"] == "stopped" and report["stop_reason"] == "Shutdown"
                    and report["host_stop"] is True and report["budget"] == "unlimited",
                    f"{label}: not a host stop: {stdout[:600]}")
            require(report["retired"] < total * 0.95, f"{label}: the run was not stopped early: {report['retired']} of {total}")
            require(report["tpm_state"]["written"] is True, f"{label}: no TPM state: {report}")
            if "-cache" in label:
                require(report.get("nvme_write_cache", {}).get("terminal_flush") == "ok",
                        f"{label}: the cache was not flushed: {report.get('nvme_write_cache')}")
                torn = torn_sectors(target, expected_target)
                require(torn == 0, f"{label}: {torn} sectors of the stopped target differ from the finished one")
            for path in (state_nvram, tpm_state):
                require(stat.S_IMODE(path.stat().st_mode) == 0o600, f"{label}: {path} is not private")
            require(not temporaries(state_dir), f"{label}: temporary file left: {temporaries(state_dir)}")
            print(f"{label}: stopped after {report['retired']} of {total} instructions, "
                  f"{stop_seconds:.2f} s after the signal; nvram {digest(state_nvram)[:16]}", flush=True)
            # The outputs are valid input of the next run (bundle mode: the same paths again).
            target.write_bytes(base_target)
            again = subprocess.run(
                runner_args(runner, rom, disks, f"{label}-next", scratch,
                            ["--nvram-in", state_nvram, "--nvram-out", state_nvram,
                             "--tpm-state-in", tpm_state, "--tpm-state-out", tpm_state],
                            "unlimited"),
                capture_output=True, text=True, check=False, cwd=ROOT)
            next_report = json.loads(again.stdout)
            require(again.returncode == 0 and next_report["stop_reason"] == "Shutdown",
                    f"{label}: the saved state did not boot again: {again.stdout[:500]}")
        print("runner stop-on-sigterm smoke: ok")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        detail = getattr(error, "stderr", "") or ""
        print(f"runner stop-on-sigterm smoke: {error} {detail}", file=sys.stderr)
        raise SystemExit(1) from error

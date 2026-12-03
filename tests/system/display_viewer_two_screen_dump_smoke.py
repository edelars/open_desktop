#!/usr/bin/env python3
"""S10-15 smoke: dump profile-4 and guest-probe profile-16 screens over the paired viewer transport."""

from __future__ import annotations

import hashlib
import os
import shlex
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VIEWER = ROOT / "apps" / ".build" / "debug" / "open-desktop-display-viewer"
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
FIXTURES = ROOT / "tests" / "fixtures" / "guest" / "stage10"
REFERENCES = (
    (FIXTURES / "bars_64x48_seed0.raw", 64, 48, "a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2"),
    (FIXTURES / "checker_80x60_seed0x204080.raw", 80, 60, "9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb"),
)
TIMEOUT = 30


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def run(command: list[str]) -> subprocess.CompletedProcess[str]:
    """Run the viewer in its own group and ensure its spawned VMHost is gone afterward."""
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
    group = process.pid
    try:
        stdout, stderr = process.communicate(timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        os.killpg(group, signal.SIGKILL)
        process.communicate()
        raise
    finally:
        leftover = True
        try:
            os.killpg(group, 0)
        except ProcessLookupError:
            leftover = False
        if leftover:
            os.killpg(group, signal.SIGKILL)
    if leftover:
        raise Failure("a process of the viewer's group (VMHost) outlived the viewer")
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def main(argv: list[str]) -> int:
    viewer = Path(argv[1]) if len(argv) > 1 else DEFAULT_VIEWER
    vmhost = Path(argv[2]) if len(argv) > 2 else DEFAULT_VMHOST
    for path, _, _, _ in REFERENCES:
        check(path.is_file(), f"missing reference {path}")
    check(viewer.is_file(), f"missing viewer {viewer}")
    check(vmhost.is_file(), f"missing VMHost {vmhost}")
    try:
        with tempfile.TemporaryDirectory(prefix="display_viewer_two_screen_") as workdir:
            screen0 = Path(workdir) / "screen0.raw"
            screen1 = Path(workdir) / "screen1.raw"
            for profile in ("pattern", "probe"):
                for output in (screen0, screen1):
                    output.unlink(missing_ok=True)
                result = run([
                    str(viewer), "--vmhost", str(vmhost), "--profile", profile, "--screens", "2",
                    "--dump-frame", str(screen0), "--dump-screen1", str(screen1),
                ])
                print(result.stdout.strip())
                check(result.returncode == 0, f"{profile} viewer exit {result.returncode}: {result.stderr.strip()}")
                for index, (output, (reference, width, height, expected_hash)) in enumerate(
                    zip((screen0, screen1), REFERENCES)
                ):
                    check(f"screen={index} state=SHOWING width={width} height={height}" in result.stdout,
                          f"{profile} screen {index} did not report SHOWING {width}x{height}")
                    check(output.is_file() and output.stat().st_size == width * height * 4,
                          f"{profile} screen {index} dump missing or has the wrong size")
                    actual_hash = hashlib.sha256(output.read_bytes()).hexdigest()
                    reference_hash = hashlib.sha256(reference.read_bytes()).hexdigest()
                    check(reference_hash == expected_hash, f"screen {index} reference hash changed: {reference_hash}")
                    check(actual_hash == expected_hash,
                          f"{profile} screen {index} differs from golden: sha256={actual_hash}, expected={expected_hash}")
                    print(f"{profile} screen {index} exact match: {width}x{height} sha256={actual_hash}")

            # Paired mode is opt-in. Invalid pairs fail during argument validation without starting VMHost.
            result = run([str(viewer), "--vmhost", str(vmhost), "--dump-screen1", str(screen1)])
            check(result.returncode == 2, f"screen1 without paired screen0/--screens 2 exit {result.returncode}, expected 2")

            # Aliased paired destinations are rejected during argument parsing, before VMHost is spawned or either
            # output path is touched. Exercise direct, dot-segment and symlink-parent aliases.
            output_dir = Path(workdir) / "outputs"
            real_dir = output_dir / "real"
            real_dir.mkdir(parents=True)
            alias_dir = output_dir / "alias"
            alias_dir.symlink_to(real_dir, target_is_directory=True)
            path_a = output_dir / "a"
            path_b = output_dir / "b"
            path_a.mkdir()
            (path_b / "sub").mkdir(parents=True)
            (path_a / "link").symlink_to(path_b / "sub", target_is_directory=True)
            launch_marker = Path(workdir) / "vmhost-launched"
            fake_vmhost = Path(workdir) / "fake-vmhost"
            fake_vmhost.write_text("#!/bin/sh\n/usr/bin/touch " + shlex.quote(str(launch_marker)) + "\n")
            fake_vmhost.chmod(0o755)
            aliases = (
                (real_dir / "same.raw", real_dir / "same.raw"),
                (real_dir / "dot.raw", real_dir / "nested" / ".." / "dot.raw"),
                (real_dir / "symlink.raw", alias_dir / "symlink.raw"),
                (path_a / "link" / ".." / "symlink-dotdot.raw", path_b / "symlink-dotdot.raw"),
            )
            for first, second in aliases:
                result = run([
                    str(viewer), "--vmhost", str(fake_vmhost), "--screens", "2", "--dump-frame", str(first),
                    "--dump-screen1", str(second),
                ])
                check(result.returncode == 2,
                      f"aliased destinations {first} / {second} exit {result.returncode}, expected usage error 2: {result.stderr.strip()}")
                check(not launch_marker.exists(), "VMHost launched before rejecting aliased output paths")
                check(not first.exists() and not second.exists(), "aliased-output rejection wrote a dump file")

            case_probe = output_dir / "CaseSensitivityProbe"
            case_probe.mkdir()
            case_insensitive = (output_dir / "casesensitivityprobe").exists()
            case_probe.rmdir()
            if case_insensitive:
                first = real_dir / "Case.raw"
                second = real_dir / "case.raw"
                result = run([
                    str(viewer), "--vmhost", str(fake_vmhost), "--screens", "2", "--dump-frame", str(first),
                    "--dump-screen1", str(second),
                ])
                check(result.returncode == 2, f"case-only aliases exit {result.returncode}, expected usage error 2")
                check(not launch_marker.exists(), "VMHost launched before rejecting case-only output aliases")
                check(not first.exists() and not second.exists(), "case-only alias rejection wrote a dump file")

            hardlink_first = real_dir / "hardlink.raw"
            hardlink_second = real_dir / "hardlink-alias.raw"
            hardlink_first.write_bytes(b"existing output")
            os.link(hardlink_first, hardlink_second)
            result = run([
                str(viewer), "--vmhost", str(fake_vmhost), "--screens", "2", "--dump-frame", str(hardlink_first),
                "--dump-screen1", str(hardlink_second),
            ])
            check(result.returncode == 2, f"hard-link aliases exit {result.returncode}, expected usage error 2")
            check(not launch_marker.exists(), "VMHost launched before rejecting hard-link aliases")
            check(hardlink_first.read_bytes() == b"existing output" and hardlink_second.read_bytes() == b"existing output",
                  "hard-link alias rejection changed the existing output")
    except (Failure, subprocess.TimeoutExpired) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    print("display viewer two-screen dump smoke ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

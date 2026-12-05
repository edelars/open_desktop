#!/usr/bin/env python3
"""Route smoke of the ISO installation fixture: no Windows image, minutes at most.

Builds a synthetic installation ISO (`tools/build/make_install_fixture_iso.py`) whose
`BOOTX64.EFI` is the `install-fixture` UEFI app, converts it with `od-image-tool`, adds an answer
file and a payload disk with a nonce, and boots the firmware ROM with three NVMe disks
[media (read-only), empty target, payload] on the same runner topology as the Windows
installation (`--guest windows --vcpus 2 --nvme-pci`, runner built with `s8-20-nvme-fixture`).

Asserts: the guest powered off (`Shutdown`); COM1 carries the `firstlogon ok` and `shutdown ok`
markers with this run's nonce, in order, with the hashes `firstlogon.ps1` would write; the answer
file is never echoed; the final frame is the expected one; the target disk is byte for byte the
expected installed system and media and payload are unchanged. Then boots the installed system
from [target] alone and from [payload, target]: its application prints its line on COM1. Finally
a second install onto the now non-empty target stops with a reason and no markers.
The same install and boot-back run once more with a 64 GiB sparse target (the size the product's
`windows-install` demands): the firmware boots a GPT only when its backup is at the disk end.

It proves the route (media, payload nonce, third-disk topology, firmware boot order, GOP frame,
Block I/O write, COM1 markers). It is not Windows and says nothing about Setup or its answer file.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from firmware_esp_boot_smoke import APPS, BUILDER, DISK, ROOT, TARGET, digest, require

FIXTURE_ISO = ROOT / "tools" / "build" / "make_install_fixture_iso.py"
BUILD_STRING = b"26100.1"
HELLO = b"OD-UEFI hello 0.1.0"
SECRET = b"FixturePassword-never-on-COM1"
ANSWER = b'<?xml version="1.0" encoding="utf-8"?>\n<unattend><Password>' + SECRET + b"</Password></unattend>\n"
BUDGET = "4000000000"
WIDTH, HEIGHT = 1024, 768
MARKER = re.compile(rb"^OD8 ([0-9a-f]{32}) (firstlogon|shutdown) ok ([0-9a-f]{64})$")


def run(args, **options):
    return subprocess.run([str(a) for a in args], check=True, capture_output=True, text=True, **options)


def tool_fields(tool, *args):
    return dict(line.split("=", 1) for line in run([tool, *args]).stdout.splitlines() if "=" in line)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def expected_frame() -> bytes:
    """The frame of `install-fixture`'s `draw_frame` for a 1024x768 mode, as BGRX pixels."""
    frame = bytearray(WIDTH * HEIGHT * 4)

    def fill(red, green, blue, x, y, w, h):
        row = bytes((blue, green, red, 0)) * w
        for line in range(y, y + h):
            frame[(line * WIDTH + x) * 4:(line * WIDTH + x + w) * 4] = row

    fill(0x12, 0x1c, 0x2e, 0, 0, WIDTH, HEIGHT)
    bars = ((255, 255, 255), (255, 255, 0), (0, 255, 255), (0, 255, 0),
            (255, 0, 255), (255, 0, 0), (0, 0, 255), (0, 0, 0))
    for index, (red, green, blue) in enumerate(bars):
        fill(red, green, blue, index * (WIDTH // 8), 0, WIDTH // 8, HEIGHT // 2)
    for index in range(16):
        level = (index << 4) & 0xff
        fill(level, 0xff - level, 0x80, index * (WIDTH // 16), HEIGHT // 2, WIDTH // 16, HEIGHT // 4)
    fill(255, 255, 255, WIDTH // 2 - 64, HEIGHT // 8 * 7 - 32, 128, 64)
    return bytes(frame)


def markers(transcript: bytes) -> list[tuple[bytes, bytes, bytes]]:
    found = []
    for line in transcript.split(b"\n"):
        match = MARKER.match(line.rstrip(b"\r"))
        if match:
            found.append(match.groups())
    return found


class Route:
    def __init__(self, scratch: Path, runner: Path, tool: Path, rom: Path):
        self.scratch, self.runner, self.tool, self.rom = scratch, runner, tool, rom

    def boot(self, name: str, disks: list[str], *, expect_shutdown: bool):
        com1 = self.scratch / f"{name}.com1"
        frame = self.scratch / f"{name}.fb"
        started = time.monotonic()
        args = [self.runner, "boot-firmware", "--image", self.rom, "--com1-out", com1,
                "--budget", BUDGET, "--cpu-loop", "unified", "--guest", "windows",
                "--vcpus", "2", "--ram-mib", "4096", "--nvme-pci",
                "--nvram-out", self.scratch / f"{name}.nv", "--framebuffer-out", frame]
        for disk in disks:
            args += ["--disk", disk]
        result = subprocess.run([str(a) for a in args], capture_output=True, text=True, check=False, cwd=ROOT)
        report = json.loads(result.stdout)
        require(report["memory_error"] is None and report["page_fault"] is None, f"{name}: guest fault: {report}")
        if expect_shutdown:
            require(result.returncode == 0 and report["status"] == "completed"
                    and report["stop_reason"] == "Shutdown", f"{name}: no clean shutdown: {result.stdout[:600]}")
        print(f"{name}: {report['retired']} instructions, {time.monotonic() - started:.1f} s", flush=True)
        return com1.read_bytes(), frame.read_bytes(), report


def build(scratch: Path):
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target" / "install-fixture"))
    environment = dict(os.environ, CARGO_TARGET_DIR=str(target))
    if not os.environ.get("OD_SMOKE_PREBUILT_TOOLS"):  # set to reuse the binaries already in the target dir
        subprocess.run(["cargo", "build", "--release", "--locked", "--offline", "-p", "od-runner",
                        "-p", "od-image-tool", "--features", "od-runner/s8-20-nvme-fixture"],
                       check=True, cwd=ROOT, env=environment)
    rom = scratch / "firmware.bin"
    subprocess.run([sys.executable, BUILDER, "--s8-20-nvme-fixture", "--out", rom,
                    "--target-dir", scratch / "fw-target"], check=True, cwd=ROOT, capture_output=True)
    apps = scratch / "app-target"
    environment = dict(os.environ, CARGO_TARGET_DIR=str(apps))
    environment.pop("RUSTFLAGS", None)
    environment.pop("CARGO_ENCODED_RUSTFLAGS", None)
    subprocess.run(["cargo", "build", "--release", "--target", TARGET, "--locked", "--offline",
                    "--bin", "hello", "--bin", "echo", "--bin", "install-fixture", "--bin", "installed-fixture"], check=True, cwd=APPS, env=environment)
    return target / "release" / "od-runner", target / "release" / "od-image-tool", rom, apps / TARGET / "release"


def prepare(scratch: Path, tool: Path, app_dir: Path, disk_gib: int | None = None):
    """ISO -> media with the answer file, payload disk with a nonce, empty target, expected disk.

    With `disk_gib` the target is a sparse file of that many GiB (the size the product demands)
    and there is no expected disk to compare with.
    """
    scratch = scratch / (f"disk-{disk_gib}g" if disk_gib else "disk-40m")
    scratch.mkdir()
    iso = scratch / "fixture.iso"
    arguments = [sys.executable, FIXTURE_ISO, "--installer", app_dir / "install-fixture.efi",
                 "--system-app", app_dir / "hello.efi", "--out", iso]
    if disk_gib:
        arguments[-2:-2] = ["--disk-gib", disk_gib]
    run(arguments)
    first = digest(iso)
    run(arguments[:-1] + [scratch / "again.iso"])
    require(digest(scratch / "again.iso") == first, "the ISO generator is not deterministic")
    require(0 < iso.stat().st_size < 4 * 1024 * 1024, "the fixture ISO should be a few MiB at most")

    editions = tool_fields(tool, "install-editions", "--iso", iso)
    require(editions.get("editions") == "2"
            and "Pro" in editions["edition.2.name"] and "Pro" not in editions["edition.1.name"]
            and editions["edition.2.build"] == BUILD_STRING.decode(), f"editions: {editions}")

    converted = scratch / "converted.raw"
    require(tool_fields(tool, "import-install-media", iso, converted)["published"] == "true", "import")
    answer = scratch / "Autounattend.xml"
    answer.write_bytes(ANSWER)
    media = scratch / "media.raw"
    require(tool_fields(tool, "add-install-file", converted, media, "Autounattend.xml", answer)["published"] == "true",
            "add-install-file")

    nonce = secrets.token_hex(16)
    manifest = scratch / "payload.json"
    manifest.write_text(json.dumps({"version": 1, "spare_mib": 4, "files": []}))
    payload = scratch / "payload.raw"
    require(tool_fields(tool, "make-data-disk", manifest, payload, "--nonce", nonce)["volume_label"] == "OD8PAYLOAD",
            "make-data-disk")

    expected = scratch / "expected-system.raw"
    run([sys.executable, DISK, "--esp-fat32", "--bootx64", app_dir / "hello.efi", "--out", expected])
    target = scratch / "target.raw"
    target.write_bytes(b"")
    with target.open("r+b") as file:
        file.truncate(disk_gib * 1024**3 if disk_gib else expected.stat().st_size)
    return media, payload, target, None if disk_gib else expected, nonce.encode()


def check_install(route: Route, media, payload, target, expected, nonce):
    before = {path: digest(path) for path in (media, payload)}
    transcript, frame, report = route.boot(f"{target.parent.name}-install", [f"{media},ro", str(target), str(payload)], expect_shutdown=True)

    require(b"OD8-FIXTURE FAIL" not in transcript, f"the fixture reported a failure: {transcript[-400:]!r}")
    require(SECRET not in transcript and b"Password" not in transcript, "the answer file reached COM1")
    found = markers(transcript)
    require([name for _, name, _ in found] == [b"firstlogon", b"shutdown"], f"markers: {found}")
    require(all(owner == nonce for owner, _, _ in found), "a marker carries another nonce")
    first_line = b"OD8 %s firstlogon ok %s\n" % (nonce, found[0][2])
    require(found[0][2].decode() == sha256(BUILD_STRING), "firstlogon hash is not the hash of the build string")
    require(found[1][2].decode() == sha256(first_line), "shutdown hash is not the hash of the bytes before it")
    require(transcript.rindex(b"system image written and verified") < transcript.index(first_line.rstrip(b"\n")),
            "a marker was printed before the installation finished")

    require(report["framebuffer"]["width"] == WIDTH and report["framebuffer"]["height"] == HEIGHT, "frame mode")
    require(frame == expected_frame() and report["framebuffer"]["sha256"] == sha256(frame), "the frame differs")

    if expected is not None:
        require(digest(target) == digest(expected), "the target is not the expected installed system")
    require(all(digest(path) == value for path, value in before.items()), "media or payload changed")
    io = {entry["ordinal"]: entry for entry in report["nvme_io_extra"]}
    require(report["nvme_io"]["sectors_written"] == 0 and io[2]["sectors_written"] == 0
            and io[1]["sectors_written"] > 0, f"unexpected disk writes: {report['nvme_io']} {io}")
    print(f"install: markers, frame ({sha256(frame)[:16]}) and target verified")


def check_installed(route: Route, name: str, disks: list[str], target, expected):
    before = digest(target) if expected is not None else None  # no 64 GiB read for the large target
    transcript, _, report = route.boot(f"{target.parent.name}-{name}", disks, expect_shutdown=False)
    require(transcript.count(HELLO) == 1, f"{name}: the installed system did not run once: {transcript[-400:]!r}")
    require(b"OD8-FIXTURE" not in transcript and not markers(transcript), f"{name}: the installer ran again")
    if expected is not None:
        require(digest(target) == before == digest(expected), f"{name}: the target changed")
    print(f"{name}: installed system booted, reported '{report['status']}'")


def check_refusal(route: Route, media, payload, target):
    """A target that already holds a system is not an empty disk: no write, no markers."""
    before = (digest(target), digest(payload))
    transcript, _, _ = route.boot(f"{target.parent.name}-again", [f"{media},ro", str(target), str(payload)], expect_shutdown=True)
    require(b"OD8-FIXTURE FAIL: no empty writable target disk" in transcript and not markers(transcript),
            f"second install was not refused: {transcript[-400:]!r}")
    require((digest(target), digest(payload)) == before, "the refused install wrote a disk")
    print("again: refused with a reason and no markers")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--scratch", type=Path, help="keep the artifacts in this new directory")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="od-install-fixture-") as name:
        scratch = options.scratch or Path(name)
        scratch.mkdir(parents=True, exist_ok=options.scratch is None)
        runner, tool, rom, app_dir = build(scratch)
        route = Route(scratch, runner, tool, rom)
        # The 40 MiB image the generator makes by default, then the layout for a 64 GiB target
        # (the size the product's `windows-install` demands): its backup GPT must be at the disk end.
        for disk_gib in (None, 64):
            media, payload, target, expected, nonce = prepare(scratch, tool, app_dir, disk_gib)
            check_install(route, media, payload, target, expected, nonce)
            check_installed(route, "boot-target-only", [str(target)], target, expected)
            check_installed(route, "boot-payload-target", [str(payload), str(target)], target, expected)
            if expected is not None:
                check_refusal(route, media, payload, target)
        print("install fixture route smoke: ok")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
        detail = getattr(error, "stderr", "") or ""
        print(f"install fixture route smoke: {error} {detail}", file=sys.stderr)
        raise SystemExit(1) from error

#!/usr/bin/env python3
"""Build a deterministic test ROM and exercise firmware keyboard reports via the C owner ABI."""

from __future__ import annotations

import hashlib
import shutil
import subprocess
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]


def run(command: list[str], *, timeout: int = 600) -> None:
    subprocess.run(command, cwd=ROOT, check=True, timeout=timeout)


def main() -> int:
    clang = shutil.which("clang")
    if clang is None:
        raise SystemExit("clang is required for the exported C ABI smoke")

    with tempfile.TemporaryDirectory(prefix="od-xhci-input-owner-") as temporary:
        tmp = Path(temporary)
        target = tmp / "firmware-target"
        rom_a = tmp / "probe-a.bin"
        rom_b = tmp / "probe-b.bin"
        builder = [
            "python3",
            "tools/build/build_firmware.py",
            "--xhci-input-probe",
            "--target-dir",
            str(target),
        ]
        run([*builder, "--out", str(rom_a)])
        run([*builder, "--out", str(rom_b)])
        image_a = rom_a.read_bytes()
        image_b = rom_b.read_bytes()
        if image_a != image_b:
            raise SystemExit("two builds of the opt-in ODFWIMG1 probe differ")
        print(f"probe_sha256={hashlib.sha256(image_a).hexdigest()}")

        run(["cargo", "build", "-p", "od-host", "--offline", "--release"])
        executable = tmp / "firmware_xhci_input_owner_smoke"
        run(
            [
                clang,
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Iinclude",
                "tests/system/firmware_xhci_input_owner_smoke.c",
                "target/release/libod_host.a",
                "-framework",
                "AudioToolbox",
                "-framework",
                "CoreFoundation",
                "-framework",
                "Security",
                "-framework",
                "SystemConfiguration",
                "-framework",
                "CoreServices",
                "-framework",
                "Foundation",
                "-lpthread",
                "-ldl",
                "-lm",
                "-o",
                str(executable),
            ]
        )
        run([str(executable), str(rom_a)], timeout=600)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())

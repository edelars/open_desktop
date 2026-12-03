#!/usr/bin/env python3
"""Build the freestanding Stage 11 COM2 HELLO/CAPABILITIES/TIME_SYNC/SHUTDOWN PIO fixture."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import struct
import subprocess
import zlib
from pathlib import Path


class BuildError(Exception):
    pass


FIRMWARE_IMAGE_BYTES = 0x0040_0000
FIRMWARE_HEADER_BYTES = 0x40
FIRMWARE_LINK_BASE = 0x0020_0000
FIRMWARE_CRC_OFFSET = 0x30
FIRMWARE_HANDOFF_MINOR_MAX = 19


def firmware_image(code: bytes) -> bytes:
    """Wrap the fixture in a trimmed ODFWIMG1 image with merged handoff capability v1.19 support."""
    if not code or FIRMWARE_HEADER_BYTES + len(code) > FIRMWARE_IMAGE_BYTES:
        raise BuildError("guest code must fit after the ODFWIMG1 header")
    padded = bytearray(FIRMWARE_IMAGE_BYTES)
    padded[:8] = b"ODFWIMG1"
    struct.pack_into("<IIQQQHH", padded, 0x08, 1, FIRMWARE_HEADER_BYTES, FIRMWARE_IMAGE_BYTES,
                     FIRMWARE_LINK_BASE, FIRMWARE_HEADER_BYTES, 1, FIRMWARE_HANDOFF_MINOR_MAX)
    padded[FIRMWARE_HEADER_BYTES : FIRMWARE_HEADER_BYTES + len(code)] = code
    struct.pack_into("<I", padded, FIRMWARE_CRC_OFFSET, zlib.crc32(padded))
    return bytes(padded[: FIRMWARE_HEADER_BYTES + len(code)])


def executable(value: str | None, name: str) -> Path:
    candidate = Path(value).expanduser() if value else None
    if candidate is None:
        found = shutil.which(name)
        if not found:
            raise BuildError(f"could not find {name!r} on PATH")
        candidate = Path(found)
    if not candidate.is_absolute():
        found = shutil.which(str(candidate))
        if not found:
            raise BuildError(f"could not find executable {candidate}")
        candidate = Path(found)
    candidate = candidate.absolute()
    if not candidate.is_file() or not os.access(candidate, os.X_OK):
        raise BuildError(f"{name} is not executable: {candidate}")
    return candidate


def run(command: list[str], env: dict[str, str]) -> str:
    result = subprocess.run(command, env=env, check=False, capture_output=True, text=True)
    if result.returncode:
        detail = (result.stderr or result.stdout).strip()
        raise BuildError(f"command failed ({result.returncode}): {command!r}\n{detail}")
    return (result.stdout + result.stderr).strip()


def toolchain() -> tuple[Path, Path, Path, str, str]:
    clang = executable(os.environ.get("STAGE11_CLANG"), "clang")
    rustc = executable(os.environ.get("RUSTC"), "rustc")
    rustc_version = run([str(rustc), "-vV"], os.environ.copy())
    host = next(
        (line.split(":", 1)[1].strip() for line in rustc_version.splitlines() if line.startswith("host:")),
        None,
    )
    if host is None:
        raise BuildError("rustc -vV did not report the host triple")
    sysroot = Path(run([str(rustc), "--print", "sysroot"], os.environ.copy()).strip())
    tool_dir = sysroot / "lib/rustlib" / host / "bin"
    linker_candidates = [tool_dir / "gcc-ld/ld.lld", tool_dir / "ld.lld"]
    linker = next((path for path in linker_candidates if path.is_file()), None)
    objcopy = tool_dir / "rust-objcopy"
    if linker is None or not objcopy.is_file():
        raise BuildError(f"Rust sysroot does not contain ld.lld/rust-objcopy: {tool_dir}")
    ld_version = run([str(linker), "--version"], os.environ.copy()).splitlines()[0]
    return clang, linker, objcopy, run([str(clang), "--version"], os.environ.copy()).splitlines()[0], ld_version


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--install-fixture",
        action="store_true",
        help="write the generated binary and manifest into the tracked fixture directory",
    )
    args = parser.parse_args()

    root = Path(__file__).resolve().parents[2]
    fixture = root / "tests/fixtures/guest/stage11/agent_pio_probe"
    build_dir = root / "work/stage11/agent_pio_probe_build"
    build_dir.mkdir(parents=True, exist_ok=True)
    source = fixture / "entry.S"
    linker_script = fixture / "layout.ld"
    if not source.is_file() or not linker_script.is_file():
        raise BuildError("fixture source or linker script is missing")

    clang, linker, objcopy, clang_version, linker_version = toolchain()
    env = os.environ.copy()
    env.update({"LC_ALL": "C", "SOURCE_DATE_EPOCH": "0"})
    object_path = build_dir / "entry.o"
    elf_path = build_dir / "agent_pio_probe.elf"
    binary_path = build_dir / "agent_pio_probe.bin"
    image_path = build_dir / "agent_pio_probe.img"
    run(
        [
            str(clang),
            "--target=x86_64-unknown-none-elf",
            "-x",
            "assembler",
            "-ffreestanding",
            "-fno-pic",
            "-fno-pie",
            "-mno-red-zone",
            "-c",
            str(source),
            "-o",
            str(object_path),
        ],
        env,
    )
    run(
        [
            str(linker),
            "-m",
            "elf_x86_64",
            "--build-id=none",
            "-T",
            str(linker_script),
            "-o",
            str(elf_path),
            str(object_path),
        ],
        env,
    )
    run([str(objcopy), "-O", "binary", str(elf_path), str(binary_path)], env)
    binary = binary_path.read_bytes()
    if not binary or 0xF4 not in binary or b"\xec" not in binary or b"\xee" not in binary:
        raise BuildError("generated code must contain IN AL,DX, OUT DX,AL, and HLT")
    image = firmware_image(binary)
    image_path.write_bytes(image)

    manifest = {
        "schema": "stage11-agent-caps-timesync-shutdown-pio-v1",
        "source_revision": run(["git", "rev-parse", "HEAD"], env).strip(),
        "generator": "tools/build/build_stage11_agent_probe.py",
        "generation_command": "python3 tools/build/build_stage11_agent_probe.py --install-fixture",
        "profile": "COM2 PIO HELLO; reject bad-CRC and invalid CAPABILITIES; validate/store CAPABILITIES and TIME_SYNC; send TIME_SYNC_ACK seq 1; validate SHUTDOWN_REQUEST seq 2 and host_timeout_ms; send SHUTDOWN_ACK then SHUTDOWN_DONE seq 2; HLT",
        "target": "x86_64-unknown-none-elf, Long64 CPL0 firmware-board entry",
        "generation_parameters": {
            "assembly_source": "tests/fixtures/guest/stage11/agent_pio_probe/entry.S",
            "linker_script": "tests/fixtures/guest/stage11/agent_pio_probe/layout.ld",
            "assembler_flags": [
                "-x assembler",
                "-ffreestanding",
                "-fno-pic",
                "-fno-pie",
                "-mno-red-zone",
            ],
            "linker_flags": ["-m elf_x86_64", "--build-id=none"],
            "objcopy_format": "binary",
            "firmware_image": {
                "format": "ODFWIMG1",
                "output": "agent_pio_probe.img",
                "padded_bytes": FIRMWARE_IMAGE_BYTES,
                "link_base": "0x00200000",
                "entry_offset": FIRMWARE_HEADER_BYTES,
                "handoff_major": 1,
                "handoff_minor_max": FIRMWARE_HANDOFF_MINOR_MAX,
                "crc32_offset": FIRMWARE_CRC_OFFSET,
                "crc32_scope": "full 4 MiB zero-padded image with CRC field zeroed",
            },
            "hello_frame": {
                "type": "HELLO",
                "seq": 1,
                "proto_min": 1,
                "proto_max": 1,
                "capability_bits": 15,
                "max_payload": 61440,
                "os_kind": 2,
                "build": "probe-1",
            },
            "negative_host_frames": {
                "bad_crc_capabilities": "CAPABILITIES with payload mutation and stale payload CRC",
                "invalid_capabilities": "CAPABILITIES with enabled_bits outside HELLO capability_bits and valid CRCs",
            },
            "host_response_frame": {
                "type": "CAPABILITIES",
                "seq": 1,
                "selected_version": 1,
                "enabled_bits": 12,
                "max_payload": 61440,
                "time_sync_period_s": 60,
                "host_session_id": "nonzero random value from AgentService.Configuration; recorded from actual CAPS",
            },
            "guest_store_gpa": "0x00800000",
            "guest_ram_records": {
                "validation_flags": "0x00800080 (bad CRC rejected=1, invalid CAPS rejected=2, valid CAPS accepted=4)",
                "capabilities_payload": "0x00800090 (24 bytes)",
                "time_sync_payload": "0x008000b0 (24 bytes; fixture data only, no OS clock set)",
                "time_sync_ack_payload": "0x008000d0 (status=2, synthetic observed_offset_ns=-250000000)",
            },
            "time_sync_ack": {
                "type": "TIME_SYNC_ACK",
                "seq": 1,
                "status": 2,
                "reserved": 0,
                "synthetic_observed_offset_ns": -250000000,
                "os_clock_modified": False,
            },
            "time_sync_frame": {
                "type": "TIME_SYNC",
                "seq": 1,
                "host_utc_ns": "dynamic nonnegative SystemAgentClock CLOCK_REALTIME nanoseconds",
                "host_mono_ns": "dynamic positive SystemAgentClock CLOCK_MONOTONIC nanoseconds",
                "reason": 1,
                "reserved": 0,
            },
            "shutdown_request": {
                "type": "SHUTDOWN_REQUEST",
                "seq": 2,
                "host_timeout_ms": 90000,
                "reserved": 0,
            },
            "shutdown_ack": {
                "type": "SHUTDOWN_ACK",
                "seq": 2,
                "status": 0,
                "reserved": 0,
                "os_error": 0,
                "claims_os_shutdown": False,
            },
            "shutdown_done": {
                "type": "SHUTDOWN_DONE",
                "seq": 2,
                "phase": 1,
                "reserved": 0,
                "claims_os_shutdown": False,
            },
            "shutdown_request_ram_record": "0x008000e0 (validated host_timeout_ms and reserved)",
            "rust_board_host_injection_order": [
                "CAPABILITIES bad payload CRC",
                "CAPABILITIES enabled_bits outside HELLO mask, valid CRCs",
                "valid CAPABILITIES",
                "TIME_SYNC",
                "SHUTDOWN_REQUEST",
            ],
            "rust_board_host_injection_bytes": 224,
            "swift_host_path": "production AgentService through session-owned COM2 in one engine display session",
            "uart": "COM2 0x2f8..0x2ff, polling LSR at 0x2fd, 8N1 divisor 1",
        },
        "source_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
        "linker_sha256": hashlib.sha256(linker_script.read_bytes()).hexdigest(),
        "binary_sha256": hashlib.sha256(binary).hexdigest(),
        "binary_bytes": len(binary),
        "firmware_image_sha256": hashlib.sha256(image).hexdigest(),
        "firmware_image_bytes": len(image),
        "toolchain": {
            "clang": clang_version,
            "ld_lld": linker_version,
            "platform": platform.platform(),
        },
    }
    manifest_path = build_dir / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"built {binary_path} ({len(binary)} bytes, sha256 {manifest['binary_sha256']})")

    if args.install_fixture:
        target_binary = fixture / "agent_pio_probe.bin"
        target_image = fixture / "agent_pio_probe.img"
        target_manifest = fixture / "manifest.json"
        shutil.copyfile(binary_path, target_binary)
        shutil.copyfile(image_path, target_image)
        target_manifest.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        print(f"installed {target_binary}, {target_image}, and {target_manifest}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except BuildError as error:
        raise SystemExit(f"build_stage11_agent_probe: {error}")

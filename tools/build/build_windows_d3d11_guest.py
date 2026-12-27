#!/usr/bin/env python3
"""Build the freestanding x86-64 D3D11 guest and flatten its PE into RAM."""

from __future__ import annotations

import argparse
import os
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path


SDK_VERSION = "10.0.26100.0"
IMAGE_BASE = 0x100000
MAX_IMAGE_BYTES = 1024 * 1024
OUTPUT_NAMES = ("od3d11_guest.exe", "od3d11_guest.map", "od3d11_guest.bin")


def run(command: list[str], env: dict[str, str]) -> None:
    print(shlex.join(command), flush=True)
    subprocess.run(command, env=env, check=True)


def u16(data: bytes, offset: int) -> int:
    if offset < 0 or offset + 2 > len(data):
        raise ValueError("truncated PE field")
    return int.from_bytes(data[offset:offset + 2], "little")


def u32(data: bytes, offset: int) -> int:
    if offset < 0 or offset + 4 > len(data):
        raise ValueError("truncated PE field")
    return int.from_bytes(data[offset:offset + 4], "little")


def u64(data: bytes, offset: int) -> int:
    if offset < 0 or offset + 8 > len(data):
        raise ValueError("truncated PE field")
    return int.from_bytes(data[offset:offset + 8], "little")


def flatten_pe(path: Path) -> tuple[bytes, int]:
    data = path.read_bytes()
    if len(data) < 64 or data[:2] != b"MZ":
        raise ValueError("linker output is not a valid PE image")
    pe = u32(data, 0x3C)
    if pe + 24 > len(data) or data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("linker output has no valid PE header")
    if u16(data, pe + 4) != 0x8664:
        raise ValueError("PE machine must be AMD64")
    section_count = u16(data, pe + 6)
    optional_size = u16(data, pe + 20)
    optional = pe + 24
    if optional_size < 112 + 6 * 8 or optional + optional_size > len(data):
        raise ValueError("truncated PE32+ optional header or data directories")
    if u16(data, optional) != 0x20B:
        raise ValueError("guest image must be PE32+")
    entry_rva = u32(data, optional + 16)
    if u64(data, optional + 24) != IMAGE_BASE:
        raise ValueError("PE image base must be 0x100000")
    if u32(data, optional + 108) < 6:
        raise ValueError("PE data directory table is incomplete")
    if u32(data, optional + 112 + 8) != 0 or u32(data, optional + 112 + 12) != 0:
        raise ValueError("guest PE must not have an import directory")
    if u32(data, optional + 112 + 5 * 8) != 0 or u32(data, optional + 112 + 5 * 8 + 4) != 0:
        raise ValueError("guest PE must not have a relocation directory")
    dll_characteristics = u16(data, optional + 70)
    if dll_characteristics & 0x40:
        raise ValueError("guest PE must not request dynamic base relocation")

    table = optional + optional_size
    if table + section_count * 40 > len(data):
        raise ValueError("truncated PE section table")
    sections: list[tuple[int, int, int, int, int]] = []
    extent = 0
    entry_is_code = False
    for index in range(section_count):
        item = table + index * 40
        virtual_size = u32(data, item + 8)
        virtual_address = u32(data, item + 12)
        raw_size = u32(data, item + 16)
        raw_offset = u32(data, item + 20)
        characteristics = u32(data, item + 36)
        mapped_size = max(virtual_size, raw_size)
        end = virtual_address + mapped_size
        if end < virtual_address or end > MAX_IMAGE_BYTES:
            raise ValueError("PE sections exceed the 1 MiB guest image limit")
        if virtual_address < 4 and end > 0:
            raise ValueError("PE section overlaps the flat image entry DWORD")
        if raw_size and (raw_offset + raw_size > len(data) or raw_offset < table + section_count * 40):
            raise ValueError("PE section raw data is outside the file or overlaps headers")
        if mapped_size:
            sections.append((virtual_address, mapped_size, raw_offset, raw_size, characteristics))
            extent = max(extent, end)
            if (virtual_address <= entry_rva < virtual_address + raw_size and
                    characteristics & 0x20000000):
                entry_is_code = True
    if entry_rva < 4 or not entry_is_code:
        raise ValueError("PE entry point is not inside initialized executable bytes")
    sections.sort()
    prior_end = 0
    for virtual_address, mapped_size, _, _, _ in sections:
        if virtual_address < prior_end:
            raise ValueError("overlapping PE virtual sections")
        prior_end = virtual_address + mapped_size
    if extent < 4 or extent > MAX_IMAGE_BYTES:
        raise ValueError("flat guest image size is outside 4 bytes..1 MiB")

    image = bytearray(extent)
    for virtual_address, _, raw_offset, raw_size, _ in sections:
        if raw_size:
            image[virtual_address:virtual_address + raw_size] = data[raw_offset:raw_offset + raw_size]
    entry_rip = IMAGE_BASE + entry_rva
    image[:4] = entry_rip.to_bytes(4, "little")
    return bytes(image), entry_rip


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wdk-root", type=Path, required=True,
                        help="extracted WDK package root containing c/Include")
    parser.add_argument("--sdk-root", type=Path, required=True,
                        help="extracted Windows SDK C++ package root containing c/Include")
    parser.add_argument("--output-dir", type=Path, required=True,
                        help="new or existing directory for PE, map and flat RAM image")
    parser.add_argument("--lld", help="path to rust-lld or lld-link")
    args = parser.parse_args()

    source_dir = root / "guest/windows/drivers/display/src"
    test_dir = root / "guest/windows/tests"
    wdk_include = args.wdk_root / "c/Include" / SDK_VERSION
    sdk_include = args.sdk_root / "c/Include" / SDK_VERSION
    for required in (wdk_include / "shared", wdk_include / "um", wdk_include / "km/crt",
                     sdk_include / "shared", sdk_include / "um", sdk_include / "ucrt",
                     source_dir / "odgx.c", source_dir / "od3d11.c",
                     source_dir / "odgx_packet.h",
                     source_dir / "od3d11_ddi.c", test_dir / "od3d11_ddi_test.c",
                     test_dir / "od3d11_ddi_test.h", test_dir / "od3d11_guest.c"):
        if not required.exists():
            parser.error(f"required input does not exist: {required}")

    output_dir = args.output_dir.expanduser().absolute()
    if output_dir.is_symlink():
        parser.error("output directory must not be a symbolic link")
    output_paths = [output_dir / name for name in OUTPUT_NAMES]
    for output in output_paths:
        if output.is_symlink():
            parser.error(f"refusing to follow symbolic-link output: {output}")
        if output.exists():
            parser.error(f"refusing to overwrite existing output: {output}")
    compiler = shutil.which("clang")
    if compiler is None:
        parser.exit(1, "build_windows_d3d11_guest: clang not found on PATH\n")
    if args.lld:
        linker = args.lld
    else:
        rustc = shutil.which("rustc")
        if rustc is None:
            parser.exit(1, "build_windows_d3d11_guest: rustc not found on PATH; pass --lld\n")
        result = subprocess.run([rustc, "--print", "sysroot"], capture_output=True,
                                text=True, check=False)
        if result.returncode != 0:
            parser.exit(result.returncode, "build_windows_d3d11_guest: rustc --print sysroot failed\n")
        linker = str(Path(result.stdout.strip()) /
                     "lib/rustlib/aarch64-apple-darwin/bin/rust-lld")
    found_linker = shutil.which(linker) if not os.path.dirname(linker) else None
    if found_linker is None and Path(linker).is_file():
        found_linker = str(Path(linker))
    if found_linker is None:
        parser.error(f"linker not found: {linker}")
    linker = str(Path(found_linker).absolute())

    output_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update({"LC_ALL": "C", "SOURCE_DATE_EPOCH": "0"})
    with tempfile.TemporaryDirectory(prefix="od-d3d11-guest-", dir=output_dir) as temporary:
        build_dir = Path(temporary)
        # This optimization profile applies only to this test image. Experiments found that
        # -O2 emits an unsupported multi-prefix NOP and -Oz emits unsupported MOVSD
        # memory-to-XMM; -Oz -mno-sse2 reaches queue execution consistently. XMM and SSE1
        # remain available in the guest CPU profile.
        common = [
            "-std=c11", "-ffreestanding", "-fno-builtin", "-fno-stack-protector",
            "-Oz", "-mno-sse2",
            "-fno-unwind-tables", "-fno-asynchronous-unwind-tables", "-fno-vectorize",
            "-fno-slp-vectorize", "-mno-avx", "-mno-red-zone", "-mno-stack-arg-probe",
            "-fms-extensions", "-fms-compatibility-version=19.40", "-D_AMD64_",
            "-D_WIN32_WINNT=0x0a00", "-DNTDDI_VERSION=0x0A000008",
            "-DWIN32_LEAN_AND_MEAN", "-isystem", str(sdk_include / "shared"),
            "-isystem", str(sdk_include / "um"), "-isystem", str(wdk_include / "um"),
            "-isystem", str(wdk_include / "shared"), "-isystem", str(wdk_include / "km/crt"),
            "-isystem", str(sdk_include / "ucrt"), f"-I{source_dir}", f"-I{test_dir}",
            "-Wall", "-Wextra", "-Werror", "-Wno-pragma-pack", "-Wno-ignored-attributes",
            "-Wno-nonportable-include-path",
        ]
        units = ((source_dir / "odgx.c", "odgx.obj", False),
                 (source_dir / "od3d11.c", "od3d11.obj", False),
                 (test_dir / "od3d11_guest.c", "od3d11_guest.obj", True))
        objects: list[Path] = []
        for source, object_name, combine_ddi in units:
            command = [compiler, "--target=x86_64-pc-windows-msvc", *common]
            if combine_ddi:
                command += [
                    "-include", str(source_dir / "od3d11_ddi.c"),
                    "-include", str(test_dir / "od3d11_ddi_test.c"),
                ]
            command += ["-c", str(source), "-o", str(build_dir / object_name)]
            run(command, env)
            objects.append(build_dir / object_name)

        pe_path = build_dir / OUTPUT_NAMES[0]
        map_path = build_dir / OUTPUT_NAMES[1]
        link = [linker]
        if Path(linker).name.lower() not in {"lld-link", "lld-link.exe"}:
            link += ["-flavor", "link"]
        link += [
            "/threads:1", "/machine:x64", "/subsystem:console", "/entry:OdGuestEntry",
            "/nodefaultlib", "/base:0x100000", "/fixed", "/release", "/timestamp:0",
            "/opt:ref", "/opt:icf", f"/map:{map_path}", f"/out:{pe_path}",
            *(str(obj) for obj in objects),
        ]
        run(link, env)
        try:
            image, entry_rip = flatten_pe(pe_path)
            if not map_path.is_file():
                raise ValueError("linker did not create the requested map file")
            if int.from_bytes(image[:4], "little") != entry_rip:
                raise ValueError("flat image entry marker does not match PE entry point")
            flat_path = build_dir / OUTPUT_NAMES[2]
            flat_path.write_bytes(image)
            for source, destination in zip(
                    (pe_path, map_path, flat_path), output_paths, strict=True):
                os.link(source, destination, follow_symlinks=False)
        except (OSError, ValueError) as error:
            parser.exit(1, f"build_windows_d3d11_guest: {error}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

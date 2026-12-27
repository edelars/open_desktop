#!/usr/bin/env python3
"""Cross-build the Windows x86-64 display-only driver with Apple Clang and LLD."""

from __future__ import annotations

import argparse
import os
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path


SDK_VERSION = "10.0.26100.0"
MODULES = ("odfb", "miniport", "vidpn")


def run(command: list[str], env: dict[str, str]) -> int:
    print(shlex.join(command), flush=True)
    return subprocess.run(command, env=env, check=False).returncode


def check_pe_image(path: Path, expected_subsystem: int) -> None:
    data = path.read_bytes()
    if len(data) < 64 or data[:2] != b"MZ":
        raise ValueError("linker output is not a valid PE image")
    pe_offset = int.from_bytes(data[0x3C:0x40], "little")
    if pe_offset + 24 > len(data) or data[pe_offset : pe_offset + 4] != b"PE\0\0":
        raise ValueError("linker output has no valid PE header")
    machine = int.from_bytes(data[pe_offset + 4 : pe_offset + 6], "little")
    optional_size = int.from_bytes(data[pe_offset + 20 : pe_offset + 22], "little")
    optional = pe_offset + 24
    if machine != 0x8664 or optional_size < 70 or optional + optional_size > len(data):
        raise ValueError("image must be an x64 PE32+ image")
    if int.from_bytes(data[optional : optional + 2], "little") != 0x20B:
        raise ValueError("image must be a PE32+ image")
    entry = int.from_bytes(data[optional + 16 : optional + 20], "little")
    subsystem = int.from_bytes(data[optional + 68 : optional + 70], "little")
    if entry == 0:
        raise ValueError("PE entry point is zero")
    if subsystem != expected_subsystem:
        raise ValueError(f"PE subsystem does not match expected value {expected_subsystem}")


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wdk-root", type=Path, required=True,
                        help="extracted WDK package root containing c/Include and c/Lib")
    parser.add_argument("--sdk-root", type=Path, required=True,
                        help="extracted Windows SDK C++ package root containing c/Include")
    parser.add_argument("--output-dir", type=Path,
                        help="output directory (default: work/s10-22/oddisplay-x64)")
    parser.add_argument("--lld", help="path to rust-lld or lld-link")
    parser.add_argument("--with-resize", action="store_true",
                        help="also build the independent Windows display resize helper")
    args = parser.parse_args()

    source_dir = root / "guest/windows/drivers/display/src"
    inf_source = root / "guest/windows/drivers/display/oddisplay.inf"
    wdk_include = args.wdk_root / "c/Include" / SDK_VERSION
    sdk_include = args.sdk_root / "c/Include" / SDK_VERSION
    wdk_lib = args.wdk_root / "c/Lib" / SDK_VERSION / "km/x64"
    for required in (wdk_include / "km", wdk_include / "shared", sdk_include / "shared",
                     wdk_lib, inf_source):
        if not required.exists():
            parser.error(f"required input does not exist: {required}")

    output_dir = args.output_dir or root / "work/s10-22/oddisplay-x64"
    output_dir = output_dir.expanduser().absolute()
    output_files = [output_dir / "oddisplay.sys", output_dir / "oddisplay.inf"]
    if args.with_resize:
        output_files.append(output_dir / "odresize.exe")
    input_files = [*(source_dir / f"{module}.c" for module in MODULES), inf_source]
    protected = {path.resolve() for path in input_files}
    if any(path.resolve() in protected for path in output_files):
        parser.error("output files must not replace driver source files")
    if output_dir.is_symlink():
        parser.error("output directory must not be a symbolic link")
    for path in output_files:
        if path.is_symlink():
            parser.error(f"refusing to follow symbolic-link output: {path}")
        if path.exists() and not path.is_file():
            parser.error(f"output path exists and is not a regular file: {path}")

    compiler = shutil.which("clang")
    if compiler is None:
        parser.exit(1, "build_windows_display: clang not found on PATH\n")
    if args.lld:
        linker = args.lld
    else:
        rustc = shutil.which("rustc")
        if rustc is None:
            parser.exit(1, "build_windows_display: rustc not found on PATH; pass --lld\n")
        result = subprocess.run([rustc, "--print", "sysroot"], capture_output=True,
                                text=True, check=False)
        if result.returncode != 0:
            parser.exit(result.returncode, "build_windows_display: rustc --print sysroot failed\n")
        linker = str(Path(result.stdout.strip()) /
                     "lib/rustlib/aarch64-apple-darwin/bin/rust-lld")
    linker_path = shutil.which(linker) if not os.path.dirname(linker) else None
    if linker_path is None and Path(linker).is_file():
        linker_path = str(Path(linker))
    if linker_path is None:
        parser.error(f"linker not found: {linker}")
    linker = str(Path(linker_path).absolute())
    clangxx = None
    mingw_cxx = None
    if args.with_resize:
        clangxx = shutil.which("clang++")
        mingw_cxx = shutil.which("x86_64-w64-mingw32-g++")
        if clangxx is None:
            parser.error("clang++ not found on PATH (required by --with-resize)")
        if mingw_cxx is None:
            parser.error("x86_64-w64-mingw32-g++ not found on PATH (required by --with-resize)")

    output_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update({"LC_ALL": "C", "SOURCE_DATE_EPOCH": "0"})
    with tempfile.TemporaryDirectory(prefix="od-display-build-", dir=output_dir) as temporary:
        build_dir = Path(temporary)
        for module in MODULES:
            command = [
                compiler, "--target=x86_64-pc-windows-msvc", "-std=c11",
                "-ffreestanding", "-fms-extensions", "-fms-compatibility-version=19.40",
                "-fstack-protector-strong", "-funwind-tables", "-mgeneral-regs-only",
                "-mno-red-zone", "-O1", "-D_AMD64_", "-DAMD64", "-D_KERNEL_MODE",
                "-D_WIN32_WINNT=0x0a00", "-DNTDDI_VERSION=0x0A000008",
                "-isystem", str(wdk_include / "km"), "-isystem", str(wdk_include / "shared"),
                "-isystem", str(sdk_include / "shared"),
                "-isystem", str(wdk_include / "km/crt"),
                "-isystem", str(sdk_include / "ucrt"), "-isystem", str(sdk_include / "um"),
                "-isystem", str(wdk_include / "um"), f"-I{source_dir}", "-Werror", "-Wall",
                "-Wextra", "-c", str(source_dir / f"{module}.c"), "-o",
                str(build_dir / f"{module}.obj"),
            ]
            status = run(command, env)
            if status:
                return status

        link_command = [linker]
        if os.path.basename(linker).lower() not in {"lld-link", "lld-link.exe"}:
            link_command += ["-flavor", "link"]
        link_command += [
            "/threads:1", "/driver", "/subsystem:native,10.00", "/machine:x64",
            "/entry:GsDriverEntry", "/nodefaultlib", "/dynamicbase", "/nxcompat",
            "/release", "/timestamp:0", "/opt:ref", "/opt:icf", f"/libpath:{wdk_lib}",
            "displib.lib", "ntoskrnl.lib", "hal.lib", "ntstrsafe.lib",
            "bufferoverflowfastfailk.lib", f"/map:{build_dir / 'oddisplay.map'}",
            f"/out:{build_dir / 'oddisplay.sys'}",
            *(str(build_dir / f"{module}.obj") for module in MODULES),
        ]
        status = run(link_command, env)
        if status:
            return status
        try:
            check_pe_image(build_dir / "oddisplay.sys", 1)
            if args.with_resize:
                resize_source = root / "guest/windows/agent/src/display_resize_main.cpp"
                resize_obj = build_dir / "display_resize.obj"
                resize_exe = build_dir / "odresize.exe"
                compile_resize = [
                    clangxx, "--target=x86_64-pc-windows-msvc", "-std=c++20",
                    "-fms-extensions", "-fms-compatibility-version=19.40", "-ffreestanding",
                    "-fno-exceptions", "-fno-rtti", "-D_AMD64_", "-DAMD64", "-DNOMINMAX",
                    "-DWIN32_LEAN_AND_MEAN", "-D_WIN32_WINNT=0x0a00",
                    "-DNTDDI_VERSION=0x0A000008", "-DUNICODE", "-D_UNICODE",
                    "-isystem", str(sdk_include / "shared"), "-isystem", str(sdk_include / "um"),
                    "-isystem", str(wdk_include / "km/crt"), "-isystem", str(sdk_include / "ucrt"),
                    "-isystem", str(wdk_include / "shared"), "-Wall", "-Wextra", "-Werror",
                    "-O1", "-c", str(resize_source), "-o", str(resize_obj),
                ]
                status = run(compile_resize, env)
                if status:
                    return status
                link_resize = [
                    mingw_cxx, str(resize_obj), "-static", "-Wl,--no-insert-timestamp",
                    "-lgdi32", "-luser32", "-o", str(resize_exe),
                ]
                status = run(link_resize, env)
                if status:
                    return status
                check_pe_image(resize_exe, 3)
            inf_text = inf_source.read_text(encoding="ascii")
            inf_bytes = (inf_text.replace("\r\n", "\n").replace("\r", "\n")
                         .replace("\n", "\r\n").encode("ascii"))
        except (OSError, UnicodeError, ValueError) as error:
            parser.exit(1, f"build_windows_display: {error}\n")
        inf_staged = build_dir / "oddisplay.inf"
        inf_staged.write_bytes(inf_bytes)
        try:
            os.replace(build_dir / "oddisplay.sys", output_files[0])
            os.replace(inf_staged, output_files[1])
            if args.with_resize:
                os.replace(build_dir / "odresize.exe", output_files[2])
        except OSError as error:
            parser.exit(1, f"build_windows_display: cannot install outputs: {error}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

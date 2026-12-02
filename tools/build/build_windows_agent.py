#!/usr/bin/env python3
"""Cross-build the Windows x86-64 agent with MinGW-w64, outside Cargo."""

from __future__ import annotations

import argparse
import os
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        help="output executable (default: work/stage11/windows_agent/open-desktop-agent.exe)",
    )
    parser.add_argument(
        "--clipboard-test", action="store_true",
        help="build a TEST-ONLY service with clipboard bridge wiring",
    )
    parser.add_argument(
        "--bridge-output",
        type=Path,
        help="clipboard bridge executable (default: alongside the service executable)",
    )
    args = parser.parse_args()
    default_output = root / "work/stage11/windows_agent/open-desktop-agent.exe"
    if args.output is None:
        args.output = (root / "work/stage11/windows_agent/clipboard-test/open-desktop-agent.exe"
                       if args.clipboard_test else default_output)
    if args.bridge_output is None:
        args.bridge_output = args.output.parent / "open-desktop-clipboard-bridge.exe"
    if args.output.resolve() == args.bridge_output.resolve():
        parser.error("service and clipboard bridge outputs must be different files")
    default_artifacts = {
        default_output.resolve(),
        (default_output.parent / "open-desktop-clipboard-bridge.exe").resolve(),
    }
    if args.clipboard_test and ({args.output.resolve(), args.bridge_output.resolve()}
                                & default_artifacts):
        parser.error("clipboard test artifacts must not overwrite default artifacts")
    compiler = shutil.which("x86_64-w64-mingw32-g++")
    if compiler is None:
        parser.exit(1, "build_windows_agent: x86_64-w64-mingw32-g++ not found on PATH\n")
    windmc = shutil.which("x86_64-w64-mingw32-windmc")
    if windmc is None:
        parser.exit(1, "build_windows_agent: x86_64-w64-mingw32-windmc not found on PATH\n")
    windres = shutil.which("x86_64-w64-mingw32-windres")
    if windres is None:
        parser.exit(1, "build_windows_agent: x86_64-w64-mingw32-windres not found on PATH\n")

    source_dir = root / "guest/windows/agent/src"
    sources = [
        "service_main.cpp",
        "agent_session.cpp",
        "odag_v1.cpp",
        "win32_platform.cpp",
        "win32_event_log.cpp",
        "file_receiver.cpp",
        "win32_file_sink.cpp",
        "win32_inbox.cpp",
    ]
    if args.clipboard_test:
        sources += ["win32_clipboard_service_port.cpp", "win32_clipboard_pipe_server.cpp",
                    "clipboard_pipe_v1.cpp"]
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.bridge_output.parent.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update({"LC_ALL": "C", "SOURCE_DATE_EPOCH": "0"})
    with tempfile.TemporaryDirectory(prefix="od-agent-resource-") as temporary:
        resource_dir = Path(temporary)
        commands = [
            [windmc, "-U", "-h", temporary, "-r", temporary,
             str(source_dir / "event_messages.mc")],
            [windres, "-I", temporary, "-i", str(resource_dir / "event_messages.rc"),
             "-O", "coff", "-o", str(resource_dir / "event_messages.o")],
        ]
        for command in commands:
            print(shlex.join(command), flush=True)
            result = subprocess.run(command, env=env, check=False)
            if result.returncode != 0:
                return result.returncode
        command = [
            compiler,
            "-std=c++20",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-municode",
            "-static",
            "-Wl,--no-insert-timestamp",
            *(["-DOD_CLIPBOARD_TEST_ONLY"] if args.clipboard_test else []),
            *(str(source_dir / source) for source in sources),
            str(resource_dir / "event_messages.o"),
            "-o",
            str(args.output),
            "-ladvapi32",
            "-lshell32",
            "-lole32",
            "-luuid",
            "-luser32",
        ]
        print(shlex.join(command), flush=True)
        result = subprocess.run(command, env=env, check=False)
        if result.returncode != 0:
            return result.returncode
    command = [
        compiler,
        "-std=c++20",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-pedantic",
        "-municode",
        "-mwindows",
        "-static",
        "-Wl,--no-insert-timestamp",
        *(str(source_dir / source) for source in [
            "clipboard_bridge_main.cpp",
            "clipboard_pipe_v1.cpp",
            "win32_clipboard.cpp",
            "win32_clipboard_pipe_client.cpp",
        ]),
        "-o",
        str(args.bridge_output),
        "-luser32",
    ]
    print(shlex.join(command), flush=True)
    return subprocess.run(command, env=env, check=False).returncode


if __name__ == "__main__":
    raise SystemExit(main())

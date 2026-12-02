#!/usr/bin/env python3
"""Cross-build the Windows x86-64 agent with MinGW-w64, outside Cargo."""

from __future__ import annotations

import argparse
import os
import shlex
import shutil
import subprocess
from pathlib import Path


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        default=root / "work/stage11/windows_agent/open-desktop-agent.exe",
        help="output executable (default: work/stage11/windows_agent/open-desktop-agent.exe)",
    )
    args = parser.parse_args()
    compiler = shutil.which("x86_64-w64-mingw32-g++")
    if compiler is None:
        parser.exit(1, "build_windows_agent: x86_64-w64-mingw32-g++ not found on PATH\n")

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
    args.output.parent.mkdir(parents=True, exist_ok=True)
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
        *(str(source_dir / source) for source in sources),
        "-o",
        str(args.output),
        "-ladvapi32",
        "-lshell32",
        "-lole32",
        "-luuid",
        "-luser32",
    ]
    print(shlex.join(command), flush=True)
    env = os.environ.copy()
    env.update({"LC_ALL": "C", "SOURCE_DATE_EPOCH": "0"})
    return subprocess.run(command, env=env, check=False).returncode


if __name__ == "__main__":
    raise SystemExit(main())

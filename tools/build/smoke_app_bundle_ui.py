#!/usr/bin/env python3
"""Smoke-check the packaged macOS UI executable and brand icon."""

from __future__ import annotations

import argparse
import plistlib
import subprocess
import struct
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SOURCE_ICON = ROOT / "apps/macos/Resources/OpenDesktop.icns"


def icon_chunks(data: bytes) -> set[bytes]:
    if len(data) < 8 or data[:4] != b"icns" or struct.unpack_from(">I", data, 4)[0] != len(data):
        raise ValueError("invalid icns header or length")
    chunks: set[bytes] = set()
    offset = 8
    while offset < len(data):
        if offset + 8 > len(data):
            raise ValueError("truncated icns chunk")
        size = struct.unpack_from(">I", data, offset + 4)[0]
        if size < 8 or offset + size > len(data):
            raise ValueError("invalid icns chunk length")
        chunks.add(data[offset : offset + 4])
        offset += size
    return chunks


def check(app: Path) -> None:
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    executable = contents / "MacOS" / info["CFBundleExecutable"]
    if not executable.is_file() or not executable.stat().st_mode & 0o111:
        raise ValueError("UI executable is missing or not executable")
    with executable.open("rb") as stream:
        magic = stream.read(4)
    if magic not in {
        b"\xcf\xfa\xed\xfe", b"\xfe\xed\xfa\xcf",  # Mach-O 64-bit
        b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca",  # universal Mach-O
    }:
        raise ValueError("UI executable is not Mach-O")
    if info.get("CFBundleIdentifier") != "dev.opendesk.OpenDesktop":
        raise ValueError("unexpected bundle identifier")

    icon_name = info.get("CFBundleIconFile")
    if icon_name != SOURCE_ICON.name:
        raise ValueError("Info.plist does not select the brandbook icon")
    packaged_icon = (contents / "Resources" / icon_name).read_bytes()
    if packaged_icon != SOURCE_ICON.read_bytes():
        raise ValueError("packaged icon differs from the brandbook-derived source")
    chunks = icon_chunks(packaged_icon)
    if not chunks.intersection({b"ic04", b"icp4", b"ic11"}) or not chunks.intersection(
        {b"ic07", b"ic08", b"ic09", b"ic13", b"ic14"}
    ):
        raise ValueError("icon lacks small or large representations")
    with tempfile.TemporaryDirectory(prefix="od-ui-icon-smoke-") as temporary:
        iconset = Path(temporary) / "app.iconset"
        subprocess.run(["/usr/bin/iconutil", "--convert", "iconset", "--output", str(iconset),
                        str(contents / "Resources" / icon_name)], check=True, capture_output=True)
        for name in ["icon_16x16.png", "icon_512x512.png"]:
            representation = iconset / name
            if not representation.is_file():
                raise ValueError(f"missing decoded icon representation: {name}")
            decoded = Path(temporary) / ("decoded-" + name)
            subprocess.run(["/usr/bin/sips", "-s", "format", "png", str(representation),
                            "--out", str(decoded)], check=True, capture_output=True)
            if not decoded.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"):
                raise ValueError(f"invalid decoded icon representation: {name}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path, help="path to OpenDesktop.app")
    args = parser.parse_args()
    check(args.app)
    print("UI bundle smoke OK: executable and brand icon")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Generate a synthetic tools image and exercise the public ABI in libod_host.a.

Build od-image-tool and od-host first; this runner does not launch Cargo.
"""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def make_fixture(root):
    names = ("OpenDesktopClipboardBridge.exe", "OpenDesktopGuestAgent.exe", "install.ps1")
    rows = []
    digests = []
    for i, name in enumerate(names):
        payload = f"synthetic tool {i}".encode()
        (root / f"tool{i}").write_bytes(payload)
        digest = hashlib.sha256(payload).digest()
        digests.append(digest)
        rows.append({"path": "ODTOOLS/WINDOWS/X64/" + name,
                     "source": f"tool{i}", "sha256": digest.hex()})
    manifest = root / "manifest.json"
    manifest.write_text(json.dumps({"version": 1, "release": "1.0", "target": "windows-x64", "files": rows}))
    image = root / "tools.raw"
    subprocess.run([ROOT / "target/debug/od-image-tool", "make-tools-disk", manifest, image], check=True)
    data = image.read_bytes()
    metadata = root / "metadata"
    metadata.write_bytes(struct.pack("=IIQII128s32s32s32s32s8s", 288, 0, len(data), 3, 0,
                                     b"1.0", hashlib.sha256(data).digest(), *digests, b""))
    return image, metadata

def main():
    with tempfile.TemporaryDirectory(prefix="od-tools-abi-") as temporary:
        root = Path(temporary)
        image, metadata = make_fixture(root)
        oversized = root / "oversized.raw"
        with oversized.open("wb") as stream:
            stream.truncate(128 * 1024 * 1024 + 512)
        fifo = root / "fifo"
        os.mkfifo(fifo)
        empty = root / "empty"
        empty.write_bytes(b"")
        unaligned = root / "unaligned"
        unaligned.write_bytes(b"x")
        executable = root / "smoke"
        subprocess.run(["xcrun", "clang", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", ROOT / "include",
                        ROOT / "tools/build/product_session_abi_smoke.c", ROOT / "target/debug/libod_host.a",
                        "-framework", "Security", "-framework", "CoreFoundation", "-framework", "AudioToolbox",
                        "-framework", "CoreAudio", "-framework", "Foundation", "-o", executable], check=True)
        product_args = [executable, image, metadata]
        if "OD_PRODUCT_SESSION_FIRMWARE" in os.environ:
            product_args.append(os.environ["OD_PRODUCT_SESSION_FIRMWARE"])
        subprocess.run(product_args, check=True)
        subprocess.run(["xcrun", "clang", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", ROOT / "include",
                        ROOT / "tools/build/tools_media_abi_smoke.c", ROOT / "target/debug/libod_host.a",
                        "-framework", "Security", "-framework", "CoreFoundation", "-framework", "AudioToolbox",
                        "-framework", "CoreAudio", "-framework", "Foundation", "-o", executable], check=True)
        subprocess.run([executable, image, metadata, oversized, fifo, empty, unaligned], check=True)


if __name__ == "__main__":
    main()

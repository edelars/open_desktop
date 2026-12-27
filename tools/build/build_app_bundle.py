#!/usr/bin/env python3
"""Build OpenDesktop.app with VMHost inside (S11-05b, ADR-0006 solution (a)).

Steps: `cargo build -p od-host` (the staticlib that only `od-vmhost` links), `swift build` of the products
`OpenDesktop` and `od-vmhost` from `apps/`, then the bundle layout, `Info.plist`, and ad-hoc signing:

    OpenDesktop.app/Contents/Info.plist
    OpenDesktop.app/Contents/MacOS/OpenDesktop      (no engine, no JIT entitlement)
    OpenDesktop.app/Contents/Helpers/od-vmhost      (allow-jit, apps/vmhost/Configuration/vmhost.entitlements)
    OpenDesktop.app/Contents/Helpers/od-runner      (optional, `--runner PATH`: allow-jit, the same entitlements as od-vmhost)
    OpenDesktop.app/Contents/Resources/ThirdParty/utf8proc/LICENSE.md

`od-runner` is the child process of VMHost for the profile `windows-x64` (`od-runner windows-install ...`, docs/specs/CLI.md 9.3). VMHost looks
for it next to its own executable, so the slot is `Contents/Helpers/od-runner`. This script never builds it (no `cargo build -p od-runner`): the
caller passes an existing executable, in practice a debug build for development. Without `--runner` the bundle has no Windows support and
VMHost does not offer the profile. The release signing, hardened-runtime review of the runner and notarization belong to stage 12.

Windows installation needs several NVMe disks (media, target, payload). Until S8-20 is accepted that works only in the development profile
`--s8-20-nvme-fixture` (with `--with-firmware` and `--runner`): the firmware is built by `build_firmware.py --s8-20-nvme-fixture` (handoff minor 20,
no test application in the volume) and the runner must be built with `--features od-runner/s8-20-nvme-fixture`; this builder refuses a runner
that is not (see `verify_runner_multi_nvme`: probed before the builds and again on the packaged file). It is not a product firmware (ADR-0034, ISSUE-807).

The helper is signed first, then the application bundle (the same order as tests/system/vmhost_app_bundle_smoke.sh).
Both use `--options runtime`; the application has no JIT entitlement and no App Sandbox (ADR-0006 (b)).
Ad-hoc signing only: Developer ID and notarization belong to stage 12.

The last line of stdout is `app_bundle_path=<absolute path>`. Python 3.9+, macOS only.
"""

from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
import re
import stat
import struct
import tempfile
import shutil
import subprocess
import sys
from pathlib import Path

import build_firmware

ROOT = Path(__file__).resolve().parents[2]
APPS = ROOT / "apps"
INFO_PLIST = APPS / "macos" / "Resources" / "Info.plist"
APP_ICON = APPS / "macos" / "Resources" / "OpenDesktop.icns"
APP_ENTITLEMENTS = APPS / "macos" / "Configuration" / "OpenDesktop.entitlements"
VMHOST_ENTITLEMENTS = APPS / "vmhost" / "Configuration" / "vmhost.entitlements"
UTF8PROC_LICENSE = APPS / "macos" / "Sources" / "ODUtf8proc" / "LICENSE.md"
LOCALIZATION_RESOURCES = APPS / "macos" / "Resources"
ARTWORK_RESOURCES = LOCALIZATION_RESOURCES / "assets"
APP_EXECUTABLE = "OpenDesktop"
HELPER_RELATIVE = Path("Contents") / "Helpers" / "od-vmhost"
# The child of VMHost for profile 128: VMHost resolves `od-runner` next to its own executable (apps/vmhost/Sources/ControlV2Host.swift).
RUNNER_RELATIVE = Path("Contents") / "Helpers" / "od-runner"
# Keep in sync with VMHostLocation.bundledRelativePath in apps/macos/Sources/App/AppOptions.swift.
DEFAULT_OUTPUT = ROOT / "target" / "app-bundle"
FIRMWARE_RESOURCE = Path("Contents/Resources/Firmware/firmware.bin")


class BuildError(Exception):
    pass


def run(command: list[str], cwd: Path | None = None) -> str:
    print("+ " + " ".join(command), file=sys.stderr, flush=True)
    result = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE, text=True)
    if result.returncode != 0:
        if result.stdout:
            print(result.stdout, file=sys.stderr, end="")
        raise BuildError(f"command failed with exit code {result.returncode}: {' '.join(command)}")
    return result.stdout



TOOLS_PATHS = (
    "ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe",
    "ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe",
    "ODTOOLS/WINDOWS/X64/install.ps1",
)
MAX_RAW = 128 * 1024 * 1024


def prepare_firmware(staging: Path, nvme_fixture: bool = False) -> tuple[Path, str]:
    """Build the ROM ourselves; never select an external or smoke image.

    `nvme_fixture` selects the development multi-NVMe profile (handoff minor 20) instead of the production ROM.
    """
    image = staging / "firmware.bin"
    env = os.environ.copy()
    env["CARGO_BUILD_JOBS"] = "1"
    env["CARGO_PROFILE_RELEASE_CODEGEN_UNITS"] = "1"
    command = [sys.executable, str(ROOT / "tools/build/build_firmware.py"),
               "--out", str(image), "--target-dir", str(staging / "firmware-target")]
    if nvme_fixture:
        command.append("--s8-20-nvme-fixture")
    print("+ " + " ".join(command), file=sys.stderr, flush=True)
    if subprocess.run(command, cwd=ROOT, env=env).returncode:
        raise BuildError("firmware build failed")
    owned = staging / "firmware-owned.bin"
    _, digest = capture(image, owned, build_firmware.IMAGE_SIZE)
    validate_firmware(owned, digest, nvme_fixture)
    return owned, digest


def validate_firmware(path: Path, digest: str, nvme_fixture: bool = False) -> None:
    # Bounded capture/read: a replaced, oversized, or altered resource is refused.
    with tempfile.TemporaryDirectory(prefix="od-firmware-check-") as temp:
        snapshot = Path(temp) / "image"
        _, actual = capture(path, snapshot, build_firmware.IMAGE_SIZE)
        image = snapshot.read_bytes()
    if actual != digest:
        raise BuildError("firmware image SHA-256 mismatch")
    try:
        fields = build_firmware.validate_image(image)
    except build_firmware.BuildError as error:
        raise BuildError(f"invalid firmware image: {error}") from error
    # The profile is chosen explicitly; an image of the other profile is refused, not silently packaged.
    expected = build_firmware.HANDOFF_MINOR_MULTI_NVME if nvme_fixture else build_firmware.HANDOFF_MINOR_MAX
    if fields["handoff_minor_max"] != expected:
        raise BuildError(f"firmware handoff minor is {fields['handoff_minor_max']}, expected {expected} "
                         f"({'--s8-20-nvme-fixture profile' if nvme_fixture else 'production profile'})")


def verify_runner_multi_nvme(runner: Path) -> None:
    """Refuse an od-runner built without `od-runner/s8-20-nvme-fixture`.

    Cheap behavioural probe, no file is touched: `boot-firmware` with two `--disk` options and a missing image. The
    arguments are validated before any path is opened. Three outcomes: "N --disk options given, but the board has one
    NVMe controller" (a build without the feature: refused); another `arguments` error (the probe says nothing: refused);
    any later error kind such as `paths` (the two disks passed validation: accepted).
    """
    with tempfile.TemporaryDirectory(prefix="od-runner-probe-") as temp:
        missing = Path(temp) / "missing"
        command = [str(runner), "boot-firmware", "--image", str(missing / "firmware.bin"), "--com1-out", str(missing / "com1"),
                   "--budget", "1", "--cpu-loop", "unified", "--guest", "windows", "--vcpus", "2", "--nvme-pci",
                   "--disk", str(missing / "a"), "--disk", str(missing / "b")]
        try:
            result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=60)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise BuildError(f"cannot probe --runner for the multi-NVMe board: {error}") from error
    try:
        error = json.loads(result.stdout)["error"]
        kind, detail = error["kind"], error["detail"]
    except (ValueError, KeyError, TypeError) as error:
        raise BuildError("--runner gave no recognizable answer to the multi-NVMe probe (is it an od-runner?)") from error
    if "has one NVMe controller" in str(detail):
        raise BuildError("--runner is built without the feature s8-20-nvme-fixture (one NVMe controller): rebuild it with "
                         "`cargo build --release -p od-runner --features od-runner/s8-20-nvme-fixture`")
    if kind == "arguments":
        # The two disks were rejected for another reason: the probe says nothing about the board.
        raise BuildError(f"--runner: the multi-NVMe probe gave no answer about the board (arguments error: {detail})")
    # Any later kind (`paths`, `image_file`, ...) means the two disks passed argument validation.


def capture(source: Path, destination: Path, limit: int) -> tuple[int, str]:
    """Copy from one regular-file descriptor with a hard limit while hashing."""
    fd = os.open(source, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limit:
        os.close(fd)
        raise BuildError(f"invalid input file or size: {source}")
    digest = hashlib.sha256()
    size = 0
    with os.fdopen(fd, "rb") as input_file, destination.open("xb") as output_file:
        while True:
            block = input_file.read(min(1024 * 1024, limit + 1 - size))
            if not block:
                break
            size += len(block)
            if size > limit:
                raise BuildError(f"input exceeds size limit: {source}")
            output_file.write(block)
            digest.update(block)
    if size != info.st_size:
        raise BuildError(f"input size changed while copying: {source}")
    return size, digest.hexdigest()


def unique_object(pairs: list[tuple[str, object]]) -> dict:
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise BuildError(f"duplicate JSON key: {key}")
        obj[key] = value
    return obj


def prepare_tools(manifest: Path, raw: Path, expected: str, image_tool: Path, staging: Path) -> tuple[Path, bytes, str, str]:
    if not re.fullmatch(r"[0-9a-fA-F]{64}", expected):
        raise BuildError("invalid tools image SHA-256")
    staged_manifest = staging / "manifest.json"
    capture(manifest, staged_manifest, 1024 * 1024)
    document = json.loads(staged_manifest.read_bytes(), object_pairs_hook=unique_object)
    if not isinstance(document, dict):
        raise BuildError("invalid tools manifest")
    release = document.get("release")
    if not isinstance(release, str) or release in (".", "..") or not re.fullmatch(r"[A-Za-z0-9._-]{1,128}", release):
        raise BuildError("invalid tools release")
    if document.get("version") != 1 or document.get("target") != "windows-x64":
        raise BuildError("unsupported tools manifest")
    rows = document.get("files")
    if not isinstance(rows, list) or len(rows) != 3:
        raise BuildError("invalid tools inventory")
    files = {}
    canonical = {path.lower(): path for path in TOOLS_PATHS}
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("path"), str) or not isinstance(row.get("sha256"), str):
            raise BuildError("invalid tools inventory row")
        path = canonical.get(row["path"].lower())
        if path is None or path in files or not re.fullmatch(r"[0-9a-fA-F]{64}", row["sha256"]):
            raise BuildError("invalid tools inventory path or hash")
        files[path] = row["sha256"].lower()
    staged_raw = staging / "tools.raw"
    size, digest = capture(raw, staged_raw, MAX_RAW)
    if digest != expected.lower():
        raise BuildError("tools image SHA-256 mismatch")
    run([str(image_tool.resolve()), "verify-tools-disk", str(staged_manifest), str(staged_raw), digest])
    catalog = json.dumps({"version": 1, "release": release, "target": "windows-x64", "image": {"path": "tools.raw", "size": size, "sha256": digest}, "files": [{"path": path, "sha256": files[path]} for path in TOOLS_PATHS]}, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode("ascii") + b"\n"
    return staged_raw, catalog, release, digest


def verify_pin(helper: Path, expected: bytes) -> None:
    """Inspect a thin arm64 Mach-O load-command table, not a byte-string search."""
    data = helper.read_bytes()
    if len(data) < 32:
        raise BuildError("truncated Mach-O helper")
    magic, cpu, _, _, ncmds, sizeofcmds, _, _ = struct.unpack_from("<IIIIIIII", data)
    if magic != 0xfeedfacf or cpu != 0x0100000c or sizeofcmds > len(data) - 32:
        raise BuildError("helper must be a thin arm64 Mach-O")
    end = 32 + sizeofcmds
    offset = 32
    pins = []
    for _ in range(ncmds):
        if offset + 8 > end:
            raise BuildError("invalid Mach-O load commands")
        cmd, length = struct.unpack_from("<II", data, offset)
        if length < 8 or offset + length > end:
            raise BuildError("invalid Mach-O load command length")
        if cmd == 0x19:
            if length < 72:
                raise BuildError("invalid Mach-O segment")
            segname = data[offset + 8:offset + 24].rstrip(b"\0")
            fileoff, filesize = struct.unpack_from("<QQ", data, offset + 40)
            nsects = struct.unpack_from("<I", data, offset + 64)[0]
            if 72 + nsects * 80 != length or fileoff + filesize > len(data):
                raise BuildError("invalid Mach-O segment bounds")
            for i in range(nsects):
                section = offset + 72 + i * 80
                name = data[section:section + 16].rstrip(b"\0")
                owner = data[section + 16:section + 32].rstrip(b"\0")
                size = struct.unpack_from("<Q", data, section + 40)[0]
                position = struct.unpack_from("<I", data, section + 48)[0]
                if name == b"__od_catalog" and owner == b"__TEXT" and segname == b"__TEXT":
                    if size != 32 or position < fileoff or position + size > fileoff + filesize:
                        raise BuildError("invalid catalog pin section bounds")
                    pins.append(data[position:position + size])
        offset += length
    if offset != end or pins != [expected]:
        raise BuildError("missing, duplicate or stale catalog pin in VMHost")


def verify_bundle_tools(helper: Path, resource: Path, catalog: bytes, expected: str) -> None:
    if (resource / "catalog.json").read_bytes() != catalog:
        raise BuildError("copied catalog changed")
    digest = hashlib.sha256()
    with (resource / "tools.raw").open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(block)
    if digest.hexdigest() != expected:
        raise BuildError("copied tools image changed")
    verify_pin(helper, hashlib.sha256(catalog).digest())

def build_products(configuration: str, pin: Path | None = None) -> Path:
    """Build the Rust staticlib and the two Swift products; return the SwiftPM binary directory."""
    cargo = ["cargo", "build", "-p", "od-host", "--offline", "-j1", "--config", f"profile.{'dev' if configuration == 'debug' else 'release'}.codegen-units=1"]
    if configuration == "release":
        cargo.append("--release")
    run(cargo, cwd=ROOT)
    swift = ["swift", "build", "-c", configuration, "--package-path", str(APPS), "--jobs", "1", "-Xswiftc", "-num-threads", "-Xswiftc", "1"]
    run(swift + ["--product", "OpenDesktop"])
    linker = [] if pin is None else [item for arg in ("-sectcreate", "__TEXT", "__od_catalog", str(pin)) for item in ("-Xlinker", arg)]
    run(swift + linker + ["--product", "od-vmhost"])
    bin_path = Path(run(swift + ["--show-bin-path"]).strip())
    for name in (APP_EXECUTABLE, "od-vmhost"):
        if not (bin_path / name).is_file():
            raise BuildError(f"missing build product: {bin_path / name}")
    return bin_path


def assemble(bin_path: Path, output: Path, codesign: str, tools: tuple[Path, bytes, str, str] | None = None, firmware: tuple[Path, str] | None = None,
             runner: Path | None = None, nvme_fixture: bool = False) -> Path:
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".opendesktop-", dir=output) as temp:
        return assemble_staged(bin_path, Path(temp) / "OpenDesktop.app", output / "OpenDesktop.app", codesign, tools, firmware, runner, nvme_fixture)


def assemble_staged(bin_path: Path, app: Path, destination: Path, codesign: str, tools: tuple[Path, bytes, str, str] | None, firmware: tuple[Path, str] | None = None,
                    runner: Path | None = None, nvme_fixture: bool = False) -> Path:
    macos_dir = app / "Contents" / "MacOS"
    helper = app / HELPER_RELATIVE
    macos_dir.mkdir(parents=True)
    helper.parent.mkdir(parents=True)
    license_dir = app / "Contents" / "Resources" / "ThirdParty" / "utf8proc"
    license_dir.mkdir(parents=True)
    shutil.copy2(bin_path / APP_EXECUTABLE, macos_dir / APP_EXECUTABLE)
    shutil.copy2(bin_path / "od-vmhost", helper)
    runner_helper = app / RUNNER_RELATIVE
    if runner is not None:
        shutil.copy2(runner, runner_helper)
        if nvme_fixture:
            # The file that is actually packaged, not the one probed minutes or hours earlier: a shared target/ may have been rebuilt meanwhile.
            verify_runner_multi_nvme(runner_helper)
    shutil.copy2(INFO_PLIST, app / "Contents" / "Info.plist")
    shutil.copy2(APP_ICON, app / "Contents" / "Resources" / APP_ICON.name)
    if not (ARTWORK_RESOURCES / "windows-bloom.jpg").is_file() or not (ARTWORK_RESOURCES / "credits.json").is_file():
        raise BuildError(f"missing Windows preview artwork or attribution: {ARTWORK_RESOURCES}")
    shutil.copytree(ARTWORK_RESOURCES, app / "Contents" / "Resources" / "assets")
    shutil.copy2(UTF8PROC_LICENSE, license_dir / "LICENSE.md")
    for language in ("en", "es", "ru"):
        source = LOCALIZATION_RESOURCES / f"{language}.lproj"
        strings = source / "Localizable.strings"
        if not strings.is_file():
            raise BuildError(f"missing localization resources: {source}")
        run(["plutil", "-lint", str(strings)])
        shutil.copytree(source, app / "Contents" / "Resources" / source.name)
    if firmware:
        source, firmware_digest = firmware
        resource_firmware = app / FIRMWARE_RESOURCE
        resource_firmware.parent.mkdir(parents=True)
        shutil.copyfile(source, resource_firmware)
        validate_firmware(resource_firmware, firmware_digest, nvme_fixture)
    if tools:
        raw, catalog, release, digest = tools
        resource = app / "Contents" / "Resources" / "GuestTools" / release
        resource.mkdir(parents=True)
        shutil.copyfile(raw, resource / "tools.raw")
        (resource / "catalog.json").write_bytes(catalog)
        verify_bundle_tools(helper, resource, catalog, digest)
    run(["plutil", "-lint", str(app / "Contents" / "Info.plist")])
    run([codesign, "--force", "--sign", "-", "--options", "runtime", "--entitlements", str(VMHOST_ENTITLEMENTS), str(helper)])
    if runner is not None:
        # The executor runs generated code: it needs the same allow-jit as VMHost. Signed before the application, like the other helper.
        run([codesign, "--force", "--sign", "-", "--options", "runtime", "--entitlements", str(VMHOST_ENTITLEMENTS), str(runner_helper)])
    run([codesign, "--force", "--sign", "-", "--options", "runtime", "--entitlements", str(APP_ENTITLEMENTS), str(app)])
    run([codesign, "--verify", "--strict", "--verbose=2", str(helper)])
    if runner is not None:
        run([codesign, "--verify", "--strict", "--verbose=2", str(runner_helper)])
    run([codesign, "--verify", "--strict", "--deep", "--verbose=2", str(app)])
    if tools:
        verify_bundle_tools(helper, resource, catalog, digest)
    if firmware:
        validate_firmware(resource_firmware, firmware_digest, nvme_fixture)
    publish_app(app, destination)
    return destination



RENAME_SWAP = 0x00000002  # renamex_np flags (<sys/stdio.h>)
RENAME_EXCL = 0x00000004


def rename_np(source: Path, destination: Path, flags: int) -> None:
    """`renamex_np`: RENAME_EXCL fails if `destination` exists, RENAME_SWAP exchanges two existing paths atomically."""
    libc = ctypes.CDLL(None, use_errno=True)
    rename = libc.renamex_np
    rename.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    rename.restype = ctypes.c_int
    if rename(os.fsencode(source), os.fsencode(destination), flags) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), str(destination))


def publish_app(app: Path, destination: Path) -> None:
    """Atomically publish without replacing an existing deliverable on macOS."""
    rename_np(app, destination, RENAME_EXCL)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Build OpenDesktop.app with VMHost inside (ad-hoc signed).")
    parser.add_argument("--configuration", choices=("debug", "release"), default="release", help="SwiftPM/Cargo profile (default: release)")
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT, help=f"directory that receives a new OpenDesktop.app; existing bundle is never replaced (default: {DEFAULT_OUTPUT})")
    parser.add_argument("--skip-build", action="store_true", help="reuse the products of a previous `swift build` of the same configuration")
    parser.add_argument("--codesign", default="codesign", help="codesign tool (default: codesign)")
    parser.add_argument("--tools-manifest", type=Path)
    parser.add_argument("--tools-raw", type=Path)
    parser.add_argument("--tools-sha256", help="expected full raw image SHA-256")
    parser.add_argument("--image-tool", type=Path, help="existing od-image-tool executable")
    parser.add_argument("--with-firmware", action="store_true", help="build and package the project firmware ROM")
    parser.add_argument("--s8-20-nvme-fixture", action="store_true",
                        help="DEVELOPMENT profile until S8-20 is accepted (ADR-0034), not a product firmware: package the multi-NVMe ROM "
                             "(build_firmware.py --s8-20-nvme-fixture, handoff minor 20) that a Windows installation needs; "
                             "requires --with-firmware and a --runner built with od-runner/s8-20-nvme-fixture (checked)")
    parser.add_argument("--runner", type=Path, help="existing od-runner executable to put into Contents/Helpers/od-runner (profile windows-x64; never built here)")
    args = parser.parse_args(argv)
    supplied = (args.tools_manifest, args.tools_raw, args.tools_sha256, args.image_tool)
    if any(supplied) and not all(supplied):
        parser.error("--tools-manifest, --tools-raw, --tools-sha256 and --image-tool are required together")

    if args.s8_20_nvme_fixture and not (args.with_firmware and args.runner is not None):
        parser.error("--s8-20-nvme-fixture requires --with-firmware and --runner: the profile is useless without both")

    if sys.platform != "darwin":
        print("error: macOS only", file=sys.stderr)
        return 1
    for required in (INFO_PLIST, APP_ENTITLEMENTS, VMHOST_ENTITLEMENTS, UTF8PROC_LICENSE):
        if not required.is_file():
            print(f"error: missing {required}", file=sys.stderr)
            return 1
    if args.runner is not None:
        args.runner = args.runner.resolve()  # `--runner od-runner` must name the file we check, not a PATH lookup of subprocess
    if args.runner is not None and not (args.runner.is_file() and os.access(args.runner, os.X_OK)):
        print(f"error: --runner is not an executable file: {args.runner}", file=sys.stderr)
        return 1
    try:
        if args.s8_20_nvme_fixture:
            verify_runner_multi_nvme(args.runner)  # fail before the long builds
        with tempfile.TemporaryDirectory(prefix="od-tools-") as staging_name:
            staging = Path(staging_name)
            tools = prepare_tools(args.tools_manifest, args.tools_raw, args.tools_sha256, args.image_tool, staging) if all(supplied) else None
            firmware = prepare_firmware(staging, args.s8_20_nvme_fixture) if args.with_firmware else None
            pin = None
            if tools:
                pin = staging / (hashlib.sha256(tools[1]).hexdigest() + ".pin")
                pin.write_bytes(hashlib.sha256(tools[1]).digest())
            if args.skip_build:
                swift = ["swift", "build", "-c", args.configuration, "--package-path", str(APPS), "--jobs", "1", "--show-bin-path"]
                bin_path = Path(run(swift).strip())
                for name in (APP_EXECUTABLE, "od-vmhost"):
                    if not (bin_path / name).is_file():
                        raise BuildError(f"--skip-build: missing {bin_path / name}")
            else:
                bin_path = build_products(args.configuration, pin)
            if tools:
                verify_pin(bin_path / "od-vmhost", hashlib.sha256(tools[1]).digest())
            app = assemble(bin_path, args.output.resolve(), args.codesign, tools, firmware, args.runner, args.s8_20_nvme_fixture)
    except (BuildError, OSError, ValueError, json.JSONDecodeError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(f"app_bundle_path={app}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

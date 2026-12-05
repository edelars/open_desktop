#!/usr/bin/env python3
"""Build OpenDesktop.app with Windows installation support and install it into ~/Applications, replacing the old copy.

    python3 tools/build/install_app.py [--dest DIR]        (from the repository root; macOS only)

What it does, in order:
  1. checks the destination (an existing `OpenDesktop.app` there must carry our bundle identifier and must not be running; the volume must
     support the atomic exchange, i.e. APFS);
  2. builds the runner `cargo build --release -p od-runner --features od-runner/s8-20-nvme-fixture` in its own target directory
     `target/install-fixture` (a build of `od-runner` without the feature in the shared `target/` cannot replace it);
  3. `tools/build/build_app_bundle.py --with-firmware --s8-20-nvme-fixture --runner <that runner>` into a fresh directory; it builds
     `od-host` (release: the release bundle links only `target/release/libod_host.a`), the Swift products, the multi-NVMe firmware, probes the
     runner that it packages and signs ad hoc;
  4. copies the bundle with `ditto` next to the old one, verifies the signature (`codesign --verify --deep --strict`) and puts it in place with one
     atomic `renamex_np(RENAME_SWAP)`: at no moment, whatever interrupts the script, is there no application at the destination.

This is the DEVELOPMENT profile until S8-20 is accepted (ADR-0034, ISSUE-807): the firmware and the runner carry the `s8-20-nvme-fixture`
feature, a product build without it cannot install Windows yet.

Takes about 10 to 40 minutes on a clean tree (Rust and Swift builds with one job each; much less when `target/` and `apps/.build/` are warm).
Needs Xcode command line tools (swift, codesign, ditto), a Rust toolchain with the offline vendored dependencies and the firmware toolchain of
`tools/build/build_firmware.py`. While the machine is busy run it as `nice -n 19 python3 tools/build/install_app.py`.
`CARGO_TARGET_DIR` must not be set: `apps/Package.swift` links `target/` of the repository.
"""

from __future__ import annotations

import argparse
import ctypes
import os
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Iterator

import build_app_bundle

ROOT = build_app_bundle.ROOT
APP_NAME = "OpenDesktop.app"
DEFAULT_DEST = Path.home() / "Applications"
RUNNER_FEATURE = "od-runner/s8-20-nvme-fixture"
# The same directory and layout as tests/system/install_fixture_route_smoke.py `build`.
RUNNER_TARGET = ROOT / "target" / "install-fixture"
LEFTOVER_PATTERNS = (f".{APP_NAME}.new-*", f".{APP_NAME}.old-*")
LEFTOVER_PID = re.compile(r"\.(?:new|old)-(\d{1,9})$")  # more digits are no pid: os.kill would overflow


class InstallError(Exception):
    pass


def warn(message: str) -> None:
    print(f"warning: {message}", file=sys.stderr, flush=True)


def run(command: list[str], **kwargs) -> subprocess.CompletedProcess:
    print("+ " + " ".join(command), file=sys.stderr, flush=True)
    result = subprocess.run(command, cwd=ROOT, **kwargs)
    if result.returncode != 0:
        raise InstallError(f"command failed with exit code {result.returncode}: {' '.join(command)}")
    return result


def plist_identifier(info_plist: Path) -> str | None:
    try:
        with info_plist.open("rb") as plist:
            value = plistlib.load(plist).get("CFBundleIdentifier")
    except (OSError, plistlib.InvalidFileException, ValueError):
        return None
    return value if isinstance(value, str) else None


def bundle_identifier(app: Path) -> str | None:
    return plist_identifier(app / "Contents" / "Info.plist")


def our_identifier() -> str:
    identifier = plist_identifier(build_app_bundle.INFO_PLIST)
    if identifier is None:
        raise InstallError(f"no CFBundleIdentifier in {build_app_bundle.INFO_PLIST}")
    return identifier


def process_paths() -> Iterator[str]:
    """Executable paths of all running processes as the kernel reports them (libproc), not `argv[0]`."""
    libc = ctypes.CDLL(None, use_errno=True)
    libc.proc_listallpids.argtypes = [ctypes.c_void_p, ctypes.c_int]
    libc.proc_listallpids.restype = ctypes.c_int
    libc.proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
    libc.proc_pidpath.restype = ctypes.c_int
    pids = (ctypes.c_int * (libc.proc_listallpids(None, 0) + 256))()
    count = libc.proc_listallpids(pids, ctypes.sizeof(pids))
    if count <= 0:
        raise InstallError("cannot list processes (proc_listallpids), so a running application cannot be excluded")
    path = ctypes.create_string_buffer(4096)  # PROC_PIDPATHINFO_MAXSIZE
    for pid in pids[:count]:
        if pid > 0 and libc.proc_pidpath(pid, path, len(path)) > 0:  # other users' processes give 0: not ours to stop either
            yield os.fsdecode(path.value)


def identity(path: Path | str) -> tuple[int, int] | None:
    try:
        info = os.stat(path)
    except OSError:
        return None
    return info.st_dev, info.st_ino


def running_processes(app: Path) -> list[str]:
    """Executables of running processes that live inside `app` (the application, VMHost, the runner).

    Compared by (device, inode) of the bundle directory against every ancestor of the process path, so a symlinked
    or differently cased `--dest` (APFS) and a relative `argv[0]` do not matter.
    """
    wanted = identity(app)
    if wanted is None:
        return []
    return [path for path in process_paths() if any(identity(parent) == wanted for parent in Path(path).parents)]


def check_replaceable(target: Path, identifier: str) -> None:
    """Refuse unless `target` is absent or is our own, not running, application bundle."""
    if not os.path.lexists(target):
        return
    if target.is_symlink() or not target.is_dir():
        raise InstallError(f"{target} exists and is not a plain application directory; it is left alone")
    found = bundle_identifier(target)
    if found != identifier:
        raise InstallError(f"{target} has CFBundleIdentifier {found!r}, not {identifier!r}; it is not our application and is left alone")
    running = running_processes(target)
    if running:
        raise InstallError(f"{target} is running ({running[0]}); quit the application and its VMs, then run this again")


def build_bundle(fresh_output: Path) -> Path:
    """Build the runner with the multi-NVMe feature in its own target directory, then the bundle that packs it; return the bundle."""
    environment = dict(os.environ, CARGO_TARGET_DIR=str(RUNNER_TARGET))
    run(["cargo", "build", "--release", "--locked", "--offline", "-p", "od-runner", "--features", RUNNER_FEATURE], env=environment)
    runner = RUNNER_TARGET / "release" / "od-runner"
    result = run([sys.executable, str(ROOT / "tools" / "build" / "build_app_bundle.py"), "--configuration", "release",
                  "--with-firmware", "--s8-20-nvme-fixture", "--runner", str(runner), "--output", str(fresh_output)],
                 stdout=subprocess.PIPE, text=True)
    last = result.stdout.strip().splitlines()[-1:] or [""]
    prefix = "app_bundle_path="
    if not last[0].startswith(prefix):
        raise InstallError("build_app_bundle.py did not print app_bundle_path=")
    app = Path(last[0][len(prefix):])
    if not app.is_dir():
        raise InstallError(f"built bundle is missing: {app}")
    return app


def verify_signature(app: Path) -> None:
    run(["codesign", "--verify", "--deep", "--strict", "--verbose=2", str(app)])


def remove_tree(path: Path) -> None:
    """Delete a bundle directory; a leftover of hundreds of MiB is reported, never silently kept."""
    try:
        shutil.rmtree(path)
    except OSError as error:
        warn(f"could not delete {path}: {error}; delete it by hand")


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True  # exists, owned by someone else
    return True


def clean_leftovers(dest: Path, identifier: str) -> None:
    """Remove hidden copies of earlier interrupted runs, if they are ours, not running and their owner process is gone.

    The suffix is the pid of the run that made the copy: a live pid is a parallel run that is still copying or swapping, and
    deleting its directory could empty an application it has just installed. Otherwise say where the leftover is.
    """
    for pattern in LEFTOVER_PATTERNS:
        for leftover in sorted(dest.glob(pattern)):
            match = LEFTOVER_PID.search(leftover.name)
            if match is None or pid_alive(int(match.group(1))):
                warn(f"leftover is kept (its run may be alive, or its name has no pid): {leftover}")
                continue
            try:
                check_replaceable(leftover, identifier)
            except InstallError as error:
                warn(f"leftover of an earlier run is kept: {error}")
                continue
            print(f"removing the leftover of an earlier run: {leftover}", file=sys.stderr, flush=True)
            remove_tree(leftover)


def check_atomic_swap(dest: Path) -> None:
    """Refuse a destination volume without `renamex_np(RENAME_SWAP)` (HFS+, exFAT, network shares) before the long build."""
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".od-swap-probe-", dir=dest) as probe:
        first, second = Path(probe) / "a", Path(probe) / "b"
        first.mkdir()
        second.mkdir()
        try:
            build_app_bundle.rename_np(first, second, build_app_bundle.RENAME_SWAP)
        except OSError as error:
            raise InstallError(f"{dest} is on a volume without atomic directory exchange ({error}); "
                               "install onto APFS (--dest on the system volume)") from error


def install(built: Path, dest: Path, identifier: str) -> Path:
    """Copy `built` to `dest/OpenDesktop.app`, replacing a previous copy of ours by one atomic swap."""
    dest.mkdir(parents=True, exist_ok=True)
    target = dest / APP_NAME
    check_replaceable(target, identifier)
    clean_leftovers(dest, identifier)
    fresh = dest / f".{APP_NAME}.new-{os.getpid()}"
    if os.path.lexists(fresh):
        raise InstallError(f"temporary path already exists: {fresh}")
    swapped = False
    try:
        run(["ditto", str(built), str(fresh)])
        verify_signature(fresh)
        check_replaceable(target, identifier)  # the target may have been replaced or started during the copy
        swapped = os.path.lexists(target)
        build_app_bundle.rename_np(fresh, target, build_app_bundle.RENAME_SWAP if swapped else build_app_bundle.RENAME_EXCL)
    except BaseException:
        if os.path.lexists(fresh):
            remove_tree(fresh)  # never reached after a swap: then `fresh` holds the old copy and the exchange succeeded
        raise
    if swapped:
        # The previous copy; but it may have been started between the last check and the swap.
        if running_processes(fresh):
            warn(f"the previous copy is running and is kept: {fresh}; quit it and delete the directory")
        else:
            remove_tree(fresh)
    return target


def preflight() -> None:
    if sys.platform != "darwin":
        raise InstallError("macOS only")
    if os.environ.get("CARGO_TARGET_DIR"):
        raise InstallError("CARGO_TARGET_DIR is set; unset it (apps/Package.swift links target/ of the repository)")
    for tool in ("cargo", "swift", "codesign", "ditto"):
        if shutil.which(tool) is None:
            raise InstallError(f"required tool not found: {tool}")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Build OpenDesktop.app with Windows installation support (development multi-NVMe profile) "
                                                 "and install it, replacing the old copy.")
    parser.add_argument("--dest", type=Path, default=DEFAULT_DEST, help=f"directory that receives {APP_NAME} (default: {DEFAULT_DEST})")
    args = parser.parse_args(argv)
    try:
        preflight()
        identifier = our_identifier()
        dest = args.dest.expanduser().absolute()
        check_replaceable(dest / APP_NAME, identifier)  # refuse before the long build
        check_atomic_swap(dest)
        scratch_parent = ROOT / "target"
        scratch_parent.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="install-app-", dir=scratch_parent) as scratch:
            built = build_bundle(Path(scratch) / "bundle")
            target = install(built, dest, identifier)
    except (InstallError, OSError, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(f"installed={target}")
    print(f"run: open '{target}'")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

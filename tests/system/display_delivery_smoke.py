#!/usr/bin/env python3
"""Compare display package bytes reported through the S10-22 PCI UEFI path."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

BUILD_TOOLS = Path(__file__).resolve().parents[2] / "tools" / "build"
sys.path.insert(0, str(BUILD_TOOLS))
import make_display_delivery_disk as delivery_disk
import make_test_disk

RECORD = re.compile(rb"OD8-DISPLAY-FILE ([a-z0-9.-]+) ([0-9]+) ([0-9a-f]{64})\r?")
RECORD_PREFIX = b"OD8-DISPLAY-FILE"
COMPLETE = b"\r\nOD8-DISPLAY-DELIVERY COMPLETE\r\n"
FAIL = b"OD8-DISPLAY-DELIVERY FAIL"
PCI_MARKER = b"OD8-DISPLAY-PCI 4f44:0001 dual-bar no-accelerator"
DUAL_COMPLETE = b"OD8-DISPLAY-DUAL COMPLETE screen0=800x600 screen1=640x480"
DUAL_XCTEST = "OpenDesktopVMHostTests.WindowsRunnerXCTests/testDualPCIDisplayGuest"
INSTALLED_BUDGET = "1000000000"
INSTALLED_TIMEOUT = 1800
SYSTEM_DISK_BYTES = 64 << 30


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def file_identity(path: Path) -> tuple[int, str]:
    stat = path.stat()
    if not path.is_file() or path.is_symlink():
        raise ValueError(f"not a regular non-symlink file: {path}")
    return stat.st_size, sha256(path)


def source_package_identity(package: Path) -> tuple[dict[str, tuple[int, str]], bool]:
    hashes, wdk = delivery_disk.validate_package(package)
    source_names = set(hashes) | {delivery_disk.PACKAGE_MANIFEST}
    measured = {name: file_identity(package / name) for name in sorted(source_names)}
    for name, digest in hashes.items():
        if measured[name][1] != digest:
            raise ValueError(f"package changed while measuring source identity: {name}")
    return measured, wdk


def parse_records(com1: bytes) -> dict[str, tuple[int, str]]:
    observed: dict[str, tuple[int, str]] = {}
    for line in com1.splitlines():
        if RECORD_PREFIX not in line:
            continue
        match = RECORD.fullmatch(line)
        if match is None:
            raise RuntimeError(f"malformed EFI package record: {line!r}")
        name = match.group(1).decode("ascii")
        if name in observed:
            raise RuntimeError(f"duplicate EFI package record: {name}")
        observed[name] = (int(match.group(2)), match.group(3).decode("ascii"))
    return observed


def compare_records(
    observed: dict[str, tuple[int, str]], expected: dict[str, tuple[int, str]]
) -> None:
    if set(observed) != set(expected):
        raise RuntimeError(
            f"EFI package record names differ: expected={sorted(expected)}, observed={sorted(observed)}"
        )
    for name, identity in expected.items():
        if observed[name] != identity:
            raise RuntimeError(
                f"EFI package record differs from source package for {name}: expected={identity}, observed={observed[name]}"
            )


def validate_mode_args(
    installed_bundle: bool,
    seed_efi_bin: Path | None,
    dual_display_xctest: Path | None = None,
) -> None:
    if installed_bundle and seed_efi_bin is None:
        raise ValueError("--installed-bundle requires --seed-efi-bin")
    if not installed_bundle and seed_efi_bin is not None:
        raise ValueError("--seed-efi-bin requires --installed-bundle")
    if not installed_bundle and dual_display_xctest is not None:
        raise ValueError("--dual-display-xctest requires --installed-bundle")


def validate_shutdown_report(
    report: dict,
    label: str,
    *,
    require_state_publication: bool,
    require_reset_restarts: bool = False,
) -> None:
    expected = {
        "status": "completed",
        "exit": "stopped",
        "stop_reason": "Shutdown",
    }
    if require_reset_restarts:
        expected["reset_restarts"] = 0
    if any(report.get(key) != value for key, value in expected.items()):
        raise RuntimeError(f"{label}: expected a clean guest Shutdown, got {report}")
    if not isinstance(report.get("tpm_state"), dict) or report["tpm_state"].get("written") is not True:
        raise RuntimeError(f"{label}: TPM state was not published: {report.get('tpm_state')}")
    if require_state_publication and (
        not isinstance(report.get("state_publication"), dict)
        or report["state_publication"].get("published") is not True
    ):
        raise RuntimeError(f"{label}: bundle state publication failed: {report.get('state_publication')}")


def validate_vcpu_metrics(report: dict, label: str, expected_count: int) -> tuple[int, int]:
    reported_vcpus = report.get("vcpus")
    if not isinstance(reported_vcpus, list) or len(reported_vcpus) != expected_count:
        raise RuntimeError(f"{label}: unexpected vCPU list: {reported_vcpus}")
    retired = report.get("retired")
    if type(retired) is not int or not 0 <= retired <= int(INSTALLED_BUDGET):
        raise RuntimeError(f"{label}: retired count exceeds budget or is missing: {retired}")
    return len(reported_vcpus), retired


def validate_installed_com1(
    com1: bytes, expected: dict[str, tuple[int, str]], *, dual_display: bool = False
) -> None:
    pci_lines = [line for line in com1.splitlines() if b"OD8-DISPLAY-PCI" in line]
    if pci_lines != [PCI_MARKER]:
        raise RuntimeError(f"expected exactly one PCI profile marker, observed {pci_lines!r}")
    if FAIL in com1 or com1.count(COMPLETE) != 1:
        raise RuntimeError("EFI delivery completion marker missing, duplicated, or failure marker present")
    dual_lines = [line for line in com1.splitlines() if b"OD8-DISPLAY-DUAL" in line]
    if dual_display and dual_lines != [DUAL_COMPLETE]:
        raise RuntimeError(
            f"expected exactly one dual-display completion marker, observed {dual_lines!r}"
        )
    if not dual_display and dual_lines:
        raise RuntimeError(f"unexpected dual-display marker in ordinary installed run: {dual_lines!r}")
    compare_records(parse_records(com1), expected)


def validate_dual_frame_report(report: dict) -> dict[str, dict]:
    frames: dict[str, dict] = {}
    for name in ("frame", "second_frame"):
        frame = report.get(name)
        if not isinstance(frame, dict):
            raise RuntimeError(f"dual-display runner report is missing {name}: {frame}")
        published = frame.get("published")
        if type(published) is not int or published <= 0:
            raise RuntimeError(f"dual-display {name} did not publish a frame: {frame}")
        for counter in ("aborted", "oversize", "unsupported_format"):
            if frame.get(counter) != 0:
                raise RuntimeError(f"dual-display {name} has {counter}={frame.get(counter)}")
        frames[name] = frame
    return frames


def validate_dual_xctest_output(stdout: bytes, stderr: bytes = b"") -> str:
    output = (stdout + b"\n" + stderr).decode(errors="replace")
    if DUAL_XCTEST.rsplit("/", 1)[-1] not in output:
        raise RuntimeError(f"dual-display XCTest did not report the selected test: {output}")
    if not re.search(r"Test Case .*testDualPCIDisplayGuest.* passed", output, re.IGNORECASE):
        raise RuntimeError(
            f"dual-display XCTest did not pass the selected test: {output}"
        )
    if re.search(r"Test Case .*testDualPCIDisplayGuest.* skipped", output, re.IGNORECASE):
        raise RuntimeError("dual-display XCTest selection was skipped")
    return output


def validate_installed_result(stdout: bytes, label: str) -> None:
    lines = [line for line in stdout.splitlines() if line.strip()]
    try:
        result = json.loads(lines[-1])
    except (IndexError, UnicodeDecodeError, json.JSONDecodeError) as error:
        raise RuntimeError(f"{label}: run did not end in a JSON result: {stdout!r}") from error
    if result.get("event") != "result" or result.get("ok") is not True or result.get("outcome") != "guest_shutdown":
        raise RuntimeError(f"{label}: run did not report guest_shutdown: {result}")


def write_installed_system_disk(path: Path, efi_bytes: bytes) -> None:
    blocks = SYSTEM_DISK_BYTES // make_test_disk.BLOCK
    boot_files = ((b"BOOTX64 EFI", efi_bytes),)
    with path.open("xb") as disk:
        os.chmod(path, 0o600)
        disk.truncate(SYSTEM_DISK_BYTES)
        for lba, data in make_test_disk.gpt_regions(
            blocks, make_test_disk.FAT32_PARTITIONS, "none"
        ):
            disk.seek(lba * make_test_disk.BLOCK)
            disk.write(data)
        for lba, data in make_test_disk.fat32_blocks(
            make_test_disk.FAT32_START,
            make_test_disk.FAT32_END - make_test_disk.FAT32_START + 1,
            boot_files,
        ):
            disk.seek(lba * make_test_disk.BLOCK)
            disk.write(data)


def require_private_nonempty_file(path: Path, label: str) -> None:
    try:
        metadata = path.lstat()
    except OSError as error:
        raise RuntimeError(f"{label}: missing state file {path}: {error}") from error
    if not path.is_file() or path.is_symlink() or metadata.st_size == 0:
        raise RuntimeError(f"{label}: state file is not a nonempty regular file: {path}")
    if metadata.st_mode & 0o077:
        raise RuntimeError(f"{label}: state file is not private: {path}")


def create_installed_bundle(
    work: Path,
    runner: Path,
    firmware: Path,
    display_efi_bin: Path,
    seed_efi_bin: Path,
    repo: Path,
) -> Path:
    bundle = work / "EFI.odvm"
    bundle.mkdir(mode=0o700)
    os.chmod(bundle, 0o700)
    for child in ("disks", "logs", "firmware", "tpm"):
        directory = bundle / child
        directory.mkdir(mode=0o700)
        os.chmod(directory, 0o700)

    system_disk = bundle / "disks" / "system.raw"
    write_installed_system_disk(system_disk, display_efi_bin.read_bytes())
    seed_disk = work / "installed-fixture.raw"
    builder = repo / "tools/build/make_test_disk.py"
    subprocess.run(
        [
            sys.executable,
            str(builder),
            "--esp-fat32",
            "--bootx64",
            str(seed_efi_bin.resolve()),
            "--out",
            str(seed_disk),
        ],
        cwd=repo,
        check=True,
        timeout=INSTALLED_TIMEOUT,
    )
    os.chmod(seed_disk, 0o600)

    nvram = bundle / "firmware" / "nvram.bin"
    tpm_state = bundle / "tpm" / "state.bin"
    seed_com1 = bundle / "logs" / "seed-com1.txt"
    seed = subprocess.run(
        [
            str(runner.resolve()),
            "boot-firmware",
            "--image",
            str(firmware.resolve()),
            "--tpm",
            "--nvram-out",
            str(nvram),
            "--tpm-state-out",
            str(tpm_state),
            "--ram-mib",
            "512",
            "--xhci",
            "--guest",
            "windows",
            "--cpu-loop",
            "unified",
            "--nvme-pci",
            "--vcpus",
            "2",
            "--disk",
            str(seed_disk),
            "--budget",
            INSTALLED_BUDGET,
            "--com1-out",
            str(seed_com1),
        ],
        cwd=repo,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        timeout=INSTALLED_TIMEOUT,
    )
    if seed.returncode != 0:
        raise RuntimeError(
            "installed-fixture seed run failed: "
            f"exit={seed.returncode}; stdout={seed.stdout.decode(errors='replace')}; "
            f"stderr={seed.stderr.decode(errors='replace')}"
        )
    try:
        report = json.loads(seed.stdout)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise RuntimeError(f"seed runner did not return JSON: {seed.stdout!r}") from error
    validate_shutdown_report(report, "installed-fixture seed", require_state_publication=False)
    vcpu_count, retired = validate_vcpu_metrics(report, "installed-fixture seed", 2)
    print(f"seed-run vcpus={vcpu_count} retired={retired} status=completed Shutdown", flush=True)
    require_private_nonempty_file(nvram, "installed-fixture seed")
    require_private_nonempty_file(tpm_state, "installed-fixture seed")
    return bundle


def run_installed_bundle(
    runner: Path,
    firmware: Path,
    bundle: Path,
    payload: Path,
    pinned: str,
    expected: dict[str, tuple[int, str]],
    repo: Path,
) -> None:
    for vcpus in (2, 4):
        before = sha256(payload)
        if before != pinned:
            raise RuntimeError(f"payload raw SHA-256 mismatch before {vcpus}-vCPU run: {before}")
        run = subprocess.run(
            [
                str(runner.resolve()),
                "windows-install",
                "run",
                "--bundle",
                str(bundle),
                "--firmware",
                str(firmware.resolve()),
                "--memory-mib",
                "512",
                "--budget",
                INSTALLED_BUDGET,
                "--vcpus",
                str(vcpus),
                "--display-test-pci",
                "--display-test-disk",
                str(payload),
                "--display-test-sha256",
                pinned,
            ],
            cwd=repo,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
            timeout=INSTALLED_TIMEOUT,
        )
        after = sha256(payload)
        if after != before or after != pinned:
            raise RuntimeError(
                f"payload raw changed during {vcpus}-vCPU guest run: before={before}, after={after}, pinned={pinned}"
            )
        if run.returncode != 0:
            raise RuntimeError(
                f"{vcpus}-vCPU installed run exit {run.returncode}; "
                f"stdout={run.stdout.decode(errors='replace')}; stderr={run.stderr.decode(errors='replace')}"
            )
        validate_installed_result(run.stdout, f"{vcpus}-vCPU installed run")

        report_path = bundle / "logs" / "runner-report.json"
        try:
            report = json.loads(report_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as error:
            raise RuntimeError(f"{vcpus}-vCPU installed run report is missing or invalid: {error}") from error
        validate_shutdown_report(
            report,
            f"{vcpus}-vCPU installed run",
            require_state_publication=True,
            require_reset_restarts=True,
        )
        vcpu_count, retired = validate_vcpu_metrics(report, f"{vcpus}-vCPU installed run", vcpus)
        print(
            f"installed-run vcpus={vcpu_count} retired={retired} status=completed Shutdown",
            flush=True,
        )
        com1_path = bundle / "logs" / "com1.txt"
        try:
            validate_installed_com1(com1_path.read_bytes(), expected)
        except OSError as error:
            raise RuntimeError(f"{vcpus}-vCPU installed run COM1 log is missing: {error}") from error
        require_private_nonempty_file(bundle / "firmware" / "nvram.bin", f"{vcpus}-vCPU installed run")
        require_private_nonempty_file(bundle / "tpm" / "state.bin", f"{vcpus}-vCPU installed run")


def run_dual_display_xctest(
    xctest_bundle: Path,
    work: Path,
    bundle: Path,
    runner: Path,
    firmware: Path,
    payload: Path,
    pinned: str,
    expected: dict[str, tuple[int, str]],
    repo: Path,
) -> None:
    lab = {
        "runner": str(runner.resolve(strict=True)),
        "firmware": str(firmware.resolve(strict=True)),
        "payload": str(payload.resolve(strict=True)),
        "sha256": pinned,
    }
    lab_path = work / "lab.json"
    lab_path.write_text(json.dumps(lab, indent=2) + "\n", encoding="utf-8")
    os.chmod(lab_path, 0o600)
    environment = os.environ.copy()
    environment["OD_DUAL_EFI_LAB"] = str(work.resolve(strict=True))
    command = [
        "xcrun",
        "xctest",
        "-XCTest",
        DUAL_XCTEST,
        str(xctest_bundle.resolve(strict=True)),
    ]
    before = sha256(payload)
    if before != pinned:
        raise RuntimeError(f"payload raw SHA-256 mismatch before dual-display XCTest: {before}")
    run = subprocess.run(
        command,
        cwd=repo,
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        timeout=INSTALLED_TIMEOUT,
    )
    output = run.stdout.decode(errors="replace")
    error_output = run.stderr.decode(errors="replace")
    print("dual-display XCTest stdout:", flush=True)
    print(output, end="" if output.endswith("\n") or not output else "\n", flush=True)
    if error_output:
        print("dual-display XCTest stderr:", flush=True)
        print(error_output, end="" if error_output.endswith("\n") else "\n", flush=True)
    if run.returncode != 0:
        raise RuntimeError(
            f"dual-display XCTest exit {run.returncode}; stdout={output}; stderr={error_output}"
        )
    validate_dual_xctest_output(run.stdout, run.stderr)
    after = sha256(payload)
    if after != before or after != pinned:
        raise RuntimeError(
            f"payload raw changed during dual-display XCTest: before={before}, after={after}, pinned={pinned}"
        )

    report_path = bundle / "logs" / "runner-report.json"
    try:
        report = json.loads(report_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as error:
        raise RuntimeError(f"dual-display runner report is missing or invalid: {error}") from error
    validate_shutdown_report(
        report,
        "dual-display installed run",
        require_state_publication=True,
        require_reset_restarts=True,
    )
    vcpu_count, retired = validate_vcpu_metrics(report, "dual-display installed run", 2)
    frames = validate_dual_frame_report(report)
    com1_path = bundle / "logs" / "com1.txt"
    try:
        validate_installed_com1(com1_path.read_bytes(), expected, dual_display=True)
    except OSError as error:
        raise RuntimeError(f"dual-display COM1 log is missing: {error}") from error
    require_private_nonempty_file(bundle / "firmware" / "nvram.bin", "dual-display installed run")
    require_private_nonempty_file(bundle / "tpm" / "state.bin", "dual-display installed run")
    marker = {
        "test": DUAL_XCTEST,
        "status": "passed",
        "vcpus": vcpu_count,
        "retired": retired,
        "frame_published": frames["frame"]["published"],
        "second_frame_published": frames["second_frame"]["published"],
        "payload_sha256": after,
    }
    result_path = work / "dual-display-result.json"
    result_path.write_text(json.dumps(marker, indent=2) + "\n", encoding="utf-8")
    os.chmod(result_path, 0o600)
    print("dual-display-result=" + json.dumps(marker, sort_keys=True), flush=True)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", required=True, type=Path, help="built od-runner executable")
    parser.add_argument("--firmware", required=True, type=Path, help="s8-20-nvme-fixture firmware image")
    parser.add_argument("--efi-bin", required=True, type=Path, help="compiled display-delivery.efi")
    parser.add_argument("--package", required=True, type=Path, help="display package source directory")
    parser.add_argument("--payload-raw", required=True, type=Path, help="oddisplay.raw payload image")
    parser.add_argument("--payload-sha256", required=True, help="pinned SHA-256 of --payload-raw")
    parser.add_argument(
        "--installed-bundle",
        action="store_true",
        help="create a private synthetic EFI.odvm bundle and run installed display delivery at 2 and 4 vCPUs",
    )
    parser.add_argument(
        "--seed-efi-bin",
        type=Path,
        help="own installed-fixture.efi used to initialize fresh NVRAM and TPM state",
    )
    parser.add_argument(
        "--dual-display-xctest",
        type=Path,
        help="run only the named Swift XCTest for the dual-screen installed EFI profile",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    validate_mode_args(args.installed_bundle, args.seed_efi_bin, args.dual_display_xctest)
    if args.dual_display_xctest is not None and (
        args.dual_display_xctest.is_symlink() or not args.dual_display_xctest.is_dir()
    ):
        raise ValueError(
            "--dual-display-xctest must name a direct test bundle directory: "
            f"{args.dual_display_xctest}"
        )
    for name, path in (("runner", args.runner), ("firmware", args.firmware), ("compiled EFI bin", args.efi_bin)):
        if not path.is_file():
            raise ValueError(f"{name} is not a file: {path}")
    if args.seed_efi_bin is not None and (
        args.seed_efi_bin.is_symlink() or not args.seed_efi_bin.is_file()
    ):
        raise ValueError(f"seed EFI bin is not a regular non-symlink file: {args.seed_efi_bin}")
    if args.package.is_symlink():
        raise ValueError(f"package path must not be a symlink: {args.package}")
    package = args.package.resolve(strict=True)
    if not package.is_dir():
        raise ValueError(f"package is not a directory: {package}")
    if args.payload_raw.is_symlink():
        raise ValueError(f"payload raw must not be a symlink: {args.payload_raw}")
    payload = args.payload_raw.resolve(strict=True)
    if not payload.is_file():
        raise ValueError(f"payload raw is not a regular file: {payload}")
    pinned = args.payload_sha256.lower()
    if not re.fullmatch(r"[0-9a-f]{64}", pinned):
        raise ValueError("--payload-sha256 must be 64 hexadecimal characters")
    before = sha256(payload)
    if before != pinned:
        raise ValueError(f"payload raw SHA-256 mismatch before run: expected {pinned}, got {before}")

    expected, _wdk = source_package_identity(package)

    repo = Path(__file__).resolve().parents[2]
    builder = repo / "tools/build/make_test_disk.py"
    with tempfile.TemporaryDirectory(prefix="od-display-delivery-") as temp_name:
        work = Path(temp_name)
        os.chmod(work, 0o700)
        if args.installed_bundle:
            assert args.seed_efi_bin is not None
            bundle = create_installed_bundle(
                work,
                args.runner,
                args.firmware,
                args.efi_bin.resolve(strict=True),
                args.seed_efi_bin.resolve(strict=True),
                repo,
            )
            if args.dual_display_xctest is not None:
                run_dual_display_xctest(
                    args.dual_display_xctest,
                    work,
                    bundle,
                    args.runner,
                    args.firmware,
                    payload,
                    pinned,
                    expected,
                    repo,
                )
            else:
                run_installed_bundle(
                    args.runner,
                    args.firmware,
                    bundle,
                    payload,
                    pinned,
                    expected,
                    repo,
                )
            if sha256(payload) != pinned:
                raise RuntimeError("payload raw SHA-256 changed after installed guest output")
            if args.dual_display_xctest is not None:
                marker = json.loads((work / "dual-display-result.json").read_text(encoding="utf-8"))
                print("display-delivery-dual-xctest: PASS")
                print(
                    "status=completed exit=stopped stop_reason=Shutdown "
                    f"vcpus={marker['vcpus']} retired={marker['retired']} "
                    f"frame.published={marker['frame_published']} "
                    f"second_frame.published={marker['second_frame_published']}"
                )
            else:
                print("display-delivery-installed-bundle: PASS")
                print(
                    "status=completed exit=stopped stop_reason=Shutdown vcpus=2,4 "
                    f"parallel=false budget={INSTALLED_BUDGET}"
                )
            print(f"payload_sha256={pinned}")
            for name in sorted(expected):
                size, digest = expected[name]
                print(f"{name} {size} {digest}")
            return 0

        system_disk = work / "system.raw"
        subprocess.run(
            [sys.executable, str(builder), "--esp-fat32", "--bootx64", str(args.efi_bin.resolve()), "--out", str(system_disk)],
            cwd=repo,
            check=True,
        )
        if not system_disk.is_file() or system_disk.stat().st_size == 0:
            raise RuntimeError("test disk builder did not create system.raw")

        try:
            run = subprocess.run(
                [
                    str(args.runner.resolve()),
                    "boot-firmware",
                    "--image",
                    str(args.firmware.resolve()),
                    "--budget",
                    "350000000",
                    "--cpu-loop",
                    "unified",
                    "--guest",
                    "windows",
                    "--vcpus",
                    "2",
                    "--no-turbo",
                    "--nvme-pci",
                    "--disk",
                    str(system_disk),
                    "--disk-write-cache",
                    str(system_disk),
                    "--display-test-disk",
                    str(payload),
                    "--display-test-sha256",
                    pinned,
                    "--display-test-pci",
                    "--stop-snapshot",
                    str(work / "stop.json"),
                    "--com1-out",
                    str(work / "com1.bin"),
                    "--com1-live",
                    str(work / "com1.live"),
                ],
                cwd=repo,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
        finally:
            after = sha256(payload)
            if after != before or after != pinned:
                raise RuntimeError(f"payload raw changed during guest run: before={before}, after={after}, pinned={pinned}")
        if run.returncode != 0:
            raise RuntimeError(f"runner exit {run.returncode}; stdout={run.stdout.decode(errors='replace')}; stderr={run.stderr.decode(errors='replace')}")
        try:
            report = json.loads(run.stdout)
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise RuntimeError(f"runner did not return JSON: {run.stdout!r}") from error
        if report.get("status") != "completed" or report.get("exit") != "halted" or report.get("activity") != "Halted":
            raise RuntimeError(f"unexpected guest terminal status: {report}")
        if not isinstance(report.get("retired"), int) or report["retired"] > 350_000_000:
            raise RuntimeError(f"instruction budget was exceeded or absent: {report.get('retired')}")

        com1_path = work / "com1.bin"
        if not com1_path.is_file():
            raise RuntimeError("runner did not write COM1 output")
        com1 = com1_path.read_bytes()
        if FAIL in com1 or com1.count(COMPLETE) != 1:
            raise RuntimeError("EFI delivery completion marker missing, duplicated, or failure marker present")
        compare_records(parse_records(com1), expected)
        if sha256(payload) != pinned:
            raise RuntimeError("payload raw SHA-256 changed after validating guest output")

    print("display-delivery-smoke: PASS")
    print("status=completed exit=halted activity=Halted vcpus=2 parallel=false budget=350000000")
    print(f"payload_sha256={pinned}")
    for name in sorted(expected):
        size, digest = expected[name]
        print(f"{name} {size} {digest}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (
        OSError,
        RuntimeError,
        ValueError,
        delivery_disk.DeliveryError,
        subprocess.CalledProcessError,
        subprocess.TimeoutExpired,
    ) as error:
        print(f"display-delivery-smoke: FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)

#!/usr/bin/env python3
"""Run the Debian bench image on the Open Desktop machine and record one speed sample.

The image is built by `tools/build/make_debian_bench.py` (see docs/testing/DEBIAN_BENCH.md):
one ext4 disk with a Debian userland, Geekbench 6 and fio. The image is the same for every
run; the mode is a key on the kernel command line, which this script passes through the
nonce (`od.nonce=bench-geekbench` or `od.nonce=bench-disk`).

    python3 tools/bench/debian_bench.py --vcpus 1 --mode disk
    python3 tools/bench/debian_bench.py --vcpus 4 --mode geekbench

Each run gets its own APFS clone of the disk, so the image stays pristine. The result
directory holds the runner report, the console text and `summary.json` with the host wall
time. Use the release runner: a debug build is several times slower.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import platform
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ARTIFACTS = ROOT / "work" / "debian-bench" / "out"
ACPI = ROOT / "tests" / "fixtures" / "guest" / "stage6" / "smp-init"
# The board's ACPI manifest hash: the same for the 1/2/4-vCPU NVMe blobs
# (docs/testing/SMP.md, S6-21).
ACPI_MANIFEST_HASH = "94ddada367e48ff19c2b79879797829214b533fa97e4ba20a8128c222e6c615a"
MODES = ("geekbench", "disk")
# A boot to the bench script is ~2.4e9 instructions; the tests below add their own work.
DEFAULT_BUDGET = {"disk": 20_000_000_000, "geekbench": 150_000_000_000}
# The timeout is the safety net above the budget at the measured rate (~2M guest instructions
# per host second): 20e9 -> 4 h, 150e9 -> 48 h. The budget is the intended limit.
DEFAULT_TIMEOUT_S = {"disk": 14_400, "geekbench": 172_800}
# The stop kinds that mean the guest ended by itself (poweroff) rather than on a refusal.
COMPLETED_STOPS = ("shutdown", "halted")
END_LINE = re.compile(r"ODBENCH-END mode=(\S+) seconds=(\d+) status=(\d+)")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def acpi_blob(vcpus: int) -> Path:
    name = {1: "acpi-nvme-1-vcpu.bin", 2: "acpi-nvme-2-vcpus.bin", 4: "acpi-nvme-4-vcpus.bin"}[vcpus]
    return ACPI / name


def host_info() -> dict:
    """The host of the measurement, so two samples are attributable to a machine."""
    def sysctl(name: str) -> str:
        out = subprocess.run(["sysctl", "-n", name], capture_output=True, text=True)
        return out.stdout.strip()

    return {
        "model": sysctl("machdep.cpu.brand_string"),
        "os": platform.platform(),
        "machine": platform.machine(),
        "hw_memsize": sysctl("hw.memsize"),
    }


def working_copy(source: Path, target: Path) -> None:
    """A private copy of the image: an APFS clone when the filesystem allows it."""
    if target.exists():
        target.unlink()
    if shutil.which("cp") and subprocess.run(["cp", "-c", str(source), str(target)], capture_output=True).returncode == 0:
        return
    shutil.copyfile(source, target)


def sample_completed(exit_code: int, exit_kind: str | None, console: str, mode: str) -> bool:
    """Whether a runner exit is a benchmark sample: the guest finished the bench by itself.

    The runner exits 0 for any guest stop, a refused instruction included, so the console's
    end line (the requested mode, status 0) and a completed stop kind are what separate a
    sample from a failed boot or a failed test inside the guest.
    """
    if exit_code != 0 or exit_kind not in COMPLETED_STOPS:
        return False
    end = END_LINE.search(console)
    return end is not None and end.group(1) == mode and int(end.group(3)) == 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--vcpus", type=int, choices=(1, 2, 4), default=1)
    parser.add_argument("--mode", choices=MODES, default="disk")
    parser.add_argument("--runner", type=Path, default=ROOT / "target" / "release" / "od-runner")
    parser.add_argument("--out-dir", type=Path, default=None)
    parser.add_argument("--ram-mib", type=int, default=4096)
    parser.add_argument("--budget", type=int, default=None, help=f"default: {DEFAULT_BUDGET}")
    parser.add_argument("--quantum", type=int, default=1024)
    parser.add_argument("--timeout-s", type=int, default=None)
    parser.add_argument(
        "--no-write-cache",
        action="store_true",
        help="attach the rootfs without the NVMe write cache (durable writes, slower)",
    )
    args = parser.parse_args(argv)
    budget = args.budget if args.budget is not None else DEFAULT_BUDGET[args.mode]
    timeout_s = args.timeout_s if args.timeout_s is not None else DEFAULT_TIMEOUT_S[args.mode]

    kernel = ARTIFACTS / "vmlinuz"
    initrd = ARTIFACTS / "initrd.img"
    disk = ARTIFACTS / "rootfs.raw"
    for path in (kernel, initrd, disk, args.runner, acpi_blob(args.vcpus)):
        if not path.is_file():
            print(f"missing {path}: build the image and the runner first", file=sys.stderr)
            return 2

    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    out_dir = args.out_dir or ROOT / "work" / "debian-bench" / "runs" / f"{stamp}-{args.mode}-{args.vcpus}vcpu"
    out_dir.mkdir(parents=True, exist_ok=True)
    working = out_dir / "working.raw"
    working_copy(disk, working)
    report_path = out_dir / "boot.json"
    if report_path.exists():
        report_path.unlink()

    nonce = f"bench-{args.mode}"
    command = [
        str(args.runner), "linux-direct",
        "--vmlinuz", str(kernel), "--initramfs", str(initrd),
        "--acpi-blob", str(acpi_blob(args.vcpus)),
        "--expected-vmlinuz-sha256", sha256_file(kernel),
        "--expected-initramfs-sha256", sha256_file(initrd),
        "--expected-acpi-manifest-hash", ACPI_MANIFEST_HASH,
        "--ram-mib", str(args.ram_mib), "--nonce", nonce,
        "--out", str(report_path),
        "--rootfs-raw", str(working),
        *(["--rootfs-write-cache"] if not args.no_write_cache else []),
        "--run", "--budget", str(budget),
        "--set-cpl0", "--cpuid-profile", "stage4a-apic", "--user-mode",
        "--vcpus", str(args.vcpus), "--parallel",
        "--quantum", str(args.quantum), "--timeout-s", str(timeout_s),
    ]
    print(" ".join(command), flush=True)
    began = time.monotonic()
    with (out_dir / "stdout.txt").open("wb") as stdout, (out_dir / "stderr.txt").open("wb") as stderr:
        result = subprocess.run(command, stdout=stdout, stderr=stderr)
    wall = time.monotonic() - began

    report = {}
    report_error = None
    if report_path.exists():
        try:
            report = json.loads(report_path.read_text())
        except json.JSONDecodeError as error:
            report_error = str(error)
    stop = report.get("stop") or {}
    console = stop.get("com1_text") or ""
    (out_dir / "console.txt").write_text(console)
    exit_kind = stop.get("exit_kind")
    completed = sample_completed(result.returncode, exit_kind, console, args.mode)
    geekbench = [line for line in console.splitlines() if "Geekbench" in line or "score" in line.lower()]
    fio = [line for line in console.splitlines() if "ODBENCH-FIO" in line or line.count(";") >= 10]
    summary = {
        "mode": args.mode,
        "vcpus": args.vcpus,
        "runner": {
            "path": str(args.runner),
            "sha256": sha256_file(args.runner),
            "profile": "release" if "release" in args.runner.parts else "debug",
        },
        "host": host_info(),
        "kernel_sha256": sha256_file(kernel),
        "initrd_sha256": sha256_file(initrd),
        "nonce": nonce,
        "budget": budget,
        "rootfs_write_cache": not args.no_write_cache,
        "exit": result.returncode,
        "completed": completed,
        "report_error": report_error,
        "stop_exit_kind": exit_kind,
        "stop_exit_detail": stop.get("exit_detail"),
        "host_wall_seconds": round(wall, 3),
        "retired": report.get("retired"),
        "console_sha256": hashlib.sha256(console.encode()).hexdigest(),
        "geekbench_lines": geekbench,
        "fio_lines": fio,
    }
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if completed else 1


if __name__ == "__main__":
    raise SystemExit(main())

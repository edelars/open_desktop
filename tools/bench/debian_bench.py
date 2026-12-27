#!/usr/bin/env python3
"""Run Debian CPU/disk benchmarks or capture a short Geekbench ELF mapping diagnostic.

The image is built by `tools/build/make_debian_bench.py` (see docs/testing/DEBIAN_BENCH.md):
one GPT disk with a FAT32 ESP and an ext4 Debian partition containing Geekbench 6 and fio. The image is the same for every
run; the mode is a key on the kernel command line (`od.nonce=bench-geekbench`,
`od.nonce=bench-geekbench-map`, `od.nonce=bench-geekbench-rip-hit`,
`od.nonce=bench-geekbench-pc-snapshot`, or `od.nonce=bench-disk`).

    python3 tools/bench/debian_bench.py --vcpus 1 --mode disk
    python3 tools/bench/debian_bench.py --vcpus 4 --mode geekbench

Two boot paths:

* `firmware` (default): the Debian kernel and initrd on the ESP and Debian rootfs partition
  on the same NVMe disk, booted by the UEFI firmware in the unified loop with Turbo. This is the accelerated
  path and the one that runs the full machine CPU profile. It is the proxy for Windows
  performance (faster than booting Windows, machine-readable result), so it must run in the
  same conditions as the Windows guest: `--guest windows` (same CPUID profile, CPL0 set and
  MSR policy), one NVMe device, the NVMe write cache enabled (the Windows
  canonical run passes `--disk-write-cache` too) and no Turbo statistics overhead by
  default. The one necessary difference is `--msr-unknown gp`:
  the Debian kernel probes MSRs the virtual CPU does not model and handles the architectural
  #GP(0) with `rdmsr_safe`, where the Windows default would stop the run (ISSUE-836); a
  Windows bench never triggers the unknown-MSR stop, so the flag does not change its path.
* `linux-direct`: the kernel loaded directly by the runner, the image attached as
  `--rootfs-raw`. A diagnostic path of the CPL0 set; its CPU profile is a subset.

Each run gets its own APFS clone of the disk, so the image stays pristine. The result
directory holds the runner report, the console text and `summary.json` with the host wall
time. Use the release runner: a debug build is several times slower.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ARTIFACTS = ROOT / "work" / "debian-bench" / "out"
FIRMWARE = ROOT / "work" / "debian-bench" / "firmware.bin"
ACPI = ROOT / "tests" / "fixtures" / "guest" / "stage6" / "smp-init"
# The board's ACPI manifest hash of the linux-direct path: the same for the 1/2/4-vCPU
# NVMe blobs (docs/testing/SMP.md, S6-21).
ACPI_MANIFEST_HASH = "94ddada367e48ff19c2b79879797829214b533fa97e4ba20a8128c222e6c615a"
SECTION_WINDOW_MODE = "geekbench-section-window"
SECTION_WINDOW_GUEST_MODE = SECTION_WINDOW_MODE
PC_SNAPSHOT_MODE = "geekbench-pc-snapshot"
PC_SNAPSHOT_BUDGET = 3_000_000_000_000
PC_SNAPSHOT_RUNNER_NAME = "background_pc_snapshot_runner.py"
SECTION_WINDOW_LOAD_BIAS = 0x555555400000
SECTION_WINDOW_READER_POLL_NS = 5_000_000
SECTION_WINDOW_SAMPLE_DEFAULT_SECONDS = 3
SECTION_WINDOW_SAMPLE_MAX_SECONDS = 30
SECTION_WINDOW_SAMPLE_INTERVAL_MS = 1
SAMPLE_TOOL = Path("/usr/bin/sample")
GEEKBENCH_ELF_MANIFEST_KEYS = {
    "geekbench_x86_64": "x86_64_sha256",
    "geekbench_avx2": "avx2_sha256",
}
EXPECTED_GEEKBENCH_SECTIONS = (
    "Running File Compression",
    "Running Navigation",
    "Running HTML5 Browser",
    "Running PDF Renderer",
    "Running Photo Library",
    "Running Clang",
    "Running Text Processing",
    "Running Asset Compression",
    "Running Object Detection",
    "Running Background Blur",
    "Running Horizon Detection",
    "Running Object Remover",
    "Running HDR",
    "Running Photo Filter",
    "Running Ray Tracer",
    "Running Structure from Motion",
)
SECTION_WINDOW_SAMPLE_CHOICES = tuple(section.removeprefix("Running ") for section in EXPECTED_GEEKBENCH_SECTIONS)
MODES = ("geekbench", "geekbench-map", "geekbench-rip-hit", SECTION_WINDOW_MODE,
         PC_SNAPSHOT_MODE, "disk")
# A boot to the bench script is ~2.4e9 instructions; the tests below add their own work.
DEFAULT_BUDGET = {"disk": 20_000_000_000, "geekbench": 150_000_000_000,
                  "geekbench-map": 20_000_000_000,
                  # The 7e12 ceiling exceeds the historical full run (~5.82e12).
                  "geekbench-rip-hit": 1_000_000_000_000,
                  SECTION_WINDOW_MODE: 7_000_000_000_000,
                  PC_SNAPSHOT_MODE: PC_SNAPSHOT_BUDGET}
# The timeout is the safety net above the budget at the measured rate (~2M guest instructions
# per host second): 20e9 -> 4 h, 150e9 -> 48 h. The budget is the intended limit.
DEFAULT_TIMEOUT_S = {"disk": 14_400, "geekbench": 172_800, "geekbench-map": 600,
                     "geekbench-rip-hit": 3_600, SECTION_WINDOW_MODE: 3_600,
                     PC_SNAPSHOT_MODE: 3_600}
# A separate wall-clock cap for firmware runs. Unlike the instruction budget, it starts only
# after image preparation, immediately before the native runner is spawned.
HOST_TIMEOUT_GRACE_S = 30
# The stop kinds that mean the guest ended by itself (poweroff) rather than on a refusal.
COMPLETED_STOPS = ("shutdown", "halted")
END_LINE = re.compile(r"ODBENCH-END mode=(\S+) seconds=(\d+) status=(\d+)")
ELF_MAP_LINE = re.compile(
    r"ELF_MAP status=captured pid=\d+ start=([0-9a-fA-F]+) end=([0-9a-fA-F]+) "
    r"perms=r-xp offset=00000000 personality=([0-9a-fA-F]{8}) "
    r"launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64"
)
SECTION_WINDOW_ELF_MAP_LINE = re.compile(
    r"ELF_MAP status=captured pid=(\d+) start=([0-9a-fA-F]+) end=([0-9a-fA-F]+) "
    r"perms=r-xp offset=00000000 personality=([0-9a-fA-F]{8}) "
    r"launch=setarch-addr-no-randomize path=/opt/geekbench/(geekbench_x86_64|geekbench_avx2)"
    r"(?: sha256=([0-9a-fA-F]{64}))?"
)
PC_SNAPSHOT_ELF_MAP_LINE = re.compile(
    r"ELF_MAP status=captured pid=(\d+) start=([0-9a-fA-F]+) end=([0-9a-fA-F]+) "
    r"perms=r-xp offset=00000000 personality=([0-9a-fA-F]{8}) "
    r"launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64 "
    r"sha256=([0-9a-fA-F]{64})"
)
ADDR_NO_RANDOMIZE = 0x00040000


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


def stop_kind(exit_kind: str | None, machine_stop_reason: str | None) -> str | None:
    """The stop kind of a report: a clean ACPI shutdown is `shutdown`, not the generic `stopped`."""
    if exit_kind == "stopped" and machine_stop_reason == "shutdown":
        return "shutdown"
    return exit_kind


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


def run_completion_fields(exit_code: int, exit_kind: str | None, console: str, mode: str,
                          host_timed_out: bool) -> dict[str, bool | str | None]:
    """Classify the report without allowing a timeout stop to look like a completed sample."""
    return {
        "host_timeout": host_timed_out,
        "completed": not host_timed_out and sample_completed(exit_code, exit_kind, console, mode),
        "stop_exit_kind": "host-timeout" if host_timed_out else exit_kind,
    }


def result_completed(completed: bool, mode: str, elf_map_status: str | None) -> bool:
    """Require a validated mapping for the diagnostic mode to count as successful."""
    return completed and (mode != "geekbench-map" or elf_map_status == "captured")


def rip_hit_diagnostic_complete(
    mode: str,
    guest_completed: bool,
    marker_reached: bool,
    sidecar: dict | None,
    bias_status: str | None,
) -> bool:
    return (
        mode == "geekbench-rip-hit"
        and guest_completed
        and marker_reached
        and sidecar is not None
        and sidecar.get("status") == "written"
        and sidecar.get("capture_status") == "captured"
        and bias_status == "verified"
    )


def rip_hit_multicore_marker_seen(console: str) -> bool:
    stop_line = (
        "RIP_HIT_STOP mode=geekbench-rip-hit status=marker section=Multi-Core "
        "sequence=Running Object Detection>Running Background Blur"
    )
    multicore = False
    object_detection = False
    sequence_seen = False
    stop_seen = False
    for raw_line in console.splitlines():
        line = raw_line.strip()
        if line == "Multi-Core":
            multicore = True
            object_detection = False
        elif multicore and line == "Running Object Detection":
            object_detection = True
        elif multicore and object_detection and line == "Running Background Blur":
            sequence_seen = True
        elif sequence_seen and line == stop_line:
            stop_seen = True
    return sequence_seen and stop_seen


def rip_hit_sidecar(args: argparse.Namespace) -> dict | None:
    """Summarize the runner-created RIP sidecar without treating it as a score run."""
    if args.mode != "geekbench-rip-hit" or args.rip_hit_spec is None:
        return None
    spec_path = args.rip_hit_spec
    try:
        spec = json.loads(spec_path.read_text())
        if not isinstance(spec, dict):
            return {"status": "invalid-spec", "detail": "spec root is not an object"}
        output = Path(spec["output_path"])
        if not output.is_absolute():
            output = spec_path.parent / output
        data = json.loads(output.read_text())
    except (OSError, ValueError, KeyError, TypeError) as error:
        return {"status": "missing-or-invalid", "detail": str(error)}
    if not isinstance(data, dict):
        return {"status": "invalid-sidecar", "path": str(output), "detail": "root is not an object"}
    candidate_count = data.get("candidate_count")
    spec_candidates = spec.get("candidates")
    vcpus = data.get("vcpus")
    entries = data.get("candidates")
    try:
        spec_bias = rip_hit_load_bias(spec_path)
        sidecar_bias = int(data.get("load_bias", ""), 16)
    except (OSError, ValueError, TypeError):
        return {"status": "invalid-sidecar", "path": str(output), "detail": "load bias is invalid"}
    if (
        data.get("schema_version") != 1
        or data.get("diagnostic_only") is not True
        or str(data.get("elf_sha256", "")).lower() != str(spec.get("elf_sha256", "")).lower()
        or sidecar_bias != spec_bias
        or data.get("load_bias_status") not in ("runtime_bytes_verified", "explicit_bias_no_candidate_match")
        or data.get("capture_status") not in ("captured", "not_observed", "byte_mismatch")
        or type(candidate_count) is not int
        or not 1 <= candidate_count <= 16
        or not isinstance(spec_candidates, list)
        or candidate_count != len(spec_candidates)
        or not isinstance(vcpus, list)
        or not 2 <= len(vcpus) <= 4
        or not hasattr(args, "vcpus")
        or vcpus != list(range(args.vcpus))
        or len(set(vcpus)) != len(vcpus)
        or not isinstance(entries, list)
        or len(entries) != candidate_count * len(vcpus)
    ):
        return {"status": "invalid-sidecar", "path": str(output)}
    expected = {
        (
            int(candidate["elf_vaddr"]),
            str(candidate["expected_bytes"]).lower(),
            candidate["form_tag"],
            candidate.get("symbol"),
        )
        for candidate in spec_candidates
        if isinstance(candidate, dict)
        and isinstance(candidate.get("elf_vaddr"), int)
        and isinstance(candidate.get("expected_bytes"), str)
        and re.fullmatch(r"(?:[0-9a-fA-F]{2})+", candidate.get("expected_bytes", ""))
        and isinstance(candidate.get("form_tag"), str)
        and bool(candidate.get("form_tag"))
        and (candidate.get("symbol") is None or isinstance(candidate.get("symbol"), str))
    }
    if len(expected) != candidate_count:
        return {"status": "invalid-spec", "path": str(spec_path), "detail": "invalid candidate list"}
    observed_by_vcpu: dict[int, set[tuple]] = {vcpu: set() for vcpu in vcpus}
    for entry in entries:
        if not isinstance(entry, dict):
            return {"status": "invalid-sidecar", "path": str(output), "detail": "candidate entry is not an object"}
        try:
            if (
                not isinstance(entry.get("guest_rip"), str)
                or not isinstance(entry.get("elf_vaddr"), str)
                or not isinstance(entry.get("expected_bytes"), str)
                or not isinstance(entry.get("form_tag"), str)
                or (entry.get("symbol") is not None and not isinstance(entry.get("symbol"), str))
                or type(entry.get("native_retired")) is not int
                or entry["native_retired"] < 0
                or type(entry.get("slow_step_retired")) is not int
                or entry["slow_step_retired"] < 0
                or type(entry.get("overflowed")) is not bool
                or entry.get("capture_status") not in (
                    "captured", "not_observed", "validated_not_retired", "byte_mismatch"
                )
            ):
                raise ValueError("candidate fields have invalid types")
            candidate_key = (
                int(entry["elf_vaddr"], 16),
                str(entry["expected_bytes"]).lower(),
                entry["form_tag"],
                entry.get("symbol"),
            )
            vcpu = entry["vcpu"]
            guest_rip = int(entry["guest_rip"], 16)
        except (KeyError, TypeError, ValueError):
            return {"status": "invalid-sidecar", "path": str(output), "detail": "candidate entry fields are invalid"}
        retired = entry["native_retired"] + entry["slow_step_retired"]
        status = entry["capture_status"]
        if (
            type(vcpu) is not int
            or vcpu not in observed_by_vcpu
            or candidate_key not in expected
            or guest_rip != sidecar_bias + candidate_key[0]
            or (status == "captured" and retired == 0)
            or (status in ("not_observed", "validated_not_retired") and retired != 0)
        ):
            return {"status": "invalid-sidecar", "path": str(output), "detail": "candidate entry does not match the spec"}
        observed_by_vcpu[vcpu].add(candidate_key)
    if any(observed != expected for observed in observed_by_vcpu.values()):
        return {"status": "invalid-sidecar", "path": str(output), "detail": "candidate entries are incomplete or duplicated"}
    entry_statuses = {entry["capture_status"] for entry in entries}
    if "byte_mismatch" in entry_statuses:
        expected_capture_status = "byte_mismatch"
    elif "captured" in entry_statuses:
        expected_capture_status = "captured"
    else:
        expected_capture_status = "not_observed"
    if data.get("capture_status") != expected_capture_status:
        return {"status": "invalid-sidecar", "path": str(output), "detail": "aggregate capture status is inconsistent"}
    return {
        "status": "written",
        "path": str(output),
        "capture_status": data.get("capture_status"),
        "candidate_count": data.get("candidate_count"),
        "counts": len(data["candidates"]),
    }


def rip_hit_output_path(spec_path: Path) -> Path:
    spec = json.loads(spec_path.read_text())
    output = Path(spec["output_path"])
    return output if output.is_absolute() else spec_path.parent / output


def rip_hit_load_bias(spec_path: Path) -> int:
    spec = json.loads(spec_path.read_text())
    if not isinstance(spec, dict) or type(spec.get("load_bias")) is not int:
        raise ValueError("load_bias must be a JSON unsigned integer")
    bias = spec["load_bias"]
    if bias < 0 or bias > 0xFFFF_FFFF_FFFF_FFFF:
        raise ValueError("load_bias is outside u64")
    return bias


def expected_rip_hit_elf(artifacts_dir: Path, spec_path: Path) -> tuple[str, str]:
    """Bind the spec ELF hash to one of the exact Geekbench payloads in the manifest."""
    spec = json.loads(spec_path.read_text())
    if not isinstance(spec, dict):
        raise ValueError("spec root is not an object")
    spec_digest = spec.get("elf_sha256")
    if not isinstance(spec_digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", spec_digest):
        raise ValueError("spec has no valid elf_sha256")
    spec_digest = spec_digest.lower()
    manifest = json.loads((artifacts_dir / "manifest.json").read_text())
    geekbench = manifest.get("geekbench") if isinstance(manifest, dict) else None
    if not isinstance(geekbench, dict):
        raise ValueError("manifest has no geekbench object")
    matches = []
    for basename in GEEKBENCH_ELF_MANIFEST_KEYS:
        digest = geekbench_payload_sha256(geekbench, basename)
        if digest == spec_digest:
            matches.append(basename)
    if len(matches) != 1:
        raise ValueError("spec elf_sha256 must match exactly one Geekbench ELF hash in manifest.json")
    return matches[0], spec_digest


def geekbench_payload_sha256(geekbench: dict, basename: str) -> str:
    key = GEEKBENCH_ELF_MANIFEST_KEYS.get(basename)
    if key is None:
        raise ValueError(f"unsupported Geekbench ELF basename: {basename}")
    digest = geekbench.get(key)
    if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", digest):
        raise ValueError(f"manifest has no valid geekbench.{key}")
    return digest.lower()


def expected_geekbench_payload_sha256(artifacts_dir: Path, basename: str) -> str:
    manifest = json.loads((artifacts_dir / "manifest.json").read_text())
    geekbench = manifest.get("geekbench") if isinstance(manifest, dict) else None
    if not isinstance(geekbench, dict):
        raise ValueError("manifest has no geekbench object")
    return geekbench_payload_sha256(geekbench, basename)


def section_window_expected_elf(artifacts_dir: Path, basename: str) -> tuple[str | None, str]:
    try:
        return expected_geekbench_payload_sha256(artifacts_dir, basename), "manifest-verified"
    except FileNotFoundError:
        if basename == "geekbench_x86_64" and not (artifacts_dir / "manifest.json").exists():
            return None, "legacy-unverified"
        raise


def rip_hit_guest_bias_arg(mode: str, bias: int | None = None) -> str:
    if mode not in ("geekbench-rip-hit", SECTION_WINDOW_MODE):
        return ""
    if bias is None:
        raise ValueError(f"{mode} requires a validated load_bias")
    return f"od.rip-hit-load-bias=0x{bias:x}"


def rip_hit_guest_elf_args(mode: str, basename: str | None, digest: str | None) -> str:
    if mode != "geekbench-rip-hit":
        return ""
    if basename not in ("geekbench_x86_64", "geekbench_avx2") or digest is None:
        raise ValueError("geekbench-rip-hit requires a validated expected ELF")
    return f"od.rip-hit-elf={basename} od.rip-hit-elf-sha256={digest}"


def section_window_guest_elf_args(mode: str, basename: str | None, digest: str | None) -> str:
    if mode != SECTION_WINDOW_MODE:
        return ""
    if basename not in ("geekbench_x86_64", "geekbench_avx2"):
        raise ValueError("section-window requires a supported expected Geekbench ELF")
    args = f"od.section-window-elf={basename}"
    if digest is not None:
        if not re.fullmatch(r"[0-9a-f]{64}", digest):
            raise ValueError("section-window expected ELF SHA-256 is invalid")
        args += f" od.section-window-elf-sha256={digest}"
    return args


class SectionWindowObserver:
    """Timestamp marker receipts and validate the complete 16+16 Geekbench section stream."""

    def __init__(self, on_multicore_section=None) -> None:
        self.pending = bytearray()
        self.offset = 0
        self.state = 0
        self.invalid_order = False
        self.active_section: str | None = None
        self.sections: dict[str, list[str]] = {"Single-Core": [], "Multi-Core": []}
        self.object_detection: dict | None = None
        self.background_blur: dict | None = None
        self.multi_asset_compression: dict | None = None
        self.on_multicore_section = on_multicore_section
        self.host_samples: list[dict] | None = None

    def feed(self, chunk: bytes, receipt_monotonic_ns: int) -> None:
        self.pending.extend(chunk)
        while True:
            newline = self.pending.find(b"\n")
            if newline < 0:
                return
            raw = bytes(self.pending[: newline + 1])
            del self.pending[: newline + 1]
            start = self.offset
            self.offset += len(raw)
            line = raw[:-1]
            if line.endswith(b"\r"):
                line = line[:-1]
            text = line.decode("utf-8", "replace").strip()
            event = {
                "line": text,
                "offset_start": start,
                "offset_end": self.offset,
                "receipt_monotonic_ns": receipt_monotonic_ns,
            }
            if text == "Single-Core":
                if self.state != 0:
                    self.invalid_order = True
                self.state = 1
                self.active_section = "Single-Core"
                continue
            if text == "Multi-Core":
                if self.state != 1 or len(self.sections["Single-Core"]) != 16:
                    self.invalid_order = True
                self.state = 2
                self.active_section = "Multi-Core"
                continue
            if text.startswith("Running ") and self.active_section is not None:
                sections = self.sections[self.active_section]
                sections.append(text)
                if len(sections) > 16:
                    self.invalid_order = True
                if self.active_section == "Multi-Core" and self.on_multicore_section is not None:
                    self.on_multicore_section(text.removeprefix("Running "), event)
                if self.active_section == "Multi-Core" and text == "Running Object Detection":
                    if self.object_detection is not None:
                        self.invalid_order = True
                    self.object_detection = event
                if self.active_section == "Multi-Core" and text == "Running Asset Compression":
                    if self.multi_asset_compression is not None:
                        self.invalid_order = True
                    self.multi_asset_compression = event
                elif self.active_section == "Multi-Core" and text == "Running Background Blur":
                    if self.object_detection is None or self.background_blur is not None:
                        self.invalid_order = True
                    self.background_blur = event
                continue

    def result(self) -> dict:
        sections_complete = (
            self.state == 2
            and not self.invalid_order
            and tuple(self.sections["Single-Core"]) == EXPECTED_GEEKBENCH_SECTIONS
            and tuple(self.sections["Multi-Core"]) == EXPECTED_GEEKBENCH_SECTIONS
        )
        captured = (
            sections_complete
            and self.object_detection is not None
            and self.background_blur is not None
            and self.background_blur["receipt_monotonic_ns"]
            >= self.object_detection["receipt_monotonic_ns"]
        )
        elapsed = None
        if captured:
            elapsed = (
                self.background_blur["receipt_monotonic_ns"]
                - self.object_detection["receipt_monotonic_ns"]
            )
        multi_asset_elapsed = None
        if (
            sections_complete
            and self.multi_asset_compression is not None
            and self.object_detection is not None
            and self.object_detection["receipt_monotonic_ns"]
            >= self.multi_asset_compression["receipt_monotonic_ns"]
        ):
            multi_asset_elapsed = (
                self.object_detection["receipt_monotonic_ns"]
                - self.multi_asset_compression["receipt_monotonic_ns"]
            )
        result = {
            "capture_status": "captured" if captured else "incomplete",
            "sections_complete": sections_complete,
            "section_counts": {name: len(lines) for name, lines in self.sections.items()},
            "section_names": self.sections,
            "invalid_order": self.invalid_order,
            "object_detection": self.object_detection,
            "background_blur": self.background_blur,
            "elapsed_ns": elapsed,
            "multi_asset_compression": self.multi_asset_compression,
            "multi_asset_elapsed_ns": multi_asset_elapsed,
            "line_byte_offset": self.offset,
        }
        if self.host_samples is not None:
            result["host_samples"] = self.host_samples
        return result


class SectionWindowHostSampler:
    """Attach bounded macOS stack samples to selected Multi-Core section starts."""

    def __init__(self, out_dir: Path, sections: list[str], seconds: int) -> None:
        self.out_dir = out_dir
        self.sections = tuple(sections)
        self._selected = frozenset(sections)
        self.seconds = seconds
        self.runner_pid: int | None = None
        self.records: list[dict] = []
        self.pending: list[tuple[dict, subprocess.Popen, object]] = []

    def on_multicore_section(self, section: str, marker: dict) -> None:
        if section not in self._selected:
            return
        if any(record.get("section") == section for record in self.records):
            self.records.append({
                "section": section,
                "marker": marker,
                "status": "skipped-duplicate-marker",
                "sample_seconds": self.seconds,
                "sample_interval_ms": SECTION_WINDOW_SAMPLE_INTERVAL_MS,
                "sample_path": None,
            })
            return
        for pending in list(self.pending):
            if pending[1].poll() is not None:
                self._finish(pending, timeout=0)
        if self.runner_pid is None:
            self.records.append({
                "section": section,
                "marker": marker,
                "status": "failed-runner-pid-unavailable",
                "sample_seconds": self.seconds,
                "sample_interval_ms": SECTION_WINDOW_SAMPLE_INTERVAL_MS,
                "sample_path": None,
            })
            return
        if any(process.poll() is None for _, process, _ in self.pending):
            self.records.append({
                "section": section,
                "marker": marker,
                "status": "skipped-overlap",
                "sample_seconds": self.seconds,
                "sample_interval_ms": SECTION_WINDOW_SAMPLE_INTERVAL_MS,
                "sample_path": None,
            })
            return
        slug = section.lower().replace(" ", "-")
        sample_path = self.out_dir / f"host-sample-multicore-{slug}.txt"
        stderr_path = self.out_dir / f"host-sample-multicore-{slug}.stderr.txt"
        command = [
            str(SAMPLE_TOOL), str(self.runner_pid), str(self.seconds),
            str(SECTION_WINDOW_SAMPLE_INTERVAL_MS), "-mayDie", "-file", str(sample_path),
        ]
        record = {
            "section": section,
            "marker": marker,
            "runner_pid": self.runner_pid,
            "sample_seconds": self.seconds,
            "sample_interval_ms": SECTION_WINDOW_SAMPLE_INTERVAL_MS,
            "sample_command": command,
            "sample_path": str(sample_path),
            "stderr_path": str(stderr_path),
            "launch_wall_ns": time.time_ns(),
            "launch_monotonic_ns": time.monotonic_ns(),
            "status": "starting",
        }
        try:
            stderr_file = stderr_path.open("wb")
            process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=stderr_file)
        except OSError as error:
            if "stderr_file" in locals() and not stderr_file.closed:
                stderr_file.close()
            record["status"] = "launch-failed"
            record["error"] = str(error)
            self.records.append(record)
            return
        record["sample_process_pid"] = process.pid
        record["status"] = "running"
        pending = (record, process, stderr_file)
        self.records.append(record)
        self.pending.append(pending)

    def _finish(self, pending: tuple[dict, subprocess.Popen, object], timeout: int) -> None:
        record, process, stderr_file = pending
        if pending in self.pending:
            self.pending.remove(pending)
        forced_kill = False
        try:
            try:
                exit_code = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                process.terminate()
                try:
                    exit_code = process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    exit_code = process.wait()
                    forced_kill = True
        finally:
            stderr_file.close()
        sample_path = Path(record["sample_path"])
        record["exit_code"] = exit_code
        record["end_wall_ns"] = time.time_ns()
        record["end_monotonic_ns"] = time.monotonic_ns()
        has_sample = sample_path.is_file() and sample_path.stat().st_size > 0
        if has_sample:
            record["sample_sha256"] = sha256_file(sample_path)
        if exit_code == 0 and has_sample:
            record["status"] = "captured"
        else:
            record["status"] = "failed"
            record["forced_kill"] = forced_kill
            if not has_sample:
                record["error"] = "sample output missing or empty"

    def finish(self) -> list[dict]:
        for pending in list(self.pending):
            self._finish(pending, timeout=self.seconds + 15)
        started = {record["section"] for record in self.records}
        for section in self.sections:
            if section in started:
                continue
            self.records.append({
                "section": section,
                "status": "not-reached",
                "sample_seconds": self.seconds,
                "sample_interval_ms": SECTION_WINDOW_SAMPLE_INTERVAL_MS,
                "sample_path": None,
            })
        return self.records


def validate_rip_hit_output_path(spec_path: Path, out_dir: Path) -> str | None:
    """Keep the create-new sidecar away from wrapper artifacts and stale prior runs."""
    try:
        output = rip_hit_output_path(spec_path).resolve()
    except (OSError, ValueError, KeyError, TypeError) as error:
        return f"invalid RIP hit spec output_path: {error}"
    if output.exists():
        return f"RIP hit sidecar already exists (runner uses create-new): {output}"
    if not output.parent.is_dir():
        return f"RIP hit sidecar parent directory does not exist: {output.parent}"
    reserved = {
        (out_dir / name).resolve()
        for name in (
            "summary.json", "console.txt", "stdout.txt", "stderr.txt", "working.raw",
            "esp.raw", "seed.nv", "nvram.out", "com1.bin", "com1-live.txt", "boot.json",
            "stop-snapshot.json",
        )
    }
    spec_resolved = spec_path.resolve()
    if spec_resolved in reserved:
        return "RIP hit spec must not alias a wrapper run artifact"
    for artifact in reserved:
        try:
            if artifact.exists() and (
                (spec_path.exists() and os.path.samefile(spec_path, artifact))
                or (output.exists() and os.path.samefile(output, artifact))
            ):
                return "RIP hit spec or sidecar must not hardlink to a wrapper run artifact"
        except OSError:
            return "cannot verify RIP hit spec filesystem identity"
    if output in reserved:
        return f"RIP hit sidecar must not overwrite a wrapper run artifact: {output}"
    return None


def terminate_and_reap(process: subprocess.Popen, grace_s: int) -> bool:
    """Stop and reap a live child; return whether a KILL was required."""
    if process.poll() is not None:
        process.wait()
        return False
    try:
        process.terminate()
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=grace_s)
        return False
    except subprocess.TimeoutExpired:
        try:
            process.kill()
        except ProcessLookupError:
            pass
        process.wait()
        return True


def elf_map_capture_status(
    mode: str, lines: list[str], rip_hit_basename: str | None = None
) -> str | None:
    if mode not in ("geekbench-map", "geekbench-rip-hit", SECTION_WINDOW_MODE):
        return None
    for line in lines:
        match = (
            rip_hit_elf_map_match(line, rip_hit_basename)
            if mode == "geekbench-rip-hit"
            else ELF_MAP_LINE.fullmatch(line)
        )
        if match and int(match.group(2), 16) > int(match.group(1), 16):
            if int(match.group(3), 16) & ADDR_NO_RANDOMIZE:
                return "captured"
            return "addr-no-randomize-not-set"
    return "not-captured"


def map_lines_for_validation(mode: str, console: str, live_com1: Path) -> list[str]:
    """PC snapshot stops before the runner's final report preserves console text."""
    source = console
    if mode == PC_SNAPSHOT_MODE:
        try:
            source = live_com1.read_text(errors="replace")
        except OSError:
            source = ""
    return [line for line in source.splitlines() if line.startswith("ELF_MAP ")]


def pc_snapshot_elf_map_status(lines: list[str], expected_sha256: str) -> tuple[str, dict | None]:
    """Validate the same-PID, no-ASLR, executable offset-zero Geekbench mapping."""
    if not re.fullmatch(r"[0-9a-fA-F]{64}", expected_sha256):
        return "invalid-expected-hash", None
    for line in lines:
        match = PC_SNAPSHOT_ELF_MAP_LINE.fullmatch(line)
        if not match:
            continue
        pid, start, end, personality, elf_sha = match.groups()
        mapping = {
            "pid": int(pid), "start": int(start, 16), "end": int(end, 16),
            "personality": int(personality, 16), "elf_sha256": elf_sha.lower(),
        }
        if mapping["pid"] <= 0 or mapping["end"] <= mapping["start"]:
            return "invalid-map-range", mapping
        if not mapping["personality"] & ADDR_NO_RANDOMIZE:
            return "addr-no-randomize-not-set", mapping
        if mapping["elf_sha256"] != expected_sha256.lower():
            return "elf-hash-mismatch", mapping
        return "captured", mapping
    return "not-captured", None


def pc_snapshot_sidecar_status(
    out_dir: Path, expected_runner_sha256: str | None = None, expected_source_sha256: str | None = None,
) -> tuple[str, dict | None]:
    """Require the sampler's sealed sample/map/pre/ready artifacts before use."""
    observation_path = out_dir / "section-observation.txt"
    bounds_path = out_dir / "background-pc-bounds.json"
    try:
        observation = observation_path.read_text(errors="strict")
        bounds = json.loads(bounds_path.read_text())
    except FileNotFoundError:
        return "sidecar-missing", None
    except (OSError, UnicodeError, json.JSONDecodeError):
        return "sidecar-invalid", None
    stop_lines = [line.strip() for line in observation.splitlines() if line.strip().startswith("stop_reason=")]
    pending_seal = (
        re.fullmatch(r"stop_reason=snapshot_pending_seal stop_time=[0-9]+(?:\.[0-9]+)?", stop_lines[0])
        if stop_lines else None
    )
    if len(stop_lines) != 2 or pending_seal is None or stop_lines[1] != "stop_reason=snapshot_ready":
        return "snapshot-not-ready", bounds if isinstance(bounds, dict) else None
    if not isinstance(bounds, dict):
        return "sidecar-invalid", None
    required = ("pid", "runner_sha256", "source_sha256", "start_mono_ns", "end_mono_ns",
                "sample_sha256", "map_sha256", "ready_sha256", "pre_sha256")
    if any(key not in bounds for key in required):
        return "sidecar-invalid", bounds
    if (not isinstance(bounds["pid"], int) or bounds["pid"] <= 0
            or any(not isinstance(bounds[key], int) or bounds[key] <= 0
                   for key in ("start_mono_ns", "end_mono_ns"))
            or bounds["end_mono_ns"] <= bounds["start_mono_ns"]
            or not 3_500_000_000 <= bounds["end_mono_ns"] - bounds["start_mono_ns"] <= 8_000_000_000
            or any(not isinstance(bounds[key], str) or not re.fullmatch(r"[0-9a-f]{64}", bounds[key])
                   for key in ("runner_sha256", "source_sha256", "sample_sha256", "map_sha256",
                               "ready_sha256", "pre_sha256"))):
        return "sidecar-invalid", bounds
    if expected_runner_sha256 is not None and bounds["runner_sha256"] != expected_runner_sha256:
        return "sidecar-provenance-mismatch", bounds
    if expected_source_sha256 is not None and bounds["source_sha256"] != expected_source_sha256:
        return "sidecar-provenance-mismatch", bounds
    artifacts = {
        "sample_sha256": out_dir / "background-pc-sample.txt",
        "map_sha256": out_dir / "background-pc.map",
        "ready_sha256": out_dir / "background-pc.ready",
        "pre_sha256": out_dir / "background-pc.pre",
    }
    for key, path in artifacts.items():
        try:
            if path.stat().st_size == 0:
                return "sidecar-invalid", bounds
            if sha256_file(path) != bounds[key]:
                return "sidecar-hash-mismatch", bounds
        except OSError:
            return "sidecar-missing", bounds
    return "captured", bounds


def section_window_bias_status(lines: list[str]) -> str:
    status, mapping = section_window_elf_map_status(lines, "geekbench_x86_64", None)
    return mapping.get("bias_status", status) if mapping is not None else status


def section_window_elf_map_status(
    lines: list[str], expected_basename: str, expected_sha256: str | None
) -> tuple[str, dict | None]:
    records = [line for line in lines if line.startswith("ELF_MAP ")]
    if len(set(records)) > 1:
        return "conflicting-map-records", None
    if not records:
        return "not-captured", None
    match = SECTION_WINDOW_ELF_MAP_LINE.fullmatch(records[0])
    if match is None:
        return "invalid-map-record", None
    pid, start, end, personality, basename, observed_sha256 = match.groups()
    mapping = {
        "pid": int(pid), "start": int(start, 16), "end": int(end, 16),
        "personality": int(personality, 16), "basename": basename,
        "path": f"/opt/geekbench/{basename}",
        "sha256": observed_sha256.lower() if observed_sha256 else None,
    }
    if mapping["pid"] == 0:
        return "invalid-pid", mapping
    if basename != expected_basename:
        return "path-mismatch", mapping
    if mapping["end"] <= mapping["start"]:
        return "invalid-map-range", mapping
    if not mapping["personality"] & ADDR_NO_RANDOMIZE:
        mapping["bias_status"] = "addr-no-randomize-not-set"
        return "addr-no-randomize-not-set", mapping
    mapping["bias_status"] = (
        "verified" if mapping["start"] == SECTION_WINDOW_LOAD_BIAS else "bias-mismatch"
    )
    if mapping["bias_status"] != "verified":
        return "bias-mismatch", mapping
    if expected_sha256 is None:
        return (
            ("legacy-unverified", mapping)
            if expected_basename == "geekbench_x86_64"
            else ("sha256-missing", mapping)
        )
    if observed_sha256 is None:
        return "sha256-missing", mapping
    if observed_sha256.lower() != expected_sha256.lower():
        return "sha256-mismatch", mapping
    return "captured", mapping


def section_window_diagnostic_complete(
    exit_code: int,
    exit_kind: str | None,
    console: str,
    observer_result: dict,
    reader_error: str | None,
    bias_status: str,
    elf_map_status: str,
) -> bool:
    odbench_status = section_window_end_status(console)
    benchmark_status = section_window_benchmark_exit_status(console)
    return (
        exit_code == 0
        and exit_kind == "shutdown"
        and observer_result.get("capture_status") == "captured"
        and observer_result.get("sections_complete") is True
        and section_window_console_complete(console)
        and odbench_status == benchmark_status
        and odbench_status is not None
        and reader_error is None
        and bias_status == "verified"
        and elf_map_status in ("captured", "legacy-unverified")
    )


SECTION_WINDOW_END_LINE = re.compile(
    r"ODBENCH-END mode=geekbench-section-window seconds=\d+ status=(\d+)"
)
SECTION_BENCH_EXIT_LINE = re.compile(r"SECTION_BENCH_EXIT status=(\d+)")


def section_window_end_status(console: str) -> int | None:
    statuses = SECTION_WINDOW_END_LINE.findall(console)
    return int(statuses[-1]) if len(statuses) == 1 else None


def section_window_benchmark_exit_status(console: str) -> int | None:
    statuses = SECTION_BENCH_EXIT_LINE.findall(console)
    return int(statuses[-1]) if len(statuses) == 1 else None


def section_window_console_complete(console: str) -> bool:
    observer = SectionWindowObserver()
    timestamp = 1
    for raw_line in console.splitlines(keepends=True):
        observer.feed(raw_line.encode("utf-8", "replace"), timestamp)
        timestamp += 1
    return observer.result().get("sections_complete") is True


def rip_hit_bias_status(args: argparse.Namespace, lines: list[str]) -> str | None:
    if args.mode != "geekbench-rip-hit":
        return None
    try:
        expected_bias = int(json.loads(args.rip_hit_spec.read_text())["load_bias"])
    except (OSError, ValueError, KeyError, TypeError) as error:
        return f"invalid-spec:{error}"
    basename = getattr(args, "rip_hit_elf_basename", None)
    for line in lines:
        match = rip_hit_elf_map_match(line, basename)
        if match and int(match.group(2), 16) > int(match.group(1), 16):
            if not int(match.group(3), 16) & ADDR_NO_RANDOMIZE:
                return "addr-no-randomize-not-set"
            return "verified" if int(match.group(1), 16) == expected_bias else "bias-mismatch"
    return "not-captured"


def rip_hit_elf_map_match(line: str, basename: str | None) -> re.Match | None:
    if basename not in ("geekbench_x86_64", "geekbench_avx2"):
        return None
    path = re.escape(f"/opt/geekbench/{basename}")
    return re.fullmatch(
        rf"ELF_MAP status=captured pid=[1-9]\d* start=([0-9a-fA-F]+) end=([0-9a-fA-F]+) "
        rf"perms=r-xp offset=00000000 personality=([0-9a-fA-F]{{8}}) "
        rf"launch=setarch-addr-no-randomize path={path}",
        line,
    )


def expected_geekbench_elf_sha256(artifacts_dir: Path) -> str:
    manifest = json.loads((artifacts_dir / "manifest.json").read_text())
    digest = manifest["geekbench"]["x86_64_sha256"]
    if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", digest):
        raise ValueError("manifest has no valid geekbench.x86_64_sha256")
    return digest.lower()


def pc_snapshot_host_preflight() -> str | None:
    """Refuse before boot if the privileged macOS sample path cannot succeed."""
    if sys.platform != "darwin":
        return "--mode geekbench-pc-snapshot requires macOS"
    if not SAMPLE_TOOL.is_file():
        return "--mode geekbench-pc-snapshot requires /usr/bin/sample"
    if os.environ.get("OD_SAMPLE_VIA_SUDO_NICE") != "1":
        return "--mode geekbench-pc-snapshot requires OD_SAMPLE_VIA_SUDO_NICE=1"
    if shutil.which("sudo") is None:
        return "--mode geekbench-pc-snapshot requires sudo for /usr/bin/sample"
    return None


def run_native(command: list[str], out_dir: Path, host_timeout_s: int | None) -> tuple[int, bool, bool]:
    """Run one native child, TERM at the optional cap, then KILL after a finite grace period."""
    timed_out = False
    forced_kill = False
    deadline = None if host_timeout_s is None else time.monotonic() + host_timeout_s
    with (out_dir / "stdout.txt").open("wb") as stdout, (out_dir / "stderr.txt").open("wb") as stderr:
        process = subprocess.Popen(command, stdout=stdout, stderr=stderr)
        try:
            remaining = None if deadline is None else max(0.0, deadline - time.monotonic())
            exit_code = process.wait(timeout=remaining)
        except subprocess.TimeoutExpired:
            timed_out = True
            forced_kill = terminate_and_reap(process, HOST_TIMEOUT_GRACE_S)
            exit_code = process.wait()
        finally:
            if process.poll() is None:
                terminate_and_reap(process, HOST_TIMEOUT_GRACE_S)
    return exit_code, timed_out, forced_kill


def run_native_section_window(
    command: list[str],
    out_dir: Path,
    live_com1: Path,
    env: dict[str, str] | None = None,
    sample_sections: list[str] | None = None,
    sample_seconds: int = SECTION_WINDOW_SAMPLE_DEFAULT_SECONDS,
) -> tuple[int, SectionWindowObserver, str | None]:
    """Wait for natural guest shutdown while continuously tailing complete COM1 lines."""
    sampler = SectionWindowHostSampler(out_dir, sample_sections, sample_seconds) if sample_sections else None
    observer = SectionWindowObserver(sampler.on_multicore_section if sampler is not None else None)
    reader_error: list[str] = []
    stop_reader = threading.Event()

    def read_com1() -> None:
        while True:
            try:
                source = live_com1.open("rb")
                break
            except FileNotFoundError:
                if stop_reader.wait(SECTION_WINDOW_READER_POLL_NS / 1_000_000_000):
                    return
            except OSError as error:
                reader_error.append(str(error))
                return
        with source:
            while True:
                try:
                    chunk = source.read()
                except OSError as error:
                    reader_error.append(str(error))
                    return
                if chunk:
                    observer.feed(chunk, time.monotonic_ns())
                elif stop_reader.is_set():
                    return
                else:
                    stop_reader.wait(SECTION_WINDOW_READER_POLL_NS / 1_000_000_000)

    with (out_dir / "stdout.txt").open("wb") as stdout, (out_dir / "stderr.txt").open("wb") as stderr:
        process = subprocess.Popen(command, stdout=stdout, stderr=stderr, env=env)
        if sampler is not None:
            sampler.runner_pid = process.pid
        reader = threading.Thread(target=read_com1, name="com1-section-window", daemon=True)
        reader.start()
        try:
            exit_code = process.wait()
        finally:
            stop_reader.set()
            reader.join(timeout=1.0)
            if reader.is_alive():
                reader_error.append("COM1 reader did not stop after runner exit")
    if sampler is not None:
        observer.host_samples = sampler.finish()
    return exit_code, observer, reader_error[0] if reader_error else None


def firmware_runner_command(
    args: argparse.Namespace,
    out_dir: Path,
    disk: Path,
    seed: Path,
    com1: Path,
    budget: int,
    host_timeout_s: int | None,
) -> list[str]:
    command = [
        str(args.runner), "boot-firmware",
        "--image", str(FIRMWARE),
        "--disk", str(disk),
        *(["--disk-write-cache", str(disk)] if not args.no_write_cache else []),
        "--nvme-pci",
        "--nvram-in", str(seed), "--nvram-out", str(out_dir / "nvram.out"),
        "--com1-out", str(com1),
        *(["--com1-live", str(out_dir / "com1-live.txt")] if args.com1_live or args.mode in ("geekbench-rip-hit", SECTION_WINDOW_MODE, PC_SNAPSHOT_MODE) else []),
        "--budget", str(budget), "--ram-mib", str(args.ram_mib),
        "--cpu-loop", "unified", "--guest", "windows", "--msr-unknown", "gp",
        *(
            ["--rip-hit-spec", str(args.rip_hit_spec)]
            if args.mode == "geekbench-rip-hit" and getattr(args, "rip_hit_spec", None) is not None
            else []
        ),
        *(["--page-fault-signature", args.page_fault_signature]
          if args.page_fault_signature is not None else []),
        *(["--turbo-stats"] if args.turbo_stats else []),
        *(["--turbo-profile"] if args.turbo_profile else []),
        *(["--stop-snapshot", str(out_dir / "stop-snapshot.json")] if args.stop_snapshot else []),
        *(["--stop-on-sigterm"] if host_timeout_s is not None else []),
    ]
    if args.vcpus > 1:
        command += ["--parallel", "--vcpus", str(args.vcpus)]
    return command


def run_firmware(args: argparse.Namespace, out_dir: Path, working: Path, budget: int, timeout_s: int,
                 host_timeout_s: int | None) -> tuple[int, str, str | None, str | None, dict, bool, bool]:
    """Boot through the UEFI firmware (unified loop, Turbo). Returns exit, console, stop kind, detail, report."""
    artifacts = args.artifacts_dir
    uuid = (artifacts / "rootfs.uuid").read_text().strip()
    guest_mode = SECTION_WINDOW_GUEST_MODE if args.mode == SECTION_WINDOW_MODE else args.mode
    guest_bias = (
        SECTION_WINDOW_LOAD_BIAS
        if args.mode == SECTION_WINDOW_MODE
        else getattr(args, "rip_hit_load_bias", None)
    )
    rip_bias_arg = rip_hit_guest_bias_arg(guest_mode, guest_bias)
    if rip_bias_arg:
        rip_bias_arg += " "
    rip_elf_args = rip_hit_guest_elf_args(
        guest_mode,
        getattr(args, "rip_hit_elf_basename", None),
        getattr(args, "rip_hit_elf_sha256", None),
    )
    section_elf_args = section_window_guest_elf_args(
        guest_mode,
        getattr(args, "section_window_elf", None),
        getattr(args, "section_window_elf_sha256", None),
    )
    if rip_elf_args:
        rip_elf_args += " "
    if section_elf_args:
        section_elf_args += " "
    cmdline = (
        "console=ttyS0,115200 earlycon=uart8250,io,0x3f8 8250.nr_uarts=1 "
        f"initrd=\\EFI\\BOOT\\INITRD.IMG root=UUID={uuid} rw rootwait init=/bench/run.sh "
        f"od.nonce=bench-{guest_mode} {rip_bias_arg}{rip_elf_args}{section_elf_args}nokaslr"
    )
    sys.path.insert(0, str(ROOT / "tests" / "system"))
    import firmware_linux_uefi_efivars_acpi as efi

    option = efi.esp_smoke.load_option(
        efi.esp_smoke.hard_drive_node(working) + efi.esp_smoke.file_node("BOOTX64.EFI"),
        (cmdline + "\0").encode("utf-16le"),
    )
    seed = out_dir / "seed.nv"
    seed.write_bytes(efi.snapshot([
        ("Boot0001", efi.esp_smoke.GLOBAL, option),
        ("BootOrder", efi.esp_smoke.GLOBAL, struct.pack("<H", 1)),
        ("ODBootCount", efi.OD_VENDOR, struct.pack("<I", efi.ODBOOTCOUNT)),
    ]))
    com1 = out_dir / "com1.bin"
    # Debian's kernel probes MSRs the virtual CPU does not model; handle those with #GP.
    command = firmware_runner_command(args, out_dir, working, seed, com1, budget, host_timeout_s)
    print(" ".join(command), flush=True)
    if args.mode == SECTION_WINDOW_MODE:
        exit_code, observer, reader_error = run_native_section_window(
            command, out_dir, out_dir / "com1-live.txt",
            {**os.environ, "OD_WINDOWS_2P_QUANTUM": "65536"},
            getattr(args, "sample_multicore_section", None),
            getattr(args, "sample_seconds", SECTION_WINDOW_SAMPLE_DEFAULT_SECONDS),
        )
        args.section_window_observer = observer
        args.section_window_reader_error = reader_error
        host_timed_out = False
        forced_kill = False
    else:
        exit_code, host_timed_out, forced_kill = run_native(command, out_dir, host_timeout_s)
    report = {}
    stdout_text = (out_dir / "stdout.txt").read_text(errors="replace")
    for line in reversed(stdout_text.splitlines()):
        if line.strip().startswith("{"):
            try:
                report = json.loads(line)
                break
            except json.JSONDecodeError:
                continue
    console = com1.read_bytes().decode("utf-8", "replace") if com1.exists() else ""
    reason = report.get("stop_reason")
    exit_kind = "shutdown" if reason == "Shutdown" else (str(reason).lower() if reason else None)
    if host_timed_out:
        exit_kind = "host-timeout"
        reason = f"host timeout after {host_timeout_s}s; " + (
            "runner killed after TERM grace" if forced_kill else "runner stopped after TERM"
        )
    return exit_code, console, exit_kind, (str(reason) if reason else None), report, host_timed_out, forced_kill


def run_linux_direct(args: argparse.Namespace, out_dir: Path, working: Path, budget: int, timeout_s: int) -> tuple[int, str, str | None, str | None, dict]:
    """Boot the kernel directly in the runner's CPL0 set (a diagnostic, unaccelerated path)."""
    report_path = out_dir / "boot.json"
    command = [
        str(args.runner), "linux-direct",
        "--vmlinuz", str(args.artifacts_dir / "vmlinuz"),
        "--initramfs", str(args.artifacts_dir / "initrd.img"),
        "--acpi-blob", str(acpi_blob(args.vcpus)),
        "--expected-vmlinuz-sha256", sha256_file(args.artifacts_dir / "vmlinuz"),
        "--expected-initramfs-sha256", sha256_file(args.artifacts_dir / "initrd.img"),
        "--expected-acpi-manifest-hash", ACPI_MANIFEST_HASH,
        "--ram-mib", str(args.ram_mib), "--nonce", f"bench-{args.mode}",
        "--out", str(report_path),
        "--rootfs-raw", str(working),
        *(["--rootfs-write-cache"] if not args.no_write_cache else []),
        *(["--turbo"] if not args.no_turbo else []),
        *(["--turbo-stats"] if args.turbo_stats else []),
        "--run", "--budget", str(budget),
        "--set-cpl0", "--cpuid-profile", args.cpuid_profile, "--user-mode",
        "--vcpus", str(args.vcpus), "--parallel",
        "--quantum", str(args.quantum), "--timeout-s", str(timeout_s),
    ]
    print(" ".join(command), flush=True)
    with (out_dir / "stdout.txt").open("wb") as stdout, (out_dir / "stderr.txt").open("wb") as stderr:
        result = subprocess.run(command, stdout=stdout, stderr=stderr)
    report = {}
    if report_path.exists():
        try:
            report = json.loads(report_path.read_text())
        except json.JSONDecodeError:
            report = {}
    stop = report.get("stop") or {}
    exit_kind = stop_kind(stop.get("exit_kind"), stop.get("machine_stop_reason"))
    return (
        result.returncode,
        stop.get("com1_text") or "",
        exit_kind,
        stop.get("exit_detail"),
        report,
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--vcpus", type=int, choices=(1, 2, 4), default=1)
    parser.add_argument("--mode", choices=MODES, default="disk")
    parser.add_argument("--path", choices=("firmware", "linux-direct"), default="firmware")
    parser.add_argument("--runner", type=Path, default=ROOT / "target" / "release" / "od-runner")
    parser.add_argument(
        "--artifacts-dir",
        type=Path,
        default=ARTIFACTS,
        help="Debian image artifacts directory (use a separate build directory for diagnostic modes)",
    )
    parser.add_argument("--out-dir", type=Path, default=None)
    parser.add_argument(
        "--rip-hit-spec",
        type=Path,
        default=None,
        help="geekbench-rip-hit only: exact ELF/RIP candidate JSON passed to the firmware runner",
    )
    parser.add_argument(
        "--section-window-elf",
        choices=("geekbench_x86_64", "geekbench_avx2"),
        default=None,
        help=f"{SECTION_WINDOW_MODE} only: expected ELF selected by the ordinary Geekbench launcher (default: geekbench_x86_64)",
    )
    parser.add_argument("--ram-mib", type=int, default=4096)
    parser.add_argument("--budget", type=int, default=None, help=f"default: {DEFAULT_BUDGET}")
    # Measured on the Debian image: 65536 is 1.4-1.7x faster than 1024 (1/2/4 vCPU).
    parser.add_argument("--quantum", type=int, default=65_536)
    parser.add_argument("--timeout-s", type=int, default=None,
                        help=f"default: {DEFAULT_TIMEOUT_S} (linux-direct only)")
    parser.add_argument(
        "--host-timeout-s",
        type=int,
        default=None,
        help="firmware unified loop only: wall-clock cap from native runner start; TERM, then KILL after 30 s",
    )
    parser.add_argument(
        "--cpuid-profile",
        choices=("stage4a-apic-sse2", "od-v2", "stage4a-apic", "stage4a"),
        default="stage4a-apic-sse2",
        help="linux-direct only: the CPUID profile of the guest",
    )
    parser.add_argument(
        "--no-write-cache",
        action="store_true",
        help="attach the rootfs without the NVMe write cache (durable writes, slower; "
             "the cache is on by default on both bench paths, as on the Windows runs)",
    )
    parser.add_argument(
        "--turbo-stats",
        action="store_true",
        help="print the Turbo statistics of every vCPU to stderr (off by default: "
             "statistics overhead must not skew measured runs)",
    )
    parser.add_argument(
        "--turbo-profile",
        action="store_true",
        help="firmware path: also collect the Turbo slow-exits profile (per-instruction "
             "reasons and host-time shares) into the run's stderr.txt",
    )
    parser.add_argument(
        "--page-fault-signature",
        help="firmware diagnostic: capture the first matching CPL3 #PF (hex instruction bytes)",
    )
    parser.add_argument(
        "--stop-snapshot",
        action="store_true",
        help="firmware diagnostic: write a read-only machine snapshot at terminal stops except clean shutdown",
    )
    parser.add_argument(
        "--sample-multicore-section",
        action="append",
        choices=SECTION_WINDOW_SAMPLE_CHOICES,
        default=[],
        help="section-window diagnostic only: attach a host stack sample at this Multi-Core section (repeatable)",
    )
    parser.add_argument(
        "--sample-seconds",
        type=int,
        default=None,
        help=f"section-window host sample duration in seconds (1–{SECTION_WINDOW_SAMPLE_MAX_SECONDS}; default 3)",
    )
    parser.add_argument(
        "--com1-live",
        action="store_true",
        help="firmware path: stream COM1 into com1-live.txt while the guest runs (watch progress)",
    )
    parser.add_argument(
        "--no-turbo",
        action="store_true",
        help="linux-direct only: run the general interpreter step only (the reference, much slower)",
    )
    args = parser.parse_args(argv)
    if args.mode != SECTION_WINDOW_MODE and args.section_window_elf is not None:
        parser.error(f"--section-window-elf requires --mode {SECTION_WINDOW_MODE}")
    if args.mode != SECTION_WINDOW_MODE and (args.sample_multicore_section or args.sample_seconds is not None):
        parser.error("--sample-multicore-section and --sample-seconds require --mode " + SECTION_WINDOW_MODE)
    if args.mode == SECTION_WINDOW_MODE:
        args.section_window_elf = args.section_window_elf or "geekbench_x86_64"
        try:
            args.section_window_elf_sha256, args.section_window_elf_sha256_status = (
                section_window_expected_elf(args.artifacts_dir, args.section_window_elf)
            )
        except (OSError, ValueError, TypeError, json.JSONDecodeError) as error:
            parser.error(f"--mode {SECTION_WINDOW_MODE} cannot validate the expected Geekbench ELF: {error}")
        if args.path != "firmware":
            parser.error(f"--mode {SECTION_WINDOW_MODE} requires --path firmware")
        if args.vcpus != 4:
            parser.error(f"--mode {SECTION_WINDOW_MODE} requires --vcpus 4")
        if args.quantum != 65_536:
            parser.error(f"--mode {SECTION_WINDOW_MODE} requires --quantum 65536")
        if args.budget is not None and args.budget != DEFAULT_BUDGET[SECTION_WINDOW_MODE]:
            parser.error(f"--mode {SECTION_WINDOW_MODE} requires --budget {DEFAULT_BUDGET[SECTION_WINDOW_MODE]}")
        if args.host_timeout_s is not None:
            parser.error(f"--mode {SECTION_WINDOW_MODE} is guest-budget bounded and does not support --host-timeout-s")
        if args.rip_hit_spec is not None:
            parser.error(f"--rip-hit-spec is not used by --mode {SECTION_WINDOW_MODE}")
        if len(set(args.sample_multicore_section)) != len(args.sample_multicore_section):
            parser.error("--sample-multicore-section values must be unique")
        if args.sample_multicore_section:
            if args.sample_seconds is None:
                args.sample_seconds = SECTION_WINDOW_SAMPLE_DEFAULT_SECONDS
            if not 1 <= args.sample_seconds <= SECTION_WINDOW_SAMPLE_MAX_SECONDS:
                parser.error(
                    f"--sample-seconds must be between 1 and {SECTION_WINDOW_SAMPLE_MAX_SECONDS}"
                )
            if sys.platform != "darwin" or not SAMPLE_TOOL.is_file():
                parser.error("host section sampling requires macOS /usr/bin/sample")
        elif args.sample_seconds is not None:
            parser.error("--sample-seconds requires at least one --sample-multicore-section")
        if args.turbo_stats or args.turbo_profile or args.page_fault_signature or args.no_write_cache:
            parser.error(
                f"--mode {SECTION_WINDOW_MODE} allows only --stop-snapshot as an optional diagnostic; "
                "other diagnostics and --no-write-cache are not allowed"
            )
    if args.mode == PC_SNAPSHOT_MODE:
        if args.path != "firmware":
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires --path firmware")
        if args.vcpus != 1:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires --vcpus 1")
        if args.quantum != 65_536:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires --quantum 65536")
        if args.budget is not None and args.budget != PC_SNAPSHOT_BUDGET:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires --budget {PC_SNAPSHOT_BUDGET}")
        if args.host_timeout_s is not None:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} does not support --host-timeout-s")
        if args.runner.resolve() != (ROOT / "tools" / "bench" / PC_SNAPSHOT_RUNNER_NAME).resolve():
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires --runner tools/bench/{PC_SNAPSHOT_RUNNER_NAME}")
        native_runner = os.environ.get("OD_SECTION_RUNNER")
        source_manifest = os.environ.get("OD_PC_SNAPSHOT_SOURCE_MANIFEST")
        if not native_runner or not Path(native_runner).is_file() or not os.access(native_runner, os.X_OK):
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires executable OD_SECTION_RUNNER")
        if not source_manifest or not Path(source_manifest).is_file():
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires existing OD_PC_SNAPSHOT_SOURCE_MANIFEST")
        args.pc_snapshot_native_runner = Path(native_runner).resolve()
        args.pc_snapshot_source_manifest = Path(source_manifest).resolve()
        try:
            args.pc_snapshot_native_runner_sha256 = sha256_file(args.pc_snapshot_native_runner)
            args.pc_snapshot_source_manifest_sha256 = sha256_file(args.pc_snapshot_source_manifest)
        except OSError as error:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} could not hash sampler inputs: {error}")
        if not args.turbo_profile:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires --turbo-profile for the existing PC snapshot helper")
        preflight_error = pc_snapshot_host_preflight()
        if preflight_error is not None:
            parser.error(preflight_error)
        if args.turbo_stats or args.stop_snapshot or args.page_fault_signature or args.no_write_cache:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} allows only the required --turbo-profile diagnostic")
        try:
            args.pc_snapshot_elf_sha256 = expected_geekbench_elf_sha256(args.artifacts_dir)
        except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
            parser.error(f"--mode {PC_SNAPSHOT_MODE} requires a valid Geekbench ELF hash in manifest.json: {error}")
    if args.mode == "geekbench-map" and args.path != "firmware":
        parser.error("--mode geekbench-map requires --path firmware")
    if args.mode == "geekbench-map" and args.vcpus != 4:
        parser.error("--mode geekbench-map requires --vcpus 4")
    if args.mode == "geekbench-map" and args.host_timeout_s is not None:
        parser.error(
            "--mode geekbench-map is bounded by its guest instruction budget "
            "and does not support --host-timeout-s"
        )
    if args.mode == "geekbench-rip-hit":
        if args.path != "firmware":
            parser.error("--mode geekbench-rip-hit requires --path firmware")
        if args.vcpus != 4:
            parser.error("--mode geekbench-rip-hit requires --vcpus 4")
        if args.rip_hit_spec is None or not args.rip_hit_spec.is_file():
            parser.error("--mode geekbench-rip-hit requires an existing --rip-hit-spec JSON")
        try:
            args.rip_hit_load_bias = rip_hit_load_bias(args.rip_hit_spec)
            args.rip_hit_elf_basename, args.rip_hit_elf_sha256 = expected_rip_hit_elf(
                args.artifacts_dir, args.rip_hit_spec
            )
        except (OSError, ValueError, KeyError, TypeError) as error:
            parser.error(f"--rip-hit-spec or Geekbench ELF manifest is invalid: {error}")
        if args.host_timeout_s is not None:
            parser.error(
                "--mode geekbench-rip-hit is bounded by its guest budget and marker; "
                "it does not support --host-timeout-s"
            )
    elif args.rip_hit_spec is not None:
        parser.error("--rip-hit-spec is only valid with --mode geekbench-rip-hit")
    if args.page_fault_signature is not None:
        signature = args.page_fault_signature
        if args.path != "firmware":
            parser.error("--page-fault-signature requires --path firmware")
        if args.vcpus < 2:
            parser.error("--page-fault-signature requires --vcpus 2 or 4")
        if (
            not signature
            or len(signature) > 30
            or len(signature) % 2 != 0
            or any(char not in "0123456789abcdefABCDEF" for char in signature)
        ):
            parser.error("--page-fault-signature must contain 1 to 15 bytes of hex")
    if args.stop_snapshot and args.path != "firmware":
        parser.error("--stop-snapshot requires --path firmware")
    if args.host_timeout_s is not None:
        if args.host_timeout_s <= 0:
            parser.error("--host-timeout-s must be a positive number of seconds")
        if args.path != "firmware":
            parser.error("--host-timeout-s requires --path firmware")
        if args.vcpus < 2:
            parser.error("--host-timeout-s requires firmware --vcpus 2 or 4 for native --stop-on-sigterm")
    budget = args.budget if args.budget is not None else DEFAULT_BUDGET[args.mode]
    timeout_s = args.timeout_s if args.timeout_s is not None else DEFAULT_TIMEOUT_S[args.mode]

    artifacts = args.artifacts_dir
    kernel, initrd = artifacts / "vmlinuz", artifacts / "initrd.img"
    disk = artifacts / ("firmware-disk.raw" if args.path == "firmware" else "rootfs.raw")
    required = [kernel, initrd, disk, args.runner]
    if args.path == "firmware":
        required += [FIRMWARE, artifacts / "rootfs.uuid", artifacts / "firmware-disk-layout.json"]
    for path in required:
        if not path.is_file():
            print(f"missing {path}: build the image and the runner first", file=sys.stderr)
            return 2

    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    out_dir = args.out_dir or ROOT / "work" / "debian-bench" / "runs" / f"{stamp}-{args.path}-{args.mode}-{args.vcpus}vcpu"
    out_dir.mkdir(parents=True, exist_ok=True)
    if args.mode == SECTION_WINDOW_MODE:
        stale_names = (
            "com1-live.txt", "section-window.json", "stdout.txt", "stderr.txt", "console.txt", "summary.json",
            "stop-snapshot.json", "host-samples.json",
        )
        stale = [out_dir / name for name in stale_names if (out_dir / name).exists()]
        stale.extend(out_dir.glob("host-sample-multicore-*.txt"))
        if stale:
            print(f"section-window output directory contains stale artifacts: {stale[0]}", file=sys.stderr)
            return 2
    if args.mode == PC_SNAPSHOT_MODE:
        stale_names = (
            "com1-live.txt", "background-pc.map", "background-pc.ready", "background-pc.pre",
            "background-pc.detail", "background-pc-sample.txt", "background-pc-bounds.json",
            "background-pc-sample-clock.json", "background-pc-map-clock.json",
            "background-pc-sample-clock.json.partial", "background-pc-map-clock.json.partial",
            "section-observation.txt", "publication-log", "stdout.txt", "stderr.txt", "console.txt",
            "summary.json", "boot.json", "nvram.out", "seed.nv", "com1.bin", "working.raw",
        )
        stale = [out_dir / name for name in stale_names if (out_dir / name).exists()]
        if stale:
            print(f"pc-snapshot output directory contains stale artifacts: {stale[0]}", file=sys.stderr)
            return 2
    if args.mode == "geekbench-rip-hit":
        error = validate_rip_hit_output_path(args.rip_hit_spec, out_dir)
        if error is not None:
            print(error, file=sys.stderr)
            return 2
    working = out_dir / "working.raw"
    working_copy(disk, working)
    report_path = out_dir / "boot.json"
    if report_path.exists():
        report_path.unlink()

    began = time.monotonic()
    host_timed_out = False
    forced_kill = False
    if args.path == "firmware":
        (
            exit_code,
            console,
            exit_kind,
            exit_detail,
            report,
            host_timed_out,
            forced_kill,
        ) = run_firmware(args, out_dir, working, budget, timeout_s, args.host_timeout_s)
    else:
        exit_code, console, exit_kind, exit_detail, report = run_linux_direct(
            args, out_dir, working, budget, timeout_s
        )
    wall = time.monotonic() - began
    (out_dir / "console.txt").write_text(console)
    completion = run_completion_fields(exit_code, exit_kind, console, args.mode, host_timed_out)
    geekbench = [line for line in console.splitlines() if "Geekbench" in line or "score" in line.lower()]
    elf_map_lines = map_lines_for_validation(args.mode, console, out_dir / "com1-live.txt")
    elf_map_status = elf_map_capture_status(
        args.mode, elf_map_lines, getattr(args, "rip_hit_elf_basename", None)
    )
    pc_snapshot_map_status, pc_snapshot_map = (
        pc_snapshot_elf_map_status(elf_map_lines, args.pc_snapshot_elf_sha256)
        if args.mode == PC_SNAPSHOT_MODE else (None, None)
    )
    pc_snapshot_sidecar, pc_snapshot_bounds = (
        pc_snapshot_sidecar_status(
            out_dir, args.pc_snapshot_native_runner_sha256, args.pc_snapshot_source_manifest_sha256
        ) if args.mode == PC_SNAPSHOT_MODE else (None, None)
    )
    pc_snapshot_usable = (
        args.mode == PC_SNAPSHOT_MODE
        and pc_snapshot_map_status == "captured"
        and pc_snapshot_sidecar == "captured"
    )
    guest_completed = result_completed(completion["completed"], args.mode, elf_map_status)
    rip_hit = rip_hit_sidecar(args)
    rip_hit_bias = rip_hit_bias_status(args, elf_map_lines)
    rip_hit_stop_marker = (
        rip_hit_multicore_marker_seen(console) if args.mode == "geekbench-rip-hit" else None
    )
    diagnostic_run_valid = (
        args.mode == "geekbench-rip-hit"
        and guest_completed
        and rip_hit_stop_marker
        and rip_hit is not None
        and rip_hit.get("status") == "written"
        and rip_hit_bias == "verified"
    )
    diagnostic_complete = rip_hit_diagnostic_complete(
        args.mode, guest_completed, rip_hit_stop_marker, rip_hit, rip_hit_bias
    )
    completed = guest_completed
    section_window = None
    if args.mode == SECTION_WINDOW_MODE:
        live_path = out_dir / "com1-live.txt"
        live_bytes = live_path.read_bytes() if live_path.exists() else b""
        observer_result = args.section_window_observer.result()
        elf_map_status, section_elf_mapping = section_window_elf_map_status(
            elf_map_lines, args.section_window_elf, args.section_window_elf_sha256
        )
        section_bias_status = (
            section_elf_mapping.get("bias_status", elf_map_status)
            if section_elf_mapping is not None else elf_map_status
        )
        section_window_elf = {
            "expected_basename": args.section_window_elf,
            "expected_path": f"/opt/geekbench/{args.section_window_elf}",
            "expected_sha256": args.section_window_elf_sha256,
            "expected_sha256_status": args.section_window_elf_sha256_status,
            "observed_basename": section_elf_mapping.get("basename") if section_elf_mapping else None,
            "observed_path": section_elf_mapping.get("path") if section_elf_mapping else None,
            "observed_sha256": section_elf_mapping.get("sha256") if section_elf_mapping else None,
            "verification_status": elf_map_status,
            "pid": section_elf_mapping.get("pid") if section_elf_mapping else None,
            "load_bias_status": section_bias_status,
        }
        section_complete = section_window_diagnostic_complete(
            exit_code,
            exit_kind,
            console,
            observer_result,
            args.section_window_reader_error,
            section_bias_status,
            elf_map_status,
        )
        odbench_status = section_window_end_status(console)
        sample_records = observer_result.get("host_samples", [])
        host_sampling = {
            "requested": bool(args.sample_multicore_section),
            "tool": str(SAMPLE_TOOL) if args.sample_multicore_section else None,
            "selected_multicore_sections": args.sample_multicore_section,
            "sample_seconds": args.sample_seconds,
            "sample_interval_ms": SECTION_WINDOW_SAMPLE_INTERVAL_MS if args.sample_multicore_section else None,
            "artifact_manifest": str(out_dir / "host-samples.json") if args.sample_multicore_section else None,
            "profiles": sample_records,
            "interpretation": "hypothesis-ranking-only; profiling may perturb host timing",
        }
        if args.sample_multicore_section:
            (out_dir / "host-samples.json").write_text(json.dumps(host_sampling, indent=2) + "\n")
        section_window = {
            "mode": SECTION_WINDOW_MODE,
            "capture_status": "captured" if section_complete else "incomplete",
            "diagnostic_only": True,
            "benchmark_completed": False,
            "stop_snapshot_requested": bool(args.stop_snapshot),
            "host_sampling": host_sampling,
            "full_sections_observed": observer_result.get("sections_complete") is True,
            "odbench_end_status": odbench_status,
            "geekbench_process_exit_status": section_window_benchmark_exit_status(console),
            "elf": section_window_elf,
            "markers": observer_result,
            "reader": {
                "clock": "host time.monotonic_ns receipt time",
                "poll_interval_ns": SECTION_WINDOW_READER_POLL_NS,
                "error": args.section_window_reader_error,
            },
            "guest": {
                "elf_map_capture_status": elf_map_status,
                "elf_map_load_bias_status": section_bias_status,
                "runner_stop_exit_kind": exit_kind,
                "runner_exit_code": exit_code,
            },
            "com1_live_path": str(live_path),
            "com1_live_sha256": hashlib.sha256(live_bytes).hexdigest(),
            "budget": budget,
            "vcpus": args.vcpus,
            "quantum": args.quantum,
        }
        (out_dir / "section-window.json").write_text(json.dumps(section_window, indent=2) + "\n")
    fio = [line for line in console.splitlines() if "ODBENCH-FIO" in line or line.count(";") >= 10]
    summary = {
        "path": args.path,
        "mode": args.mode,
        "artifacts_dir": str(artifacts),
        "diagnostic_only": args.mode in ("geekbench-map", "geekbench-rip-hit", SECTION_WINDOW_MODE, PC_SNAPSHOT_MODE),
        "stop_snapshot": {
            "requested": bool(args.stop_snapshot),
            "diagnostic_opt_in": args.mode == SECTION_WINDOW_MODE and bool(args.stop_snapshot),
        },
        "host_sampling": section_window.get("host_sampling") if section_window is not None else {
            "requested": False,
            "tool": None,
            "selected_multicore_sections": [],
            "sample_seconds": None,
            "sample_interval_ms": None,
            "artifact_manifest": None,
            "profiles": [],
            "interpretation": "hypothesis-ranking-only; profiling may perturb host timing",
        },
        "elf_map_capture_status": elf_map_status,
        "elf_map_lines": elf_map_lines,
        "rip_hit_spec": str(args.rip_hit_spec) if args.rip_hit_spec is not None else None,
        "rip_hit_sidecar": rip_hit,
        "rip_hit_load_bias_status": rip_hit_bias,
        "rip_hit_stop_marker_reached": rip_hit_stop_marker,
        "diagnostic_complete": diagnostic_complete,
        "diagnostic_capture_conclusion": (
            "hits-captured" if rip_hit is not None and rip_hit.get("capture_status") == "captured"
            else "candidate-byte-mismatch" if rip_hit is not None and rip_hit.get("capture_status") == "byte_mismatch"
            else "inconclusive-no-candidate-match" if diagnostic_run_valid
            else "incomplete"
        ),
        "vcpus": args.vcpus,
        "runner": {
            "path": str(args.runner),
            "sha256": sha256_file(args.runner),
            "profile": "release" if "release" in args.runner.parts else "debug",
        },
        "host": host_info(),
        "kernel_sha256": sha256_file(kernel),
        "initrd_sha256": sha256_file(initrd),
        "nonce": f"bench-{args.mode}",
        "budget": budget,
        "timeout_s": timeout_s if args.path == "linux-direct" else None,
        "host_timeout": completion["host_timeout"],
        "host_timeout_s": args.host_timeout_s,
        "host_timeout_grace_s": HOST_TIMEOUT_GRACE_S if host_timed_out else None,
        "host_timeout_forced_kill": forced_kill,
        "rootfs_write_cache": not args.no_write_cache,
        "exit": exit_code,
        "completed": completed if args.mode != SECTION_WINDOW_MODE else False,
        "benchmark_completed": args.mode == "geekbench" and completed,
        "stop_exit_kind": completion["stop_exit_kind"],
        "stop_exit_detail": exit_detail,
        "host_wall_seconds": None if args.mode == SECTION_WINDOW_MODE else round(wall, 3),
        "retired": None if args.mode == SECTION_WINDOW_MODE else report.get("retired"),
        "console_sha256": hashlib.sha256(console.encode()).hexdigest(),
        "geekbench_lines": [] if args.mode == SECTION_WINDOW_MODE else geekbench,
        "fio_lines": fio,
    }
    if section_window is not None:
        summary["section_window"] = section_window
        summary["section_window_elf"] = section_window["elf"]
    if args.mode == PC_SNAPSHOT_MODE:
        summary.update({
            "diagnostic_complete": pc_snapshot_usable,
            "diagnostic_capture_conclusion": "snapshot-captured" if pc_snapshot_usable else "incomplete",
            "pc_snapshot_capture_status": "captured" if pc_snapshot_usable else "incomplete",
            "pc_snapshot_usable": pc_snapshot_usable,
            "pc_snapshot_elf_map_status": pc_snapshot_map_status,
            "pc_snapshot_elf_map": pc_snapshot_map,
            "pc_snapshot_expected_elf_sha256": args.pc_snapshot_elf_sha256,
            "pc_snapshot_native_runner": str(args.pc_snapshot_native_runner),
            "pc_snapshot_native_runner_sha256": args.pc_snapshot_native_runner_sha256,
            "pc_snapshot_source_manifest": str(args.pc_snapshot_source_manifest),
            "pc_snapshot_source_manifest_sha256": args.pc_snapshot_source_manifest_sha256,
            "pc_snapshot_sidecar_status": pc_snapshot_sidecar,
            "pc_snapshot_bounds": pc_snapshot_bounds,
            "pc_snapshot_sample_is_performance_data": False,
        })
    if args.page_fault_signature is not None:
        summary["page_fault_signature"] = args.page_fault_signature.lower()
    if args.path == "linux-direct":
        summary["turbo"] = not args.no_turbo
        summary["cpuid_profile"] = args.cpuid_profile
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    if args.mode == SECTION_WINDOW_MODE:
        return 0 if section_window and section_window["capture_status"] == "captured" else 1
    if args.mode == PC_SNAPSHOT_MODE:
        return 0 if pc_snapshot_usable else 1
    return 0 if (diagnostic_complete if args.mode == "geekbench-rip-hit" else completed) else 1


if __name__ == "__main__":
    raise SystemExit(main())

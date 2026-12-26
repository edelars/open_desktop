#!/usr/bin/env python3
"""Signed VMHost Metal/readback smoke for host graphics and guest x86 lab profiles.

Usage:
  python3 tests/system/graphics_lab_smoke.py [--vmhost PATH]
  python3 tests/system/graphics_lab_smoke.py --build
  python3 tests/system/graphics_lab_smoke.py --build --window
  python3 tests/system/graphics_lab_smoke.py --ddi-only --build --window
  python3 tests/system/graphics_lab_smoke.py --ddi-only --vmhost VMHOST --viewer VIEWER --window
  python3 tests/system/graphics_lab_smoke.py --vmhost ORDINARY_VMHOST --expect-unsupported

The runner signs a temporary copy of the selected executable with the project's
existing VMHost entitlements and Hardened Runtime, verifies its ad-hoc identity,
then checks every byte returned by the real graphics-lab CLI. A successful run
requires a real Metal device and completed shared-event fences; backend/device
unavailability is a failure, never a skipped or passing case.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import plistlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_VMHOST = ROOT / "apps" / ".build" / "debug" / "od-vmhost"
ENTITLEMENTS = ROOT / "apps" / "vmhost" / "Configuration" / "vmhost.entitlements"
TIMEOUT = 90
BUILD_TIMEOUT = 600
DDI_TIMEOUT = 180
CASES = (
    (1, 1, "191970"),  # RGB navy; B and R deliberately differ.
    (799, 599, "d83a21"),
    (800, 600, "21a7e4"),
    (800, 600, "191970"),  # Full-size S10B reference A.
)
GRAPHICS_PROFILES = (
    (1, "graphics-a", 1, 0, 3, 3),
    (2, "graphics-b", 2, 6, 7, 7),
    (3, "graphics-x86-a", 1, 0, 3, 3),
    (4, "graphics-x86-b", 2, 6, 7, 7),
    (5, "graphics-x86-a-alt", 1, 0, 3, 3),
    (6, "graphics-x86-b-red", 2, 6, 7, 7),
    (7, "graphics-x86-b-reversed", 2, 6, 7, 7),
)
FENCE_FIELDS = (
    "target_fence",
    "zero_present_fence",
    "clear_fence",
    "present_fence",
    "repeat_present_fence",
    "destroy_fence",
)


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def run(argv: list[str], *, timeout: int = TIMEOUT, env: dict[str, str] | None = None,
        cwd: Path | None = None) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(argv, capture_output=True, text=True, timeout=timeout, env=env, cwd=cwd)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Failure(f"{argv!r}: {error}") from error


def build_vmhost(scratch: Path, *, ddi_only: bool = False) -> tuple[Path, Path]:
    """Build od-host, the opt-in VMHost, and the viewer into isolated scratch directories."""
    cargo_target = scratch / "cargo-target"
    swift_scratch = scratch / "swift"
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(cargo_target)
    cargo_args = ["cargo", "build", "--offline", "-p", "od-host", "--features", "graphics-lab"]
    swift_args = ["swift", "build", "--package-path", str(ROOT / "apps"), "--scratch-path", str(swift_scratch)]
    if ddi_only:
        image_path = env.get("OD_GRAPHICS_LAB_DDI_IMAGE")
        check(image_path is not None and Path(image_path).is_absolute(),
              "DDI builds require absolute OD_GRAPHICS_LAB_DDI_IMAGE in the build environment")
        cargo_args.extend(["--jobs", "1"])
        swift_args.extend(["--jobs", "1", "-Xswiftc", "-num-threads", "-Xswiftc", "1"])
    cargo = run(cargo_args,
                timeout=BUILD_TIMEOUT, env=env, cwd=ROOT)
    check(cargo.returncode == 0, f"cargo build failed: {(cargo.stderr or cargo.stdout).strip()[-2000:]}")
    host_library = cargo_target / "debug" / "libod_host.a"
    check(host_library.is_file(), f"build did not produce {host_library}")

    env["OD_GRAPHICS_LAB_LIBRARY"] = str(host_library)
    swift = run(
        [*swift_args, "--product", "od-vmhost"],
        timeout=BUILD_TIMEOUT, env=env, cwd=ROOT,
    )
    check(swift.returncode == 0, f"Swift build failed: {(swift.stderr or swift.stdout).strip()[-3000:]}")
    binary = swift_scratch / "debug" / "od-vmhost"
    check(binary.is_file(), f"build did not produce {binary}")
    viewer_build = run(
        [*swift_args, "--product", "open-desktop-display-viewer"],
        timeout=BUILD_TIMEOUT, env=env, cwd=ROOT,
    )
    check(viewer_build.returncode == 0,
          f"Swift viewer build failed: {(viewer_build.stderr or viewer_build.stdout).strip()[-3000:]}")
    viewer = swift_scratch / "debug" / "open-desktop-display-viewer"
    check(viewer.is_file(), f"build did not produce {viewer}")
    return binary, viewer


def copy_and_sign(source: Path, destination: Path) -> dict[str, str]:
    check(source.is_file(), f"VMHost binary not found: {source}")
    check(ENTITLEMENTS.is_file(), f"VMHost entitlements not found: {ENTITLEMENTS}")
    shutil.copy2(source, destination)
    sign = run(["/usr/bin/codesign", "--force", "--sign", "-", "--options", "runtime",
                "--entitlements", str(ENTITLEMENTS), str(destination)])
    check(sign.returncode == 0, f"ad-hoc signing failed: {(sign.stderr or sign.stdout).strip()}")
    verify = run(["/usr/bin/codesign", "--verify", "--strict", "--verbose=2", str(destination)])
    check(verify.returncode == 0, f"codesign verification failed: {(verify.stderr or verify.stdout).strip()}")

    details = run(["/usr/bin/codesign", "-dv", "--verbose=4", str(destination)])
    check(details.returncode == 0, f"cannot inspect signature: {(details.stderr or details.stdout).strip()}")
    metadata = {}
    for line in (details.stderr + "\n" + details.stdout).splitlines():
        key, sep, value = line.partition("=")
        if sep:
            metadata[key.strip()] = value.strip()
    check(metadata.get("Identifier"), "codesign did not report a stable executable Identifier")
    check(metadata.get("Signature", "").casefold() == "adhoc", "VMHost copy is not explicitly ad-hoc signed")
    check(metadata.get("TeamIdentifier", "").casefold() == "not set", "ad-hoc copy unexpectedly reports a TeamIdentifier")
    flags_match = re.search(r"\bflags=([^\s]+)", details.stderr + "\n" + details.stdout)
    flags = flags_match.group(1) if flags_match else ""
    check("runtime" in flags.casefold(), "Hardened Runtime is absent from VMHost signature")

    entitlements = run(["/usr/bin/codesign", "-d", "--entitlements", ":-", str(destination)])
    check(entitlements.returncode == 0, f"cannot inspect signed entitlements: {(entitlements.stderr or entitlements.stdout).strip()}")
    raw = entitlements.stdout or entitlements.stderr
    try:
        signed_entitlements = plistlib.loads(raw.encode() if isinstance(raw, str) else raw)
    except Exception as error:
        raise Failure(f"signed entitlements are not a readable plist: {error}") from error
    check(signed_entitlements.get("com.apple.security.cs.allow-jit") is True,
          "signed VMHost lacks com.apple.security.cs.allow-jit")
    return {"identifier": metadata["Identifier"], "signature": metadata["Signature"],
            "team_identifier": metadata["TeamIdentifier"], "flags": flags}


def parse_report(stdout: str, label: str) -> dict:
    lines = stdout.splitlines()
    check(len(lines) == 1, f"{label}: expected exactly one JSON line on stdout, got {len(lines)} lines")
    try:
        report = json.loads(lines[0])
    except json.JSONDecodeError as error:
        raise Failure(f"{label}: stdout is not a JSON report: {lines[0]!r}") from error
    check(isinstance(report, dict), f"{label}: report is not a JSON object")
    return report


def check_report(report: dict, width: int, height: int, color_hex: str, output: Path) -> None:
    expected_keys = {
        "width", "height", "color_hex", "epoch", *FENCE_FIELDS, "device", "event_value",
        "event_completed", "ack_count", "image_hidden", "output_bytes", "output_path",
    }
    check(expected_keys <= report.keys(), f"report missing fields: {sorted(expected_keys - report.keys())}")
    check(type(report["width"]) is int and type(report["height"]) is int
          and report["width"] == width and report["height"] == height,
          f"report dimensions {(report['width'], report['height'])}, expected {(width, height)}")
    check(str(report["color_hex"]).lstrip("#").casefold() == color_hex.casefold(),
          f"report color {report['color_hex']!r}, expected {color_hex}")
    check(isinstance(report["device"], str) and report["device"].strip(), "report has no Metal device name")
    check(report["event_completed"] is True, "report did not confirm successful command-buffer/event completion")
    check(report["image_hidden"] is True, "report did not confirm IMAGE was hidden after ACK")
    check(type(report["ack_count"]) is int and report["ack_count"] == len(FENCE_FIELDS),
          f"ACK count {report['ack_count']}, expected {len(FENCE_FIELDS)}")
    check(type(report["output_bytes"]) is int and report["output_bytes"] == width * height * 4,
          f"reported output size {report['output_bytes']}, expected {width * height * 4}")
    check(Path(report["output_path"]).resolve() == output.resolve(), "report output_path does not identify requested file")

    fences = [report[field] for field in FENCE_FIELDS]
    check(all(type(value) is int for value in fences), f"fence IDs must be integers, not booleans: {fences!r}")
    check(fences == [1, 2, 3, 4, 5, 6], f"expected exact guest fence IDs 1..6, got {fences!r}")
    check(type(report.get("epoch")) is int and report["epoch"] == 1,
          f"expected integer epoch 1, got {report.get('epoch')!r}")
    event_value = report["event_value"]
    check(type(event_value) is int and event_value == report["repeat_present_fence"],
          f"shared event should stop at repeat PRESENT fence {fences[4]}, got {event_value!r}")

    pixel = bytes((int(color_hex[4:6], 16), int(color_hex[2:4], 16), int(color_hex[0:2], 16), 0))
    expected = pixel * (width * height)
    try:
        actual = output.read_bytes()
    except OSError as error:
        raise Failure(f"cannot read graphics output {output}: {error}") from error
    check(len(actual) == len(expected), f"output has {len(actual)} bytes, expected {len(expected)}")
    if actual != expected:
        first = next(index for index, pair in enumerate(zip(actual, expected)) if pair[0] != pair[1])
        byte_offset = first - first % 4
        raise Failure(
            f"pixel bytes differ at pixel {byte_offset // 4} (x={byte_offset // 4 % width}, "
            f"y={byte_offset // 4 // width}): got {actual[byte_offset:byte_offset + 4].hex()}, "
            f"expected {expected[byte_offset:byte_offset + 4].hex()}"
        )
    digest = hashlib.sha256(actual).hexdigest()
    if "sha256" in report:
        check(report["sha256"] == digest, f"reported SHA-256 {report['sha256']!r} != {digest}")


def run_positive(binary: Path, workdir: Path) -> None:
    for index, (width, height, color_hex) in enumerate(CASES):
        output = workdir / f"graphics-{index}-{width}x{height}-{color_hex}.raw"
        result = run([str(binary), "--graphics-lab", str(width), str(height), color_hex, str(output)])
        check(result.returncode == 0,
              f"{width}x{height} #{color_hex}: VMHost exit {result.returncode}: "
              f"{(result.stderr or result.stdout).strip()[-1200:]}")
        report = parse_report(result.stdout, f"{width}x{height} #{color_hex}")
        check_report(report, width, height, color_hex, output)
        print(f"graphics-lab {width}x{height} #{color_hex}: ok device={report['device']} "
              f"event={report['event_value']} bytes={report['output_bytes']}")


def parse_fields(line: str, prefix: str, label: str) -> dict[str, int]:
    check(line.startswith(prefix + " "), f"{label}: malformed trace line: {line!r}")
    fields: dict[str, int] = {}
    for part in line[len(prefix) + 1:].split():
        key, sep, value = part.partition("=")
        check(sep and key and key not in fields, f"{label}: malformed or duplicate field {part!r}")
        try:
            fields[key] = int(value, 10)
        except ValueError as error:
            raise Failure(f"{label}: field {part!r} is not decimal") from error
    return fields


def expected_graphics_frame(scene: int, width: int = 800, height: int = 600) -> bytes:
    check(scene in (1, 2, 3, 4, 5, 6, 7, 8, 9), f"unknown graphics scene {scene}")
    output = bytearray(width * height * 4)
    inside_count = 0
    alternate_a = scene == 5
    draws_triangle = scene in (2, 4, 6, 8, 9)
    background = bytes((0xD0, 0x7A, 0x28, 0)) if alternate_a else bytes((112, 25, 25, 0))
    foreground = (
        bytes((255, 0, 255, 0)) if scene == 9
        else bytes((0, 0, 255, 0)) if scene == 6
        else bytes((0, 255, 255, 0))
    )
    for y in range(height):
        row = y * width * 4
        for x in range(width):
            inside = draws_triangle and y < 450 and 3 * abs(2 * x + 1 - 800) < 2 * (2 * y + 1 - 300)
            pixel = foreground if inside else background
            output[row + x * 4:row + x * 4 + 4] = pixel
            if inside:
                inside_count += 1
    if draws_triangle:
        check(inside_count == 60_000, f"independent B scanline oracle counted {inside_count} pixels for scene {scene}")
        check(width * height - inside_count == 420_000,
              f"independent B scanline oracle background count mismatch for scene {scene}")
    return bytes(output)


def compare_graphics_dump(output: Path, scene: int, profile: str) -> int:
    expected = expected_graphics_frame(scene)
    try:
        actual = output.read_bytes()
    except OSError as error:
        raise Failure(f"{profile}: cannot read frame dump: {error}") from error
    check(len(actual) == len(expected), f"{profile}: dump length {len(actual)}, expected {len(expected)}")
    differences = sum(a != b for a, b in zip(actual, expected))
    if differences:
        first_byte = next(index for index, (a, b) in enumerate(zip(actual, expected)) if a != b)
        pixel = first_byte // 4
        raise Failure(f"{profile}: {differences} differing bytes; first pixel x={pixel % 800} y={pixel // 800}, "
                      f"got {actual[pixel * 4:pixel * 4 + 4].hex()}, expected {expected[pixel * 4:pixel * 4 + 4].hex()}")
    return len(actual)


def check_ddi_trace(lines: list[str], profile: str, *, scene: int = 8) -> dict[str, int]:
    check(scene in (8, 9), f"{profile}: unsupported DDI scene {scene}")
    recovery = scene == 9
    old_traces = [line for line in lines if line.startswith("OD_GRAPHICS_X86 ")]
    check(not old_traces, f"{profile}: DDI scenario emitted obsolete x86 trace: {old_traces!r}")
    traces = [line for line in lines if line.startswith("OD_GRAPHICS_DDI ")]
    check(len(traces) == 1, f"{profile}: expected exactly one DDI owner trace, got {traces!r}")
    trace = parse_fields(traces[0], "OD_GRAPHICS_DDI", profile)
    expected = {"scene": scene, "epoch": 2 if recovery else 1, "draw_fence": 7, "present_fence": 8,
                "event_value": 8, "generation": 2, "mode_change_count": 1, "hlt_status": 0,
                "commands": 18 if recovery else 12, "publications": 2,
                "reset_epoch": 3 if recovery else 2}
    if recovery:
        expected["stale_present_rejected"] = 1
    check(set(trace) == set(expected) | {"steps"} and
          all(trace.get(key) == value for key, value in expected.items()) and
          type(trace.get("steps")) is int and trace["steps"] > 0,
          f"{profile}: DDI owner trace mismatch: {trace}")
    return trace


def check_ddi_lab_trace(lines: list[str], profile: str, *, scene: int = 8) -> dict[str, int]:
    check(scene in (8, 9), f"{profile}: unsupported graphics-lab scene {scene}")
    recovery = scene == 9
    traces = [line for line in lines if line.startswith("OD_GRAPHICS_LAB ")]
    check(len(traces) == 1, f"{profile}: expected exactly one graphics-lab owner trace, got {traces!r}")
    trace = parse_fields(traces[0], "OD_GRAPHICS_LAB", profile)
    expected = {"scene": scene, "epoch": 2 if recovery else 1, "draw_fence": 7, "present_fence": 8, "event_value": 8,
                "generation": 2, "mode_change_count": 1, "publish_status": 0, "read_status": 0}
    check(trace == expected, f"{profile}: graphics-lab owner trace mismatch: {trace}")
    return trace


def check_ddi_viewer_trace(
    trace: dict[str, int], lab_owner: dict[str, int], profile: str, *, scene: int
) -> None:
    expected = {"scene": scene, "generation": 2, "mode_change_count": 1, "vmhost_status": 0}
    check(trace == expected, f"{profile}: viewer trace mismatch: {trace}")
    check(trace["generation"] == lab_owner["generation"] and
          trace["mode_change_count"] == lab_owner["mode_change_count"],
          f"{profile}: viewer trace does not match graphics-lab owner")


def check_ddi_drawable_trace(trace: dict[str, int], profile: str, *, scene: int) -> None:
    expected = {"scene": scene, "generation": 2, "mode_change_count": 1,
                "vmhost_status": 0, "width": 800, "height": 600, "presented": 1}
    check(trace == expected, f"{profile}: drawable trace mismatch: {trace}")


def ddi_runtime_env() -> dict[str, str]:
    env = os.environ.copy()
    env.pop("OD_GRAPHICS_LAB_DDI_IMAGE", None)
    return env


def run_odft_ddi(
    viewer: Path, vmhost: Path, workdir: Path, *, window: bool, recovery: bool = False
) -> None:
    profile = "graphics-x86-ddi-recovery" if recovery else "graphics-x86-ddi"
    scene = 9 if recovery else 8
    runtime_env = ddi_runtime_env()
    output = workdir / f"{profile}.bgrx"
    result = run([str(viewer), "--vmhost", str(vmhost), "--profile", profile,
                  "--dump-frame", str(output)], timeout=DDI_TIMEOUT, env=runtime_env)
    check(result.returncode == 0,
          f"{profile}: viewer exit {result.returncode}: {(result.stderr or result.stdout).strip()[-2000:]}")
    lines = result.stderr.splitlines()
    check_ddi_trace(lines, profile, scene=scene)
    lab_owner = check_ddi_lab_trace(lines, profile, scene=scene)
    viewer_lines = [line for line in lines if line.startswith("OD_GRAPHICS_VIEWER ")]
    check(len(viewer_lines) == 1, f"{profile}: expected one viewer trace line, got {viewer_lines!r}")
    observed = parse_fields(viewer_lines[0], "OD_GRAPHICS_VIEWER", profile)
    check_ddi_viewer_trace(observed, lab_owner, profile, scene=scene)
    actual_length = compare_graphics_dump(output, scene, profile)
    print(f"{profile}: ODFT frame ok generation=2 mode_change_count=1 fence=8 bytes={actual_length}")

    if window:
        drawable = workdir / f"{profile}.drawable.bgrx"
        visible = run([str(viewer), "--vmhost", str(vmhost), "--profile", profile,
                       "--dump-drawable", str(drawable)], timeout=DDI_TIMEOUT, env=runtime_env)
        check(visible.returncode == 0,
              f"{profile}: drawable viewer exit {visible.returncode}: "
              f"{(visible.stderr or visible.stdout).strip()[-2000:]}")
        drawable_lines = [line for line in visible.stderr.splitlines()
                          if line.startswith("OD_GRAPHICS_DRAWABLE ")]
        check(len(drawable_lines) == 1,
              f"{profile}: expected one drawable trace line, got {drawable_lines!r}")
        drawable_lines_log = visible.stderr.splitlines()
        check_ddi_trace(drawable_lines_log, f"{profile} drawable", scene=scene)
        drawable_lab_owner = check_ddi_lab_trace(
            drawable_lines_log, f"{profile} drawable", scene=scene
        )
        check(drawable_lab_owner == lab_owner,
              f"{profile}: drawable graphics-lab owner trace differs from headless run")
        drawable_trace = parse_fields(drawable_lines[0], "OD_GRAPHICS_DRAWABLE", profile)
        check_ddi_drawable_trace(drawable_trace, profile, scene=scene)
        drawable_length = compare_graphics_dump(drawable, scene, f"{profile} drawable")
        print(f"{profile}: visible drawable ok generation=2 mode_change_count=1 presented=1 bytes={drawable_length}")


def expect_ddi_unsupported(
    source: Path, viewer: Path, workdir: Path, *, profile: str = "graphics-x86-ddi"
) -> None:
    signed = workdir / "od-vmhost-ddi-negative"
    identity = copy_and_sign(source, signed)
    runtime_env = ddi_runtime_env()
    parent, child = socket.socketpair()
    try:
        process = subprocess.Popen(
            [str(signed), "--socket-fd", str(child.fileno()), "--display-smoke", profile],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, pass_fds=(child.fileno(),), env=runtime_env,
        )
        child.close()
        try:
            stdout, stderr = process.communicate(timeout=20)
        except subprocess.TimeoutExpired as error:
            process.kill()
            process.communicate()
            raise Failure(f"ordinary VMHost did not reject {profile} within 20 seconds") from error
        check(process.returncode == 1 and "usage:" in stderr,
              f"ordinary VMHost did not reject {profile} at profile validation: "
              f"exit={process.returncode}, stderr={stderr!r}")
        check(not stdout.strip(), f"ordinary VMHost emitted output for unsupported {profile}")
    finally:
        parent.close()
        child.close()
    for dump_option, suffix in (("--dump-frame", "frame"), ("--dump-drawable", "drawable")):
        output = workdir / f"unsupported-{profile}-{suffix}.bgrx"
        result = run([str(viewer), "--vmhost", str(signed), "--profile", profile,
                      dump_option, str(output)], timeout=DDI_TIMEOUT, env=runtime_env)
        check(result.returncode != 0, f"ordinary VMHost accepted {profile} {suffix} request")
        check(not output.exists(), f"ordinary VMHost created {profile} {suffix} dump")
    print(f"ordinary VMHost rejection of {profile}: ok identity={identity['identifier']}")


def check_x86_trace(lines: list[str], scene: int, guest_scene: int, present_fence: int, mode_change_count: int,
                    profile: str) -> None:
    traces = [line for line in lines if line.startswith("OD_GRAPHICS_X86 ")]
    if scene < 3:
        check(not traces, f"{profile}: unexpected x86 trace: {traces!r}")
        return
    check(len(traces) == 1, f"{profile}: expected one x86 trace line, got {traces!r}")
    trace = parse_fields(traces[0], "OD_GRAPHICS_X86", profile)
    expected = {"scene": scene, "guest_scene": guest_scene, "epoch": 1, "present_fence": present_fence,
                "generation": 1, "mode_change_count": mode_change_count, "hlt_status": 0,
                "framebuffer_words": 480_000}
    if scene == 5:
        expected.update({"guest_clear_rgba": 0xFFD07A28, "guest_input_submit_mask": 0,
                         "guest_draw_submits": 0, "guest_draw_input0": 0,
                         "guest_draw_input1": 0, "guest_draw_input2": 0, "guest_draw_event": 0})
    elif scene in (6, 7):
        expected.update({"guest_clear_rgba": 0xFF701919, "guest_input_submit_mask": 7,
                         "guest_draw_submits": 1, "guest_draw_input0": 3,
                         "guest_draw_input1": 4, "guest_draw_input2": 5, "guest_draw_event": 6})
    check(set(trace) == set(expected) | {"steps", "rep_continuations"} and
          all(trace.get(key) == value for key, value in expected.items()) and
          type(trace.get("steps")) is int and trace["steps"] > 0 and
          type(trace.get("rep_continuations")) is int and trace["rep_continuations"] > 0,
          f"{profile}: x86 trace mismatch: {trace}")


def run_odft_positive(viewer: Path, vmhost: Path, workdir: Path, *, window: bool = False) -> None:
    # Selectors 3/4 are the baseline A/B guest scenes; selectors 5–7 vary guest inputs and retain their own IDs.
    for scene, profile, guest_scene, draw_fence, present_fence, event in GRAPHICS_PROFILES:
        output = workdir / f"{profile}.bgrx"
        result = run([str(viewer), "--vmhost", str(vmhost), "--profile", profile,
                      "--dump-frame", str(output)], timeout=TIMEOUT)
        check(result.returncode == 0,
              f"{profile}: viewer exit {result.returncode}: {(result.stderr or result.stdout).strip()[-2000:]}")
        lines = result.stderr.splitlines()
        owner_lines = [line for line in lines if line.startswith("OD_GRAPHICS_LAB ")]
        viewer_lines = [line for line in lines if line.startswith("OD_GRAPHICS_VIEWER ")]
        check(len(owner_lines) == 1, f"{profile}: expected one owner trace line, got {owner_lines!r}")
        check(len(viewer_lines) == 1, f"{profile}: expected one viewer trace line, got {viewer_lines!r}")
        owner = parse_fields(owner_lines[0], "OD_GRAPHICS_LAB", profile)
        observed = parse_fields(viewer_lines[0], "OD_GRAPHICS_VIEWER", profile)
        expected_owner_keys = {"scene", "epoch", "draw_fence", "present_fence", "event_value",
                               "generation", "mode_change_count", "publish_status", "read_status"}
        check(set(owner) == expected_owner_keys and owner.get("scene") == scene and owner.get("epoch") == 1 and
              owner.get("draw_fence") == draw_fence and owner.get("present_fence") == present_fence and
              owner.get("event_value") == event and owner.get("generation") == 1 and
              owner.get("mode_change_count") == 1 and
              owner.get("publish_status") == 0 and owner.get("read_status") == 0,
              f"{profile}: owner trace mismatch: {owner}")
        check(observed == {"scene": scene, "generation": 1,
                           "mode_change_count": owner["mode_change_count"], "vmhost_status": 0},
              f"{profile}: viewer trace does not match owner/revision: {observed}")
        check_x86_trace(lines, scene, guest_scene, present_fence, owner["mode_change_count"], profile)
        actual_length = compare_graphics_dump(output, scene, profile)
        print(f"{profile}: ODFT frame ok generation=1 mode_change_count=1 fence={present_fence} bytes={actual_length}")
        if window:
            drawable = workdir / f"{profile}.drawable.bgrx"
            visible = run([str(viewer), "--vmhost", str(vmhost), "--profile", profile,
                           "--dump-drawable", str(drawable)], timeout=TIMEOUT)
            check(visible.returncode == 0,
                  f"{profile}: drawable viewer exit {visible.returncode}: "
                  f"{(visible.stderr or visible.stdout).strip()[-2000:]}")
            drawable_lines = [line for line in visible.stderr.splitlines()
                              if line.startswith("OD_GRAPHICS_DRAWABLE ")]
            drawable_owner_lines = [line for line in visible.stderr.splitlines()
                                    if line.startswith("OD_GRAPHICS_LAB ")]
            check(len(drawable_lines) == 1,
                  f"{profile}: expected one drawable trace line, got {drawable_lines!r}")
            check(len(drawable_owner_lines) == 1,
                  f"{profile}: expected one owner trace line for drawable, got {drawable_owner_lines!r}")
            drawable_owner = parse_fields(drawable_owner_lines[0], "OD_GRAPHICS_LAB", profile)
            check(drawable_owner == owner,
                  f"{profile}: drawable owner trace differs from headless run: {drawable_owner}")
            check_x86_trace(visible.stderr.splitlines(), scene, guest_scene, present_fence,
                            owner["mode_change_count"], profile)
            trace = parse_fields(drawable_lines[0], "OD_GRAPHICS_DRAWABLE", profile)
            check(trace == {"scene": scene, "generation": 1, "mode_change_count": 1,
                            "vmhost_status": 0, "width": 800, "height": 600, "presented": 1},
                  f"{profile}: drawable trace mismatch: {trace}")
            drawable_length = compare_graphics_dump(drawable, scene, f"{profile} drawable")
            print(f"{profile}: visible drawable ok generation=1 mode_change_count=1 presented=1 bytes={drawable_length}")


def run_odft_rejection(viewer: Path, vmhost: Path, workdir: Path) -> None:
    output = workdir / "unsupported-two-screen.bgrx"
    result = run([str(viewer), "--vmhost", str(vmhost), "--profile", "graphics-a",
                  "--screens", "2", "--dump-frame", str(output)], timeout=TIMEOUT)
    check(result.returncode != 0, "graphics-lab viewer accepted a two-screen profile")
    check(not output.exists(), "rejected graphics-lab viewer created a frame dump")
    drawable = workdir / "unsupported-two-screen-drawable.bgrx"
    result = run([str(viewer), "--vmhost", str(vmhost), "--profile", "graphics-a",
                  "--screens", "2", "--dump-drawable", str(drawable)], timeout=TIMEOUT)
    check(result.returncode != 0, "graphics-lab viewer accepted a two-screen drawable profile")
    check(not drawable.exists(), "rejected graphics-lab viewer created a drawable dump")
    both_frame = workdir / "both-frame.bgrx"
    both_drawable = workdir / "both-drawable.bgrx"
    result = run([str(viewer), "--vmhost", str(vmhost), "--profile", "graphics-a",
                  "--dump-frame", str(both_frame), "--dump-drawable", str(both_drawable)])
    check(result.returncode != 0, "graphics-lab viewer accepted both dump outputs")
    check(not both_frame.exists() and not both_drawable.exists(), "rejected dual-output invocation created a dump")
    missing_output = run([str(viewer), "--vmhost", str(vmhost), "--profile", "graphics-a"])
    check(missing_output.returncode != 0, "graphics-lab viewer accepted a profile without output")
    foreign = workdir / "foreign-profile-drawable.bgrx"
    result = run([str(viewer), "--vmhost", str(vmhost), "--profile", "pattern",
                  "--dump-drawable", str(foreign)])
    check(result.returncode != 0, "graphics-lab viewer accepted --dump-drawable with a foreign profile")
    check(not foreign.exists(), "foreign profile created a drawable dump")
    print("graphics-lab viewer rejects two screens without output")


def run_cli_rejections(binary: Path, workdir: Path) -> None:
    invalid = (
        ("zero width", ["0", "1", "191970", str(workdir / "bad-width.raw")]),
        ("malformed color", ["1", "1", "not-hex", str(workdir / "bad-color.raw")]),
        ("missing output", ["1", "1", "191970"]),
    )
    for label, args in invalid:
        output = Path(args[-1]) if len(args) == 4 else None
        result = run([str(binary), "--graphics-lab", *args])
        check(result.returncode == 64, f"invalid CLI case {label!r} exit {result.returncode}, expected 64")
        check(result.stderr.startswith("od-vmhost: graphics-lab:"),
              f"invalid CLI case {label!r} lacked expected diagnostic prefix: {result.stderr!r}")
        check(not result.stdout.strip(), f"invalid CLI case {label!r} emitted stdout: {result.stdout!r}")
        check(output is None or not output.exists(), f"invalid CLI case {label!r} created {output}")
        print(f"graphics-lab rejects {label}: exit={result.returncode}")


def expect_unsupported(source: Path, workdir: Path) -> None:
    signed = workdir / "od-vmhost-negative"
    identity = copy_and_sign(source, signed)
    output = workdir / "unsupported.raw"
    result = run([str(signed), "--graphics-lab", "1", "1", "191970", str(output)])
    check(result.returncode != 0, "ordinary VMHost unexpectedly accepted the graphics-lab command")
    check(result.returncode == 1, f"ordinary VMHost exit {result.returncode}, expected usage exit 1")
    expected_error = (
        "od-vmhost-smoke: usage: od-vmhost-smoke --socket-fd FD "
        "[--display-smoke pattern|probe [--input-fd FD [--input-trace 1]]]"
    )
    check(result.stderr.strip() == expected_error,
          f"ordinary VMHost usage diagnostic mismatch: {result.stderr.strip()!r}")
    check(not result.stdout.strip(), "ordinary VMHost emitted a success report")
    check(not output.exists(), "ordinary VMHost created graphics-lab output despite rejecting the command")
    print(f"ordinary VMHost rejection: ok identity={identity['identifier']} exit={result.returncode}")


def expect_graphics_profile_unsupported(source: Path, viewer: Path, workdir: Path) -> None:
    signed = workdir / "od-vmhost-profile-negative"
    copy_and_sign(source, signed)
    for _, profile, *_ in GRAPHICS_PROFILES:
        result = run([str(signed), "--socket-fd", "3", "--display-smoke", profile])
        check(result.returncode == 1 and "usage:" in result.stderr,
              f"ordinary VMHost {profile} did not fail for profile usage: exit={result.returncode}, stderr={result.stderr!r}")
    for _, profile, *_ in GRAPHICS_PROFILES:
        output = workdir / f"ordinary-viewer-{profile}.raw"
        result = run([str(viewer), "--vmhost", str(signed), "--profile", profile,
                      "--dump-frame", str(output)])
        check(result.returncode != 0 and f"unsupported --profile {profile}" in result.stderr,
              f"ordinary viewer did not reject {profile} at profile validation: exit={result.returncode}, stderr={result.stderr!r}")
        check(not output.exists(), f"ordinary viewer created a dump for unsupported {profile}")
    print("ordinary VMHost/viewer reject graphics profiles")


def run_partial_hello_timeout(binary: Path) -> None:
    parent, child = socket.socketpair()
    process = subprocess.Popen(
        [str(binary), "--socket-fd", str(child.fileno()), "--display-smoke", "graphics-a"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, pass_fds=(child.fileno(),),
    )
    child.close()
    try:
        parent.sendall(b"ODF")  # Keep the peer open after an intentionally truncated HELLO.
        try:
            stdout, stderr = process.communicate(timeout=20)
        except subprocess.TimeoutExpired as error:
            process.kill()
            process.communicate()
            raise Failure("partial HELLO did not time out and exit within 20 seconds") from error
        check(process.returncode == 1, f"partial HELLO exit {process.returncode}, expected timeout error exit 1")
        check(stderr.strip() == "od-vmhost-smoke: frame channel: owner frame HELLO timed out",
              f"partial HELLO failed for the wrong reason: {stderr!r}")
        check("OD_GRAPHICS_LAB " not in stderr and not stdout.strip(),
              f"partial HELLO emitted a success trace: stdout={stdout!r}, stderr={stderr!r}")
    finally:
        parent.close()
        if process.poll() is None:
            process.kill()
            process.wait(timeout=5)
    print("partial HELLO timed out with the peer open and no success trace")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vmhost", type=Path,
                        help=f"already-built od-vmhost binary (default: {DEFAULT_VMHOST})")
    parser.add_argument("--viewer", type=Path,
                        help="prebuilt open-desktop-display-viewer; requires --vmhost")
    parser.add_argument("--build", action="store_true", help="build opt-in od-vmhost in an isolated temporary target")
    parser.add_argument("--expect-unsupported", action="store_true",
                        help="positive control: verify an ordinary VMHost rejects --graphics-lab")
    ddi_modes = parser.add_mutually_exclusive_group()
    ddi_modes.add_argument("--ddi-only", action="store_true",
                           help="run only the opt-in scene-8 DDI viewer scenario")
    ddi_modes.add_argument("--ddi-recovery", action="store_true",
                           help="run only the scene-9 DDI recovery viewer scenario")
    parser.add_argument("--window", action="store_true",
                        help="also run the visible drawable readback smoke (requires --build or --vmhost and --viewer)")
    args = parser.parse_args(argv)
    ddi_mode = args.ddi_only or args.ddi_recovery
    ddi_profile = "graphics-x86-ddi-recovery" if args.ddi_recovery else "graphics-x86-ddi"

    try:
        check(not (args.build and args.viewer is not None), "--viewer is only for prebuilt binaries; --build builds it")
        check(not args.window or not args.expect_unsupported,
              "--window is incompatible with --expect-unsupported")
        check(not args.window or args.build or (args.vmhost is not None and args.viewer is not None),
              "--window requires --build or both --vmhost and --viewer")
        if ddi_mode:
            check(not args.expect_unsupported or not args.build,
                  f"{ddi_profile} --expect-unsupported requires a prebuilt ordinary VMHost")
            check(not args.expect_unsupported or args.vmhost is not None,
                  f"{ddi_profile} --expect-unsupported requires --vmhost")
            check(not args.expect_unsupported or args.viewer is not None,
                  f"{ddi_profile} --expect-unsupported requires --viewer")
            check(args.expect_unsupported or args.build or (args.vmhost is not None and args.viewer is not None),
                  f"{ddi_profile} requires --build or both --vmhost and --viewer")
        with tempfile.TemporaryDirectory(prefix="graphics_lab_smoke_") as tmp:
            workdir = Path(tmp)
            if args.build:
                source, viewer = build_vmhost(
                    workdir / "build", ddi_only=args.ddi_only or args.ddi_recovery
                )
            else:
                source = args.vmhost or DEFAULT_VMHOST
                viewer = args.viewer
                check(viewer is None or args.vmhost is not None,
                      "--viewer requires an explicit --vmhost path")
            if args.expect_unsupported:
                if ddi_mode:
                    expect_ddi_unsupported(source, args.viewer, workdir, profile=ddi_profile)
                else:
                    expect_unsupported(source, workdir)
                if args.viewer is not None and not ddi_mode:
                    expect_graphics_profile_unsupported(source, args.viewer, workdir)
                return 0

            signed = workdir / "od-vmhost-signed"
            identity = copy_and_sign(source, signed)
            print(f"signature ok identifier={identity['identifier']} signature={identity['signature']} "
                  f"flags={identity['flags']}")
            if ddi_mode:
                run_odft_ddi(viewer, signed, workdir, window=args.window, recovery=args.ddi_recovery)
                print("graphics DDI recovery smoke ok" if args.ddi_recovery else "graphics DDI smoke ok")
                return 0
            run_partial_hello_timeout(signed)
            run_cli_rejections(signed, workdir)
            run_positive(signed, workdir)
            if viewer is not None:
                run_odft_rejection(viewer, signed, workdir)
                run_odft_positive(viewer, signed, workdir, window=args.window)
    except (Failure, OSError, ValueError, TypeError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    print("graphics lab smoke ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

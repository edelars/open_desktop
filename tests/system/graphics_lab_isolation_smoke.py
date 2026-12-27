#!/usr/bin/env python3
"""Check ODFT frame isolation between two independent graphics-lab VMHost processes."""

from __future__ import annotations

import argparse
import os
import select
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import display_failure_smoke as failure_smoke  # noqa: E402
import display_transport_smoke as transport  # noqa: E402
from graphics_lab_smoke import (  # noqa: E402
    Failure,
    build_vmhost,
    check,
    check_x86_trace,
    copy_and_sign,
    expected_graphics_frame,
    parse_fields,
)


def receive_initial_frame(link: failure_smoke.Link, scene: int) -> tuple[dict, dict, bytes]:
    kind, mode_payload = link.reader.message()
    check(kind == transport.KIND_MODE, f"scene {scene}: first post-ANNOUNCE message is not MODE")
    mode = failure_smoke.parse_mode(mode_payload)
    check(mode["active"] and mode["width"] == 800 and mode["height"] == 600 and
          mode["screen"] == 0 and mode["count"] > 0, f"scene {scene}: MODE mismatch: {mode}")

    kind, frame_payload = link.reader.message()
    check(kind == transport.KIND_FRAME, f"scene {scene}: second post-ANNOUNCE message is not FRAME")
    frame = failure_smoke.parse_frame(frame_payload)
    check(frame["generation"] == 1 and frame["count"] == mode["count"] and frame["screen"] == 0 and
          0 <= frame["slot"] < link.slot_count, f"scene {scene}: FRAME mismatch: {frame}")

    slot_count, width, height, stride, pixel_format, pixels = transport.read_slot_seqlock(
        link.header_map, link.data_map, frame["slot"], link.slot_size, frame["generation"])
    check((slot_count, width, height, stride, pixel_format) == (mode["count"], 800, 600, 3200, 1),
          f"scene {scene}: slot descriptor mismatch: {(slot_count, width, height, stride, pixel_format)}")
    check(pixels == expected_graphics_frame(scene), f"scene {scene}: first full-frame slot differs from oracle")
    return mode, frame, pixels


def check_no_eof(host: transport.Host, scene: int) -> None:
    check(failure_smoke.alive(host), f"scene {scene}: VMHost exited while its peer remained connected")
    readable, _, _ = select.select([host.sock], [], [], 0)
    check(not readable, f"scene {scene}: peer became readable after the other VMHost stopped")


def close_one(host: transport.Host, link: failure_smoke.Link, scene: int) -> None:
    host.sock.close()
    check(host.wait() == 0, f"scene {scene}: VMHost did not exit successfully after socket close")
    link.close()


def profile_for(group: str, guest_scene: int) -> str:
    letter = "a" if guest_scene == 1 else "b"
    return f"graphics-{group}-{letter}" if group == "x86" else f"graphics-{letter}"


def run_order(binary: Path, first_scene: int, second_scene: int, *, group: str = "") -> None:
    hosts: list[transport.Host] = []
    links: list[failure_smoke.Link] = []
    try:
        first = transport.Host(binary, [], profile=profile_for(group, first_scene))
        hosts.append(first)
        first_link = failure_smoke.Link(first)
        links.append(first_link)
        receive_initial_frame(first_link, first_scene)

        second = transport.Host(binary, [], profile=profile_for(group, second_scene))
        hosts.append(second)
        second_link = failure_smoke.Link(second)
        links.append(second_link)
        second_mode, second_frame, expected_second = receive_initial_frame(second_link, second_scene)
        check_no_eof(first, first_scene)
        check_no_eof(second, second_scene)

        close_one(first, first_link, first_scene)
        check_no_eof(second, second_scene)
        mode_count, width, height, stride, pixel_format, pixels = transport.read_slot_seqlock(
            second_link.header_map, second_link.data_map, second_frame["slot"],
            second_link.slot_size, second_frame["generation"])
        check((mode_count, width, height, stride, pixel_format) ==
              (second_mode["count"], 800, 600, 3200, 1),
              f"scene {second_scene}: retained slot metadata changed after scene {first_scene} exit")
        check(pixels == expected_second, f"scene {second_scene}: retained frame changed after scene {first_scene} exit")
        check(second_frame["generation"] == 1 and second_mode["count"] > 0,
              f"scene {second_scene}: retained generation/mode revision changed")
        close_one(second, second_link, second_scene)
        print(f"{profile_for(group, first_scene)} then {profile_for(group, second_scene)}: isolated slots retained")
    finally:
        for link in links:
            try:
                link.close()
            except (OSError, ValueError):
                pass
        for host in hosts:
            try:
                host.sock.close()
            except OSError:
                pass
            host.kill()



def wait_complete_line(host: transport.Host, prefix: str, timeout: float = 15.0) -> str:
    deadline = time.monotonic() + timeout
    while True:
        text = host.stderr_text()
        lines = [line for line in text.splitlines(keepends=True) if line.startswith(prefix) and line.endswith("\n")]
        if lines:
            return lines[0][:-1]
        check(time.monotonic() < deadline, f"complete stderr line {prefix!r} did not appear")
        time.sleep(0.01)


def wait_gate(host: transport.Host, scene: int) -> None:
    marker = f"OD_GRAPHICS_GATE pid={host.pid} scene={scene} epoch=1 target_event=1 last=1 slot=0 generation=0"
    check(wait_complete_line(host, "OD_GRAPHICS_GATE ") == marker,
          f"scene {scene}: gate marker mismatch: {host.stderr_text()!r}")
    check(failure_smoke.alive(host), f"scene {scene}: VMHost exited before gate release")
    check(select.select([host.sock], [], [], 0)[0] == [], f"scene {scene}: ODFT sent data before HELLO")
    logs = host.stderr_text()
    check("OD_GRAPHICS_CONTINUED " not in logs and "OD_GRAPHICS_X86 " not in logs and
          "OD_GRAPHICS_LAB " not in logs,
          f"scene {scene}: a success trace appeared before gate release")


def check_continued(host: transport.Host, scene: int, draw_event: int, present_event: int) -> None:
    marker = f"OD_GRAPHICS_CONTINUED pid={host.pid} scene={scene} epoch=1 clear_event=2 draw_event={draw_event} present_event={present_event} generation=1"
    check(wait_complete_line(host, "OD_GRAPHICS_CONTINUED ") == marker,
          f"scene {scene}: continued marker mismatch: {host.stderr_text()!r}")


def open_released_frame(host: transport.Host, scene: int) -> failure_smoke.Link:
    guest_scene = 1 if scene == 3 else 2
    draw_event, present_event = (0, 3) if guest_scene == 1 else (6, 7)
    link = failure_smoke.Link(host)
    try:
        mode, frame, pixels = receive_initial_frame(link, guest_scene)
        check(frame["generation"] == 1, f"scene {scene}: expected fresh generation 1")
        check_continued(host, scene, draw_event, present_event)
        wait_complete_line(host, "OD_GRAPHICS_X86 ")
        wait_complete_line(host, "OD_GRAPHICS_LAB ")
        lines = host.stderr_text().splitlines()
        check_x86_trace(lines, scene, guest_scene, present_event, mode["count"], f"gated scene {scene}")
        prefixes = ("OD_GRAPHICS_GATE ", "OD_GRAPHICS_CONTINUED ", "OD_GRAPHICS_X86 ", "OD_GRAPHICS_LAB ")
        marker_lines = [[(index, line) for index, line in enumerate(lines) if line.startswith(prefix)]
                        for prefix in prefixes]
        owner_lines = [line for line in lines if line.startswith("OD_GRAPHICS_LAB ")]
        check(all(len(matches) == 1 for matches in marker_lines),
              f"scene {scene}: expected exactly one of each ordered trace marker: {lines!r}")
        positions = tuple(matches[0][0] for matches in marker_lines)
        check(positions[0] < positions[1] < positions[2] < positions[3],
              f"scene {scene}: trace markers out of order at {positions}")
        check(len(owner_lines) == 1, f"scene {scene}: expected one owner trace after gate release: {owner_lines!r}")
        owner = parse_fields(owner_lines[0], "OD_GRAPHICS_LAB", f"gated scene {scene}")
        expected_draw, expected_present = (0, 3) if guest_scene == 1 else (6, 7)
        check(owner == {"scene": scene, "epoch": 1, "draw_fence": expected_draw,
                        "present_fence": expected_present, "event_value": expected_present,
                        "generation": 1, "mode_change_count": mode["count"],
                        "publish_status": 0, "read_status": 0},
              f"scene {scene}: owner trace mismatch after release: {owner}")
        return link
    except Exception:
        link.close()
        raise


def run_gated_order(binary: Path, first_scene: int, second_scene: int) -> None:
    hosts: list[transport.Host] = []
    links: list[failure_smoke.Link] = []
    try:
        first = transport.Host(binary, [], profile=profile_for("x86", 1 if first_scene == 3 else 2), gate=True)
        hosts.append(first)
        second = transport.Host(binary, [], profile=profile_for("x86", 1 if second_scene == 3 else 2), gate=True)
        hosts.append(second)
        wait_gate(first, first_scene)
        wait_gate(second, second_scene)
        for host, scene in ((first, first_scene), (second, second_scene)):
            check(failure_smoke.alive(host), f"scene {scene}: VMHost did not remain gated")
            logs = host.stderr_text()
            check("OD_GRAPHICS_CONTINUED " not in logs and "OD_GRAPHICS_X86 " not in logs,
                  f"scene {scene}: guest continued before gate release")

        check(first.gate_sock is not None, "first gate socket missing")
        first.gate_sock.sendall(b"G")
        first.gate_sock.close()
        first.gate_sock = None
        first_link = open_released_frame(first, first_scene)
        links.append(first_link)
        close_one(first, first_link, first_scene)
        links.remove(first_link)

        check(failure_smoke.alive(second), f"scene {second_scene}: second VMHost exited while gated")
        second_logs = second.stderr_text()
        check("OD_GRAPHICS_CONTINUED " not in second_logs and "OD_GRAPHICS_X86 " not in second_logs and
              "OD_GRAPHICS_LAB " not in second_logs,
              f"scene {second_scene}: second guest continued before its gate release")
        check(select.select([second.sock], [], [], 0)[0] == [],
              f"scene {second_scene}: second VMHost sent ODFT before its gate release")

        check(second.gate_sock is not None, "second gate socket missing")
        second.gate_sock.sendall(b"G")
        second.gate_sock.close()
        second.gate_sock = None
        second_link = open_released_frame(second, second_scene)
        links.append(second_link)
        close_one(second, second_link, second_scene)
        links.remove(second_link)
        print(f"gated {profile_for('x86', 1 if first_scene == 3 else 2)} then "
              f"{profile_for('x86', 1 if second_scene == 3 else 2)}: independent gate release ok")
    finally:
        for link in links:
            try:
                link.close()
            except (OSError, ValueError):
                pass
        for host in hosts:
            host.kill()


def run_gate_rejection(binary: Path, scene: int, token: bytes | None) -> None:
    host = transport.Host(binary, [], profile=profile_for("x86", 1 if scene == 3 else 2), gate=True)
    try:
        wait_gate(host, scene)
        check(host.gate_sock is not None, "gate socket missing")
        if token is None:
            host.gate_sock.close()
            host.gate_sock = None
        else:
            host.gate_sock.sendall(token)
            host.gate_sock.close()
            host.gate_sock = None
        status = host.wait(timeout=15.0)
        check(os.WIFEXITED(status) and os.WEXITSTATUS(status) == 1,
              f"scene {scene}: invalid gate input status {status}, expected exit 1")
        logs = host.stderr_text()
        check("OD_GRAPHICS_CONTINUED " not in logs and "OD_GRAPHICS_X86 " not in logs and
              "OD_GRAPHICS_LAB " not in logs,
              f"scene {scene}: invalid gate input emitted success trace")
        readable, _, _ = select.select([host.sock], [], [], 0.2)
        check(readable and host.sock.recv(1) == b"",
              f"scene {scene}: invalid gate input did not close ODFT without a frame")
        print(f"gated scene {scene}: rejected {token!r} without frame")
    finally:
        host.kill()


def run_gated_isolation(binary: Path) -> None:
    run_gated_order(binary, 3, 4)
    run_gated_order(binary, 4, 3)
    run_gate_rejection(binary, 3, None)
    run_gate_rejection(binary, 4, b"X")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--vmhost", type=Path, help="lab-enabled od-vmhost binary")
    source.add_argument("--build", action="store_true", help="build lab VMHost and viewer in isolated scratch")
    args = parser.parse_args(argv)
    try:
        with tempfile.TemporaryDirectory(prefix="graphics_lab_isolation_") as temporary:
            workdir = Path(temporary)
            vmhost = build_vmhost(workdir / "build")[0] if args.build else args.vmhost
            signed = workdir / "od-vmhost-signed"
            copy_and_sign(vmhost, signed)
            run_order(signed, 1, 2)
            run_order(signed, 2, 1)
            run_order(signed, 1, 2, group="x86")
            run_order(signed, 2, 1, group="x86")
            run_gated_isolation(signed)
    except (Failure, transport.Failure, OSError, ValueError, TypeError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    print("graphics lab process isolation smoke ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

#!/usr/bin/env python3
"""Check ODFT frame isolation between two independent graphics-lab VMHost processes."""

from __future__ import annotations

import argparse
import select
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import display_failure_smoke as failure_smoke  # noqa: E402
import display_transport_smoke as transport  # noqa: E402
from graphics_lab_smoke import build_vmhost, copy_and_sign, expected_graphics_frame  # noqa: E402

from graphics_lab_smoke import Failure, check  # noqa: E402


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
    except (Failure, OSError, ValueError, TypeError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    print("graphics lab process isolation smoke ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

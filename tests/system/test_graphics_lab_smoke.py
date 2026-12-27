"""Focused synthetic checks for the graphics DDI recovery trace and pixel oracle."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import graphics_lab_smoke as smoke


def trace_line(prefix: str, values: dict[str, int]) -> str:
    return prefix + " " + " ".join(f"{key}={value}" for key, value in values.items())


def recovery_ddi_fields() -> dict[str, int]:
    return {
        "scene": 9,
        "epoch": 2,
        "draw_fence": 7,
        "present_fence": 8,
        "event_value": 8,
        "generation": 2,
        "mode_change_count": 1,
        "hlt_status": 0,
        "commands": 18,
        "publications": 2,
        "reset_epoch": 3,
        "stale_present_rejected": 1,
        "steps": 123,
    }


class GraphicsLabRecoveryTests(unittest.TestCase):
    def test_recovery_build_requires_ddi_image_before_running_build_commands(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(smoke.os.environ, {}, clear=True), patch.object(smoke, "run") as build_run:
                with self.assertRaisesRegex(smoke.Failure, "DDI builds require absolute OD_GRAPHICS_LAB_DDI_IMAGE"):
                    smoke.build_vmhost(Path(directory), ddi_only=True)
                build_run.assert_not_called()

    def test_recovery_ddi_trace_rejects_scene_eight_and_partial_fields(self) -> None:
        profile = "graphics-x86-ddi-recovery"
        fields = recovery_ddi_fields()
        self.assertEqual(
            smoke.check_ddi_trace([trace_line("OD_GRAPHICS_DDI", fields)], profile, scene=9),
            fields,
        )

        wrong_scene = dict(fields, scene=8)
        with self.assertRaises(smoke.Failure):
            smoke.check_ddi_trace([trace_line("OD_GRAPHICS_DDI", wrong_scene)], profile, scene=9)

        partial = dict(fields)
        del partial["reset_epoch"]
        with self.assertRaises(smoke.Failure):
            smoke.check_ddi_trace([trace_line("OD_GRAPHICS_DDI", partial)], profile, scene=9)

    def test_recovery_ddi_trace_requires_stale_present_rejection(self) -> None:
        profile = "graphics-x86-ddi-recovery"
        stale_not_rejected = dict(recovery_ddi_fields(), stale_present_rejected=0)
        with self.assertRaises(smoke.Failure):
            smoke.check_ddi_trace(
                [trace_line("OD_GRAPHICS_DDI", stale_not_rejected)], profile, scene=9
            )

    def test_recovery_owner_viewer_and_drawable_traces_are_scene_nine_generation_two(self) -> None:
        owner = {
            "scene": 9,
            "epoch": 2,
            "draw_fence": 7,
            "present_fence": 8,
            "event_value": 8,
            "generation": 2,
            "mode_change_count": 1,
            "publish_status": 0,
            "read_status": 0,
        }
        self.assertEqual(
            smoke.check_ddi_lab_trace([trace_line("OD_GRAPHICS_LAB", owner)], "recovery", scene=9),
            owner,
        )
        viewer = {"scene": 9, "generation": 2, "mode_change_count": 1, "vmhost_status": 0}
        smoke.check_ddi_viewer_trace(viewer, owner, "recovery", scene=9)
        drawable = {
            **viewer,
            "width": 800,
            "height": 600,
            "presented": 1,
        }
        smoke.check_ddi_drawable_trace(drawable, "recovery", scene=9)
        with self.assertRaises(smoke.Failure):
            smoke.check_ddi_viewer_trace(dict(viewer, scene=8), owner, "recovery", scene=9)
        with self.assertRaises(smoke.Failure):
            smoke.check_ddi_drawable_trace({key: value for key, value in drawable.items() if key != "presented"},
                                           "recovery", scene=9)

    def test_parse_fields_rejects_duplicate_keys(self) -> None:
        with self.assertRaisesRegex(smoke.Failure, "duplicate field"):
            smoke.parse_fields("OD_GRAPHICS_DDI scene=9 scene=8", "OD_GRAPHICS_DDI", "recovery")

    def test_scene_nine_oracle_uses_magenta_over_the_scene_eight_background(self) -> None:
        frame = smoke.expected_graphics_frame(9)
        background = bytes((112, 25, 25, 0))
        magenta = bytes((255, 0, 255, 0))
        self.assertEqual(frame[0:4], background)
        self.assertEqual(frame[(300 * 800 + 400) * 4:(300 * 800 + 400) * 4 + 4], magenta)

        scene_eight = smoke.expected_graphics_frame(8)
        self.assertEqual(
            sum(frame[offset:offset + 4] != scene_eight[offset:offset + 4]
                for offset in range(0, len(frame), 4)),
            60_000,
        )

    def test_frame_comparison_rejects_wrong_recovery_triangle_color(self) -> None:
        expected = smoke.expected_graphics_frame(9)
        wrong = bytearray(expected)
        yellow = bytes((0, 255, 255, 0))
        magenta = bytes((255, 0, 255, 0))
        for offset in range(0, len(wrong), 4):
            if wrong[offset:offset + 4] == magenta:
                wrong[offset:offset + 4] = yellow
        with tempfile.TemporaryDirectory() as directory:
            dump = Path(directory) / "wrong.bgrx"
            dump.write_bytes(wrong)
            with self.assertRaisesRegex(smoke.Failure, "differing bytes"):
                smoke.compare_graphics_dump(dump, 9, "recovery wrong color")


if __name__ == "__main__":
    unittest.main()

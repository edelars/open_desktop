from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import display_viewer_two_screen_window_smoke as smoke


class ViewerWindowSmokeFailureTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.viewer = self.root / "fake-viewer"
        self.vmhost = self.root / "fake-vmhost"
        self.log_dir = self.root / "logs"
        self.log = self.log_dir / "window_lifecycle_aux_first.log"
        self.vmhost.write_text("unused fixture\n")

    def tearDown(self) -> None:
        self.temp.cleanup()

    def make_viewer(self, body: str) -> None:
        self.viewer.write_text("#!/bin/sh\n" + body + "\n")
        self.viewer.chmod(0o755)

    def write_probe_lifecycle(self, *, wrapper_released: bool, auxiliary_will_close: bool = True) -> None:
        self.make_viewer("""cat <<'EOF'
WINDOW_LIFECYCLE|ANNOUNCED|screens=0,1
WINDOW_LIFECYCLE|CREATED_SHOWN|screen=0|id=org.opendesk.s10-15.window-lifecycle.screen0|window_number=1|visible=true|listed=true
WINDOW_LIFECYCLE|CREATED_SHOWN|screen=1|id=org.opendesk.s10-15.window-lifecycle.screen1|window_number=2|visible=true|listed=true
WINDOW_LIFECYCLE|SHOWING|screen0_generation=1|screen1_generation=1|screen0_accepted=1|screen1_accepted=1|screen0_fnv64=a7e57409c99a3b25|screen1_fnv64=9c1b4fa5897f2025
WINDOW_LIFECYCLE|READER_ACCEPTED|screen=0|generation=1|accepted_count=1|fnv64=a7e57409c99a3b25
WINDOW_LIFECYCLE|READER_ACCEPTED|screen=1|generation=1|accepted_count=1|fnv64=9c1b4fa5897f2025
__AUXILIARY_WILL_CLOSE__
WINDOW_LIFECYCLE|PROBE_AUX_CLOSED_READER_LIVE|aux_listed=true|aux_visible=false|aux_wrapper_released=__WRAPPER_RELEASED__|primary_visible=true|vmhost_alive=true|reader_started=true
WINDOW_LIFECYCLE|WILL_CLOSE|screen=0|id=org.opendesk.s10-15.window-lifecycle.screen0|window_number=1
WINDOW_LIFECYCLE|PRIMARY_CLOSE_SETTLED|visible=false
WINDOW_LIFECYCLE|TEARDOWN|reader_stopped=true|screen0_will_close=true|vmhost_exit=0|visible_closed_windows=0|aux_visible_at_primary_close=false|appkit_retained_closed_windows=2|display_wrappers_released=true|exit=0
EOF""".replace("__WRAPPER_RELEASED__", str(wrapper_released).lower()).replace(
            "__AUXILIARY_WILL_CLOSE__",
            "WINDOW_LIFECYCLE|WILL_CLOSE|screen=1|id=org.opendesk.s10-15.window-lifecycle.screen1|window_number=2"
            if auxiliary_will_close else "",
        ))

    def test_nonzero_viewer_exit_is_reported(self) -> None:
        self.make_viewer("exit 17")
        with patch.object(smoke, "LOG_DIR", self.log_dir):
            with self.assertRaisesRegex(smoke.Failure, "viewer exited 17"):
                smoke.main(["smoke", str(self.viewer), str(self.vmhost)])
        self.assertIn("EXIT 17", self.log.read_text())

    def test_hung_viewer_is_killed_at_the_smoke_deadline(self) -> None:
        self.make_viewer("sleep 5")
        with patch.object(smoke, "LOG_DIR", self.log_dir), patch.object(smoke, "TIMEOUT_SECONDS", 0.1):
            with self.assertRaisesRegex(smoke.Failure, "timed out after 0.1s"):
                smoke.main(["smoke", str(self.viewer), str(self.vmhost)])
        self.assertIn("EXIT timeout", self.log.read_text())

    def test_hidden_appkit_retained_auxiliary_window_passes_after_wrapper_release(self) -> None:
        self.write_probe_lifecycle(wrapper_released=True)
        with patch.object(smoke, "LOG_DIR", self.log_dir), patch.object(smoke, "ROOT", self.root):
            self.assertEqual(smoke.main(["smoke", str(self.viewer), str(self.vmhost), "probe"]), 0)

    def test_retained_auxiliary_wrapper_is_not_accepted(self) -> None:
        self.write_probe_lifecycle(wrapper_released=False)
        with patch.object(smoke, "LOG_DIR", self.log_dir):
            with self.assertRaisesRegex(smoke.Failure, "reader/VMHost did not survive auxiliary window teardown"):
                smoke.main(["smoke", str(self.viewer), str(self.vmhost), "probe"])

    def test_missing_auxiliary_will_close_is_not_accepted(self) -> None:
        self.write_probe_lifecycle(wrapper_released=True, auxiliary_will_close=False)
        with patch.object(smoke, "LOG_DIR", self.log_dir):
            with self.assertRaisesRegex(smoke.Failure, "auxiliary native willClose was not observed"):
                smoke.main(["smoke", str(self.viewer), str(self.vmhost), "probe"])


if __name__ == "__main__":
    unittest.main()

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


if __name__ == "__main__":
    unittest.main()

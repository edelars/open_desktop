"""Focused regressions for control-v2 unsolicited frames in the A/B soak runner."""

from __future__ import annotations

import struct
import unittest

import desktop_soak


class AgentCapabilitiesTests(unittest.TestCase):
    def setUp(self) -> None:
        self.soak = desktop_soak.Soak.__new__(desktop_soak.Soak)
        self.soak.counts = {"agent_capability_snapshots": 0, "unrecognized_messages": 0}
        self.machine = desktop_soak.Machine("A", desktop_soak.Path("unused"))

    def test_known_unsolicited_capabilities_frame_is_accounted(self) -> None:
        wire = desktop_soak.v2.frame(desktop_soak.AGENT_CAPABILITIES, 0, struct.pack("<II", 0xF, 0))
        magic, version, kind, rid, length = struct.unpack("<4sHHII", wire[:16])
        self.assertEqual((magic, version, kind, rid, length), (b"ODCP", 2, 70, 0, 8))

        enabled_bits = self.soak.account_agent_capabilities(self.machine, rid, wire[16:])

        self.assertEqual(enabled_bits, 0xF)
        self.assertEqual(self.soak.counts["agent_capability_snapshots"], 1)
        self.assertEqual(self.soak.counts["unrecognized_messages"], 0)

    def test_malformed_snapshot_remains_unrecognized(self) -> None:
        for rid, body in ((1, struct.pack("<II", 0, 0)), (0, b"short"), (0, struct.pack("<II", 0, 1))):
            with self.subTest(rid=rid, body=body):
                with self.assertRaises(desktop_soak.v2.Failure):
                    self.soak.account_agent_capabilities(self.machine, rid, body)

        self.assertEqual(self.soak.counts["agent_capability_snapshots"], 0)
        self.assertEqual(self.soak.counts["unrecognized_messages"], 3)


if __name__ == "__main__":
    unittest.main()

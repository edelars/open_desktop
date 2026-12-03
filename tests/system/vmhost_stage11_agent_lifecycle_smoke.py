#!/usr/bin/env python3
"""S11-23: five real profile-32 guest/AgentService ControlV2 shutdown runs, without detached agent injection."""

from __future__ import annotations

import re
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vmhost_control_v2_lifecycle_smoke as v2  # noqa: E402

PROFILE32 = 32
SHUTTING_DOWN, GUEST_SHUTDOWN = 4, 4


def wait_for_marker(host: v2.Host, pattern: str, timeout: float = 10.0) -> re.Match[str]:
    deadline = time.monotonic() + timeout
    compiled = re.compile(pattern)
    while time.monotonic() < deadline:
        match = compiled.search(host.stderr_text())
        if match:
            return match
        if host.status is not None:
            break
        time.sleep(0.02)
    raise v2.Failure(f"timed out waiting for {pattern!r}; stderr: {host.stderr_text().strip()}")


def run_once(binary: Path, run_number: int) -> int:
    bundle = tempfile.mkdtemp(prefix=f"s11_23_profile32_{run_number}_", suffix=".odvm")
    host = v2.Host(binary, bundle, args=["--stage11-agent-probe-test"])
    try:
        conn = host.conn
        conn.handshake()
        conn.expect_ok(v2.CONFIGURE, v2.configure_payload(profile=PROFILE32))
        events, _ = conn.expect_ok(v2.START)
        v2.check(events == [(v2.STOPPED, v2.RUNNING, v2.USER)], f"START events {events}")

        # The marker is emitted only after production AgentService accepts the PIO guest's real TIME_SYNC_ACK.
        ready = wait_for_marker(host, r"S11_23_AGENT_READY host_session_id=(\d+) hello=1 time_sync_ack=1 status=(\d+) offset_ns=(-?\d+)")
        host_session_id, time_status, _offset = map(int, ready.groups())
        v2.check(host_session_id > 0, f"host_session_id must be nonzero, got {host_session_id}")
        v2.check(time_status == 2, f"probe TIME_SYNC_ACK status must be 2, got {time_status}")

        events, (kind, payload) = conn.rpc(v2.SHUTDOWN, v2.struct.pack("<Q", 0))
        v2.check(kind == v2.ACK, f"SHUTDOWN terminal ACK expected, got {kind}; stderr: {host.stderr_text().strip()}")
        ack = v2.parse_ack(payload)
        v2.check(ack["code"] == 0 and ack["kind"] == v2.SHUTDOWN and ack["state"] == v2.STOPPED,
                 f"SHUTDOWN ACK fields {ack}")
        v2.check(events == [(v2.RUNNING, SHUTTING_DOWN, v2.USER),
                            (SHUTTING_DOWN, v2.STOPPED, GUEST_SHUTDOWN)], f"SHUTDOWN events {events}")
        conn.expect_closed()
        v2.expect_exit(host, 0)

        stderr = host.stderr_text()
        snapshot = re.search(
            r"S11_23_AGENT_RAM_SNAPSHOT engine_halted=(\d+) flags=(\d+) host_session_id=(\d+) caps_enabled=(\d+) caps_max_payload=(\d+) "
            r"caps_period_s=(\d+) time_utc_ns=(-?\d+) time_mono_ns=(\d+) time_reason=(\d+) "
            r"time_status=(\d+) time_offset_ns=(-?\d+) shutdown_timeout_ms=(\d+)",
            stderr,
        )
        v2.check(snapshot is not None, f"same-session guest-RAM snapshot missing: {stderr}")
        (engine_halted, flags, snapshot_session_id, enabled_bits, max_payload, period_s, utc_ns, mono_ns,
         reason, snapshot_status, offset_ns, shutdown_timeout_ms) = map(int, snapshot.groups())
        v2.check(engine_halted == 1, f"profile32 must reach terminal HLT before snapshot: {snapshot.groups()}")
        # The process sends one valid CAPS (bit 4); the Rust fixture unit test separately exercises bad-CRC/invalid CAPS too.
        v2.check((flags, snapshot_session_id, enabled_bits, max_payload, period_s) == (4, host_session_id, 12, 61_440, 60),
                 f"CAPS snapshot fields invalid: {snapshot.groups()}")
        v2.check(utc_ns >= 0 and mono_ns > 0 and reason == 1,
                 f"dynamic TIME_SYNC snapshot fields invalid: {snapshot.groups()}")
        v2.check(snapshot_status == time_status == 2 and offset_ns == -250_000_000 and shutdown_timeout_ms == 90_000,
                 f"TIME_SYNC_ACK/SHUTDOWN snapshot fields invalid: {snapshot.groups()}")
        released = re.search(r"S11_23_SESSION_RELEASED_BEFORE_DESTROY host_session_id=(\d+) hello=1 time_sync_ack=1 shutdown_ack=1 shutdown_done=1", stderr)
        v2.check(released is not None, f"channel release/counter evidence missing: {stderr}")
        v2.check(int(released.group(1)) == host_session_id, "session ID differs between readiness and shutdown teardown")
        v2.check(stderr.index("S11_23_AGENT_RAM_SNAPSHOT engine_halted=1") < stderr.index("S11_23_SESSION_RELEASED_BEFORE_DESTROY") < stderr.index("S11_23_SESSION_DESTROYED"),
                 "terminal-HLT snapshot and COM2 release must precede engine-session destroy")
        v2.check("--agent-test-inject" not in stderr, "detached channel injection must not be used")
        print(f"ok run {run_number}: host_session_id={host_session_id}, HELLO/TIME_SYNC_ACK/SHUTDOWN_ACK/DONE, exit=0")
        return host_session_id
    finally:
        host.cleanup()
        for entry in Path(bundle).iterdir():
            if entry.is_dir():
                raise v2.Failure(f"unexpected directory in temporary bundle: {entry}")
            entry.unlink()
        Path(bundle).rmdir()


def main() -> int:
    args = sys.argv[1:]
    binary = Path(args[0]) if args else v2.DEFAULT_BINARY
    v2.check(binary.exists(), f"{binary} does not exist; build with `cargo build -p od-host --offline` and `cd apps && swift build`")
    session_ids = [run_once(binary, run_number) for run_number in range(1, 6)]
    v2.check(len(set(session_ids)) == 5, f"host_session_id must change across process runs: {session_ids}")
    print("PASS: five profile-32 ControlV2 process lifecycle runs")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except v2.Failure as error:
        print(f"FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)

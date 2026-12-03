# S10-17 XPC/IOSurface bootstrap harness

This system harness exercises a per-run launchd broker, an app-role producer that spawns a VMHost-role receiver process, an anonymous XPC endpoint relayed through that broker, and direct producer-to-receiver XPC. These are test roles; it is an opt-in macOS system test and does not change the app or VMHost product bootstrap.

Run it with:

```sh
python3 tests/system/iosurface_bootstrap_smoke.py --output /private/tmp/od-s10-17-bootstrap
```

The output directory receives build/runtime logs and `report.json`. The runner always attempts `launchctl bootout` in a `finally` block and keeps the run directory on failure. The producer runs in its own process group; timeout cleanup terminates the full group before broker teardown. A trapped signal is recorded as a failed stage and prevents later proof stages from running.

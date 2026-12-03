#!/usr/bin/env python3
"""Run the opt-in native ConIn app probe and propagate its own result marker."""
import argparse
import os
import pathlib
import shlex
import signal
import subprocess
import sys
import tempfile

PASS = 'S10-16 ACTIVE KEY CAPTURE; UNCAPTURED REJECTED; PAUSE RESUME STOP EXIT0 REAP INPUT WINDOW CLOSED PASS'
FAIL = 'S10-16 NATIVE CONIN FAIL:'


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--app', required=True, type=pathlib.Path)
    parser.add_argument('--machine', required=True, type=pathlib.Path)
    parser.add_argument('--firmware-image', required=True, type=pathlib.Path)
    parser.add_argument('--host-log', required=True, type=pathlib.Path)
    parser.add_argument('--result-log', required=True, type=pathlib.Path)
    parser.add_argument('--timeout', type=float, default=330, help='overall app deadline in seconds')
    args = parser.parse_args()
    if not 0 < args.timeout <= 330:
        parser.error('--timeout must be in (0, 330]')
    app, machine, firmware, host_log, result_log = (
        p.expanduser().resolve() for p in (args.app, args.machine, args.firmware_image, args.host_log, args.result_log)
    )
    stdout = result_log.with_suffix(result_log.suffix + '.stdout')
    # Exclusive creation prevents stale markers and accidental truncation of either log.
    with tempfile.TemporaryDirectory(prefix='od-native-conin-') as temp, \
            result_log.open('x', encoding='utf-8') as err, stdout.open('x', encoding='utf-8') as out, \
            host_log.open('x', encoding='utf-8'):
        wrapper = pathlib.Path(temp) / 'vmhost-wrapper'
        helper = app / 'Contents/Helpers/od-vmhost'
        wrapper.write_text('#!/bin/sh\nexec ' + shlex.quote(str(helper)) + ' "$@" '
                           '--firmware-owner-test-image ' + shlex.quote(str(firmware)) +
                           ' --firmware-owner-conin-test 2>' + shlex.quote(str(host_log)) + '\n')
        wrapper.chmod(0o700)
        machine.mkdir(parents=True, exist_ok=False)
        command = [str(app / 'Contents/MacOS/OpenDesktop'), '--native-conin-smoke',
                   str(machine), str(wrapper), str(host_log)]
        process = subprocess.Popen(command, stdout=out, stderr=err, start_new_session=True)
        timed_out = False
        remaining_group = False
        try:
            status = process.wait(timeout=args.timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                pass
        finally:
            # The leader can exit on its own while a helper is still alive.
            # Always clean up this run's private process group.
            try:
                os.killpg(process.pid, 0)
                remaining_group = True
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
        if timed_out:
            print('native ConIn smoke FAILED: process deadline', file=sys.stderr)
            return 1
        if remaining_group:
            print('native ConIn smoke FAILED: process group survived app exit', file=sys.stderr)
            return 1
    log = result_log.read_text(encoding='utf-8')
    print(log, end='')
    if status != 0 or log.count(PASS) != 1 or FAIL in log:
        print(f'native ConIn smoke FAILED (app exit={status}; inspect {result_log})', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())

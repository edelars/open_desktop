#!/usr/bin/env python3
"""Bounded signed C3 v2 offscreen diagnostic; never establishes PRESENTED."""
import argparse
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
from iosurface_c2_guest_frames_smoke import EXPECTED, gone, job, wait_for

CANONICAL = {
    2: '2858f659543f40500d2ae9703f35d6925cc3e73af4caaa5e585dcf83fff553ce',
    3: 'd7691997fcbe686e7d3911ffe6ed511ccfd6b3d7ab17fe5c617ef0e3327e9417',
    4: '883e38ff6728d8e53d4b64bbe41b1f4aedfe8462ed7627e1509c0444c8628f5b',
}


def verify_success(data):
    records = re.findall(r'C3 PRODUCER slot=(\d+) generation=(\d+) lease=(\d+) sha256=([0-9a-f]{64}) surface=(\d+) token=([0-9a-f]{160})', data)
    assert len(records) == 3, data
    seen = {}
    for slot, gen, lease, digest, surface, encoded in records:
        slot, gen, lease, surface = map(int, (slot, gen, lease, surface))
        token = bytes.fromhex(encoded)
        assert token[:8] == b'ODIS\x00\x02\x02\x00'
        assert (int.from_bytes(token[60:64], 'big'), int.from_bytes(token[64:72], 'big'), int.from_bytes(token[72:80], 'big')) == (slot, gen, lease)
        assert digest == EXPECTED[(slot, gen, lease)]
        raw = f'C3 RAW generation={gen} slot={slot} sha256={digest} surface={surface} token={encoded}'
        gpu = f'C3 OFFSCREEN generation={gen} slot={slot} canonical_sha256={CANONICAL[gen]} token={encoded}'
        assert raw in data and gpu in data, (raw, gpu, data)
        seen[gen] = (slot, surface, encoded)
    assert [seen[g][0] for g in (2, 3, 4)] == [0, 1, 0]
    assert seen[2][1] == seen[4][1] != seen[3][1]
    assert len({seen[g][2][16:112] for g in seen}) == 1
    assert data.index('C3 OFFSCREEN BOTH_HELD NO_READ=2') < data.index('C3 RELEASE generation=2 slot=0')
    assert data.index('C3 RELEASE generation=2 slot=0') < data.index('C3 PRODUCER slot=0 generation=4')
    assert data.index('C3 OFFSCREEN generation=4') < data.index('C3 RELEASE generation=4 slot=0') < data.index('C3 DRAIN PASS')
    for marker in ('C3 OFFSCREEN BOTH_HELD NO_READ=2', 'C3 OWNER OFFSCREEN=3 PRESENTED=0 DRAIN CLOSE PASS', 'EXIT0 REAP BOOTOUT PASS'):
        assert marker in data, (marker, data)
    assert 'C3 PRESENTED ' not in data


def main():
    p = argparse.ArgumentParser(); p.add_argument('app', type=Path); p.add_argument('image', type=Path)
    p.add_argument('--output', type=Path, required=True); args = p.parse_args()
    executable = args.app / 'Contents/MacOS/OpenDesktop'
    assert executable.is_file() and args.image.is_file()
    records = []
    with tempfile.TemporaryDirectory(prefix='od-c3-', dir='/private/tmp') as tmp:
        for mode in ('invalid-image', 'normal', 'helper', 'broker', 'app', 'fresh'):
            path = Path(tmp) / (mode + '.log'); label = None
            with path.open('w+') as stream:
                image = Path(tmp) / 'missing.odfw' if mode == 'invalid-image' else args.image
                hold = mode in ('helper', 'broker', 'app')
                process = subprocess.Popen([str(executable), '--iosurface-relay-smoke-gpu-offscreen' + ('-hold' if hold else ''), str(image)], stdout=stream, stderr=subprocess.STDOUT)
                try:
                    def service():
                        m = re.search(r'C3 SERVICE (dev\.opendesk\.s10-17\.\S+) HELPER=(\d+)', path.read_text())
                        return m.groups() if m else None
                    label, helper = wait_for(service, 20); helper = int(helper)
                    if hold:
                        wait_for(lambda: 'C3 OFFSCREEN HELD BOTH_LEASED' in path.read_text(), 150)
                        if mode == 'helper': os.kill(helper, signal.SIGKILL)
                        elif mode == 'app': os.kill(process.pid, signal.SIGKILL)
                        else:
                            m = re.search(r'^\s*pid = (\d+)\s*$', job(label).stdout, re.MULTILINE); assert m
                            os.kill(int(m.group(1)), signal.SIGKILL)
                    rc = process.wait(timeout=180)
                    wait_for(lambda: job(label).returncode == 113, 10); wait_for(lambda: gone(helper), 15)
                    data = path.read_text()
                    if mode in ('normal', 'fresh'):
                        assert rc == 0, data; verify_success(data)
                    elif mode == 'app': assert rc == -signal.SIGKILL, data
                    else: assert rc != 0, data
                    records.append(f'MODE {mode} exit={rc}\n{data.strip()}\nJOB_ABSENT HELPER_GONE')
                finally:
                    if process.poll() is None: process.kill(); process.wait(timeout=5)
                    if label and job(label).returncode == 0:
                        subprocess.run(['/bin/launchctl', 'bootout', f'gui/{os.getuid()}/{label}'], timeout=5)
    args.output.write_text('\n'.join(records) + '\nC3 OFFSCREEN PROCESS MATRIX PASS\n')
    print('C3 OFFSCREEN PROCESS MATRIX PASS')


if __name__ == '__main__': main()

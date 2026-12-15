#!/usr/bin/env python3
"""Read a bounded COM1 LF trace and calculate a section-relative budget interval."""
import argparse
import hashlib
import re
import json
from pathlib import Path


def interval(trace_text, transcript, summary, marker):
    lines = trace_text.splitlines()
    if not lines or lines[0] != 'com1-lf-v1 dropped=0 clock_error=false':
        raise ValueError('trace missing, overflowed, or clock invalid')
    events = []
    final = None
    for line in lines[1:]:
        parts = line.split()
        if final is not None:
            raise ValueError('data after final event')
        if len(parts) == 4 and parts[0] == 'lf':
            offset, retired, elapsed = map(int, parts[1:])
            if (offset < 0 or retired < 0 or elapsed < 0 or offset >= len(transcript) or transcript[offset] != 10
                    or (events and (offset <= events[-1][0] or retired < events[-1][1] or elapsed < events[-1][2]))):
                raise ValueError('invalid LF event')
            events.append((offset, retired, elapsed))
        elif len(parts) == 5 and parts[0] == 'end':
            final = (int(parts[1]), int(parts[2]), parts[3], int(parts[4]))
        else:
            raise ValueError('invalid trace event')
    if [event[0] for event in events] != [index for index, byte in enumerate(transcript) if byte == 10]:
        raise ValueError('LF events do not cover the transcript')
    if final is None or final[0] < 0 or final[1] < 0 or final[2] != 'BudgetExhausted' or final[3] != len(transcript):
        raise ValueError('incomplete trace, wrong exit, or transcript length mismatch')
    if (final[0] != summary['retired'] or summary['exit'] != 5
            or (events and (final[0] < events[-1][1] or final[1] < events[-1][2]))):
        raise ValueError('final retired/time mismatch')
    offsets = []
    cursor = 0
    for line in transcript.split(b'\n')[:-1]:
        if line.removesuffix(b'\r') == marker.encode('utf-8'):
            offsets.append(cursor + len(line))
        cursor += len(line) + 1
    if len(offsets) != 1:
        raise ValueError('section marker not unique')
    # Reject ambiguous later markers as well, to keep the interval fail-closed.
    if any(line.lstrip().startswith(b'Running ') or line.strip() in (b'Single-Core', b'Multi-Core')
           for line in transcript[offsets[0] + 1:].splitlines()):
        raise ValueError('a later section marker is present')
    matching = [e for e in events if e[0] == offsets[0]]
    if len(matching) != 1:
        raise ValueError('section LF event missing')
    offset, retired, elapsed = matching[0]
    if final[0] <= retired or final[1] <= elapsed:
        raise ValueError('empty or reversed section interval')
    return {'marker_lf_offset': offset, 'marker_retired': retired, 'final_retired': final[0],
            'section_retired': final[0] - retired, 'section_elapsed_ns': final[1] - elapsed,
            'transcript_bytes': final[3]}


ARTIFACTS = ('com1-lf-trace.txt', 'com1-live.txt', 'stdout.txt', 'summary.json',
             'runner-proof.json', 'section-observation.txt')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def load_run(run_dir, expected_sha, expected_budget, expected_retired, marker, verify_manifest=True):
    if not re.fullmatch(r'[0-9a-f]{64}', expected_sha):
        raise ValueError('invalid expected runner hash')
    files = {name: (run_dir / name).read_bytes() for name in ARTIFACTS}
    hashes = {name: digest(data) for name, data in files.items()}
    if verify_manifest:
        manifest = json.loads((run_dir / 'com1-lf-manifest.json').read_text())
        if manifest != {'version': 1, 'run_id': run_dir.name, 'runner_sha256': expected_sha,
                        'budget': expected_budget, 'final_retired': expected_retired, 'artifacts': hashes}:
            raise ValueError('manifest, run identity, or artifact digest mismatch')
    proof = json.loads(files['runner-proof.json'])
    summary = json.loads(files['summary.json'])
    stdout = json.loads(files['stdout.txt'])
    observation = files['section-observation.txt'].decode()
    if (proof.get('run_id') != run_dir.name or proof.get('nice') != -5
            or proof.get('runner_sha256_before') != expected_sha
            or proof.get('runner_sha256_after') != expected_sha
            or proof.get('trace_sha256') != hashes['com1-lf-trace.txt']
            or proof.get('transcript_sha256') != hashes['com1-live.txt']
            or proof.get('stdout_sha256') != hashes['stdout.txt']
            or not isinstance(proof.get('pid'), int) or proof['pid'] <= 0
            or not re.search(r'(?<!\S)pid=' + str(proof['pid']) + r'(?!\S)', observation)
            or 'cap_or_next=' in observation
            or not re.search(r'(?<!\S)runner_exit=5(?!\S)', observation)):
        raise ValueError('runner proof mismatch or external stop')
    if (summary.get('budget') != expected_budget or stdout.get('budget') != expected_budget
            or stdout.get('exit') != 'budget_exhausted'
            or stdout.get('exit_detail') != 'BudgetExhausted'
            or stdout.get('host_stop', False) is not False
            or stdout.get('stop_reason') is not None or stdout.get('fw_stop') is not None
            or stdout.get('retired') != expected_retired or summary.get('retired') != expected_retired
            or summary.get('console_sha256') != digest(files['com1-live.txt'])
            or stdout.get('com1_bytes') != len(files['com1-live.txt'])):
        raise ValueError('stdout or summary budget/exit mismatch')
    result = interval(files['com1-lf-trace.txt'].decode(), files['com1-live.txt'], summary, marker)
    return result, hashes


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('run_dir', type=Path)
    ap.add_argument('--runner-sha256', required=True)
    ap.add_argument('--budget', type=int, required=True)
    ap.add_argument('--final-retired', type=int, required=True)
    ap.add_argument('--marker', default='  Running Object Detection')
    ap.add_argument('--seal', action='store_true', help='validate and create the manifest once')
    args = ap.parse_args()
    result, hashes = load_run(args.run_dir, args.runner_sha256, args.budget, args.final_retired, args.marker, not args.seal)
    if args.seal:
        manifest = {'version': 1, 'run_id': args.run_dir.name, 'runner_sha256': args.runner_sha256,
                    'budget': args.budget, 'final_retired': args.final_retired, 'artifacts': hashes}
        with (args.run_dir / 'com1-lf-manifest.json').open('x') as f:
            json.dump(manifest, f, indent=2)
            f.write('\n')
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()

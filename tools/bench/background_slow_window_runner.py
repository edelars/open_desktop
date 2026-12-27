#!/usr/bin/python3
"""Bound a single-vCPU slow-profile window; never run full Geekbench."""
import hashlib
import os
import re
import subprocess
import sys
import time
from pathlib import Path

args = sys.argv[1:]
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
runner = Path(os.environ['OD_SECTION_RUNNER'])
report = out / 'background-slow-window.txt'
digest = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
section = os.environ.get('OD_BACKGROUND_SLOW_SECTION', 'background')
if section not in ('background', 'hdr', 'object_remover'):
    sys.exit('invalid slow section')
retired_window = os.environ.get('OD_OBJECT_REMOVER_SLOW_RETIRED')
retired_counts = None
if retired_window is not None:
    match = re.fullmatch(r'([0-9]+):([0-9]+):([0-9]+)', retired_window)
    if (section != 'object_remover' or match is None
            or any(len(value) > 20 for value in match.groups())):
        sys.exit('invalid object remover retired window')
    retired_counts = tuple(map(int, match.groups()))
    if (any(value > 0xffffffffffffffff for value in retired_counts)
            or not (0 < retired_counts[0] < retired_counts[1] < retired_counts[2])):
        sys.exit('invalid object remover retired window')
if section in ('hdr', 'object_remover'):
    # Fail closed instead of silently combining two diagnostic instruments.
    forbidden = ('OD_COM1_LF_TRACE', 'OD_TURBO_PC_', 'OD_BACKGROUND_PC_',
                 'OD_FETCH_CACHE_', 'OD_BACKGROUND_SLOW_WINDOW_OUT')
    if any(key.startswith(forbidden) for key in os.environ):
        sys.exit('mixed diagnostic environment')
    conflicting = {'--turbo-profile', '--turbo-stats', '--block-stats', '--mark-rip',
                   '--sample-rip', '--op-histogram-out', '--trace-call', '--trace-system-table',
                   '--no-turbo', '--parallel'}
    if any(arg.split('=', 1)[0] in conflicting for arg in args):
        sys.exit('mixed diagnostic arguments')
    uid, euid = os.getuid(), os.geteuid()
    if uid == 0 or euid != uid or report.exists() or (com.exists() and com.stat().st_size):
        sys.exit('ordinary user and new report and COM1 paths are required')

    all_stages = ('Object Detection', 'Background Blur', 'Horizon Detection', 'Object Remover', 'HDR')
    stages = all_stages if section == 'hdr' else all_stages[:-1]
    caps = (600, 3600, 4500, 5400, 180) if section == 'hdr' else (600, 3600, 4500, 180)
    target = stages[-1]
    expected_header = ('hdr-slow-window-v1' if section == 'hdr' else
                       ('object-remover-slow-retired-v1' if retired_counts is not None else
                        'object-remover-slow-window-v1'))
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}

    def markers_in(data):
        result = []
        offset = 0
        for line in data.splitlines(keepends=True):
            if line.endswith(b'\n'):
                match = re.match(rb'^\s*Running ([^\r\n]+)\r?\n$', line)
                if match:
                    result.append((match.group(1).decode('ascii', 'replace'), offset + len(line) - 1))
                elif line.strip() == b'Multi-Core':
                    result.append(('Multi-Core', offset + len(line) - 1))
                elif line.lstrip().startswith(b'Running '):
                    result.append(('', offset + len(line) - 1))
            offset += len(line)
        return result

    def valid_order(markers):
        names = [name for name, _ in markers]
        index = next((i for i, name in enumerate(names) if name not in earlier), len(names))
        return names[index:] == list(stages[:len(names) - index])

    def valid_report(data, markers, text, pid, elapsed):
        try:
            lines = text.splitlines()
            fields = dict(item.split('=', 1) for item in lines[1].split())
            start, end, duration = (int(fields[k]) for k in ('start_ns', 'end_ns', 'duration_ns'))
            marker_retired, start_retired, end_retired = (
                int(fields[k]) for k in ('marker_retired', 'start_retired', 'end_retired'))
            completed = sum(name in stages for name, _ in markers)
            if retired_counts is None:
                valid_times = (55_000_000_000 <= start <= 58_000_000_000
                               and 65_000_000_000 <= end <= 68_000_000_000)
                valid_retired = 0 <= marker_retired <= start_retired < end_retired
            else:
                valid_times = 0 <= start < end
                valid_retired = (marker_retired, start_retired, end_retired) == retired_counts
            return (completed >= len(stages) and valid_order(markers) and markers[-1][0] == target
                    and lines[0] == expected_header and fields['run_id'] == out.name
                    and int(fields['pid']) == pid and int(fields['marker_offset']) == markers[-1][1]
                    and data[markers[-1][1]:markers[-1][1] + 1] == b'\n'
                    and valid_times and duration == end - start
                    and abs(elapsed - end / 1_000_000_000) <= 3
                    and valid_retired
                    and 'turbo profile:' in text)
        except (KeyError, IndexError, ValueError):
            return False

    before = digest(runner)
    env = os.environ.copy()
    env['OD_BACKGROUND_SLOW_SECTION'] = section
    env['OD_BACKGROUND_SLOW_WINDOW_OUT'] = str(report)
    if retired_window is not None:
        env['OD_OBJECT_REMOVER_SLOW_RETIRED'] = retired_window
    launch = time.monotonic()
    log = (out / 'section-observation.txt').open('w', buffering=1)
    try:
        p = subprocess.Popen([str(runner), *args], env=env)
    except BaseException:
        log.close()
        raise
    reason = None
    observed = []
    captured = None
    terminated = False
    try:
        priority = os.getpriority(os.PRIO_PROCESS, p.pid)
        print(f'runner={runner} sha256_before={before} pid={p.pid} uid={uid} euid={euid} nice={priority} launch={launch}', file=log)
        if priority != -5:
            reason = 'incorrect_priority'
        while reason is None:
            if p.poll() is not None:
                reason = 'runner_exited'
                break
            now = time.monotonic()
            if now - launch >= 16000:
                reason = 'global_cap'
                break
            if observed and now - observed[-1] >= caps[len(observed) - 1]:
                reason = f'{stages[len(observed) - 1]}_cap'
                break
            data = com.read_bytes() if com.exists() else b''
            markers = markers_in(data)
            if not valid_order(markers):
                reason = 'invalid_order'
                break
            names = [name for name, _ in markers]
            count = sum(name in stages for name in names)
            while len(observed) < count:
                observed.append(now)
                print(f'{stages[len(observed)-1]}_start={now}', file=log)
            if report.exists():
                try:
                    captured = report.read_text()
                    valid = (observed and valid_report(data, markers, captured, p.pid, now - observed[-1])
                             and p.poll() is None)
                except (OSError, UnicodeError):
                    valid = False
                reason = 'report_ready' if valid else 'invalid_report'
                break
            time.sleep(.1)
    finally:
        if p.poll() is None:
            try:
                p.terminate()
                terminated = True
            except ProcessLookupError: pass
        try: code = p.wait(timeout=2)
        except subprocess.TimeoutExpired:
            try: p.kill()
            except ProcessLookupError: pass
            code = p.wait(timeout=2)
    if reason == 'report_ready':
        try:
            final_data = com.read_bytes()
            final_report = report.read_text()
            if (not terminated or not final_data.startswith(data) or not final_data.endswith(b'\n') or final_report != captured
                    or not valid_report(final_data, markers_in(final_data), final_report, p.pid, now - observed[-1])):
                reason = 'invalid_seal'
            else:
                print(f'report_sha256={digest(report)}', file=log)
        except (OSError, UnicodeError):
            reason = 'invalid_seal'
    after = digest(runner)
    if before != after: reason = 'runner_changed'
    print(f'stop_reason={reason} stop_time={time.monotonic()}', file=log)
    print(f'runner_exit={code} sha256_after={after}', file=log)
    log.close()
    sys.exit(128 + -code if code < 0 else (code or (0 if reason == 'report_ready' else 1)))

if os.getuid() == 0 or os.geteuid() != os.getuid() or report.exists():
    sys.exit('ordinary user and a new report path are required')
before = digest(runner)
env = os.environ.copy()
for key in ('OD_COM1_LF_TRACE_OUT', 'OD_TURBO_PC_MAP_OUT', 'OD_TURBO_PC_DETAIL_RIP',
            'OD_TURBO_PC_MAP_RUNNER_SHA256', 'OD_TURBO_PC_MAP_SOURCE_SHA256',
            'OD_BACKGROUND_PC_SNAPSHOT_OUT', 'OD_BACKGROUND_PC_TRIGGER', 'OD_BACKGROUND_PC_DETAIL_TARGET',
            'OD_BACKGROUND_PC_REQUEST_FD', 'OD_BACKGROUND_PC_WALL_OFFSET', 'OD_BACKGROUND_PC_SECTION'):
    env.pop(key, None)
env['OD_BACKGROUND_SLOW_WINDOW_OUT'] = str(report)
launch = time.monotonic()
p = subprocess.Popen([str(runner), *args], env=env)
try:
    log = (out / 'section-observation.txt').open('w', buffering=1)
    priority = os.getpriority(os.PRIO_PROCESS, p.pid)
    print(f'runner={runner} sha256_before={before} pid={p.pid} uid={os.getuid()} euid={os.geteuid()} nice={priority} launch={launch}', file=log)
    if priority != -5:
        sys.exit('incorrect runner priority')
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    object_start = background_start = None
    reason = None
    while p.poll() is None:
        data = com.read_bytes() if com.exists() else b''
        lines = data.splitlines(keepends=True)
        markers = [m.group(1).decode('ascii', 'replace') for line in lines if line.endswith(b'\n')
                   if (m := re.match(rb'^\s*Running ([^\r\n]+)', line))]
        now = time.monotonic()
        if 'Object Detection' not in markers:
            if any(name not in earlier for name in markers): reason = 'invalid_order'
        else:
            index = markers.index('Object Detection')
            if any(name not in earlier for name in markers[:index]): reason = 'invalid_order'
            following = markers[index + 1:]
            if following and following[0] != 'Background Blur': reason = 'invalid_order'
            if len(following) > 1: reason = 'later_marker'
            if object_start is None:
                object_start = now
                print(f'object_start={now}', file=log)
            if following and following[0] == 'Background Blur' and background_start is None:
                background_start = now
                print(f'background_start={now}', file=log)
        if reason is None and report.exists():
            try:
                text = report.read_text()
                header = text.splitlines()
                fields = dict(item.split('=', 1) for item in header[1].split())
                offset = int(fields['marker_offset'])
                start, end, duration = (int(fields[k]) for k in ('start_ns', 'end_ns', 'duration_ns'))
                valid = (header[0] == 'background-slow-window-v1' and fields['run_id'] == out.name
                         and int(fields['pid']) == p.pid and markers[-1] == 'Background Blur'
                         and 0 <= offset < len(data)
                         and data[:offset + 1].splitlines()[-1].strip() == b'Running Background Blur'
                         and data[offset:offset + 1] == b'\n'
                         and 55_000_000_000 <= start <= 58_000_000_000
                         and 65_000_000_000 <= end <= 68_000_000_000 and duration == end - start
                         and 0 <= int(fields['marker_retired']) <= int(fields['start_retired']) < int(fields['end_retired'])
                         and 'turbo profile:' in text and p.poll() is None)
            except (KeyError, IndexError, ValueError, OSError):
                valid = False
            reason = 'report_ready' if valid else 'invalid_report'
            if valid: print(f'report_sha256={digest(report)}', file=log)
        if reason is None and now - launch >= 2400: reason = 'global_cap'
        if reason is None and background_start is not None and now - background_start >= 180: reason = 'background_cap'
        if reason is None and object_start is not None and background_start is None and now - object_start >= 600: reason = 'object_cap'
        if reason:
            print(f'stop_reason={reason} stop_time={now}', file=log)
            break
        time.sleep(.1)
finally:
    if p.poll() is None:
        try:
            p.terminate()
        except ProcessLookupError:
            pass
    try:
        code = p.wait(timeout=2)
    except subprocess.TimeoutExpired:
        try:
            p.kill()
        except ProcessLookupError:
            pass
        code = p.wait(timeout=2)
after = digest(runner)
print(f'runner_exit={code} sha256_after={after}', file=log)
if before != after: sys.exit('runner changed during run')
sys.exit(128 + -code if code < 0 else code)

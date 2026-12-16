#!/usr/bin/python3
"""Bound an unprofiled section-to-budget run with COM1 LF provenance."""
import hashlib
import json
import os
import re
import resource
import subprocess
import sys
import time
from pathlib import Path


def markers_in(data, reject_multi=False):
    result = []
    for line in data.splitlines(keepends=True):
        if not line.endswith(b'\n'): continue
        match = re.match(rb'^\s*Running ([^\r\n]+)', line)
        if match: result.append(match.group(1).decode('ascii', 'replace'))
        elif reject_multi and line.strip() == b'Multi-Core': result.append('Multi-Core')
        elif reject_multi and line.lstrip().startswith(b'Running '): result.append('')
    return result


args = sys.argv[1:]
section = os.environ.get('OD_BACKGROUND_LF_SECTION', 'background')
if section not in ('background', 'horizon', 'object_remover', 'hdr'): sys.exit('invalid LF section')
if section == 'hdr':
    budget_values = []
    for index, arg in enumerate(args):
        if arg == '--budget':
            budget_values.append(args[index + 1] if index + 1 < len(args) else '')
        elif arg.startswith('--budget='):
            budget_values.append(arg.partition('=')[2])
    if len(budget_values) != 1 or not re.fullmatch(r'[0-9]+', budget_values[0]) or int(budget_values[0]) <= 0:
        sys.exit('exactly one positive budget required for HDR')
    requested_budget = int(budget_values[0])
if section != 'background' and 'OD_BACKGROUND_LF_CAP' in os.environ:
    sys.exit('Background LF cap override is incompatible with this section')
cap_text = os.environ.get('OD_BACKGROUND_LF_CAP', '180')
if cap_text not in ('180', '600'): sys.exit('invalid Background LF cap')
background_cap = int(cap_text)
if section != 'background': background_cap = 3600
for arg in args:
    if arg.split('=', 1)[0] in {'--turbo-profile', '--turbo-stats', '--op-histogram-out',
                                '--sample-rip', '--mark-rip'} | ({'--block-stats', '--trace-call',
                                '--trace-system-table', '--no-turbo', '--parallel'} if section == 'hdr' else set()):
        sys.exit(f'profiling argument forbidden in timing run: {arg}')
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
runner = Path(os.environ['OD_SECTION_RUNNER'])
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
if os.getuid() == 0 or os.geteuid() != os.getuid():
    sys.exit('ordinary user required')
if section == 'hdr' and ((com.exists() and com.stat().st_size)
                         or any((out / name).exists() for name in ('com1-lf-trace.txt', 'runner-proof.json'))):
    sys.exit('new COM1, trace and proof paths required')
before = digest(runner)
env = os.environ.copy()
for key in ('OD_FETCH_CACHE_STATS', 'OD_FETCH_CACHE_SWEEP', 'OD_FETCH_CACHE_TAG',
            'OD_BACKGROUND_SLOW_WINDOW_OUT', 'OD_BACKGROUND_SLOW_SECTION', 'OD_TURBO_PC_MAP_OUT', 'OD_TURBO_PC_DETAIL_RIP',
            'OD_TURBO_PC_MAP_RUNNER_SHA256', 'OD_TURBO_PC_MAP_SOURCE_SHA256',
            'OD_BACKGROUND_PC_SNAPSHOT_OUT', 'OD_BACKGROUND_PC_TRIGGER',
            'OD_BACKGROUND_PC_DETAIL_TARGET', 'OD_BACKGROUND_PC_REQUEST_FD', 'OD_BACKGROUND_PC_WALL_OFFSET', 'OD_BACKGROUND_PC_SECTION'):
    env.pop(key, None)
if section == 'hdr':
    for key in tuple(env):
        if key.startswith(('OD_FETCH_CACHE_', 'OD_TURBO_PC_', 'OD_BACKGROUND_PC_', 'OD_BACKGROUND_SLOW_')):
            env.pop(key)
env['OD_COM1_LF_TRACE_OUT'] = str(out / 'com1-lf-trace.txt')
launch = time.monotonic()
p = subprocess.Popen([str(runner), *args], env=env)
reason = None
try:
    log = (out / 'section-observation.txt').open('w', buffering=1)
    priority = os.getpriority(os.PRIO_PROCESS, p.pid)
    print(f'runner={runner} sha256_before={before} pid={p.pid} uid={os.getuid()} nice={priority} launch={launch} background_cap={background_cap} section={section}', file=log)
    if priority != -5: sys.exit('incorrect runner priority')
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    stages = ['Object Detection', 'Background Blur']
    if section != 'background': stages.append('Horizon Detection')
    if section in ('object_remover', 'hdr'): stages.append('Object Remover')
    if section == 'hdr': stages.append('HDR')
    object_start = background_start = horizon_start = remover_start = hdr_start = None
    while p.poll() is None:
        if section == 'hdr':
            now = time.monotonic()
            active = ((hdr_start, 180, 'hdr_cap') if hdr_start is not None else
                      (remover_start, 5400, 'remover_cap') if remover_start is not None else
                      (horizon_start, 4500, 'horizon_cap') if horizon_start is not None else
                      (background_start, 3600, 'background_cap') if background_start is not None else
                      (object_start, 600, 'object_cap'))
            if now - launch >= 16000: reason = 'global_cap'
            elif active[0] is not None and now - active[0] >= active[1]: reason = active[2]
            if reason:
                print(f'cap_or_next={reason} time={now}', file=log)
                break
        data = com.read_bytes() if com.exists() else b''
        markers = markers_in(data, section == 'hdr')
        now = time.monotonic()
        if 'Object Detection' not in markers:
            if any(name not in earlier for name in markers): reason = 'invalid_order'
        else:
            index = markers.index('Object Detection')
            if any(name not in earlier for name in markers[:index]): reason = 'invalid_order'
            following = markers[index + 1:]
            if following[:len(stages)-1] != stages[1:1+len(following)]: reason = 'invalid_order'
            if len(following) > len(stages)-1: reason = 'later_marker'
            if object_start is None:
                object_start = now
                print(f'object_start={now}', file=log)
            if following and following[0] == 'Background Blur' and background_start is None:
                background_start = now
                print(f'background_start={now}', file=log)
            if section != 'background' and len(following) > 1 and following[1] == 'Horizon Detection' and horizon_start is None:
                horizon_start = now
                print(f'horizon_start={now}', file=log)
            if section in ('object_remover', 'hdr') and len(following) > 2 and following[2] == 'Object Remover' and remover_start is None:
                remover_start = now
                print(f'remover_start={now}', file=log)
            if section == 'hdr' and len(following) > 3 and following[3] == 'HDR' and hdr_start is None:
                hdr_start = now
                print(f'hdr_start={now}', file=log)
        if reason is None and now - launch >= (16000 if section == 'hdr' else 9900 if section == 'object_remover' else 5400 if section == 'horizon' else 2400): reason = 'global_cap'
        if reason is None and hdr_start is not None and now - hdr_start >= 180: reason = 'hdr_cap'
        if reason is None and remover_start is not None and hdr_start is None and now - remover_start >= (5400 if section == 'hdr' else 180): reason = 'remover_cap'
        if reason is None and horizon_start is not None and remover_start is None and now - horizon_start >= (4500 if section in ('object_remover', 'hdr') else 180): reason = 'horizon_cap'
        if reason is None and background_start is not None and horizon_start is None and now - background_start >= background_cap: reason = 'background_cap'
        if reason is None and object_start is not None and background_start is None and now - object_start >= 600: reason = 'object_cap'
        if reason:
            print(f'cap_or_next={reason} time={now}', file=log)
            break
        time.sleep(.1)
finally:
    if p.poll() is None:
        try: p.terminate()
        except ProcessLookupError: pass
    try: code = p.wait(timeout=2)
    except subprocess.TimeoutExpired:
        try: p.kill()
        except ProcessLookupError: pass
        code = p.wait(timeout=2)
after = digest(runner)
if section != 'background' and code == 5 and reason is None:
    data = com.read_bytes() if com.exists() else b''
    markers = markers_in(data, section == 'hdr')
    try:
        index = markers.index('Object Detection')
        valid = (all(name in earlier for name in markers[:index])
                 and markers[index:] == stages
                 and data.endswith(b'\n'))
        if section == 'hdr':
            valid = valid and hdr_start is not None and time.monotonic() - hdr_start < 180 and time.monotonic() - launch < 16000
    except ValueError:
        valid = False
    if not valid:
        reason = 'invalid_final_order'
        print(f'cap_or_next={reason} time={time.monotonic()}', file=log)
print(f'runner_exit={code} sha256_after={after} maxrss={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}', file=log)
if before != after: sys.exit('runner changed during run')
if section == 'hdr' and code == 5 and reason is None:
    try:
        from com1_lf_interval import interval
        output = json.loads((out / 'stdout.txt').read_text())
        if (output.get('exit') != 'budget_exhausted' or output.get('exit_detail') != 'BudgetExhausted'
                or output.get('host_stop', False) is not False or output.get('stop_reason') is not None
                or output.get('fw_stop') is not None or output.get('com1_bytes') != len(data)
                or type(output.get('budget')) is not int or output['budget'] != requested_budget
                or not isinstance(output.get('retired'), int)):
            raise ValueError('invalid runner output')
        measured = interval((out / 'com1-lf-trace.txt').read_text(), data,
                            {'retired': output['retired'], 'exit': code}, '  Running HDR')
        if measured['section_elapsed_ns'] >= 180_000_000_000:
            raise ValueError('HDR native interval exceeded cap')
    except (OSError, ValueError, KeyError, TypeError):
        reason = 'invalid_proof'
        print(f'cap_or_next={reason} time={time.monotonic()}', file=log)
if code == 5 and reason is None:
    with (out / 'runner-proof.json').open('x') as f:
        json.dump({'run_id': out.name, 'pid': p.pid, 'runner_path': str(runner),
                   'runner_sha256_before': before, 'runner_sha256_after': after, 'nice': priority,
                   'trace_sha256': digest(out / 'com1-lf-trace.txt'),
                   'transcript_sha256': digest(com), 'stdout_sha256': digest(out / 'stdout.txt')}, f, indent=2)
        f.write('\n')
sys.exit(128 + -code if code < 0 else code)

#!/usr/bin/python3
"""Bound Background Blur and sample five non-overlapping host windows."""
import hashlib
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from turbo_pc_map import main_thread_pcs, validate_sample

args = sys.argv[1:]
if any(a.split('=', 1)[0] in {'--turbo-profile', '--turbo-stats', '--op-histogram-out', '--sample-rip', '--mark-rip'} for a in args):
    sys.exit('profiling argument forbidden')
com = Path(args[args.index('--com1-live') + 1]); out = com.parent
runner = Path(os.environ['OD_SECTION_RUNNER'])
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
if os.getuid() == 0 or os.geteuid() != os.getuid(): sys.exit('ordinary user required')
runner_sha = digest(runner)
env = os.environ.copy()
for key in ('OD_COM1_LF_TRACE_OUT', 'OD_BACKGROUND_SLOW_WINDOW_OUT', 'OD_TURBO_PC_MAP_OUT',
            'OD_TURBO_PC_DETAIL_RIP', 'OD_TURBO_PC_MAP_RUNNER_SHA256', 'OD_TURBO_PC_MAP_SOURCE_SHA256',
            'OD_BACKGROUND_PC_SNAPSHOT_OUT', 'OD_BACKGROUND_PC_TRIGGER', 'OD_BACKGROUND_PC_DETAIL_TARGET',
            'OD_BACKGROUND_PC_REQUEST_FD', 'OD_BACKGROUND_PC_WALL_OFFSET', 'OD_BACKGROUND_PC_SECTION'):
    env.pop(key, None)
launch_wall_ns, launch = time.time_ns(), time.monotonic()
log = (out / 'section-observation.txt').open('x', buffering=1)
events = (out / 'background-phase-events.jsonl').open('x', buffering=1)
def record(event):
    events.write(json.dumps(event, sort_keys=True) + '\n')
    events.flush(); os.fsync(events.fileno())
try:
    p = subprocess.Popen([str(runner), *args], env=env)
except BaseException:
    events.close(); log.close(); raise
active = None
scheduled = set(); usable_hashes = {}; reason = None


def boundary():
    data = com.read_bytes() if com.exists() else b''
    end = data.rfind(b'\n') + 1
    complete = data[:end]
    names = [m.group(1).decode('ascii', 'replace') for line in complete.splitlines()
             if (m := re.match(rb'^\s*Running ([^\r\n]+)', line))]
    return {'complete_bytes': end, 'complete_sha256': hashlib.sha256(complete).hexdigest(),
            'last_running': names[-1] if names else None}, names


def order(names):
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    stage = 0
    for name in names:
        if stage == 0 and name in earlier: continue
        if stage == 0 and name == 'Object Detection': stage = 1; continue
        if stage == 1 and name == 'Background Blur': stage = 2; continue
        return 'later_marker' if stage == 2 else 'invalid_order'
    return None


def stop_child(child):
    if child.poll() is None:
        try: child.terminate()
        except ProcessLookupError: pass
    try: return child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        try: child.kill()
        except ProcessLookupError: pass
        return child.wait(timeout=2)


try:
    priority = os.getpriority(os.PRIO_PROCESS, p.pid)
    record({'event':'launch', 'run_id':out.name, 'pid':p.pid, 'uid':os.getuid(), 'nice':priority,
            'runner_path':str(runner), 'runner_sha256':runner_sha, 'runner_launch_wall_ns':launch_wall_ns, 'launch_mono':launch})
    print(f'runner={runner} sha256_before={runner_sha} pid={p.pid} uid={os.getuid()} nice={priority} launch={launch}', file=log)
    if priority != -5: sys.exit('incorrect runner priority')
    seen = {}
    while p.poll() is None:
        before, names = boundary(); now = time.monotonic()
        reason = order(names)
        for name, key in [('Object Detection', 'object'), ('Background Blur', 'background')]:
            if name in names and key not in seen:
                seen[key] = now; print(f'{key}_start={now}', file=log)
                record({'event':'marker', 'stage':key, 'observed_mono_ns':int(now*1_000_000_000), 'boundary':before})
        if reason is None and now - launch >= 2400: reason = 'global_cap'
        if reason is None and 'object' in seen and 'background' not in seen and now - seen['object'] >= 600: reason = 'object_cap'
        if reason is None and 'background' in seen and now - seen['background'] >= 600: reason = 'background_cap'
        if reason: break
        if active is not None and active['process'].poll() is None and time.monotonic_ns() - active['start_mono_ns'] > 8_000_000_000:
            child = active.pop('process'); child_code = stop_child(child)
            after, _ = boundary()
            active.update({'usable':False, 'error':'timeout', 'exit':child_code, 'after':after,
                           'end_wall_ns':time.time_ns(), 'end_mono_ns':time.monotonic_ns()})
            try:
                if Path(active['file']).exists(): active['sample_sha256'] = digest(Path(active['file']))
            except OSError: pass
            record({'event':'sample', **active}); active = None
        if active is not None and active['process'].poll() is not None:
            child = active.pop('process'); end_wall_ns, end_ns = time.time_ns(), time.monotonic_ns()
            after, fresh = boundary()
            active.update({'end_wall_ns':end_wall_ns, 'end_mono_ns':end_ns, 'after':after, 'exit':child.returncode})
            try:
                if (child.returncode != 0 or p.poll() is not None or order(fresh) is not None or
                    not fresh or fresh[-1] != 'Background Blur' or not 3_500_000_000 <= end_ns - active['start_mono_ns'] <= 8_000_000_000):
                    raise ValueError('boundary, duration or exit')
                with Path(active['file']).open('rb') as f:
                    sample_bytes = f.read(); os.fsync(f.fileno())
                active['sample_sha256'] = hashlib.sha256(sample_bytes).hexdigest()
                text = validate_sample(sample_bytes, active)
                total, pcs = main_thread_pcs(text)
                active.update({'usable':True, 'main_total':total, 'anonymous':sum(pcs.values()), 'anonymous_pcs':len(pcs)})
                usable_hashes[active['file']] = active['sample_sha256']
            except (ValueError, KeyError, OSError, UnicodeError) as error:
                active.update({'usable':False, 'error':str(error)})
                try:
                    if Path(active['file']).exists(): active['sample_sha256'] = digest(Path(active['file']))
                except OSError: pass
            record({'event':'sample', **active}); active = None
        if 'background' in seen:
            elapsed = now - seen['background']
            for second in (60, 180, 300, 450, 550):
                if second in scheduled or elapsed < second: continue
                scheduled.add(second)
                fresh_before, fresh_names = boundary(); fresh_now = time.monotonic()
                if p.poll() is not None or order(fresh_names) is not None or not fresh_names or fresh_names[-1] != 'Background Blur':
                    record({'event':'sample', 'offset_s':second, 'usable':False, 'error':'boundary_before_start'}); reason = 'later_marker'; break
                if active is not None or fresh_now - seen['background'] > second + 2:
                    record({'event':'sample', 'offset_s':second, 'usable':False, 'error':'missed_or_overlap', 'observed_mono':fresh_now}); continue
                path = out / f'background-phase-{second}s.txt'
                start_wall_ns, start_ns = time.time_ns(), time.monotonic_ns()
                child = subprocess.Popen(['/usr/bin/sample', str(p.pid), '4', '-file', str(path)], stdout=log, stderr=log)
                active = {'offset_s':second, 'file':str(path), 'pid':p.pid, 'runner_sha256':runner_sha,
                          'runner_launch_wall_ns':launch_wall_ns, 'start_wall_ns':start_wall_ns,
                          'start_mono_ns':start_ns, 'before':fresh_before, 'process':child}
                record({'event':'sample_start', **{k:v for k,v in active.items() if k != 'process'}})
                print(f'sample_{second}_start_mono_ns={start_ns}', file=log)
        time.sleep(.1)
finally:
    try:
        code = stop_child(p)
    finally:
        if active is not None:
            child = active.pop('process')
            child_code = stop_child(child)
            active.update({'usable':False, 'error':'interrupted', 'exit':child_code, 'end_wall_ns':time.time_ns(), 'end_mono_ns':time.monotonic_ns()})
            try: active['after'] = boundary()[0]
            except OSError: active['after'] = None
            try:
                if Path(active['file']).exists(): active['sample_sha256'] = digest(Path(active['file']))
            except OSError: pass
            record({'event':'sample', **active})
    after_sha = digest(runner)
    for second in (60, 180, 300, 450, 550):
        if second not in scheduled:
            record({'event':'sample', 'offset_s':second, 'usable':False, 'error':'not_reached'})
    record({'event':'stop', 'reason':reason or 'runner_exit', 'runner_exit':code,
            'runner_sha256_after':after_sha, 'stop_wall_ns':time.time_ns(), 'stop_mono_ns':time.monotonic_ns()})
    print(f'stop_reason={reason} runner_exit={code} sha256_after={after_sha}', file=log)
    events.close(); log.close()
if runner_sha != after_sha: sys.exit('runner changed during run')
if any(digest(Path(path)) != sha for path, sha in usable_hashes.items()): sys.exit('sample changed before seal')
seal = {'run_id':out.name, 'pid':p.pid, 'runner_sha256':runner_sha, 'events_sha256':digest(out / 'background-phase-events.jsonl'),
        'com1_sha256':digest(com) if com.exists() else None, 'usable_samples':usable_hashes}
temporary, final = out / 'background-phase-seal.partial', out / 'background-phase-seal.json'
with temporary.open('x') as f:
    json.dump(seal, f, sort_keys=True); f.write('\n'); f.flush(); os.fsync(f.fileno())
os.link(temporary, final); temporary.unlink()
sys.exit(128 + -code if code < 0 else code)

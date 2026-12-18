#!/usr/bin/python3
"""Bound Background and Horizon while taking non-overlapping host samples."""
import hashlib
import json
import os
import re
import secrets
import subprocess
import sys
import time
from pathlib import Path
from turbo_pc_map import main_thread_pcs, validate_sample

args = sys.argv[1:]
mode = os.environ.get('OD_HORIZON_DIAGNOSTIC_MODE', 'horizon')
if mode not in ('horizon', 'object_remover', 'hdr'): sys.exit('invalid Horizon diagnostic mode')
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
events = (out / 'horizon-phase-events.jsonl').open('x', buffering=1)
def record(event):
    events.write(json.dumps(event, sort_keys=True) + '\n')
    events.flush(); os.fsync(events.fileno())
try:
    p = subprocess.Popen([str(runner), *args], env=env)
except BaseException:
    events.close(); log.close(); raise
active = None
scheduled = set(); usable_hashes = {}; reason = None
windows = {'background': (1250, 1650, 2450, 3250), 'horizon': (1, 60)}
labels = {'background': 'Background Blur', 'horizon': 'Horizon Detection'}
if mode == 'object_remover':
    windows = {'horizon': (450, 1250, 2450, 3650), 'remover': (1, 60)}
    labels['remover'] = 'Object Remover'
if mode == 'hdr':
    windows = {'horizon': (250,), 'remover': (300,), 'hdr': (1, 60),
               'photo_filter': (1, 60), 'ray_tracer': (1, 60), 'structure_from_motion': (1, 60)}
    labels.update({'remover': 'Object Remover', 'hdr': 'HDR', 'photo_filter': 'Photo Filter',
                   'ray_tracer': 'Ray Tracer', 'structure_from_motion': 'Structure from Motion'})
    # After both valid samples, the watcher records a unique offer. Create
    # RUN_DIR/next-stage-approval.json atomically with exactly these fields:
    # {"run_id": RUN_DIR basename, "pid": runner PID, "stage": current label,
    #  "next_section": offered next label, "token": token from the offer}.
    # Each offer permits only that next section and a 7200s current-section cap.
    approval_path = out / 'next-stage-approval.json'
    offer = None
    approved = set()
    good_windows = set()
    previous_boundary = None


def boundary():
    data = com.read_bytes() if com.exists() else b''
    end = data.rfind(b'\n') + 1
    complete = data[:end]
    names = [m.group(1).decode('ascii', 'replace') for line in complete.splitlines()
             if (m := re.match(rb'^\s*Running ([^\r\n]+)', line))]
    return {'complete_bytes': end, 'complete_sha256': hashlib.sha256(complete).hexdigest(),
            'last_running': names[-1] if names else None}, names


def multi_core_seen():
    data = com.read_bytes() if com.exists() else b''
    return any(line.endswith(b'\n') and line.strip() == b'Multi-Core' for line in data.splitlines(keepends=True))


def fresh_approval_boundary(stage, label):
    fresh, names = boundary()
    if (p.poll() is not None or order(names) is not None or multi_core_seen()
        or not names or names[-1] != label): return 'invalid_offer_boundary'
    if previous_boundary is not None:
        prefix = com.read_bytes()[:previous_boundary['complete_bytes']]
        if len(prefix) != previous_boundary['complete_bytes'] or hashlib.sha256(prefix).hexdigest() != previous_boundary['complete_sha256']:
            return 'transcript_changed'
    _, names = boundary()
    if p.poll() is not None or order(names) is not None or multi_core_seen() or not names or names[-1] != label:
        return 'invalid_offer_boundary'
    now = time.monotonic()
    if now - launch >= 36000: return 'global_cap'
    if now - seen[stage] >= 180: return stage + '_cap'
    return None


def order(names):
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    stages = ['Object Detection', 'Background Blur', 'Horizon Detection']
    if mode in ('object_remover', 'hdr'): stages.append('Object Remover')
    if mode == 'hdr':
        stages += ['HDR', 'Photo Filter', 'Ray Tracer', 'Structure from Motion']
    index = 0
    for name in names:
        if index == 0 and name in earlier: continue
        if index < len(stages) and name == stages[index]:
            if mode == 'hdr' and index >= 5 and stages[index - 1] not in approved:
                return 'next_section'
            index += 1; continue
        return 'next_section' if index == len(stages) and name == ('HDR' if mode == 'object_remover' else 'Object Remover') else 'invalid_order'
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


def discard_active(error):
    global active
    entry = active
    child = entry['process']
    child_code = stop_child(child)
    active = None
    entry.pop('process')
    try:
        after = boundary()[0]
    except OSError:
        after = None
    entry.update({'usable':False, 'error':error, 'exit':child_code, 'after':after,
                  'end_wall_ns':time.time_ns(), 'end_mono_ns':time.monotonic_ns()})
    try:
        if Path(entry['file']).exists(): entry['sample_sha256'] = digest(Path(entry['file']))
    except OSError: pass
    record({'event':'sample', **entry})


try:
    priority = os.getpriority(os.PRIO_PROCESS, p.pid)
    launch_event = {'event':'launch', 'run_id':out.name, 'pid':p.pid, 'uid':os.getuid(), 'nice':priority,
                    'runner_path':str(runner), 'runner_sha256':runner_sha, 'runner_launch_wall_ns':launch_wall_ns, 'launch_mono':launch}
    if mode != 'horizon': launch_event['diagnostic_mode'] = mode
    record(launch_event)
    print(f'runner={runner} sha256_before={runner_sha} pid={p.pid} uid={os.getuid()} nice={priority} launch={launch}', file=log)
    if priority != -5: sys.exit('incorrect runner priority')
    seen = {}
    observed_names = []; observed_multi_core = False
    while p.poll() is None:
        before, names = boundary(); now = time.monotonic()
        reason = order(names)
        if mode == 'hdr':
            observed_names = names
            observed_multi_core = multi_core_seen()
            if observed_multi_core: reason = 'multi_core'
            if previous_boundary is not None:
                prefix = com.read_bytes()[:previous_boundary['complete_bytes']]
                if (len(prefix) != previous_boundary['complete_bytes'] or
                    hashlib.sha256(prefix).hexdigest() != previous_boundary['complete_sha256']):
                    reason = 'transcript_changed'
            previous_boundary = before
        marker_stages = [('Object Detection', 'object'), ('Background Blur', 'background'), ('Horizon Detection', 'horizon')]
        if mode in ('object_remover', 'hdr'): marker_stages.append(('Object Remover', 'remover'))
        if mode == 'hdr': marker_stages += [(labels[k], k) for k in ('hdr', 'photo_filter', 'ray_tracer', 'structure_from_motion')]
        if mode == 'hdr' and sum(name in names and key not in seen for name, key in marker_stages) > 1:
            reason = 'missed_marker'
        if mode == 'hdr' and reason is None:
            for index, (name, key) in enumerate(marker_stages):
                if name in names and key not in seen and index:
                    prior_name, prior = marker_stages[index - 1]
                    cap = {'object':600, 'background':3600, 'horizon':4500, 'remover':5400}.get(prior)
                    if cap is None: cap = 7200 if prior_name in approved else 180
                    if prior in seen and now - seen[prior] >= cap:
                        reason = prior + '_cap'
        for name, key in marker_stages:
            if mode == 'hdr' and reason is not None: break
            if name in names and key not in seen:
                seen[key] = now; print(f'{key}_start={now}', file=log)
                record({'event':'marker', 'stage':key, 'observed_mono_ns':int(now*1_000_000_000), 'boundary':before})
        if reason is None and now - launch >= (36000 if mode == 'hdr' else 9900 if mode == 'object_remover' else 5400): reason = 'global_cap'
        if reason is None and 'object' in seen and 'background' not in seen and now - seen['object'] >= 600: reason = 'object_cap'
        if reason is None and 'background' in seen and 'horizon' not in seen and now - seen['background'] >= 3600: reason = 'background_cap'
        if reason is None and 'horizon' in seen and 'remover' not in seen and now - seen['horizon'] >= (4500 if mode in ('object_remover', 'hdr') else 180): reason = 'horizon_cap'
        if reason is None and 'remover' in seen and 'hdr' not in seen and now - seen['remover'] >= (5400 if mode == 'hdr' else 180): reason = 'remover_cap'
        if mode == 'hdr':
            current_stage = next((k for k in ('structure_from_motion', 'ray_tracer', 'photo_filter', 'hdr') if k in seen), None)
            if reason is None and current_stage and now - seen[current_stage] >= (7200 if labels[current_stage] in approved else 180): reason = current_stage + '_cap'
            if reason is None and (approval_path.exists() or approval_path.is_symlink()):
                try:
                    if offer is None or current_stage is None or labels[current_stage] != offer['stage']:
                        raise ValueError('approval before offer or after boundary')
                    fd = os.open(approval_path, os.O_RDONLY | os.O_NOFOLLOW)
                    with os.fdopen(fd) as f:
                        payload = json.load(f)
                    if payload != offer: raise ValueError('approval identity mismatch')
                    if any(digest(Path(path)) != sha for path, sha in usable_hashes.items()):
                        raise ValueError('sample changed before approval')
                    approval_path.unlink()
                    fresh_reason = fresh_approval_boundary(current_stage, offer['stage'])
                    if fresh_reason is not None:
                        reason = fresh_reason
                        break
                    approved.add(offer['stage'])
                    record({'event':'approval', **offer, 'observed_mono_ns':time.monotonic_ns()})
                    offer = None
                except (OSError, ValueError, UnicodeError, json.JSONDecodeError):
                    reason = 'invalid_approval'
        if reason: break
        stage = (current_stage if mode == 'hdr' and current_stage else 'remover' if 'remover' in seen else 'horizon' if 'horizon' in seen else 'background' if 'background' in seen and mode == 'horizon' else None)
        if active is not None and active['stage'] != stage:
            discard_active('stage_changed')
        if active is not None and active['process'].poll() is None and time.monotonic_ns() - active['start_mono_ns'] > 8_000_000_000:
            discard_active('timeout')
        if active is not None and active['process'].poll() is not None:
            entry = active
            child = entry.pop('process')
            active = None
            end_wall_ns, end_ns = time.time_ns(), time.monotonic_ns()
            after, fresh = boundary()
            entry.update({'end_wall_ns':end_wall_ns, 'end_mono_ns':end_ns, 'after':after, 'exit':child.returncode})
            try:
                current = com.read_bytes()
                if (entry['before']['complete_bytes'] > after['complete_bytes'] or
                    hashlib.sha256(current[:entry['before']['complete_bytes']]).hexdigest() != entry['before']['complete_sha256'] or
                    hashlib.sha256(current[:after['complete_bytes']]).hexdigest() != after['complete_sha256']):
                    raise ValueError('transcript changed during sample')
                if (child.returncode != 0 or p.poll() is not None or order(fresh) is not None or
                    not fresh or fresh[-1] != labels[entry['stage']] or not 3_500_000_000 <= end_ns - entry['start_mono_ns'] <= 8_000_000_000):
                    raise ValueError('boundary, duration or exit')
                with Path(entry['file']).open('rb') as f:
                    sample_bytes = f.read(); os.fsync(f.fileno())
                entry['sample_sha256'] = hashlib.sha256(sample_bytes).hexdigest()
                text = validate_sample(sample_bytes, entry)
                total, pcs = main_thread_pcs(text)
                entry.update({'usable':True, 'main_total':total, 'anonymous':sum(pcs.values()), 'anonymous_pcs':len(pcs)})
                usable_hashes[entry['file']] = entry['sample_sha256']
                if mode == 'hdr': good_windows.add((entry['stage'], entry['offset_s']))
            except (ValueError, KeyError, OSError, UnicodeError) as error:
                entry.update({'usable':False, 'error':str(error)})
                try:
                    if Path(entry['file']).exists(): entry['sample_sha256'] = digest(Path(entry['file']))
                except OSError: pass
            record({'event':'sample', **entry})
        if stage is not None:
            elapsed = now - seen[stage]
            for second in windows[stage]:
                key = (stage, second)
                if key in scheduled or elapsed < second: continue
                scheduled.add(key)
                fresh_before, fresh_names = boundary(); fresh_now = time.monotonic()
                if p.poll() is not None or order(fresh_names) is not None or not fresh_names or fresh_names[-1] != labels[stage]:
                    record({'event':'sample', 'stage':stage, 'offset_s':second, 'usable':False, 'error':'boundary_before_start'})
                    if p.poll() is None and order(fresh_names) is None and fresh_names:
                        if stage == 'background' and fresh_names[-1] == labels['horizon']: continue
                        if stage == 'horizon' and mode in ('object_remover', 'hdr') and fresh_names[-1] == labels['remover']: break
                    reason = 'stage_changed_before_start'; break
                if active is not None or fresh_now - seen[stage] > second + 2:
                    record({'event':'sample', 'stage':stage, 'offset_s':second, 'usable':False, 'error':'missed_or_overlap', 'observed_mono':fresh_now}); continue
                path = out / f'horizon-phase-{stage}-{second}s.txt'
                start_wall_ns, start_ns = time.time_ns(), time.monotonic_ns()
                child = subprocess.Popen(['/usr/bin/sample', str(p.pid), '4', '-file', str(path)], stdout=log, stderr=log)
                active = {'stage':stage, 'offset_s':second, 'file':str(path), 'pid':p.pid, 'runner_sha256':runner_sha,
                          'runner_launch_wall_ns':launch_wall_ns, 'start_wall_ns':start_wall_ns,
                          'start_mono_ns':start_ns, 'before':fresh_before, 'process':child}
                record({'event':'sample_start', **{k:v for k,v in active.items() if k != 'process'}})
                print(f'{stage}_sample_{second}_start_mono_ns={start_ns}', file=log)
        if reason: break
        if mode == 'hdr' and current_stage and current_stage != 'structure_from_motion' and labels[current_stage] not in approved and offer is None and all((current_stage, second) in good_windows for second in (1, 60)):
            fresh_reason = fresh_approval_boundary(current_stage, labels[current_stage])
            if fresh_reason is not None:
                reason = fresh_reason; break
            chain = ('hdr', 'photo_filter', 'ray_tracer', 'structure_from_motion')
            nxt = chain[chain.index(current_stage) + 1]
            offer = {'run_id':out.name, 'pid':p.pid, 'stage':labels[current_stage], 'next_section':labels[nxt], 'token':secrets.token_hex(16)}
            record({'event':'approval_offer', **offer, 'observed_mono_ns':time.monotonic_ns()})
        time.sleep(.1)
finally:
    stop_request_ns = time.monotonic_ns()
    try:
        code = stop_child(p)
    finally:
        if active is not None:
            discard_active('interrupted')
    after_sha = digest(runner)
    terminal = None
    if mode == 'hdr':
        terminal, final_names = boundary()
        final_multi_core = multi_core_seen()
        final_data = com.read_bytes() if com.exists() else b''
        previous_prefix = final_data[:previous_boundary['complete_bytes']] if previous_boundary is not None else b''
        if (final_names != observed_names or final_multi_core != observed_multi_core
            or (final_data and not final_data.endswith(b'\n'))
            or (previous_boundary is not None and (len(previous_prefix) != previous_boundary['complete_bytes']
                or hashlib.sha256(previous_prefix).hexdigest() != previous_boundary['complete_sha256']))):
            reason = 'terminal_boundary_changed'
        terminal['multi_core'] = final_multi_core
    for stage, offsets in windows.items():
        for second in offsets:
            if (stage, second) not in scheduled:
                record({'event':'sample', 'stage':stage, 'offset_s':second, 'usable':False, 'error':'not_reached'})
    stop_event = {'event':'stop', 'reason':reason or 'runner_exit', 'runner_exit':code,
                  'runner_sha256_after':after_sha, 'stop_wall_ns':time.time_ns(), 'stop_mono_ns':time.monotonic_ns()}
    if terminal is not None:
        stop_event['boundary'] = terminal
        stop_event['stop_request_mono_ns'] = stop_request_ns
    record(stop_event)
    print(f'stop_reason={reason} runner_exit={code} sha256_after={after_sha}', file=log)
    events.close(); log.close()
if runner_sha != after_sha: sys.exit('runner changed during run')
if any(digest(Path(path)) != sha for path, sha in usable_hashes.items()): sys.exit('sample changed before seal')
seal = {'run_id':out.name, 'pid':p.pid, 'runner_sha256':runner_sha, 'events_sha256':digest(out / 'horizon-phase-events.jsonl'),
        'com1_sha256':digest(com) if com.exists() else None, 'usable_samples':usable_hashes}
temporary, final = out / 'horizon-phase-seal.partial', out / 'horizon-phase-seal.json'
with temporary.open('x') as f:
    json.dump(seal, f, sort_keys=True); f.write('\n'); f.flush(); os.fsync(f.fileno())
os.link(temporary, final); temporary.unlink()
sys.exit(128 + -code if code < 0 else code)

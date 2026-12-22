#!/usr/bin/python3
"""Bound a diagnostic Background sample and same-process JIT publication snapshot."""
import hashlib
import json
import os
import re
import shutil
import socket
import stat
import subprocess
import sys
import time
from pathlib import Path
from turbo_pc_map import correlate_causal, correlate_detail, main_thread_pcs, validate_causal_bounds, validate_horizon_transcript, validate_retired_pre, validate_sample

args = sys.argv[1:]
if args.count('--turbo-profile') != 1 or any(a.split('=', 1)[0] in {'--turbo-stats', '--op-histogram-out', '--sample-rip', '--mark-rip'} for a in args):
    sys.exit('one turbo profile and no other diagnostic arguments required')
com = Path(args[args.index('--com1-live') + 1]); out = com.parent
sample_via_sudo = os.environ.get('OD_SAMPLE_VIA_SUDO_NICE')
if sample_via_sudo not in (None, '1'): sys.exit('invalid OD_SAMPLE_VIA_SUDO_NICE')
if sample_via_sudo == '1' and shutil.which('sudo') is None: sys.exit('sudo is required for privileged sample capture')
runner = Path(os.environ['OD_SECTION_RUNNER'])
source = Path(os.environ['OD_PC_SNAPSHOT_SOURCE_MANIFEST'])
detail_target = os.environ.get('OD_BACKGROUND_PC_DETAIL_TARGET')
if detail_target is not None and not re.fullmatch(r'0x[0-9a-f]+', detail_target): sys.exit('invalid detail target')
trigger = os.environ.get('OD_BACKGROUND_PC_TRIGGER')
if trigger not in (None, 'retired') or (trigger == 'retired' and detail_target is None): sys.exit('invalid trigger')
section = os.environ.get('OD_BACKGROUND_PC_SECTION')
if section not in (None, 'horizon', 'object_remover') or (section is not None and (trigger is not None or detail_target is not None)): sys.exit('invalid section')
wall_override = os.environ.get('OD_BACKGROUND_PC_WALL_OFFSET')
if (wall_override not in (None, '180', '315', '450', '60') or (wall_override is not None and trigger is not None)
    or (section is not None) != (wall_override == '60')): sys.exit('invalid wall offset')
wall_offset = int(wall_override or '315')
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
if os.getuid() == 0 or os.geteuid() != os.getuid(): sys.exit('ordinary user required')
runner_sha, source_sha = digest(runner), digest(source)
base = out / 'background-pc'; sample_path = out / 'background-pc-sample.txt'
env = os.environ.copy()
for key in ('OD_COM1_LF_TRACE_OUT', 'OD_BACKGROUND_SLOW_WINDOW_OUT', 'OD_TURBO_PC_DETAIL_RIP'):
    env.pop(key, None)
env.update({'OD_TURBO_PC_MAP_OUT': str(out / 'publication-log'), 'OD_BACKGROUND_PC_SNAPSHOT_OUT': str(base),
            'OD_TURBO_PC_MAP_RUNNER_SHA256': runner_sha, 'OD_TURBO_PC_MAP_SOURCE_SHA256': source_sha})
if detail_target is not None: env['OD_TURBO_PC_DETAIL_RIP'] = detail_target
anchor_wall, anchor_mono = time.time_ns(), time.monotonic_ns()
launch_wall = time.time_ns(); launch = time.monotonic()
parent_socket, child_socket = socket.socketpair()
env['OD_BACKGROUND_PC_REQUEST_FD'] = str(child_socket.fileno())
try:
    p = subprocess.Popen([str(runner), *args], env=env, pass_fds=(child_socket.fileno(),))
except BaseException:
    parent_socket.close(); raise
finally:
    child_socket.close()
sample = None; sample_done = False; bounds = None; reason = None; validated_bounds = None
pre = None; pre_sha = None; pre_seen_ns = None; request_sent_ns = None

def markers():
    data = com.read_bytes() if com.exists() else b''
    names = [m.group(1).decode('ascii', 'replace') for line in data.splitlines(keepends=True)
             if line.endswith(b'\n') if (m := re.match(rb'^\s*Running ([^\r\n]+)', line))]
    return data, names

def valid_order(names):
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer', 'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    if 'Object Detection' not in names: return all(name in earlier for name in names)
    index = names.index('Object Detection')
    suffix = names[index + 1:]
    stages = ['Background Blur'] + (['Horizon Detection'] if section else []) + (['Object Remover'] if section == 'object_remover' else [])
    allowed = [stages[:n] for n in range(len(stages) + 1)]
    return all(name in earlier for name in names[:index]) and suffix in allowed

def write_observation(name, data):
    final = out / name
    temporary = out / (name + '.partial')
    with temporary.open('x') as f:
        json.dump(data, f, indent=2); f.write('\n'); f.flush(); os.fsync(f.fileno())
    os.link(temporary, final)
    temporary.unlink()

try:
    log = (out / 'section-observation.txt').open('w', buffering=1)
    priority = os.getpriority(os.PRIO_PROCESS, p.pid)
    print(f'runner={runner} pid={p.pid} uid={os.getuid()} nice={priority} runner_sha256={runner_sha} source_sha256={source_sha} launch={launch}', file=log)
    if priority != -5: sys.exit('incorrect runner priority')
    object_start = background_start = background_seen_ns = horizon_start = horizon_seen_ns = remover_start = remover_seen_ns = None
    while p.poll() is None:
        data, names = markers(); now = time.monotonic()
        if not valid_order(names): reason = 'invalid_or_later_marker'
        if 'Object Detection' in names and object_start is None:
            object_start = now; print(f'object_start={now}', file=log)
        if 'Background Blur' in names and background_start is None:
            background_start = now; background_seen_ns = time.monotonic_ns(); print(f'background_start={now}', file=log)
        if 'Horizon Detection' in names and horizon_start is None:
            horizon_seen_ns = time.monotonic_ns(); horizon_start = horizon_seen_ns / 1_000_000_000; print(f'horizon_start={horizon_start}', file=log)
        if 'Object Remover' in names and remover_start is None:
            remover_seen_ns = time.monotonic_ns(); remover_start = remover_seen_ns / 1_000_000_000; print(f'remover_start={remover_start}', file=log)
        target_name, target_seen_ns = {'horizon': ('Horizon Detection', horizon_seen_ns), 'object_remover': ('Object Remover', remover_seen_ns), None: ('Background Blur', background_seen_ns)}[section]
        if reason is None and now - launch >= (9900 if section == 'object_remover' else 5400 if section == 'horizon' else 2400 if wall_offset == 450 else 3000): reason = 'global_cap'
        if reason is None and object_start is not None and background_start is None and now - object_start >= 600: reason = 'object_cap'
        if reason is None and background_start is not None and horizon_start is None and now - background_start >= (3600 if section is not None else 600): reason = 'background_cap'
        if reason is None and horizon_start is not None and remover_start is None and now - horizon_start >= (4500 if section == 'object_remover' else 180): reason = 'horizon_cap'
        if reason is None and remover_start is not None and now - remover_start >= 180: reason = 'remover_cap'
        if reason: print(f'stop_reason={reason} stop_time={now}', file=log); break
        pre_path = base.with_suffix('.pre')
        if pre is None and pre_path.exists():
            try:
                pre_bytes = pre_path.read_bytes(); pre_lines = pre_bytes.decode().splitlines()
                candidate = dict(item.split('=', 1) for item in pre_lines[1].split())
                offset = int(candidate['marker_offset'])
                if not (pre_lines[0] == 'background-pc-pre-v1' and candidate['run_id'] == out.name
                        and int(candidate['pid']) == p.pid and candidate['runner_sha256'] == runner_sha
                        and candidate['source_sha256'] == source_sha and 0 <= offset < len(data)
                        and data[offset:offset+1] == b'\n' and data[:offset+1].splitlines()[-1].strip() == ('Running ' + target_name).encode()
                        and 0 <= int(candidate['marker_retired']) <= int(candidate['pre_retired'])
                        and ((trigger == 'retired' and candidate.get('trigger') == 'retired') or
                             (trigger is None and wall_offset == 315 and 'trigger' not in candidate and 310_000_000_000 <= int(candidate['pre_ns']) <= 313_000_000_000) or
                             (trigger is None and wall_offset in (60, 180, 450) and candidate.get('section') == section and candidate.get('trigger') == 'wall' and candidate.get('sample_offset') == str(wall_offset) and candidate.get('pre_offset') == str(wall_offset - 5) and (wall_offset - 5) * 1_000_000_000 <= int(candidate['pre_ns']) <= (wall_offset - 2) * 1_000_000_000))
                        and names[-1] == target_name and p.poll() is None):
                    raise ValueError('pre checkpoint identity mismatch')
                if trigger == 'retired': validate_retired_pre(candidate)
                pre = candidate; pre_sha = hashlib.sha256(pre_bytes).hexdigest(); pre_seen_ns = time.monotonic_ns()
                print(f'pre_seen={time.monotonic()} pre_sha256={pre_sha}', file=log)
            except (ValueError, KeyError, IndexError, OSError) as error:
                reason = 'invalid_pre'; print(f'pre_error={error}', file=log); break
        wall_elapsed_ns = time.monotonic_ns() - target_seen_ns if target_seen_ns is not None else None
        if wall_offset in (60, 180, 450) and trigger is None and wall_elapsed_ns is not None and pre is None and wall_elapsed_ns >= wall_offset * 1_000_000_000:
            reason = 'pre_timeout'; print(f'stop_reason={reason}', file=log); break
        if wall_offset in (60, 180, 450) and trigger is None and wall_elapsed_ns is not None and sample is None and wall_elapsed_ns > (wall_offset + 2) * 1_000_000_000:
            reason = 'missed_sample'; print(f'stop_reason={reason}', file=log); break
        if target_seen_ns is not None and pre is not None and sample is None and (trigger == 'retired' or (wall_offset in (60, 180, 450) and wall_elapsed_ns >= wall_offset * 1_000_000_000) or (wall_offset == 315 and now - background_start >= 315)):
            bounds = {'pid': p.pid, 'runner_sha256': runner_sha, 'source_sha256': source_sha,
                      'runner_launch_wall_ns': launch_wall, 'anchor_wall_ns': anchor_wall,
                      'anchor_mono_ns': anchor_mono, 'start_wall_ns': time.time_ns(), 'start_mono_ns': time.monotonic_ns()}
            sample_cmd = (['sudo', '-n', 'nice', '-n', '0', '/usr/bin/sample', str(p.pid), '4', '-file', str(sample_path)]
                          if sample_via_sudo == '1' else ['/usr/bin/sample', str(p.pid), '4', '-file', str(sample_path)])
            print(f'sample_argv={json.dumps(sample_cmd)}', file=log)
            sample = subprocess.Popen(sample_cmd, stdout=log, stderr=log)
            if wall_offset in (60, 180, 450) and trigger is None:
                bounds['sample_spawn_end_mono_ns'] = time.monotonic_ns()
                if bounds['sample_spawn_end_mono_ns'] > target_seen_ns + (wall_offset + 2) * 1_000_000_000:
                    reason = 'missed_sample'; print(f'stop_reason={reason}', file=log); break
            print(f'sample_start={bounds["start_mono_ns"] / 1_000_000_000}', file=log)
        if (trigger == 'retired' or (wall_offset in (60, 180, 450) and trigger is None)) and sample is not None and not sample_done and sample.poll() is None and time.monotonic_ns() - bounds['start_mono_ns'] > 8_000_000_000:
            reason = 'sample_timeout'; print(f'stop_reason={reason}', file=log); break
        if sample is not None and not sample_done and sample.poll() is not None:
            print(f'sample_exit={sample.returncode}', file=log)
            bounds['end_wall_ns'] = time.time_ns(); bounds['end_mono_ns'] = time.monotonic_ns()
            _, fresh = markers()
            sample_stat = sample_path.stat() if sample_path.exists() else None
            sample_readable = sample_stat is not None and os.access(sample_path, os.R_OK)
            sample_mode = format(stat.S_IMODE(sample_stat.st_mode), '04o') if sample_stat is not None else 'missing'
            sample_uid = sample_stat.st_uid if sample_stat is not None else 'missing'
            print(f'sample_file_mode={sample_mode} sample_file_uid={sample_uid} sample_file_readable={str(sample_readable).lower()}', file=log)
            if sample.returncode == 0 and not sample_readable:
                reason = 'sample_unreadable'; print(f'stop_reason={reason}', file=log); break
            if (sample.returncode != 0 or not sample_path.exists() or p.poll() is not None or
                not valid_order(fresh) or not fresh or fresh[-1] != target_name or
                not 3_500_000_000 <= bounds['end_mono_ns'] - bounds['start_mono_ns'] <= 8_000_000_000):
                reason = 'invalid_sample'; print(f'stop_reason={reason}', file=log); break
            sample_bytes = sample_path.read_bytes()
            bounds['sample_sha256'] = hashlib.sha256(sample_bytes).hexdigest()
            write_observation('background-pc-sample-clock.json', bounds)
            sample_text = validate_sample(sample_bytes, bounds)
            total, pcs = main_thread_pcs(sample_text)
            sample_done = True
            print(f'sample_done={time.monotonic()} main_total={total} anonymous_pcs={len(pcs)}', file=log)
        if sample_done and request_sent_ns is None and time.monotonic_ns() - bounds['end_mono_ns'] >= 100_000_000:
            _, fresh = markers()
            if (p.poll() is not None or not valid_order(fresh) or not fresh or fresh[-1] != target_name
                or digest(pre_path) != pre_sha or time.monotonic_ns() - bounds['end_mono_ns'] > 3_000_000_000):
                reason = 'invalid_request'; print(f'stop_reason={reason}', file=log); break
            parent_socket.sendall(b'S'); parent_socket.shutdown(socket.SHUT_WR)
            request_sent_ns = time.monotonic_ns()
            print(f'request_sent_mono_ns={request_sent_ns}', file=log)
        ready_path, map_path = base.with_suffix('.ready'), base.with_suffix('.map')
        if (trigger == 'retired' or (wall_offset in (60, 180, 450) and trigger is None)) and request_sent_ns is not None and time.monotonic_ns() - request_sent_ns > 10_000_000_000 and not ready_path.exists():
            reason = 'post_timeout'; print(f'stop_reason={reason}', file=log); break
        if ready_path.exists():
            try:
                ready_bytes = ready_path.read_bytes()
                lines = ready_bytes.decode().splitlines()
                fields = dict(item.split('=', 1) for item in lines[1].split())
                offset = int(fields['marker_offset']); snapshot_ns = int(fields['snapshot_ns'])
                map_bytes = map_path.read_bytes(); map_lines = map_bytes.decode().splitlines()
                clock_observation = {'run_id': out.name, 'pid': p.pid, 'sample_bounds': bounds,
                                     'map_sha256_observed': hashlib.sha256(map_bytes).hexdigest()}
                try:
                    map_header = dict(item.split('=', 1) for item in map_lines[0].split()[1:])
                    map_footer = dict(item.split('=', 1) for item in map_lines[-1].split()[1:])
                    map_anchor = int(map_header['anchor_wall_ns'])
                    footer_wall, footer_mono = int(map_footer['wall_ns']), int(map_footer['mono_ns'])
                    clock_observation.update({'map_anchor_wall_ns': map_anchor, 'map_footer_wall_ns': footer_wall,
                        'map_footer_mono_ns': footer_mono,
                        'map_footer_wall_minus_mono_ns': footer_wall - map_anchor - footer_mono})
                except (ValueError, KeyError, IndexError):
                    clock_observation['map_clock_error'] = 'missing or malformed map clock fields'
                if bounds is not None and 'end_wall_ns' in bounds:
                    clock_observation['sample_start_wall_minus_mono_ns'] = (bounds['start_wall_ns'] - anchor_wall) - (bounds['start_mono_ns'] - anchor_mono)
                    clock_observation['sample_end_wall_minus_mono_ns'] = (bounds['end_wall_ns'] - anchor_wall) - (bounds['end_mono_ns'] - anchor_mono)
                write_observation('background-pc-map-clock.json', clock_observation)
                ready_seen_ns = time.monotonic_ns()
                valid = (sample_done and request_sent_ns is not None and pre is not None
                         and lines[0] == 'background-pc-snapshot-v2' and fields['run_id'] == out.name
                         and int(fields['pid']) == p.pid and fields['runner_sha256'] == runner_sha
                         and fields['source_sha256'] == source_sha and fields['map_sha256'] == hashlib.sha256(map_bytes).hexdigest()
                         and 0 <= offset < len(data) and data[offset:offset + 1] == b'\n'
                         and data[:offset + 1].splitlines()[-1].strip() == ('Running ' + target_name).encode()
                         and 0 <= int(fields['marker_retired']) <= int(fields['snapshot_retired'])
                         and ((trigger == 'retired' and fields.get('trigger') == 'retired') or
                              (trigger is None and wall_offset == 315 and 'trigger' not in fields and 315_000_000_000 <= snapshot_ns <= 340_000_000_000) or
                              (trigger is None and wall_offset in (60, 180, 450) and fields.get('section') == section and fields.get('trigger') == 'wall' and wall_offset * 1_000_000_000 <= snapshot_ns <= (wall_offset + 25) * 1_000_000_000))
                         and all(fields[k] == pre[k] for k in ('marker_offset', 'marker_retired', 'pre_mono', 'pre_seq', 'pre_gen', 'anchor_wall', 'engine', 'arena_base'))
                         and int(pre['pre_retired']) <= int(fields['snapshot_retired'])
                         and pre_seen_ns <= bounds['start_mono_ns'] < bounds['end_mono_ns']
                         and bounds['end_mono_ns'] + 100_000_000 <= request_sent_ns <= ready_seen_ns
                         and ready_seen_ns - request_sent_ns <= 10_000_000_000
                         and ready_seen_ns - pre_seen_ns <= 30_000_000_000
                         and names[-1] == target_name and p.poll() is None)
                if not valid: raise ValueError('ready identity or marker mismatch')
                bounds['map_sha256'] = fields['map_sha256']
                bounds['run_id'] = out.name; bounds['ready_sha256'] = hashlib.sha256(ready_bytes).hexdigest()
                bounds['pre_sha256'] = pre_sha; bounds['pre'] = pre; bounds['post'] = fields
                bounds['mode'] = 'causal-v1'; bounds['pre_seen_mono_ns'] = pre_seen_ns; bounds['request_sent_mono_ns'] = request_sent_ns
                bounds['post_seen_mono_ns'] = ready_seen_ns
                if wall_offset in (60, 180, 450) and trigger is None:
                    if section is not None:
                        bounds['section'] = section; bounds[section + '_seen_mono_ns'] = target_seen_ns
                    else:
                        bounds['background_seen_mono_ns'] = background_seen_ns
                    bounds['wall_sample_offset'] = wall_offset
                validate_causal_bounds(bounds, pre_bytes, ready_bytes)
                owners = correlate_causal(map_lines, pcs, pre, fields, p.pid, runner_sha, source_sha)
                if detail_target is not None:
                    detail_bytes = base.with_suffix('.detail').read_bytes()
                    if fields['detail_target'] != detail_target or hashlib.sha256(detail_bytes).hexdigest() != fields['detail_sha256']:
                        raise ValueError('detail identity or digest mismatch')
                    detail = correlate_detail(detail_bytes.decode().splitlines(), map_lines, owners, bounds)
                    bounds['detail_sha256'] = fields['detail_sha256']; bounds['detail_target'] = detail_target
                    bounds['detail_regions'] = sum(pcs[pc] for pc in pcs if detail[pc][0] == 'region')
                    if not bounds['detail_regions']: raise ValueError('target detail unavailable or evicted')
                _, fresh = markers()
                if p.poll() is not None or not valid_order(fresh) or not fresh or fresh[-1] != target_name:
                    raise ValueError('section changed during validation')
                bounds['main_total'] = total
                bounds['mapped'] = sum(count for pc, count in pcs.items() if owners[pc][0] == 'block')
                bounds['ambiguous'] = sum(count for pc, count in pcs.items() if owners[pc][0] == 'ambiguous')
                validated_bounds = bounds.copy()
                reason = 'snapshot_ready'
            except (ValueError, KeyError, IndexError, OSError) as error:
                print(f'snapshot_error={error}', file=log); reason = 'invalid_snapshot'
            logged_reason = 'snapshot_pending_seal' if reason == 'snapshot_ready' else reason
            print(f'stop_reason={logged_reason} stop_time={time.monotonic()}', file=log); break
        time.sleep(.1)
finally:
    parent_socket.close()
    if p.poll() is None:
        try: p.terminate()
        except ProcessLookupError: pass
    try: code = p.wait(timeout=2)
    except subprocess.TimeoutExpired:
        try: p.kill()
        except ProcessLookupError: pass
        code = p.wait(timeout=2)
    if sample is not None and sample.poll() is None:
        try: sample.terminate()
        except ProcessLookupError: pass
        try: sample.wait(timeout=2)
        except subprocess.TimeoutExpired:
            try: sample.kill()
            except ProcessLookupError: pass
            sample.wait(timeout=2)
after = digest(runner); source_after = digest(source)
print(f'runner_exit={code} runner_sha256_after={after} source_sha256_after={source_after}', file=log)
if after != runner_sha or source_after != source_sha: sys.exit('runner or source manifest changed during run')
if validated_bounds is not None:
    if section is not None:
        if com.name != 'com1-live.txt': sys.exit('invalid section COM1 path')
        transcript = com.read_bytes()
        validated_bounds['com1_sha256'] = hashlib.sha256(transcript).hexdigest()
        validate_horizon_transcript(transcript, validated_bounds)
    if (digest(sample_path) != validated_bounds['sample_sha256'] or
        digest(base.with_suffix('.map')) != validated_bounds['map_sha256'] or
        digest(base.with_suffix('.ready')) != validated_bounds['ready_sha256'] or
        digest(base.with_suffix('.pre')) != validated_bounds['pre_sha256']):
        sys.exit('sample, map or ready changed before sealing')
    if detail_target is not None and digest(base.with_suffix('.detail')) != validated_bounds['detail_sha256']:
        sys.exit('detail changed before sealing')
    with (out / 'background-pc-bounds.json').open('x') as f:
        json.dump(validated_bounds, f, indent=2); f.write('\n')
    print('stop_reason=snapshot_ready', file=log)
sys.exit(128 + -code if code < 0 else code)

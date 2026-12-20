#!/usr/bin/python3
"""Bound an ISSUE-861 diagnostic, preserving natural fault capture and shutdown."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

SIGNATURE = '410fb64610a8010f85f9feffff'
SINGLE = ('File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer', 'Photo Library',
          'Clang', 'Text Processing', 'Asset Compression', 'Object Detection', 'Background Blur',
          'Horizon Detection', 'Object Remover', 'HDR', 'Photo Filter', 'Ray Tracer', 'Structure from Motion')
MULTI = SINGLE[:8]
EXPECTED = [('heading', 'Single-Core')] + [('running', x) for x in SINGLE] + [('heading', 'Multi-Core')] + [('running', x) for x in MULTI]


def arguments(args):
    values = {'--image':1, '--disk':2, '--disk-write-cache':1, '--nvram-in':1, '--nvram-out':1,
              '--com1-out':1, '--com1-live':1, '--budget':1, '--ram-mib':1, '--cpu-loop':1,
              '--guest':1, '--msr-unknown':1, '--page-fault-signature':1, '--vcpus':1}
    flags = {'--nvme-pci', '--parallel'}
    optional_flags = {'--stop-snapshot'}
    if not args or args[0] != 'boot-firmware': raise ValueError('boot-firmware required')
    found = {}; i = 1
    while i < len(args):
        key = args[i]
        if key in flags or key in optional_flags:
            found.setdefault(key, []).append(True); i += 1
        elif key in values and i + 1 < len(args) and not args[i+1].startswith('--'):
            found.setdefault(key, []).append(args[i+1]); i += 2
        else: raise ValueError('unexpected or malformed runner argument')
    if any(len(found.get(k, [])) != n for k,n in values.items()) or any(len(found.get(k, [])) != 1 for k in flags):
        raise ValueError('missing or duplicate argument')
    if any(len(found.get(k, [])) > 1 for k in optional_flags):
        raise ValueError('duplicate optional argument')
    for key, expected in {'--budget':'6000000000000', '--ram-mib':'4096', '--cpu-loop':'unified',
                          '--guest':'windows', '--msr-unknown':'gp', '--page-fault-signature':SIGNATURE,
                          '--vcpus':'4'}.items():
        if found[key] != [expected]: raise ValueError('incorrect diagnostic configuration')
    live = Path(found['--com1-live'][0]); out = live.parent
    if live.name != 'com1-live.txt' or Path(found['--com1-out'][0]) != out/'com1.bin' or Path(found['--nvram-out'][0]) != out/'nvram.out':
        raise ValueError('invalid output paths')
    if ([Path(x) for x in found['--disk']] != [out/'esp.raw', out/'working.raw']
        or Path(found['--disk-write-cache'][0]) != out/'working.raw'
        or Path(found['--nvram-in'][0]) != out/'seed.nv'):
        raise ValueError('invalid run disk or seed paths')
    fresh = (live, out/'com1.bin', out/'nvram.out', out/'multicore-asset-events.jsonl',
             out/'multicore-asset-observation.txt',
             *((out/'stop-snapshot.json',) if found.get('--stop-snapshot') else ()))
    if any(p.exists() or p.is_symlink() for p in fresh): raise ValueError('output path is not fresh')
    return live


def digest(data): return hashlib.sha256(data).hexdigest()


def stop_child(child):
    if child.poll() is None:
        try: child.terminate()
        except ProcessLookupError: pass
    try: return child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        try: child.kill()
        except ProcessLookupError: pass
        return child.wait(timeout=2)


def main():
    args = sys.argv[1:]
    try: com = arguments(args)
    except ValueError as error: sys.exit(str(error))
    if os.getuid() == 0 or os.geteuid() != os.getuid(): sys.exit('ordinary user required')
    runner = Path(os.environ['OD_SECTION_RUNNER']); runner_sha = digest(runner.read_bytes()); out = com.parent
    env = os.environ.copy()
    for key in ('OD_FPSR_MICRO_DIAG', 'OD_COM1_LF_TRACE_OUT', 'OD_BACKGROUND_SLOW_WINDOW_OUT', 'OD_BACKGROUND_SLOW_SECTION',
                'OD_TURBO_PC_MAP_OUT', 'OD_TURBO_PC_DETAIL_RIP', 'OD_TURBO_PC_MAP_RUNNER_SHA256',
                'OD_TURBO_PC_MAP_SOURCE_SHA256', 'OD_BACKGROUND_PC_SNAPSHOT_OUT', 'OD_BACKGROUND_PC_TRIGGER',
                'OD_BACKGROUND_PC_DETAIL_TARGET', 'OD_BACKGROUND_PC_REQUEST_FD', 'OD_BACKGROUND_PC_WALL_OFFSET',
                'OD_BACKGROUND_PC_SECTION', 'OD_FETCH_CACHE_STATS', 'OD_FETCH_CACHE_SWEEP', 'OD_FETCH_CACHE_TAG'):
        env.pop(key, None)
    events = (out/'multicore-asset-events.jsonl').open('x', buffering=1)
    log = (out/'multicore-asset-observation.txt').open('x', buffering=1)
    def record(event):
        events.write(json.dumps(event, sort_keys=True)+'\n'); events.flush(); os.fsync(events.fileno())
    launch = time.monotonic(); reason = None; child = None; processed = b''; stage = 0; section_since = None; drain_since = None
    observed = []; terminal_item = None
    try:
        runner_args = [*args]
        if '--stop-snapshot' in runner_args:
            runner_args.remove('--stop-snapshot')
            runner_args += ['--stop-snapshot', str(com.parent/'stop-snapshot.json')]
        child = subprocess.Popen([str(runner), *runner_args], env=env)
        priority = os.getpriority(os.PRIO_PROCESS, child.pid)
        record({'event':'launch', 'run_id':out.name, 'pid':child.pid, 'uid':os.getuid(), 'nice':priority,
                'runner_sha256':runner_sha, 'launch_mono_ns':int(launch*10**9)})
        print(f'pid={child.pid} uid={os.getuid()} nice={priority} runner_sha256={runner_sha}', file=log)
        if priority != -5: reason = 'incorrect_priority'
        while reason is None:
            data = com.read_bytes() if com.exists() else b''
            if not data.startswith(processed): reason = 'transcript_changed'; break
            end = data.rfind(b'\n') + 1; complete = data[:end]
            now = time.monotonic()
            cursor = len(processed)
            for line in complete[len(processed):].splitlines(keepends=True):
                cursor += len(line); text = line.rstrip(b'\r\n')
                heading = text.strip().decode('ascii', 'replace')
                match = re.match(rb'^\s*Running ([^\r\n]+)$', text)
                item = ('heading', heading) if heading in ('Single-Core', 'Multi-Core') else ('running', match.group(1).decode('ascii', 'replace')) if match else None
                if item is not None:
                    if drain_since is not None:
                        reason = 'drain_next_marker'
                    elif stage >= len(EXPECTED):
                        reason = 'next_running' if item == ('running', 'Object Detection') else 'invalid_order'
                    elif item != EXPECTED[stage]: reason = 'invalid_order'
                    if reason is not None:
                        terminal_item = item
                        record({'event':'terminal_marker', 'kind':item[0], 'name':item[1], 'reason':reason,
                                'observed_mono_ns':int(now*10**9), 'complete_bytes':cursor, 'complete_sha256':digest(complete[:cursor])})
                        break
                    if now - launch >= 36000: reason = 'global_cap'; break
                    if drain_since is None and section_since is None and now - launch >= 900: reason = 'boot_cap'; break
                    if drain_since is None and section_since is not None and now - section_since >= 9000: reason = 'section_cap'; break
                    stage += 1; section_since = now
                    observed.append(item)
                    record({'event':'marker', 'kind':item[0], 'name':item[1], 'ordinal':stage,
                            'observed_mono_ns':int(now*10**9), 'complete_bytes':cursor, 'complete_sha256':digest(complete[:cursor])})
                    print(f'{stage} {item[0]}={item[1]} observed={now}', file=log)
                if drain_since is None and (b'segfault' in text.lower() or re.match(rb'^\s*ODBENCH-END\b', text)):
                    drain_since = now
                    record({'event':'drain', 'trigger':'segfault' if b'segfault' in text.lower() else 'odbench_end',
                            'observed_mono_ns':int(now*10**9), 'complete_bytes':cursor, 'complete_sha256':digest(complete[:cursor])})
            processed = complete[:cursor] if reason is not None else complete
            if reason is not None: break
            if child.poll() is not None:
                if (com.read_bytes() if com.exists() else b'') != data: continue
                reason = 'natural_exit'; break
            if now - launch >= 36000: reason = 'global_cap'
            elif drain_since is not None and now - drain_since >= 120: reason = 'drain_timeout'
            elif drain_since is None and section_since is None and now - launch >= 900: reason = 'boot_cap'
            elif drain_since is None and section_since is not None and now - section_since >= 9000: reason = 'section_cap'
            if reason is None: time.sleep(.1)
    finally:
        if child is not None:
            natural = child.poll() is not None
            code = child.wait() if natural else stop_child(child)
            after = digest(runner.read_bytes())
            data = com.read_bytes() if com.exists() else b''
            final_items = []
            for line in data.splitlines(keepends=True):
                if not line.endswith(b'\n'): continue
                text = line.rstrip(b'\r\n'); heading = text.strip().decode('ascii', 'replace')
                match = re.match(rb'^\s*Running ([^\r\n]+)$', text)
                if heading in ('Single-Core', 'Multi-Core'): final_items.append(('heading', heading))
                elif match: final_items.append(('running', match.group(1).decode('ascii', 'replace')))
            allowed_terminal = ([terminal_item] if stage == len(EXPECTED) and terminal_item == ('running', 'Object Detection')
                                and reason in ('next_running', 'drain_next_marker') else [])
            final_valid = (data.startswith(processed) and (not data or data.endswith(b'\n'))
                           and final_items == observed + allowed_terminal)
            trigger_reason = reason or 'exception'
            if not final_valid: reason = 'invalid_final_transcript'
            record({'event':'stop', 'reason':reason or 'exception', 'runner_exit':code, 'natural_exit':natural,
                    'trigger_reason':trigger_reason,
                    'runner_sha256_after':after, 'observed_mono_ns':time.monotonic_ns(),
                    'com1_bytes':len(data), 'com1_sha256':digest(data), 'final_valid':final_valid})
            print(f'stop_reason={reason} runner_exit={code} natural_exit={natural} final_valid={final_valid} runner_sha256_after={after}', file=log)
        events.close(); log.close()
    if runner_sha != after: sys.exit('runner changed during run')
    if not final_valid: sys.exit('invalid terminal COM1')
    sys.exit(128 + -code if code < 0 else code)

if __name__ == '__main__': main()

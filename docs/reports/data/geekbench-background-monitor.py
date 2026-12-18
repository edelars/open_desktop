#!/usr/bin/python3
"""Bound an Object-to-Background diagnostic run and sample only Background."""
import hashlib
import os
import re
import resource
import subprocess
import sys
import time
from pathlib import Path

args = sys.argv[1:]
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
runner = Path(os.environ['OD_SECTION_RUNNER'])
digest = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
before = digest(runner)
uid, euid = os.getuid(), os.geteuid()
if uid == 0 or euid == 0 or uid != euid:
    sys.exit(f'runner must start as an ordinary user: uid={uid} euid={euid}')
env = os.environ.copy()
for key in ('OD_COM1_LF_TRACE_OUT', 'OD_TURBO_PC_MAP_OUT', 'OD_TURBO_PC_DETAIL_RIP',
            'OD_TURBO_PC_MAP_RUNNER_SHA256', 'OD_TURBO_PC_MAP_SOURCE_SHA256'):
    env.pop(key, None)
launch = time.monotonic()
p = subprocess.Popen([str(runner), *args], env=env)
priority = os.getpriority(os.PRIO_PROCESS, p.pid)
log = (out / 'section-observation.txt').open('w', buffering=1)
print(f'runner={runner} sha256_before={before} pid={p.pid} uid={uid} euid={euid} nice={priority} start={launch}', file=log)
if priority != -5:
    p.terminate()
    p.wait()
    sys.exit('incorrect runner priority')
object_start = None
background_start = None
samples = {}
stop_reason = None
def markers():
    content = com.read_text(errors='replace') if com.exists() else ''
    return [match.group(1) for line in content.splitlines(keepends=True) if line.endswith('\n')
            if (match := re.match(r'^\s*Running ([^\r\n]+)', line))]

def marker_stop(running):
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    if 'Object Detection' not in running:
        return None if all(name in earlier for name in running) else 'invalid_marker_order'
    index = running.index('Object Detection')
    if any(name not in earlier for name in running[:index]):
        return 'invalid_marker_order'
    following = running[index + 1:]
    if following and following[0] != 'Background Blur':
        return 'invalid_marker_order'
    if len(following) > 1:
        return 'horizon' if following[1] == 'Horizon Detection' else 'invalid_marker_order'
    return None

while p.poll() is None:
    running = markers()
    now = time.monotonic()
    if object_start is None and 'Object Detection' in running:
        object_start = now
        print(f'object_start={now}', file=log)
    if background_start is None and 'Background Blur' in running:
        background_start = now
        print(f'background_start={now} object_seconds={now-object_start if object_start is not None else "unknown"}', file=log)
    stop_reason = marker_stop(running)
    if stop_reason:
        pass
    elif now - launch >= 2400:
        stop_reason = 'global_cap'
    elif background_start is not None:
        if now - background_start >= 180:
            stop_reason = 'background_cap'
        if stop_reason is None:
            for second in (1, 60):
                if second not in samples and now - background_start >= second:
                    path = out / f'background-sample-{second}s.txt'
                    sample = subprocess.Popen(['/usr/bin/sample', str(p.pid), '4', '-file', str(path)], stdout=log, stderr=log)
                    samples[second] = (sample, path, now, False)
                    print(f'sample_{second}_start={now}', file=log)
    elif object_start is not None and now - object_start >= 600:
        stop_reason = 'object_cap'
    if stop_reason:
        print(f'stop_reason={stop_reason} stop_time={now}', file=log)
        p.terminate()
        break
    for second, (sample, path, started, recorded) in list(samples.items()):
        result = sample.poll()
        if not recorded and result is not None:
            fresh = markers()
            valid_order = (marker_stop(fresh) is None and 'Object Detection' in fresh and 'Background Blur' in fresh
                           and fresh.index('Background Blur') > fresh.index('Object Detection')
                           and fresh[-1] == 'Background Blur')
            if result != 0 or not path.exists() or p.poll() is not None or not valid_order:
                print(f'sample_{second}_unusable=boundary_or_runner_exit exit={result} observed_done={time.monotonic()}', file=log)
            else:
                print(f'sample_{second}_exit={result} observed_done={time.monotonic()} sha256={digest(path) if path.exists() else "missing"}', file=log)
            samples[second] = (sample, path, started, True)
    time.sleep(.1)
code = p.wait()
for second, (sample, path, started, recorded) in samples.items():
    if not recorded:
        if sample.poll() is None:
            sample.terminate()
            try:
                sample.wait(timeout=2)
            except subprocess.TimeoutExpired:
                sample.kill()
                sample.wait()
        print(f'sample_{second}_unusable=boundary_or_runner_exit exit={sample.returncode} collected_at={time.monotonic()}', file=log)
after = digest(runner)
print(f'runner_exit={code} sha256_after={after} maxrss={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}', file=log)
if before != after:
    sys.exit('runner changed during run')
sys.exit(128 + -code if code < 0 else code)

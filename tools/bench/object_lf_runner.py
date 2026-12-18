#!/usr/bin/python3
import hashlib, json, os, resource, subprocess, sys, time
from pathlib import Path
args = sys.argv[1:]
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
runner = Path(os.environ['OD_SECTION_RUNNER'])
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
before = digest(runner)
env = os.environ.copy()
for key in ('OD_TURBO_PC_MAP_OUT', 'OD_TURBO_PC_DETAIL_RIP', 'OD_TURBO_PC_MAP_RUNNER_SHA256',
            'OD_TURBO_PC_MAP_SOURCE_SHA256', 'OD_BACKGROUND_PC_SECTION', 'OD_BACKGROUND_PC_WALL_OFFSET',
            'OD_BACKGROUND_PC_SNAPSHOT_OUT', 'OD_BACKGROUND_PC_TRIGGER', 'OD_BACKGROUND_PC_DETAIL_TARGET',
            'OD_BACKGROUND_PC_REQUEST_FD', 'OD_BACKGROUND_SLOW_WINDOW_OUT'):
    env.pop(key, None)
env['OD_COM1_LF_TRACE_OUT'] = str(out / 'com1-lf-trace.txt')
p = subprocess.Popen([str(runner), *args], env=env)
priority = os.getpriority(os.PRIO_PROCESS, p.pid)
log = (out / 'section-observation.txt').open('w', buffering=1)
print(f'runner={runner} runner_sha256={before} pid={p.pid} nice={priority} monotonic_start={time.monotonic()}', file=log)
if priority != -5:
    p.terminate(); p.wait(); sys.exit('incorrect runner priority')
start = None
while p.poll() is None:
    content = com.read_text(errors='replace') if com.exists() else ''
    now = time.monotonic()
    if start is None and 'Running Object Detection' in content:
        start = now
        print(f'object_start={now}', file=log)
    if start is not None and ('Running Background Blur' in content or now-start >= 180):
        print(f'cap_or_next={now} elapsed={now-start}', file=log)
        p.terminate(); break
    time.sleep(.1)
code = p.wait()
after = digest(runner)
with (out / 'runner-proof.json').open('x') as f:
    json.dump({'run_id':out.name, 'pid':p.pid, 'runner_path':str(runner), 'runner_sha256_before':before, 'runner_sha256_after':after, 'nice':priority, 'trace_sha256':digest(out / 'com1-lf-trace.txt'), 'transcript_sha256':digest(com), 'stdout_sha256':digest(out / 'stdout.txt')}, f, indent=2)
    f.write('\n')
print(f'runner_exit={code} maxrss={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}', file=log)
if before != after:
    sys.exit('runner changed during the run')
sys.exit(128 + -code if code < 0 else code)

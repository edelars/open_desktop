#!/usr/bin/python3
import hashlib, json, os, resource, subprocess, sys, time
from pathlib import Path
args = sys.argv[1:]
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
runner = os.environ['OD_SECTION_RUNNER']
runner_sha = hashlib.sha256(Path(runner).read_bytes()).hexdigest()
child_env = os.environ.copy()
child_env['OD_TURBO_PC_MAP_OUT'] = str(out / 'turbo-pc')
child_env['OD_TURBO_PC_MAP_RUNNER_SHA256'] = runner_sha
anchor_wall = time.time_ns()
anchor_mono = time.monotonic_ns()
launch_wall = time.time_ns()
p = subprocess.Popen([runner, *args], env=child_env)
priority = os.getpriority(os.PRIO_PROCESS, p.pid)
log = (out / 'section-observation.txt').open('w', buffering=1)
print(f'runner={runner} sha256={runner_sha} pid={p.pid} nice={priority} anchor_wall_ns={anchor_wall} anchor_mono_ns={anchor_mono}', file=log)
if priority != -5:
    p.terminate(); p.wait(); sys.exit('incorrect runner priority')
start = None
sampled = False
while p.poll() is None:
    content = com.read_text(errors='replace') if com.exists() else ''
    now = time.monotonic()
    if start is None and 'Running Object Detection' in content:
        start = now
        print(f'object_start={now}', file=log)
    if start is not None:
        if 'Running Background Blur' in content:
            print(f'next_marker={now} section_seconds={now-start}', file=log)
            p.terminate(); break
        if now - start >= 180:
            print(f'object_cap={now} section_seconds={now-start}', file=log)
            p.terminate(); break
        if not sampled and now - start >= 60:
            sample_path = out / 'object-pc-sample.txt'
            bounds = {'pid':p.pid, 'runner_sha256':runner_sha, 'runner_launch_wall_ns':launch_wall,
                      'anchor_wall_ns':anchor_wall, 'anchor_mono_ns':anchor_mono,
                      'start_wall_ns':time.time_ns(), 'start_mono_ns':time.monotonic_ns()}
            sample = subprocess.run(['/usr/bin/sample', str(p.pid), '4', '-file', str(sample_path)], stdout=log, stderr=log)
            bounds['end_wall_ns'] = time.time_ns()
            bounds['end_mono_ns'] = time.monotonic_ns()
            if sample.returncode != 0 or not sample_path.exists() or bounds['end_mono_ns'] - bounds['start_mono_ns'] < 3_500_000_000:
                print(f'sample_failed={sample.returncode}', file=log)
                p.terminate(); break
            bounds['sample_sha256'] = hashlib.sha256(sample_path.read_bytes()).hexdigest()
            (out / 'object-pc-bounds.json').write_text(json.dumps(bounds, indent=2) + '\n')
            print(f'sample_done={time.monotonic()}', file=log)
            sampled = True
    time.sleep(.1)
code = p.wait()
if sampled:
    map_path = out / f'turbo-pc.{p.pid}.0.map'
    detail_path = Path(str(map_path) + '.detail')
    if map_path.exists() and detail_path.exists():
        bounds['map_sha256'] = hashlib.sha256(map_path.read_bytes()).hexdigest()
        bounds['detail_sha256'] = hashlib.sha256(detail_path.read_bytes()).hexdigest()
        (out / 'object-pc-bounds.json').write_text(json.dumps(bounds, indent=2) + '\n')
    else:
        print('map_or_detail_missing', file=log)
print(f'runner_exit={code} maxrss={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}', file=log)
sys.exit(128 + -code if code < 0 else code)

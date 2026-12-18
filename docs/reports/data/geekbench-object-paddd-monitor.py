#!/usr/bin/python3
import os, resource, subprocess, sys, time
from pathlib import Path
args = sys.argv[1:]
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
p = subprocess.Popen([os.environ['OD_SECTION_RUNNER'], *args])
priority = os.getpriority(os.PRIO_PROCESS, p.pid)
log = (out / 'section-observation.txt').open('w', buffering=1)
print(f'runner={os.environ["OD_SECTION_RUNNER"]} pid={p.pid} nice={priority} monotonic_start={time.monotonic()}', file=log)
if priority != -5:
    p.terminate(); p.wait(); sys.exit('incorrect runner priority')
start = None
samples = []
started = set()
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
        for second in ():
            if second not in started and now - start >= second:
                samples.append(subprocess.Popen(['/usr/bin/sample', str(p.pid), '4', '-file', str(out / f'object-sample-{second}s.txt')], stdout=log, stderr=log))
                started.add(second)
                print(f'sample_{second}_started={now}', file=log)
    time.sleep(.1)
code = p.wait()
end = time.monotonic()
if start is not None:
    print(f'runner_end={end} object_to_budget_seconds={end-start}', file=log)
for sample in samples:
    sample.wait()
print(f'runner_exit={code} maxrss={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}', file=log)
sys.exit(128 + -code if code < 0 else code)

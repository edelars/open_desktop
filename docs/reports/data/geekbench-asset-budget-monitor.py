#!/usr/bin/python3
import os, resource, signal, subprocess, sys, time
from pathlib import Path
args = sys.argv[1:]
com = Path(args[args.index('--com1-live') + 1])
out = com.parent
runner = os.environ['OD_SECTION_RUNNER']
p = subprocess.Popen([runner, *args])
priority = os.getpriority(os.PRIO_PROCESS, p.pid)
log = (out / 'section-observation.txt').open('w', buffering=1)
print(f'runner={runner} pid={p.pid} nice={priority} monotonic_start={time.monotonic()}', file=log)
if priority != -5:
    p.terminate(); p.wait(); sys.exit('incorrect runner priority')
start = None
sample = None
while p.poll() is None:
    text = com.read_text(errors='replace') if com.exists() else ''
    now = time.monotonic()
    if start is None and 'Running Asset Compression' in text:
        start = now
        print(f'asset_start={now}', file=log)
    if os.getenv('OD_SECTION_SAMPLE') == '1' and start is not None and sample is None and now - start >= 1:
        sample = subprocess.Popen(['/usr/bin/sample', str(p.pid), '4', '-file', str(out / 'asset-sample.txt')], stdout=log, stderr=log)
        print(f'sample_started={now}', file=log)
    if start is not None and 'Running Object Detection' in text:
        print(f'object_start={now} section_seconds={now-start}', file=log)
        p.terminate()
        break
    time.sleep(.1)
code = p.wait()
end = time.monotonic()
if start is not None:
    print(f'runner_end={end} asset_to_budget_seconds={end-start}', file=log)
if sample is not None:
    sample.wait()
print(f'runner_exit={code} maxrss={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}', file=log)
sys.exit(128 + -code if code < 0 else code)

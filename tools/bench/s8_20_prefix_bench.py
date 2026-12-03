import argparse, hashlib, json, os, pathlib, platform, subprocess, sys, time
p = argparse.ArgumentParser()
p.add_argument('--runner', type=pathlib.Path, required=True)
p.add_argument('--fixtures', type=pathlib.Path, required=True)
p.add_argument('--out', type=pathlib.Path, required=True)
p.add_argument('--firmware-sha256', required=True)
p.add_argument('--disk-sha256', required=True)
p.add_argument('--build-revision', required=True, help='revision used to build runner')
p.add_argument('--build-command', required=True, help='exact runner build command')
p.add_argument('--repeats', type=int, default=3)
p.add_argument('--budget', type=int, default=50_000_000)
a = p.parse_args()
def require(condition, message):
    if not condition:
        raise RuntimeError(message)
require(os.getuid() == 501 and os.getpriority(os.PRIO_PROCESS, 0) == -5, 'launcher must run as UID 501 with nice -5')
w, runner = a.fixtures.resolve(), a.runner.resolve()
out = a.out.resolve(); out.parent.mkdir(parents=True, exist_ok=True)
def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()
hashes = {'runner': sha(runner), 'firmware': sha(w / 'firmware.bin'), 'disk': sha(w / 'disk.raw')}
require(hashes['firmware'] == a.firmware_sha256, 'firmware hash mismatch')
require(hashes['disk'] == a.disk_sha256, 'disk hash mismatch')
def command(*args):
    return subprocess.run(args, text=True, capture_output=True, check=True).stdout.strip()
result = {'invocation': sys.argv, 'host': {'platform': platform.platform(), 'cpu': command('sysctl', '-n', 'machdep.cpu.brand_string'), 'memory_bytes': int(command('sysctl', '-n', 'hw.memsize')), 'rustc_at_run': command('rustc', '-Vv')}, 'runner_build': {'revision': a.build_revision, 'command': a.build_command, 'note': 'supplied by caller; verify against build records'}, 'uid': os.getuid(), 'nice': os.getpriority(os.PRIO_PROCESS, 0), 'budget': a.budget, 'repeats': a.repeats, 'hashes': hashes, 'series': {}}
for route in ('FV', 'ESP'):
    rows = []
    fingerprint = None
    for i in range(a.repeats + 1):
        com = out.parent / (out.stem + '-' + route + '-' + str(i) + '.com1')
        nvram = out.parent / (out.stem + '-' + route + '.nvram')
        argv = [str(runner), 'boot-firmware', '--image', str(w / 'firmware.bin'), '--budget', str(a.budget), '--com1-out', str(com), '--nvme-image', str(w / 'disk.raw'), '--tpm', '--nvram-out', str(nvram)]
        if route == 'FV': argv += ['--fv-app', 'hello']
        started = time.perf_counter_ns()
        proc = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        nice = os.getpriority(os.PRIO_PROCESS, proc.pid)
        owner = int(subprocess.run(['ps', '-o', 'uid=', '-p', str(proc.pid)], capture_output=True, text=True, check=True).stdout.strip())
        require((owner, nice) == (501, -5), f'runner {proc.pid} has UID {owner} and nice {nice}')
        stdout, stderr = proc.communicate()
        wall_ns = time.perf_counter_ns() - started
        require(proc.returncode == 5, f'runner exit {proc.returncode}: {stderr}')
        report = json.loads(stdout)
        require(report['retired'] == a.budget and report['image_sha256'] == hashes['firmware'], 'retired count or image hash mismatch')
        require(report['status'] == 'error' and report['exit'] == 'budget_exhausted', 'unexpected guest stop')
        require(report['page_fault'] is None and report['memory_error'] is None, 'guest memory failure')
        current = {key: report.get(key) for key in ('status', 'exit', 'retired', 'quanta', 'handoff_sha256', 'tsc_hz')}
        if fingerprint is None: fingerprint = current
        require(current == fingerprint, f'guest result changed: {fingerprint!r} != {current!r}')
        rows.append({'argv': argv, 'warmup': i == 0, 'wall_ns': wall_ns, 'pid': proc.pid, 'uid': owner, 'nice': nice, 'runner_exit': proc.returncode, 'guest': current})
        result['series'][route] = rows
        out.write_text(json.dumps(result, indent=2) + '\n')
        print(route, i, wall_ns, current, flush=True)

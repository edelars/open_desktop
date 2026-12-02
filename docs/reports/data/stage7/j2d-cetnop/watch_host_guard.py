"""J2a host guard; relaxed mode permits fseventsd CPU activity and load below 5."""
from pathlib import Path
import re
import time
from datetime import datetime, timezone

import quiet_guard


def evaluate(blockers, load_text, process_list, relaxed):
    values = re.findall(r"\d+(?:\.\d+)?", load_text)
    if len(values) < 3:
        raise RuntimeError(f"cannot parse load average: {load_text!r}")
    load = float(values[0])
    fseventsd = []
    for line in process_list.splitlines()[1:]:
        fields = line.strip().split(None, 2)
        if len(fields) == 3 and fields[2].rsplit('/', 1)[-1] == 'fseventsd':
            fseventsd.append({'pid': int(fields[0]), 'cpu_percent': float(fields[1]), 'command': fields[2]})
    if relaxed:
        revised = []
        for blocker in blockers:
            if blocker.startswith('1-minute load '):
                continue
            if blocker.startswith('other process above 20% CPU: '):
                entries = blocker.split(': ', 1)[1].split('; ')
                entries = [entry for entry in entries if not re.fullmatch(r'\d+(?:\.\d+)?% fseventsd', entry)]
                if entries:
                    revised.append('other process above 20% CPU: ' + '; '.join(entries))
            else:
                revised.append(blocker)
        if load >= 5:
            revised.insert(0, f'1-minute load {load:g} >= 5')
        blockers = revised
    return blockers, {'mode': 'relaxed_host' if relaxed else 'strict',
                      'observed_utc': datetime.now(timezone.utc).isoformat(),
                      'load_average_raw': load_text, 'load_1m': load,
                      'fseventsd': fseventsd}


def wait_for_host(label, relaxed):
    started = time.monotonic()
    log_path = Path(__file__).resolve().parent / 'guard-logs' / 'guard.log'
    log_path.parent.mkdir(parents=True, exist_ok=True)
    while True:
        blockers, load, processes = quiet_guard.inspect_host()
        blockers, observation = evaluate(blockers, load, processes, relaxed)
        if not blockers:
            with log_path.open('a', encoding='utf-8') as log:
                log.write(f"{datetime.now().astimezone().isoformat()} {label} mode {observation['mode']} load {load}\n")
                log.write('\n'.join(processes.splitlines()[:6]) + '\n')
            print(f"HOST_OK {label}: mode {observation['mode']} load {load}", flush=True)
            return observation
        message = f"host guard blocked {label}: {'; '.join(blockers)}"
        if time.monotonic() - started >= quiet_guard.MAX_WAIT_SECONDS:
            with log_path.open('a', encoding='utf-8') as log:
                log.write(f'{datetime.now().astimezone().isoformat()} STOP {message}\n')
            raise RuntimeError(message + '; timed out after 4 hours')
        with log_path.open('a', encoding='utf-8') as log:
            log.write(f'{datetime.now().astimezone().isoformat()} WAIT {message}\n')
        print(f'{message}; rechecking in {quiet_guard.POLL_SECONDS}s', flush=True)
        time.sleep(quiet_guard.POLL_SECONDS)


def self_test():
    processes = 'PID %CPU COMM\n 42 99.7 /System/Library/fseventsd\n'
    blocks = ['1-minute load 3.5 >= 3', 'other process above 20% CPU: 99.7% fseventsd']
    assert evaluate(blocks, '{ 3.5 2.0 1.0 }', processes, False)[0] == blocks
    b, obs = evaluate(blocks, '{ 3.5 2.0 1.0 }', processes, True)
    assert not b and obs['fseventsd'][0]['cpu_percent'] == 99.7 and obs['load_1m'] == 3.5
    assert evaluate(blocks, '{ 5.0 2.0 1.0 }', processes, True)[0]
    for blocker in ('active od-runner/od-bench: 12 od-runner', 'active rustc/cargo: cargo',
                    'other process above 20% CPU: 99% fseventsd; 21% other',
                    'other process above 20% CPU: 99% fakefseventsd'):
        assert evaluate([blocker], '{ 2.0 2.0 1.0 }', processes, True)[0]
    print('HOST_GUARD_MOCK_TEST_OK')

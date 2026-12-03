#!/usr/bin/env python3
"""Bounded signed C3 v2 offscreen diagnostic; never establishes PRESENTED."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import signal
import subprocess
import sys
from iosurface_c2_guest_frames_smoke import EXPECTED, job, wait_for

CANONICAL = {
    2: '2858f659543f40500d2ae9703f35d6925cc3e73af4caaa5e585dcf83fff553ce',
    3: 'd7691997fcbe686e7d3911ffe6ed511ccfd6b3d7ab17fe5c617ef0e3327e9417',
    4: '883e38ff6728d8e53d4b64bbe41b1f4aedfe8462ed7627e1509c0444c8628f5b',
}


def utc_now():
    return datetime.now(timezone.utc).isoformat()


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def code_signature(path):
    result = subprocess.run(['codesign', '--display', '--verbose=4', str(path)],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=True)
    fields = {}
    for line in (result.stdout + result.stderr).splitlines():
        if '=' in line:
            key, value = line.split('=', 1)
            if key in ('Identifier', 'CDHash', 'Signature', 'TeamIdentifier'):
                fields[key] = value
    for required in ('Identifier', 'CDHash', 'Signature'):
        if required not in fields:
            raise AssertionError(f'codesign metadata missing {required}: {path}')
    return fields


def process_snapshot(pid):
    # macOS ps exposes effective UID as `uid` and real UID as `ruid`.
    result = subprocess.run(['/bin/ps', '-p', str(pid), '-o', 'pid=,ppid=,uid=,ruid=,ni=,command='],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if not result.stdout.strip():
        if result.returncode == 1 and not result.stderr.strip():
            return None
        if result.stderr.strip():
            if result.returncode == 1 and re.search(
                    r'\b(no such process|no process(?:es)? matched|process not found)\b',
                    result.stderr, re.IGNORECASE):
                return None
            raise RuntimeError(f'ps could not inspect pid {pid}: {result.stderr.strip()}')
        if result.returncode in (0, 1):
            return None
        raise RuntimeError(f'ps exited {result.returncode} without inspecting pid {pid}')
    if result.returncode not in (0, 1) or result.stderr.strip():
        raise RuntimeError(f'ps exited {result.returncode} while inspecting pid {pid}')
    fields = result.stdout.strip().split(None, 5)
    if len(fields) != 6:
        raise AssertionError(f'unexpected ps identity for pid {pid}: {result.stdout!r}')
    pid_text, ppid, euid, uid, nice, command = fields
    if int(pid_text) != pid:
        raise AssertionError(f'ps returned a different pid: requested {pid}, got {pid_text}')
    return {'pid': pid, 'ppid': int(ppid), 'uid': int(uid), 'euid': int(euid),
            'nice': int(nice), 'command': command}


def parse_service(text):
    match = re.search(r'C3 SERVICE (dev\.opendesk\.s10-17\.\S+) HELPER=(\d+)', text)
    return (match.group(1), int(match.group(2))) if match else None


def parse_job_pid(text):
    match = re.search(r'^\s*pid = (\d+)\s*$', text, re.MULTILINE)
    if not match:
        raise AssertionError('launchctl record did not contain a service PID')
    return int(match.group(1))


def select_kill_target(mode, app_pid, helper_pid, broker_pid):
    targets = {
        'helper': ('vmhost_helper', helper_pid),
        'broker': ('launchd_service_pid', broker_pid),
        'app': ('app', app_pid),
    }
    if mode not in targets:
        raise ValueError(f'mode has no injected kill target: {mode}')
    role, pid = targets[mode]
    if not isinstance(pid, int) or pid <= 0:
        raise ValueError(f'invalid owned PID for {role}: {pid!r}')
    return {'role': role, 'pid': pid, 'signal': 'SIGKILL', 'signal_number': signal.SIGKILL}


def same_process(first, second):
    if first is None or second is None:
        return False
    return all(first[key] == second[key] for key in ('pid', 'uid', 'euid', 'command'))


def command_argv(snapshot):
    try:
        return shlex.split(snapshot['command']) if snapshot is not None else []
    except ValueError:
        return []


def same_executable_path(observed, expected):
    try:
        return Path(observed).resolve(strict=False) == Path(expected).resolve(strict=False)
    except (OSError, RuntimeError):
        return False


def matches_app_process(snapshot, app_executable, option, image, uid):
    argv = command_argv(snapshot)
    return (snapshot is not None and snapshot['uid'] == uid and snapshot['euid'] == uid and
            len(argv) == 3 and same_executable_path(argv[0], app_executable) and
            argv[1] == option and argv[2] == str(image))


def matches_broker_process(snapshot, helper_executable, label, app_pid, uid):
    if snapshot is None or snapshot['uid'] != uid or snapshot['euid'] != uid:
        return False
    argv = command_argv(snapshot)
    try:
        service_index = argv.index('--service')
    except ValueError:
        return False
    try:
        app_pid_index = argv.index('--app-pid')
    except ValueError:
        return False
    return (argv and same_executable_path(argv[0], helper_executable) and '--iosurface-broker' in argv and
            service_index + 1 < len(argv) and argv[service_index + 1] == label and
            app_pid_index + 1 < len(argv) and argv[app_pid_index + 1] == str(app_pid))


def matches_helper_process(snapshot, helper_executable, image, uid):
    argv = command_argv(snapshot)
    return (snapshot is not None and snapshot['uid'] == uid and snapshot['euid'] == uid and
            len(argv) == 3 and same_executable_path(argv[0], helper_executable) and
            argv[1] == '--iosurface-gpu-offscreen-fixture' and argv[2] == str(image))


def can_signal_helper_rescue(initial, current, helper_executable, image, uid):
    return (initial is not None and same_process(initial, current) and
            matches_helper_process(current, helper_executable, image, uid))


def broker_pid_matches_job(job_result, expected_pid):
    if job_result.returncode != 0:
        return False
    try:
        return parse_job_pid(job_result.stdout) == expected_pid
    except AssertionError:
        return False


def acceptable_helper_snapshot(mode, snapshot, helper_executable, image, uid):
    if snapshot is None:
        return mode == 'invalid-image'
    return matches_helper_process(snapshot, helper_executable, image, uid)


def observe_broker_teardown(wait_natural, rescue_bootout, wait_after_rescue):
    try:
        observed = wait_natural()
        return {'natural_absence': True, 'natural_returncode': observed.returncode,
                'rescue_attempted': False, 'rescue_absence': None}
    except BaseException as error:
        result = {'natural_absence': False, 'natural_error_type': type(error).__name__,
                  'rescue_attempted': True, 'rescue_absence': False}
        try:
            bootout = rescue_bootout()
            result['rescue_bootout_returncode'] = getattr(bootout, 'returncode', None)
        except BaseException as rescue_error:
            result['rescue_error_type'] = type(rescue_error).__name__
        try:
            observed = wait_after_rescue()
            result['rescue_absence'] = True
            result['rescue_returncode'] = observed.returncode
        except BaseException as rescue_error:
            result['rescue_absence'] = False
            result['rescue_wait_error_type'] = type(rescue_error).__name__
        return result


def cleanup_pass(app_reaped, helper_gone, broker_natural_absence, broker_pid_gone,
                 cleanup_errors=(), rescue_attempted=False):
    return (app_reaped and helper_gone and broker_natural_absence and broker_pid_gone and
            not cleanup_errors and not rescue_attempted)


def verify_success(data):
    records = re.findall(r'C3 PRODUCER slot=(\d+) generation=(\d+) lease=(\d+) sha256=([0-9a-f]{64}) surface=(\d+) token=([0-9a-f]{160})', data)
    assert len(records) == 3, data
    seen = {}
    for slot, gen, lease, digest, surface, encoded in records:
        slot, gen, lease, surface = map(int, (slot, gen, lease, surface))
        token = bytes.fromhex(encoded)
        assert token[:8] == b'ODIS\x00\x02\x02\x00'
        assert (int.from_bytes(token[60:64], 'big'), int.from_bytes(token[64:72], 'big'), int.from_bytes(token[72:80], 'big')) == (slot, gen, lease)
        assert digest == EXPECTED[(slot, gen, lease)]
        raw = f'C3 RAW generation={gen} slot={slot} sha256={digest} surface={surface} token={encoded}'
        gpu = f'C3 OFFSCREEN generation={gen} slot={slot} canonical_sha256={CANONICAL[gen]} token={encoded}'
        assert raw in data and gpu in data, (raw, gpu, data)
        seen[gen] = (slot, surface, encoded)
    assert [seen[g][0] for g in (2, 3, 4)] == [0, 1, 0]
    assert seen[2][1] == seen[4][1] != seen[3][1]
    assert len({seen[g][2][16:112] for g in seen}) == 1
    assert data.index('C3 OFFSCREEN BOTH_HELD NO_READ=2') < data.index('C3 RELEASE generation=2 slot=0')
    assert data.index('C3 RELEASE generation=2 slot=0') < data.index('C3 PRODUCER slot=0 generation=4')
    assert data.index('C3 OFFSCREEN generation=4') < data.index('C3 RELEASE generation=4 slot=0') < data.index('C3 DRAIN PASS')
    for marker in ('C3 OFFSCREEN BOTH_HELD NO_READ=2', 'C3 OWNER OFFSCREEN=3 PRESENTED=0 DRAIN CLOSE PASS', 'EXIT0 REAP BOOTOUT PASS'):
        assert marker in data, (marker, data)
    assert 'C3 PRESENTED ' not in data


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('app', type=Path)
    parser.add_argument('image', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--metadata-output', type=Path)
    args = parser.parse_args()
    app = args.app.resolve()
    executable = app / 'Contents/MacOS/OpenDesktop'
    helper_executable = app / 'Contents/Helpers/od-vmhost'
    fixture = args.image.resolve()
    output = args.output.resolve()
    metadata_path = (args.metadata_output or output.with_suffix(output.suffix + '.json')).resolve()
    if output == metadata_path:
        raise ValueError('raw output and metadata sidecar must use different paths')
    output.parent.mkdir(parents=True, exist_ok=True)
    metadata_path.parent.mkdir(parents=True, exist_ok=True)

    metadata = {
        'schema': 'open-desktop.s10-17-c3-offscreen-matrix.v1',
        'started_at_utc': utc_now(),
        'command': [sys.executable, str(Path(__file__).resolve()), str(app), str(fixture),
                    '--output', str(output), '--metadata-output', str(metadata_path)],
        'uid': os.getuid(),
        'euid': os.geteuid(),
        'nice': os.getpriority(os.PRIO_PROCESS, 0),
        'bundle': {
            'path': str(app),
            'app_executable': str(executable),
            'helper_executable': str(helper_executable),
        },
        'fixture': {'path': str(fixture), 'exists': fixture.is_file()},
        'mode_order': ['invalid-image', 'normal', 'helper', 'broker', 'app', 'fresh'],
        'modes': [],
        'status': 'running',
    }
    records = []
    failure = None
    try:
        if not executable.is_file() or not helper_executable.is_file() or not fixture.is_file():
            raise FileNotFoundError('app executable, bundled helper, and fixture image must exist')
        metadata['bundle'].update({
            'app_sha256': sha256(executable),
            'app_codesign': code_signature(app),
            'helper_sha256': sha256(helper_executable),
            'helper_codesign': code_signature(helper_executable),
        })
        metadata['fixture'].update({'size_bytes': fixture.stat().st_size, 'sha256': sha256(fixture)})
        mode_dir = output.parent / (output.stem + '.modes')
        mode_dir.mkdir(parents=True, exist_ok=True)
        tmp = mode_dir
        for mode in metadata['mode_order']:
            log_path = Path(tmp) / (mode + '.log')
            hold = mode in ('helper', 'broker', 'app')
            image = Path(tmp) / 'missing.odfw' if mode == 'invalid-image' else fixture
            command = [str(executable), '--iosurface-relay-smoke-gpu-offscreen' + ('-hold' if hold else ''), str(image)]
            entry = {'mode': mode, 'started_at_utc': utc_now(), 'command': command,
                     'input_image': str(image), 'input_exists': image.is_file(),
                     'signal_injection': None, 'cleanup': {}}
            metadata['modes'].append(entry)
            label = None
            helper_pid = None
            broker_pid = None
            process = None
            data = ''
            error = None
            with log_path.open('w+') as stream:
                try:
                    process = subprocess.Popen(command, stdout=stream, stderr=subprocess.STDOUT)
                    entry['app_process'] = process_snapshot(process.pid)
                    if mode != 'invalid-image' and (entry['app_process'] is None or entry['app_process']['uid'] != os.getuid() or \
                            entry['app_process']['euid'] != os.geteuid() or \
                            not matches_app_process(entry['app_process'], executable, command[1], image,
                                                    os.getuid())):
                        raise AssertionError(f'app process identity mismatch: {entry["app_process"]!r}')
                    if mode == 'invalid-image' and entry['app_process'] is None:
                        entry['app_snapshot_status'] = 'exited-before-snapshot'

                    service = wait_for(lambda: parse_service(log_path.read_text()), 20)
                    label, helper_pid = service
                    if not label.startswith('dev.opendesk.s10-17.'):
                        raise AssertionError(f'refusing non-run broker label: {label}')
                    entry['broker_label'] = label
                    entry['helper_process_pid'] = helper_pid
                    helper_snapshot = process_snapshot(helper_pid)
                    if not acceptable_helper_snapshot(mode, helper_snapshot, helper_executable, image, os.getuid()):
                        if mode == 'invalid-image':
                            entry['helper_snapshot_status'] = 'pid-reused-or-helper-exited-before-snapshot'
                            helper_snapshot = None
                        else:
                            raise AssertionError(f'helper process identity mismatch: {helper_snapshot!r}')
                    elif helper_snapshot is None:
                        entry['helper_snapshot_status'] = 'already-exited-before-snapshot'
                    if helper_snapshot is None and mode == 'invalid-image' and 'helper_snapshot_status' not in entry:
                        entry['helper_snapshot_status'] = 'pid-reused-or-helper-exited-before-snapshot'
                    entry['helper_process'] = helper_snapshot

                    service_state = job(label)
                    if service_state.returncode == 0:
                        try:
                            broker_pid = parse_job_pid(service_state.stdout)
                        except AssertionError:
                            if mode != 'invalid-image':
                                raise
                            entry['broker_snapshot_status'] = 'launchd-job-had-no-live-pid-before-snapshot'
                            broker_pid = None
                    if broker_pid is not None:
                        entry['broker_process_pid'] = broker_pid
                        entry['broker_process'] = process_snapshot(broker_pid)
                        if entry['broker_process'] is None:
                            if mode != 'invalid-image':
                                raise AssertionError('broker exited before its process snapshot')
                            entry['broker_snapshot_status'] = 'already-exited-before-snapshot'
                        elif not matches_broker_process(entry['broker_process'], helper_executable, label,
                                                        process.pid, os.getuid()):
                            if mode != 'invalid-image':
                                raise AssertionError(f'broker PID does not match run-owned executable and label: {entry["broker_process"]!r}')
                            entry['broker_snapshot_status'] = 'pid-reused-or-broker-exited-before-snapshot'
                            entry['broker_process'] = None
                    elif service_state.returncode == 113 and mode == 'invalid-image':
                        entry['broker_snapshot_status'] = 'launchd-job-already-absent-before-snapshot'
                    elif service_state.returncode != 0 and not (mode == 'invalid-image' and broker_pid is None):
                        raise AssertionError(f'run-owned broker job unavailable: {service_state.stdout}')
                    if mode != 'invalid-image' and entry['helper_process'] is None:
                        raise AssertionError('VMHost helper exited before its process snapshot')

                    if hold:
                        marker = 'C3 OFFSCREEN HELD BOTH_LEASED'
                        wait_for(lambda: marker in log_path.read_text(), 150)
                        entry['signal_injection'] = {
                            'readiness_marker': marker,
                            'readiness_observed_at_utc': utc_now(),
                            **select_kill_target(mode, process.pid, helper_pid, broker_pid),
                        }
                        target = entry['signal_injection']
                        target_snapshot = {'app': entry['app_process'],
                                           'vmhost_helper': entry['helper_process'],
                                           'launchd_service_pid': entry['broker_process']}[target['role']]
                        current_snapshot = process_snapshot(target['pid'])
                        if not same_process(target_snapshot, current_snapshot):
                            raise AssertionError(f'refusing stale or changed kill target: {target}, {current_snapshot}')
                        if target['role'] == 'app' and not matches_app_process(
                                current_snapshot, executable, command[1], image, os.getuid()):
                            raise AssertionError(f'refusing app kill without exact run identity: {current_snapshot}')
                        if target['role'] == 'vmhost_helper' and not matches_helper_process(
                                current_snapshot, helper_executable, fixture, os.getuid()):
                            raise AssertionError(f'refusing helper kill without exact fixture identity: {current_snapshot}')
                        if target['role'] == 'launchd_service_pid':
                            current_job = job(label)
                            if not broker_pid_matches_job(current_job, target['pid']):
                                raise AssertionError('refusing broker signal after launchd PID mapping changed')
                            if not matches_broker_process(current_snapshot, helper_executable, label,
                                                          process.pid, os.getuid()):
                                raise AssertionError(f'refusing broker kill without exact run identity: {current_snapshot}')
                        target['process_identity_at_signal'] = current_snapshot
                        target['sent_at_utc'] = utc_now()
                        os.kill(target['pid'], signal.SIGKILL)

                    rc = process.wait(timeout=180)
                    entry['exit_code'] = rc
                    entry['app_reaped_at_utc'] = utc_now()
                    if mode in ('normal', 'fresh'):
                        if rc != 0:
                            raise AssertionError(f'{mode} exited {rc}')
                        verify_success(log_path.read_text())
                    elif mode == 'app':
                        if rc != -signal.SIGKILL:
                            raise AssertionError(f'app kill returned {rc}, expected {-signal.SIGKILL}')
                    elif rc == 0:
                        raise AssertionError(f'{mode} failure injection unexpectedly exited 0')
                except BaseException as exception:
                    error = exception
                    entry['error_type'] = type(exception).__name__
                finally:
                    cleanup_errors = []

                    def cleanup_error(step, exception):
                        cleanup_errors.append({'step': step, 'error_type': type(exception).__name__})

                    def snapshot(pid, step):
                        if pid is None:
                            return None
                        try:
                            return process_snapshot(pid)
                        except BaseException as exception:
                            cleanup_error(step, exception)
                            return None

                    if process is not None and process.poll() is None:
                        entry['cleanup']['harness_killed_exact_app_pid'] = process.pid
                        try:
                            process.kill()
                            process.wait(timeout=5)
                        except BaseException as exception:
                            cleanup_error('terminate_owned_app', exception)
                    try:
                        partial_data = log_path.read_text()
                    except BaseException as exception:
                        cleanup_error('read_mode_log', exception)
                        partial_data = ''
                    if label is None:
                        service = parse_service(partial_data)
                        if service:
                            label, helper_pid = service
                            entry['broker_label'] = label
                            entry['helper_process_pid'] = helper_pid
                    initial_helper = entry.get('helper_process')
                    helper_final = snapshot(helper_pid, 'snapshot_helper_cleanup')
                    helper_gone = helper_pid is None or (
                        not matches_helper_process(helper_final, helper_executable, image, os.getuid())
                        if initial_helper is None else not same_process(initial_helper, helper_final))
                    if helper_pid is not None and not helper_gone:
                        def helper_is_gone_now():
                            current = snapshot(helper_pid, 'poll_helper_cleanup')
                            return (not matches_helper_process(current, helper_executable, image, os.getuid())
                                    if initial_helper is None else not same_process(initial_helper, current))

                        try:
                            wait_for(lambda: True if helper_is_gone_now() else None, 15)
                            helper_final = snapshot(helper_pid, 'snapshot_helper_cleanup_final')
                            helper_gone = (not matches_helper_process(helper_final, helper_executable, image, os.getuid())
                                           if initial_helper is None else not same_process(initial_helper, helper_final))
                        except BaseException as exception:
                            cleanup_error('wait_helper_natural_exit', exception)
                    if helper_pid is not None and not helper_gone and initial_helper is not None:
                        try:
                            current_helper = snapshot(helper_pid, 'recheck_helper_before_rescue')
                            if not can_signal_helper_rescue(initial_helper, current_helper,
                                                            helper_executable, image, os.getuid()):
                                raise RuntimeError('refusing helper rescue: exact observed helper identity changed')
                            entry['cleanup']['helper_rescue_signal'] = {'pid': helper_pid, 'signal': 'SIGKILL',
                                                                       'process_identity_at_signal': current_helper}
                            os.kill(helper_pid, signal.SIGKILL)
                            wait_for(lambda: True if helper_is_gone_now() else None, 10)
                            helper_final = snapshot(helper_pid, 'snapshot_helper_after_rescue')
                            helper_gone = (not matches_helper_process(helper_final, helper_executable, image, os.getuid())
                                           if initial_helper is None else not same_process(initial_helper, helper_final))
                        except BaseException as exception:
                            cleanup_error('rescue_owned_helper', exception)

                    if label:
                        if label.startswith('dev.opendesk.s10-17.'):
                            def wait_natural_absence():
                                return wait_for(lambda: (result if (result := job(label)).returncode == 113 else None), 10)

                            def rescue_bootout():
                                current = job(label)
                                if current.returncode == 0:
                                    return subprocess.run(['/bin/launchctl', 'bootout', f'gui/{os.getuid()}/{label}'],
                                                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                                          text=True, timeout=5)
                                return current

                            teardown = observe_broker_teardown(wait_natural_absence, rescue_bootout,
                                                               wait_natural_absence)
                            entry['cleanup']['broker_teardown'] = teardown
                            entry['cleanup']['broker_natural_absence'] = teardown['natural_absence']
                            entry['cleanup']['broker_label_absent'] = (
                                teardown['natural_absence'] or teardown.get('rescue_absence', False))
                        else:
                            cleanup_error('validate_broker_label', ValueError('not a run-owned label'))
                            entry['cleanup']['broker_natural_absence'] = False
                            entry['cleanup']['broker_label_absent'] = False
                    else:
                        entry['cleanup']['broker_natural_absence'] = True
                        entry['cleanup']['broker_label_absent'] = True

                    app_final = snapshot(process.pid, 'snapshot_app_cleanup') if process else None
                    broker_final = snapshot(broker_pid, 'snapshot_broker_cleanup')
                    broker_initial = entry.get('broker_process')
                    if broker_pid is None:
                        broker_gone = entry['cleanup']['broker_label_absent']
                    elif broker_initial is None:
                        broker_gone = not matches_broker_process(broker_final, helper_executable, label,
                                                                 process.pid if process else -1, os.getuid())
                    else:
                        broker_gone = not same_process(broker_initial, broker_final)
                    if broker_pid is not None and not broker_gone and broker_initial is not None:
                        def broker_is_gone_now():
                            current = snapshot(broker_pid, 'poll_broker_rescue')
                            return not same_process(broker_initial, current)
                        try:
                            current_job = job(label)
                            current_broker = snapshot(broker_pid, 'recheck_broker_before_rescue')
                            if (not broker_pid_matches_job(current_job, broker_pid) or
                                    not same_process(broker_initial, current_broker) or
                                    not matches_broker_process(current_broker, helper_executable, label,
                                                               process.pid if process else -1, os.getuid())):
                                raise RuntimeError('refusing broker rescue: exact run identity changed')
                            entry['cleanup']['broker_rescue_signal'] = {
                                'pid': broker_pid, 'signal': 'SIGKILL',
                                'process_identity_at_signal': current_broker}
                            os.kill(broker_pid, signal.SIGKILL)
                            wait_for(lambda: True if broker_is_gone_now() else None, 10)
                            broker_final = snapshot(broker_pid, 'snapshot_broker_after_rescue')
                            broker_gone = not same_process(broker_initial, broker_final)
                        except BaseException as exception:
                            cleanup_error('rescue_owned_broker', exception)
                    entry['cleanup']['app_child_reaped'] = process is None or process.poll() is not None
                    entry['cleanup']['app_final_process'] = app_final
                    entry['cleanup']['helper_final_process'] = helper_final
                    entry['cleanup']['broker_final_process'] = broker_final
                    entry['cleanup']['app_pid_still_same_process'] = same_process(
                        entry.get('app_process'), app_final)
                    entry['cleanup']['helper_pid_still_same_process'] = same_process(
                        initial_helper, helper_final)
                    entry['cleanup']['broker_pid_still_same_process'] = same_process(
                        broker_initial, broker_final)
                    entry['cleanup']['helper_pid_gone'] = helper_gone
                    entry['cleanup']['broker_pid_gone'] = broker_gone
                    entry['cleanup']['errors'] = cleanup_errors
                    rescue_attempted = bool(entry['cleanup'].get('harness_killed_exact_app_pid') or
                                            entry['cleanup'].get('helper_rescue_signal') or
                                            entry['cleanup'].get('broker_rescue_signal') or
                                            entry['cleanup'].get('broker_teardown', {}).get('rescue_attempted'))
                    entry['cleanup']['rescue_attempted'] = rescue_attempted
                    entry['cleanup']['completed'] = cleanup_pass(
                        entry['cleanup']['app_child_reaped'], helper_gone,
                        entry['cleanup']['broker_natural_absence'], broker_gone,
                        cleanup_errors, rescue_attempted)
                    entry['finished_at_utc'] = utc_now()
                    try:
                        data = log_path.read_text()
                    except BaseException as exception:
                        cleanup_error('persist_mode_log', exception)
                        data = partial_data
                        entry['cleanup']['errors'] = cleanup_errors
                        entry['cleanup']['completed'] = False
                    entry['raw_log_sha256'] = hashlib.sha256(data.encode()).hexdigest()
                    records.append(f'MODE {mode} exit={entry.get("exit_code", "harness-error")}\n{data.strip()}\n'
                                   f'JOB_NATURAL_ABSENT={entry["cleanup"].get("broker_natural_absence", False)} '
                                   f'JOB_FINAL_ABSENT={entry["cleanup"].get("broker_label_absent", False)} '
                                   f'HELPER_GONE={entry["cleanup"].get("helper_pid_gone", False)}')
                    if not entry['cleanup']['completed'] and error is None:
                        error = AssertionError(f'{mode} cleanup incomplete: {entry["cleanup"]}')
                        entry['error_type'] = type(error).__name__
            if error is not None:
                raise error
        metadata['status'] = 'pass'
    except BaseException as exception:
        failure = exception
        metadata['status'] = 'fail'
        metadata['error_type'] = type(exception).__name__
    finally:
        metadata['finished_at_utc'] = utc_now()
        footer = 'C3 OFFSCREEN PROCESS MATRIX PASS' if failure is None else 'C3 OFFSCREEN PROCESS MATRIX FAIL'
        output.write_text('\n'.join(records) + '\n' + footer + '\n')
        metadata['output'] = str(output)
        metadata['output_sha256'] = sha256(output)
        metadata['metadata_path'] = str(metadata_path)
        metadata_path.write_text(json.dumps(metadata, indent=2, sort_keys=True) + '\n')
    if failure is not None:
        raise failure
    print(f'C3 OFFSCREEN PROCESS MATRIX PASS\noutput={output}\nmetadata={metadata_path}')


if __name__ == '__main__': main()

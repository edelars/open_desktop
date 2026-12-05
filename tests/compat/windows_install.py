#!/usr/bin/env python3
"""Prepare S8-24 inputs and inspect evidence; never start an unsupported VM."""
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import stat
import subprocess
import sys
import time
from types import SimpleNamespace

ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}\Z")
MARKER = re.compile(rb"OD8 ([0-9a-f]{32}) (firstlogon|boot|build|shutdown|update|app:[a-z0-9][a-z0-9._-]{0,31}) (ok|fail) ([0-9a-f]{64})")
REPO = Path(__file__).resolve().parents[2]
BLOCKERS = ["required multi-NVMe topology has not been verified for this run", "cold restart with persisted disk, NVRAM and TPM state has not been verified for this run", "Windows installation and restart evidence has not been verified for this run"]


def probe_runner_multi_disk(runner):
    """Identify the known single-disk parser rejection without loading a VM.

    The paths descend from the /dev/null character device, so they cannot be
    opened or created as files even if a future runner accepts all disk flags.
    Any other response is unknown, not evidence of multi-disk support.
    """
    base = '/dev/null/od8-capability-probe'
    args = [str(runner), 'boot-firmware', '--image', base + '/firmware',
            '--com1-out', base + '/com1', '--budget', '1',
            '--cpu-loop', 'unified', '--guest', 'windows', '--vcpus', '2',
            '--disk', base + '/disk1,ro', '--disk', base + '/disk2,ro',
            '--disk', base + '/disk3,ro']
    try:
        p = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
        report = json.loads(p.stdout)
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return {'multi_disk': 'unknown'}
    expected = '3 --disk options given, but the board has one NVMe controller; several disks need the multi-controller board (S8-20)'
    if (p.returncode == 3 and isinstance(report, dict) and report.get('schema_version') == 1
            and report.get('command') == 'boot-firmware' and report.get('status') == 'invalid_input'
            and report.get('exit') == 'invalid_input' and report.get('error') == {'kind': 'arguments', 'detail': expected}):
        return {'multi_disk': 'rejected_by_parser'}
    return {'multi_disk': 'unknown'}


def probe_runner_tpm_handoff(runner):
    """Recognize the state-path validation boundary without loading a VM."""
    base = '/dev/null/od8-tpm-state-probe'
    args = [str(runner), 'boot-firmware', '--image', base + '/firmware', '--com1-out', base + '/com1',
            '--budget', '1', '--tpm', '--tpm-state-in', base + '/in', '--tpm-state-out', base + '/out']
    try:
        p = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
        report = json.loads(p.stdout)
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return False
    return (p.returncode == 3 and isinstance(report, dict) and report.get('schema_version') == 1
            and report.get('command') == 'boot-firmware' and report.get('status') == 'invalid_input'
            and report.get('exit') == 'invalid_input'
            and report.get('error') == {'kind': 'tpm_state', 'detail': 'cannot resolve run paths'})


def probe_runner_turbo_compat32(runner, parallel=False):
    """Require the exact parser and state-path boundary without loading a VM."""
    base = '/dev/null/od8-compat32-probe'
    args = [str(runner), 'boot-firmware', '--image', base + '/firmware', '--com1-out', base + '/com1',
            '--budget', '1', '--cpu-loop', 'unified', '--guest', 'windows', '--vcpus', '2',
            '--turbo-compat32', '--turbo-stats', '--tpm', '--tpm-state-in', base + '/in',
            '--tpm-state-out', base + '/out']
    if parallel:
        args.append('--parallel')
    try:
        p = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
        report = json.loads(p.stdout)
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return False
    return (p.returncode == 3 and isinstance(report, dict) and report.get('schema_version') == 1
            and report.get('command') == 'boot-firmware' and report.get('status') == 'invalid_input'
            and report.get('exit') == 'invalid_input'
            and report.get('error') == {'kind': 'tpm_state', 'detail': 'cannot resolve run paths'})


def digest(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()


def fingerprint_private(path):
    """Hash one regular single-link file, rejecting replacement during the read.

    This binds a locally trusted workflow; it is not an atomic snapshot against
    hostile concurrent writers across multiple files.
    """
    flags = os.O_RDONLY | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_NONBLOCK', 0)
    fd = os.open(path, flags)
    try:
        before = os.fstat(fd)
        if not stat.S_ISREG(before.st_mode) or before.st_nlink != 1:
            raise ValueError('handoff input must be a single-link regular file')
        h = hashlib.sha256()
        with os.fdopen(fd, 'rb', closefd=False) as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b''):
                h.update(chunk)
        after = os.fstat(fd)
        current = os.lstat(path)
        identity = lambda s: (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns, s.st_nlink)
        if identity(before) != identity(after) or identity(after) != identity(current):
            raise ValueError('handoff input changed while hashing')
        return {'size': before.st_size, 'sha256': h.hexdigest(), 'device': before.st_dev, 'inode': before.st_ino}
    finally:
        os.close(fd)


def read_private_json(path):
    """Read and hash bounded metadata through one nonblocking regular-file descriptor."""
    limit = 4 * 1024 * 1024
    flags = os.O_RDONLY | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_NONBLOCK', 0)
    fd = os.open(path, flags)
    try:
        before = os.fstat(fd)
        if not stat.S_ISREG(before.st_mode) or before.st_nlink != 1 or before.st_size > limit:
            raise ValueError('metadata must be a bounded single-link regular file')
        with os.fdopen(fd, 'rb', closefd=False) as stream:
            data = stream.read(limit + 1)
        after, current = os.fstat(fd), os.lstat(path)
        identity = lambda s: (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns, s.st_nlink)
        if len(data) > limit or len(data) != before.st_size or identity(before) != identity(after) or identity(after) != identity(current):
            raise ValueError('metadata changed while reading')
        fingerprint = {'size': before.st_size, 'sha256': hashlib.sha256(data).hexdigest(),
                       'device': before.st_dev, 'inode': before.st_ino}
        return json.loads(data), fingerprint
    finally:
        os.close(fd)


def command(args, *, image_tool=False):
    p = subprocess.run([str(x) for x in args], stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if p.returncode:
        raise RuntimeError(f"command failed ({p.returncode}): {args[0]}: {p.stderr.strip()} {p.stdout.strip()}")
    if image_tool:
        pairs = [line.split('=', 1) for line in p.stdout.splitlines()]
        if any(len(pair) != 2 for pair in pairs) or len({p[0] for p in pairs}) != len(pairs):
            raise RuntimeError('invalid image-tool report')
        result = dict(pairs)
        if result.get('outcome') != 'ok' or result.get('verified') != 'true' or result.get('published') != 'true':
            raise RuntimeError('image-tool did not verify and publish image')
        return result
    try:
        return json.loads(p.stdout)
    except ValueError as e:
        raise RuntimeError(f"invalid JSON from {args[0]}") from e


def run_dir(root, run_id):
    if not ID.fullmatch(run_id) or run_id in ('.', '..'):
        raise ValueError('invalid run id')
    return Path(root).resolve() / run_id


def stage_media(a):
    compact_os = getattr(a, 'compact_os', 'auto')
    if compact_os not in ('auto', 'disable'):
        raise ValueError('compact-os must be auto or disable')
    inputs = {'install_media': Path(a.install_media).resolve(strict=True), 'image_tool': Path(a.image_tool).resolve(strict=True), 'partition_helper': REPO / 'tools/build/od8prep.cmd', 'generator': REPO / 'tools/build/make_windows_unattend.py'}
    password = Path(a.password_file).resolve(strict=True)
    if not all(path.is_file() for path in (*inputs.values(), password)):
        raise ValueError('all inputs must be files')
    directory = Path(a.stage_dir)
    directory.mkdir(mode=0o700, parents=False)
    answer = directory / 'Autounattend.xml'
    generator_args = [sys.executable, '-I', str(inputs['generator']), '--output', str(answer), '--password-file', str(password), '--disk-id', str(a.target_disk_id), '--disk-size-gib', '64']
    if getattr(a, 'product_key_file', None) is not None:
        generator_args.extend(['--product-key-file', str(a.product_key_file)])
    if compact_os == 'disable':
        generator_args.extend(['--compact-os', 'disable'])
    generated = subprocess.run(generator_args, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if generated.returncode:
        raise RuntimeError('answer-file generator failed; consult its documented input requirements')
    inputs['answer_file'] = answer
    inputs_record = {k: {'path': str(v), 'sha256': digest(v)} for k, v in inputs.items()}
    source_answer = directory / 'answer.raw'
    root_answer = directory / 'root-answer.raw'
    image = directory / 'install.raw'
    try:
        first = command([inputs['image_tool'], 'add-install-file', inputs['install_media'], source_answer, r'sources\Autounattend.xml', inputs['answer_file']], image_tool=True)
        os.chmod(source_answer, 0o600)
        if (first.get('added_file_sha256') != inputs_record['answer_file']['sha256'] or first.get('input_sha256') != inputs_record['install_media']['sha256']
                or not re.fullmatch(r'[0-9a-f]{64}', first.get('output_sha256', ''))):
            raise RuntimeError('sources answer media report input hashes do not match')
        root_report = command([inputs['image_tool'], 'add-install-file', source_answer, root_answer, 'Autounattend.xml', inputs['answer_file']], image_tool=True)
        os.chmod(root_answer, 0o600)
        if (root_report.get('added_file_sha256') != inputs_record['answer_file']['sha256'] or root_report.get('input_sha256') != first.get('output_sha256')
                or not re.fullmatch(r'[0-9a-f]{64}', root_report.get('output_sha256', ''))):
            raise RuntimeError('root answer media report input hashes do not match')
        source_answer.unlink()
        helper = command([inputs['image_tool'], 'add-install-file', root_answer, image, r'sources\od8prep.cmd', inputs['partition_helper']], image_tool=True)
        os.chmod(image, 0o600)
        if helper.get('added_file_sha256') != inputs_record['partition_helper']['sha256'] or helper.get('input_sha256') != root_report.get('output_sha256'):
            raise RuntimeError('helper media report input hashes do not match')
        root_answer.unlink()
        if image.stat().st_size >= 32 * 1024**3 or digest(image) != helper.get('output_sha256'):
            raise ValueError('staged medium size or hash invalid')
        for key, path in inputs.items():
            if digest(path) != inputs_record[key]['sha256']:
                raise RuntimeError(f'input changed during staging: {key}')
    finally:
        for temporary in (source_answer, root_answer, source_answer.with_suffix('.raw.partial'), root_answer.with_suffix('.raw.partial'), image.with_suffix('.raw.partial')):
            temporary.unlink(missing_ok=True)
    result = {'schema_version': 2, 'status': 'staged', 'target_disk_id': a.target_disk_id, 'inputs': inputs_record,
              'answer_paths': [r'sources\Autounattend.xml', 'Autounattend.xml'], 'answer_report': first,
              'root_answer_report': root_report, 'helper_report': helper, 'image_sha256': helper['output_sha256']}
    if compact_os == 'disable':
        result['compact_os'] = 'disable'
    (directory / 'stage.json').write_text(json.dumps(result, indent=2, sort_keys=True) + '\n')
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


def prepare(a):
    inputs = {key: Path(getattr(a, key)).resolve(strict=True) for key in ('rom', 'manifest', 'runner', 'image_tool')}
    if not all(p.is_file() for p in inputs.values()):
        raise ValueError('all inputs must be files')
    stage_dir = Path(a.stage_dir).resolve(strict=True)
    stage = json.loads((stage_dir / 'stage.json').read_text())
    media = stage_dir / 'install.raw'
    if stage.get('status') != 'staged' or stage.get('target_disk_id') != a.target_disk_id or not media.is_file() or media.stat().st_size >= 32 * 1024**3 or digest(media) != stage.get('image_sha256'):
        raise ValueError('staged media provenance, disk ID, size or hash invalid')
    inputs['staged_media'] = media
    manifest = json.loads(inputs['manifest'].read_text())
    paths = [item.get('path', '').replace('\\', '/').lower() for item in manifest.get('files', [])]
    if paths != ['od8/firstlogon.ps1']:
        raise ValueError('payload manifest must contain only OD8/firstlogon.ps1')
    if manifest['files'][0].get('sha256') != digest(REPO / 'guest/windows/tests/firstlogon.ps1'):
        raise ValueError('manifest script differs from repository script')
    root = Path(a.out_root).resolve()
    root.mkdir(parents=True, exist_ok=True)
    directory = run_dir(root, a.run_id)
    directory.mkdir(mode=0o700)
    nonces = [secrets.token_hex(16), secrets.token_hex(16)]
    while nonces[1] == nonces[0]:
        nonces[1] = secrets.token_hex(16)
    result = {'schema_version': 1, 'run_id': a.run_id, 'status': 'preparing', 'acceptance': 'blocked', 'blockers': BLOCKERS, 'inputs': {k: {'path': str(v), 'sha256': digest(v)} for k, v in inputs.items()}, 'runner_probe': probe_runner_multi_disk(inputs['runner']), 'target_disk_id': a.target_disk_id, 'nonces': dict(zip(('install', 'boot'), nonces))}
    report = directory / 'prepare.json'
    def save():
        report.write_text(json.dumps(result, indent=2, sort_keys=True) + '\n')
    save()
    try:
        for name, nonce in zip(('install', 'boot'), nonces):
            payload = directory / (name + '-payload.raw')
            item = command([inputs['image_tool'], 'make-data-disk', inputs['manifest'], payload, '--nonce', nonce], image_tool=True)
            if item.get('manifest_sha256') != result['inputs']['manifest']['sha256'] or item.get('nonce_present') != 'true' or item.get('output_sha256') != digest(payload):
                raise RuntimeError('payload report identity mismatch')
            result[name + '_payload_report'] = item
        for name in ('install', 'boot'):
            if (directory / (name + '-payload.raw')).stat().st_size >= 32 * 1024**3:
                raise ValueError('payload must be smaller than 32 GiB')
        result['nvram_report'] = command([inputs['runner'], 'prepare-secure-boot-nvram', 'defaults', '--out', directory / 'nvram.bin'])
        if result['nvram_report'].get('status') != 'prepared' or result['nvram_report'].get('snapshot_sha256') != digest(directory / 'nvram.bin'):
            raise RuntimeError('invalid NVRAM preparation report')
        with open(directory / 'target.raw', 'xb') as f:
            f.truncate(64 * 1024**3)
        for key, path in inputs.items():
            if digest(path) != result['inputs'][key]['sha256']:
                raise RuntimeError(f'input changed during preparation: {key}')
        result['status'] = 'prepared_but_blocked'
    except (OSError, ValueError, RuntimeError) as e:
        result['status'] = 'preparation_failed'
        result['error'] = str(e)
        save()
        raise
    save()
    print(json.dumps({key: value for key, value in result.items() if key != 'nonces'}, indent=2, sort_keys=True))
    return 1


def validate_dual_answer_stage(stage):
    """Require the verified source→sources answer→root answer→helper chain."""
    if stage.get('schema_version') != 2 or stage.get('answer_paths') != [r'sources\Autounattend.xml', 'Autounattend.xml']:
        raise ValueError('staged media lacks verified dual answer-file placement')
    records = [stage.get('answer_report'), stage.get('root_answer_report'), stage.get('helper_report')]
    if any(not isinstance(r, dict) or r.get('outcome') != 'ok' or r.get('verified') != 'true' or r.get('published') != 'true' for r in records):
        raise ValueError('staged media has unverified placement reports')
    first, root, helper = records
    inputs = stage.get('inputs', {})
    answer_sha = inputs.get('answer_file', {}).get('sha256')
    source_sha = inputs.get('install_media', {}).get('sha256')
    helper_sha = inputs.get('partition_helper', {}).get('sha256')
    if (not all(isinstance(value, str) and re.fullmatch(r'[0-9a-f]{64}', value) for value in (answer_sha, source_sha, helper_sha))
            or not all(isinstance(r.get('output_sha256'), str) and re.fullmatch(r'[0-9a-f]{64}', r['output_sha256']) for r in records)
            or first.get('input_sha256') != source_sha or first.get('added_file_sha256') != answer_sha
            or root.get('input_sha256') != first.get('output_sha256') or root.get('added_file_sha256') != answer_sha
            or helper.get('input_sha256') != root.get('output_sha256') or helper.get('added_file_sha256') != helper_sha
            or helper.get('output_sha256') != stage.get('image_sha256')):
        raise ValueError('staged media placement hash chain is invalid')


def launch_install(a):
    directory = run_dir(a.out_root, a.run_id)
    info = directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('run directory must be an owner-private directory')
    prep = json.loads((directory / 'prepare.json').read_text())
    if (prep.get('schema_version') != 1 or prep.get('run_id') != a.run_id
            or prep.get('status') != 'prepared_but_blocked' or prep.get('target_disk_id') not in (0, 1, 2)):
        raise ValueError('prepared record must match this run and a supported target DiskID')
    if prep.get('runner_probe', {}).get('multi_disk') == 'rejected_by_parser':
        raise ValueError('selected runner rejected the required multi-disk topology')
    max_budget = 4_000_000_000_000 if getattr(a, 'preserve_state', False) else 1_000_000_000_000
    if not 1 <= a.budget <= max_budget or not 0 <= a.reset_restarts <= 32 or not 0 <= a.wall_seconds <= 86400:
        raise ValueError('invalid diagnostic budget, reset limit or wall timeout')

    inputs = prep['inputs']
    verified = {}
    for key in ('runner', 'rom', 'staged_media'):
        path = Path(inputs[key]['path'])
        if not path.is_absolute() or not path.is_file() or digest(path) != inputs[key]['sha256']:
            raise ValueError(f'{key} input changed since preparation')
        verified[key] = path
    stage = json.loads((verified['staged_media'].parent / 'stage.json').read_text())
    if (stage.get('status') != 'staged' or stage.get('target_disk_id') != prep['target_disk_id']
            or stage.get('image_sha256') != inputs['staged_media']['sha256']
            or verified['staged_media'].name != 'install.raw'):
        raise ValueError('staged media record does not match prepared DiskID or hash')
    validate_dual_answer_stage(stage)
    for name, source in (('generator', REPO / 'tools/build/make_windows_unattend.py'),
                         ('partition_helper', REPO / 'tools/build/od8prep.cmd')):
        if stage.get('inputs', {}).get(name, {}).get('sha256') != digest(source):
            raise ValueError(f'staged media does not use the current {name}')
    for name, expected in (('install-payload.raw', prep['install_payload_report']['output_sha256']),
                           ('nvram.bin', prep['nvram_report']['snapshot_sha256'])):
        path = directory / name
        file_info = path.lstat()
        if not stat.S_ISREG(file_info.st_mode) or file_info.st_nlink != 1 or digest(path) != expected:
            raise ValueError(f'{name} changed since preparation')
        verified[name] = path
    target = directory / 'target.raw'
    target_info = target.lstat()
    if (not stat.S_ISREG(target_info.st_mode) or target_info.st_nlink != 1
            or target_info.st_size != 64 * 1024**3 or target_info.st_blocks != 0):
        raise ValueError('target must be the pristine sparse 64-GiB file created by prepare')
    if verified['staged_media'].stat().st_size >= 32 * 1024**3 or verified['install-payload.raw'].stat().st_size >= 32 * 1024**3:
        raise ValueError('installer and payload must each be smaller than 32 GiB')
    if any(',' in str(p) for p in (verified['staged_media'], target, verified['install-payload.raw'])):
        raise ValueError('runner disk paths cannot contain commas')
    all_paths = [*verified.values(), target]
    identities = [(p.stat().st_dev, p.stat().st_ino) for p in all_paths]
    if len(set(identities)) != len(identities):
        raise ValueError('run inputs and writable disks must be distinct files')
    if getattr(a, 'preserve_state', False) and not probe_runner_tpm_handoff(verified['runner']):
        raise ValueError('selected runner did not establish TPM state handoff support')
    if getattr(a, 'turbo_compat32', False) and not probe_runner_turbo_compat32(verified['runner'], getattr(a, 'parallel', False)):
        raise ValueError('selected runner did not establish turbo-compat32 support')

    output = directory / 'install-launch'
    output.mkdir(mode=0o700)  # Atomic one-attempt claim; existing artifacts are never reused.
    args = [str(verified['runner']), 'boot-firmware', '--image', str(verified['rom']),
            '--com1-out', str(output / 'com1.txt'), '--budget', str(a.budget),
            '--cpu-loop', 'unified', '--guest', 'windows', '--vcpus', '2', '--ram-mib', '4096',
            '--nvme-pci', '--disk', str(verified['staged_media']) + ',ro', '--disk', str(target),
            '--disk', str(verified['install-payload.raw']), '--tpm', '--nvram-in', str(verified['nvram.bin']), '--nvram-out', str(output / 'nvram-final.bin'),
            '--reset-restarts', str(a.reset_restarts), '--phase-log', str(output / 'phase.jsonl'),
            '--stop-snapshot', str(output / 'stop.json'), '--framebuffer-out', str(output / 'framebuffer.bin'),
            '--framebuffer-every', '10', '--framebuffer-dir', str(output / 'frames'),
            '--framebuffer-max-files', '64' if getattr(a, 'preserve_state', False) else '16', '--framebuffer-max-bytes', str(256 * 1024**2)]
    if getattr(a, 'parallel', False):
        args.append('--parallel')
    if getattr(a, 'turbo_compat32', False):
        args.extend(['--turbo-compat32', '--turbo-stats'])
    if getattr(a, 'write_cache', False):
        args.extend(['--disk-write-cache', str(target)])
    if getattr(a, 'preserve_state', False):
        args.extend(['--tpm-state-out', str(output / 'tpm-final.bin')])
    result, interrupted = run_attempt(output, args, None if a.wall_seconds == 0 else a.wall_seconds, a.run_id)
    if getattr(a, 'preserve_state', False) and not interrupted:
        try:
            create_install_handoff(directory, prep, result, (target_info.st_dev, target_info.st_ino),
                                   turbo_compat32=getattr(a, 'turbo_compat32', False))
            result['handoff'] = 'created'
        except (OSError, ValueError, KeyError, TypeError) as error:
            result['handoff'] = 'unavailable'
            result['handoff_error'] = str(error)
        (output / 'launch.json').write_text(json.dumps(result, indent=2, sort_keys=True) + '\n')
    print(json.dumps(result, indent=2, sort_keys=True))
    return 130 if interrupted else 1


def run_attempt(output, args, wall_seconds, run_id):
    result = {'schema_version': 1, 'run_id': run_id, 'status': 'running',
              'acceptance': 'blocked', 'host': {'status': 'running'}, 'guest': {'stop_reason': None},
              'argv': args, 'wall_seconds': wall_seconds}
    report_path = output / 'launch.json'
    def save():
        report_path.write_text(json.dumps(result, indent=2, sort_keys=True) + '\n')
    save()
    def save_stream(name, data):
        if data is not None:
            (output / name).write_bytes(data if isinstance(data, bytes) else data.encode('utf-8'))
    proc = None
    interrupted = False
    try:
        proc = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)
        try:
            stdout, stderr = proc.communicate(timeout=wall_seconds)
        except subprocess.TimeoutExpired:
            proc.kill()
            stdout, stderr = proc.communicate()
            save_stream('runner-stdout.json', stdout)
            save_stream('runner-stderr.txt', stderr)
            result['host'] = {'status': 'timeout'}
        else:
            save_stream('runner-stdout.json', stdout)
            save_stream('runner-stderr.txt', stderr)
            result['host'] = {'status': 'exited', 'returncode': proc.returncode}
            try:
                runner_report = json.loads(stdout)
                if isinstance(runner_report, dict) and runner_report.get('command') == 'boot-firmware':
                    result['guest'] = {'stop_reason': runner_report.get('stop_reason'), 'runner_status': runner_report.get('status')}
            except ValueError:
                result['host']['report'] = 'invalid_json'
        result['status'] = 'finished'
    except KeyboardInterrupt:
        if proc is not None:
            proc.kill()
            stdout, stderr = proc.communicate()
            save_stream('runner-stdout.json', stdout)
            save_stream('runner-stderr.txt', stderr)
        interrupted = True
        result['host'] = {'status': 'interrupted', 'returncode': 130}
        result['guest'] = {'stop_reason': None}
        result['status'] = 'finished'
    except OSError as error:
        result['host'] = {'status': 'launch_failed', 'error': str(error)}
        result['status'] = 'finished'
    save()
    return result, interrupted


def create_install_handoff(directory, prep, attempt, target_identity, turbo_compat32=False):
    """Bind one terminal install to its persistent outputs without copying them."""
    output = directory / 'install-launch'
    if (attempt.get('status') != 'finished' or attempt.get('host') != {'status': 'exited', 'returncode': 0}
            or attempt.get('guest') != {'stop_reason': 'Shutdown', 'runner_status': 'completed'}):
        raise ValueError('install did not complete with guest Shutdown')
    report_path = output / 'runner-stdout.json'
    report_bytes = report_path.read_bytes()
    report = json.loads(report_bytes)
    require_terminal_tpm_report(report)
    if (report.get('image_sha256') != prep['inputs']['rom']['sha256']
            or digest(Path(prep['inputs']['runner']['path'])) != prep['inputs']['runner']['sha256']):
        raise ValueError('runner or firmware identity changed during install')
    expected_disks = [(Path(prep['inputs']['staged_media']['path']), True),
                      (directory / 'target.raw', False), (directory / 'install-payload.raw', False)]
    candidate = report.get('nvme_candidate')
    disks = candidate.get('disks', []) if isinstance(candidate, dict) else []
    if (not isinstance(disks, list) or len(disks) != 3 or any(not isinstance(entry, dict) or entry.get('ordinal') != index or entry.get('read_only') is not read_only
            or Path(entry.get('path', '')).resolve() != path.resolve()
            for index, (entry, (path, read_only)) in enumerate(zip(disks, expected_disks)))):
        raise ValueError('runner report does not establish install disk roles')
    report_fp = fingerprint_private(report_path)
    if report_fp['sha256'] != hashlib.sha256(report_bytes).hexdigest():
        raise ValueError('runner report changed while reading')
    target = fingerprint_private(directory / 'target.raw')
    if (target['size'] != 64 * 1024**3 or (target['device'], target['inode']) != target_identity):
        raise ValueError('installed target identity changed during install')
    nvram = fingerprint_private(output / 'nvram-final.bin')
    tpm = fingerprint_private(output / 'tpm-final.bin')
    if nvram['sha256'] != report.get('nvram_snapshot_sha256'):
        raise ValueError('terminal NVRAM does not match runner report')
    payload = fingerprint_private(directory / 'install-payload.raw')
    handoff = {'schema_version': 1, 'run_id': prep['run_id'], 'target': target, 'nvram': nvram,
               'tpm': tpm, 'install_payload': payload, 'runner_report': report_fp,
               'runner_sha256': prep['inputs']['runner']['sha256'], 'rom_sha256': prep['inputs']['rom']['sha256'],
               'turbo_compat32': bool(turbo_compat32),
               'scope': 'local trusted workflow; no atomic multi-file snapshot against concurrent writers'}
    path = output / 'install-handoff.json'
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as stream:
        json.dump(handoff, stream, indent=2, sort_keys=True)
        stream.write('\n')


def require_terminal_tpm_report(report):
    state = report.get('tpm_state') if isinstance(report, dict) else None
    if (not isinstance(report, dict) or report.get('command') != 'boot-firmware'
            or report.get('status') != 'completed' or report.get('exit') != 'stopped'
            or report.get('stop_reason') != 'Shutdown' or not isinstance(state, dict)
            or state.get('written') is not True):
        raise ValueError('runner did not confirm terminal Shutdown and TPM export')


def verify_markers(data, nonce, build_hash, required):
    errors = []
    seen = {}
    offset = 0
    relevant_order = []
    for line in data.splitlines(keepends=True):
        start = offset
        offset += len(line)
        if not line.endswith(b'\n'):
            errors.append('unterminated marker')
            continue
        body = line[:-1]
        if body.endswith(b'\r'):
            body = body[:-1]
        match = MARKER.fullmatch(body)
        if not match:
            errors.append('malformed marker')
            continue
        n, phase, status, value = (part.decode('ascii') for part in match.groups())
        if n != nonce:
            errors.append('foreign nonce')
            continue
        seen.setdefault(phase, set()).add(status)
        if phase in required:
            relevant_order.append(phase)
        expected = hashlib.sha256(data[:start]).hexdigest() if phase == 'shutdown' else build_hash if phase in ('firstlogon', 'boot') else None
        if expected is not None and status == 'ok' and value != expected:
            errors.append('invalid ' + phase + ' hash')
    if relevant_order != list(required):
        errors.append('required phases are duplicated or out of order')
    for phase in required:
        statuses = seen.get(phase, set())
        if statuses != {'ok'}:
            errors.append('missing, failed, or ambiguous ' + phase)
    if any('fail' in statuses for statuses in seen.values()):
        errors.append('guest reported failure')
    return errors


def inspect_collection(summary_path, expected_target, expected_payload, expected_run_id, *, payload_sha256=None):
    summary_path = Path(summary_path).resolve(strict=True)
    summary = json.loads(summary_path.read_text())
    if summary.get('run_id') != expected_run_id:
        raise ValueError('collector run id mismatch')
    images = summary.get('images', [])
    if len(images) != 2 or [r.get('role') for r in images] != ['target', 'payload']:
        raise ValueError('collector must contain exactly target and payload')
    for record, expected in zip(images, (expected_target, expected_payload)):
        if Path(record.get('image', '')).resolve() != expected.resolve():
            raise ValueError('collector image identity mismatch')
        if not (record.get('attached') is True and record.get('detached') is True and record.get('image_unchanged') is True):
            raise ValueError('collector did not confirm read-only attachment and detach')
    for record in images:
        if not record.get('before', {}).get('sha256') or record.get('before') != record.get('after'):
            raise ValueError('collector must record unchanged SHA-256 fingerprints')
    if images[1]['before']['sha256'] != (payload_sha256 if payload_sha256 is not None else digest(expected_payload)):
        raise ValueError('collector payload hash mismatch')
    errors = []
    markers = None
    setup_logs = 0
    for record in images:
        for entry in record.get('files', []):
            if not entry.get('copied'):
                continue
            path = (summary_path.parent / entry['path']).resolve(strict=True)
            if not path.is_relative_to(summary_path.parent) or not path.is_file() or digest(path) != entry.get('sha256'):
                raise ValueError('collector file identity mismatch')
            if record['role'] == 'payload' and entry['path'].lower() == 'payload/1/od8/markers.txt':
                if markers is not None:
                    raise ValueError('multiple marker files')
                markers = path.read_bytes()
            if record['role'] == 'target' and entry.get('category') in ('panther', 'panther_bt') and path.name.lower() == 'setuperr.log':
                setup_logs += 1
                raw = path.read_bytes()
                text = raw.decode('utf-16' if raw.startswith((b'\xff\xfe', b'\xfe\xff')) else 'utf-8-sig', errors='replace')
                for number, line in enumerate(text.splitlines(), 1):
                    if 'error' in line.lower():
                        errors.append({'path': entry['path'], 'line': number, 'sha256': hashlib.sha256(line.encode('utf-8')).hexdigest()})
    if markers is None:
        raise ValueError('collector did not extract markers')
    if not setup_logs:
        errors.append({'error': 'setuperr.log missing'})
    password_status = images[0].get('cached_unattend_password', 'missing')
    if password_status not in ('removed_or_empty', 'nonempty_unknown', 'missing', 'unparseable', 'ambiguous'):
        password_status = 'unparseable'
    return markers, errors, password_status


def launch_boot(a):
    """Run one cold boot only after binding the successful install and state."""
    if getattr(a, 'parallel', False):
        raise ValueError('parallel mode is not supported for the two-disk boot profile')
    directory = run_dir(a.out_root, a.run_id)
    info = directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('run directory must be an owner-private directory')
    if not 1 <= a.budget <= 1_000_000_000_000 or not 0 <= a.reset_restarts <= 32 or not 1 <= a.wall_seconds <= 86400:
        raise ValueError('invalid diagnostic budget, reset limit or wall timeout')
    if not re.fullmatch(r'[0-9]+\.[0-9]+', a.build, flags=re.ASCII):
        raise ValueError('build must be CurrentBuild.UBR')
    prep, _ = read_private_json(directory / 'prepare.json')
    if prep.get('schema_version') != 1 or prep.get('run_id') != a.run_id or prep.get('status') != 'prepared_but_blocked':
        raise ValueError('invalid preparation record')
    nonces = prep.get('nonces', {})
    if (not all(isinstance(nonces.get(k), str) and re.fullmatch(r'[0-9a-f]{32}', nonces[k]) for k in ('install', 'boot'))
            or nonces['install'] == nonces['boot']):
        raise ValueError('invalid or repeated run nonces')
    install = directory / 'install-launch'
    attempt, _ = read_private_json(install / 'launch.json')
    if (attempt.get('run_id') != a.run_id or attempt.get('handoff') != 'created'
            or attempt.get('status') != 'finished' or attempt.get('host') != {'status': 'exited', 'returncode': 0}
            or attempt.get('guest') != {'stop_reason': 'Shutdown', 'runner_status': 'completed'}):
        raise ValueError('install attempt does not establish a terminal Shutdown handoff')
    handoff, handoff_fp = read_private_json(install / 'install-handoff.json')
    if handoff.get('schema_version') != 1 or handoff.get('run_id') != a.run_id:
        raise ValueError('invalid install handoff')
    report_path = install / 'runner-stdout.json'
    report, report_fp = read_private_json(report_path)
    if report_fp != handoff.get('runner_report'):
        raise ValueError('install runner report identity changed')
    require_terminal_tpm_report(report)
    target, nvram, tpm = directory / 'target.raw', install / 'nvram-final.bin', install / 'tpm-final.bin'
    install_payload, boot_payload = directory / 'install-payload.raw', directory / 'boot-payload.raw'
    for name, path in (('target', target), ('nvram', nvram), ('tpm', tpm), ('install_payload', install_payload)):
        observed = fingerprint_private(path)
        if observed != handoff.get(name):
            raise ValueError(f'install handoff {name} changed')
    if report.get('nvram_snapshot_sha256') != handoff['nvram']['sha256']:
        raise ValueError('terminal NVRAM report mismatch')
    fresh = fingerprint_private(boot_payload)
    boot_report = prep['boot_payload_report']
    if (boot_report.get('nonce_present') != 'true'
            or boot_report.get('manifest_sha256') != prep['inputs']['manifest']['sha256']
            or fresh['sha256'] != boot_report.get('output_sha256') or fresh['size'] >= 32 * 1024**3):
        raise ValueError('fresh boot payload differs from preparation')
    runner = Path(prep['inputs']['runner']['path'])
    rom = Path(prep['inputs']['rom']['path'])
    if (not runner.is_absolute() or not rom.is_absolute() or digest(runner) != handoff.get('runner_sha256')
            or digest(rom) != handoff.get('rom_sha256')
            or handoff['runner_sha256'] != prep['inputs']['runner']['sha256']
            or handoff['rom_sha256'] != prep['inputs']['rom']['sha256']):
        raise ValueError('runner or ROM differs from install')
    paths = (runner, rom, target, nvram, tpm, install_payload, boot_payload)
    identities = [(p.stat().st_dev, p.stat().st_ino) for p in paths]
    if len(set(identities)) != len(identities) or any(',' in str(p) for p in (boot_payload, target)):
        raise ValueError('boot inputs must be distinct and disk paths cannot contain commas')
    markers, _, _ = inspect_collection(a.install_summary, target, install_payload, a.run_id + '-install',
                                       payload_sha256=handoff['install_payload']['sha256'])
    summary = json.loads(Path(a.install_summary).read_text())
    if summary['images'][0]['before']['sha256'] != handoff['target']['sha256']:
        raise ValueError('collector target does not match terminal install')
    if verify_markers(markers, nonces['install'], hashlib.sha256(a.build.encode('utf-8')).hexdigest(), ('firstlogon', 'shutdown')):
        raise ValueError('install markers do not prove the requested build and nonce')
    if getattr(a, 'turbo_compat32', False) and not probe_runner_turbo_compat32(runner):
        raise ValueError('selected runner did not establish turbo-compat32 support')
    output = directory / 'boot-launch'
    output.mkdir(mode=0o700)
    args = [str(runner), 'boot-firmware', '--image', str(rom), '--com1-out', str(output / 'com1.txt'),
            '--budget', str(a.budget), '--cpu-loop', 'unified', '--guest', 'windows', '--vcpus', '2', '--ram-mib', '4096',
            '--nvme-pci', '--disk', str(boot_payload), '--disk', str(target), '--tpm',
            '--nvram-in', str(nvram), '--nvram-out', str(output / 'nvram-final.bin'),
            '--tpm-state-in', str(tpm), '--tpm-state-out', str(output / 'tpm-final.bin'),
            '--reset-restarts', str(a.reset_restarts), '--phase-log', str(output / 'phase.jsonl'),
            '--stop-snapshot', str(output / 'stop.json'), '--framebuffer-out', str(output / 'framebuffer.bin'),
            '--framebuffer-every', '10', '--framebuffer-dir', str(output / 'frames'),
            '--framebuffer-max-files', '16', '--framebuffer-max-bytes', str(256 * 1024**2)]
    if getattr(a, 'turbo_compat32', False):
        args.extend(['--turbo-compat32', '--turbo-stats'])
    result, interrupted = run_attempt(output, args, a.wall_seconds, a.run_id)
    if not interrupted:
        try:
            create_boot_handoff(directory, prep, handoff, handoff_fp, fresh, result,
                                turbo_compat32=getattr(a, 'turbo_compat32', False))
            result['handoff'] = 'created'
        except (OSError, ValueError, KeyError, TypeError) as error:
            result['handoff'] = 'unavailable'
            result['handoff_error'] = str(error)
        (output / 'launch.json').write_text(json.dumps(result, indent=2, sort_keys=True) + '\n')
    print(json.dumps(result, indent=2, sort_keys=True))
    return 130 if interrupted else 1


def create_boot_handoff(directory, prep, install_handoff, install_handoff_fp, initial_payload, attempt, turbo_compat32=False):
    """Bind a true terminal boot and its outputs to the consumed install state."""
    output = directory / 'boot-launch'
    if (attempt.get('status') != 'finished' or attempt.get('host') != {'status': 'exited', 'returncode': 0}
            or attempt.get('guest') != {'stop_reason': 'Shutdown', 'runner_status': 'completed'}):
        raise ValueError('boot did not complete with guest Shutdown')
    report, report_fp = read_private_json(output / 'runner-stdout.json')
    require_terminal_tpm_report(report)
    if (report.get('image_sha256') != install_handoff['rom_sha256']
            or digest(Path(prep['inputs']['runner']['path'])) != install_handoff['runner_sha256']):
        raise ValueError('runner or firmware identity changed during boot')
    expected = [(directory / 'boot-payload.raw', False), (directory / 'target.raw', False)]
    candidate = report.get('nvme_candidate')
    disks = candidate.get('disks', []) if isinstance(candidate, dict) else []
    if (not isinstance(disks, list) or len(disks) != 2
            or any(not isinstance(entry, dict) or entry.get('ordinal') != index
                   or entry.get('read_only') is not read_only
                   or Path(entry.get('path', '')).resolve() != path.resolve()
                   for index, (entry, (path, read_only)) in enumerate(zip(disks, expected)))):
        raise ValueError('runner report does not establish boot disk roles')
    old_handoff, current_handoff_fp = read_private_json(directory / 'install-launch/install-handoff.json')
    if old_handoff != install_handoff or current_handoff_fp != install_handoff_fp:
        raise ValueError('consumed install handoff changed during boot')
    for name, path in (('nvram', directory / 'install-launch/nvram-final.bin'),
                       ('tpm', directory / 'install-launch/tpm-final.bin')):
        if fingerprint_private(path) != install_handoff[name]:
            raise ValueError(f'consumed install {name} changed during boot')
    target = fingerprint_private(directory / 'target.raw')
    payload = fingerprint_private(directory / 'boot-payload.raw')
    for name, observed, before in (('target', target, install_handoff['target']), ('payload', payload, initial_payload)):
        if observed['size'] != before['size'] or (observed['device'], observed['inode']) != (before['device'], before['inode']):
            raise ValueError(f'boot {name} identity changed')
    nvram = fingerprint_private(output / 'nvram-final.bin')
    tpm = fingerprint_private(output / 'tpm-final.bin')
    if nvram['sha256'] != report.get('nvram_snapshot_sha256'):
        raise ValueError('terminal boot NVRAM does not match runner report')
    handoff = {'schema_version': 1, 'run_id': prep['run_id'], 'install_handoff': install_handoff_fp,
               'target_before': install_handoff['target'], 'target': target,
               'boot_payload_before': initial_payload, 'boot_payload': payload,
               'nvram_in': install_handoff['nvram'], 'tpm_in': install_handoff['tpm'], 'nvram': nvram, 'tpm': tpm,
               'runner_report': report_fp, 'runner_sha256': install_handoff['runner_sha256'],
               'rom_sha256': install_handoff['rom_sha256'], 'turbo_compat32': bool(turbo_compat32),
               'scope': 'local trusted workflow; no atomic multi-file snapshot against concurrent writers'}
    fd = os.open(output / 'boot-handoff.json', os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as stream:
        json.dump(handoff, stream, indent=2, sort_keys=True)
        stream.write('\n')


def handoff_turbo_compat32(directory, role):
    """Return the phase's recorded Compat32 opt-in; a handoff without the field predates it and means False.

    None means the handoff is missing, unreadable or carries a non-boolean value."""
    name = 'install-launch/install-handoff.json' if role == 'install' else 'boot-launch/boot-handoff.json'
    try:
        handoff, _ = read_private_json(directory / name)
        value = handoff.get('turbo_compat32', False)
    except (OSError, ValueError, AttributeError):
        return None
    return value if isinstance(value, bool) else None


def cross_phase_bound(directory, prep, a, results):
    """Check recorded collector and runner hashes against both terminal handoffs."""
    try:
        nonces = prep['nonces']
        if (not all(isinstance(nonces[k], str) and re.fullmatch(r'[0-9a-f]{32}', nonces[k]) for k in ('install', 'boot'))
                or nonces['install'] == nonces['boot']
                or any(results[k]['marker_errors'] or results[k]['stop_errors'] for k in ('install', 'boot'))):
            return False
        install, install_fp = read_private_json(directory / 'install-launch/install-handoff.json')
        boot, _ = read_private_json(directory / 'boot-launch/boot-handoff.json')
        if (any(not isinstance(h, dict) or h.get('schema_version') != 1 or h.get('run_id') != a.run_id for h in (install, boot))
                or boot.get('install_handoff') != install_fp or boot.get('target_before') != install['target']
                or boot.get('nvram_in') != install['nvram'] or boot.get('tpm_in') != install['tpm']
                or boot.get('runner_sha256') != install['runner_sha256'] or boot.get('rom_sha256') != install['rom_sha256']):
            return False
        target = (directory / 'target.raw').stat()
        if any((h['target']['device'], h['target']['inode'], h['target']['size']) !=
               (target.st_dev, target.st_ino, target.st_size) for h in (install, boot)):
            return False
        for role, handoff, payload_key in (('install', install, 'install_payload'), ('boot', boot, 'boot_payload')):
            report, report_fp = read_private_json(Path(getattr(a, role + '_report')))
            if not isinstance(report, dict):
                return False
            require_terminal_tpm_report(report)
            if report_fp['sha256'] != handoff['runner_report']['sha256']:
                return False
            summary, _ = read_private_json(Path(getattr(a, role + '_summary')))
            images = summary['images']
            if (images[0]['before']['sha256'] != handoff['target']['sha256']
                    or images[1]['before']['sha256'] != handoff[payload_key]['sha256']):
                return False
        return True
    except (OSError, ValueError, KeyError, TypeError, IndexError):
        return False


def verify(a):
    directory = run_dir(a.out_root, a.run_id)
    prep = json.loads((directory / 'prepare.json').read_text())
    if prep.get('run_id') != a.run_id or prep.get('status') != 'prepared_but_blocked':
        raise ValueError('invalid preparation record')
    build_hash = hashlib.sha256(a.build.encode('utf-8')).hexdigest()
    results = {}
    for role, required in (('install', ('firstlogon', 'shutdown')), ('boot', ('boot', 'shutdown'))):
        report = json.loads(Path(getattr(a, role + '_report')).read_text())
        stop_errors = [] if (report.get('command') == 'boot-firmware' and report.get('status') == 'completed' and report.get('stop_reason') == 'Shutdown') else ['missing or non-Shutdown stop']
        markers, log_errors, password_status = inspect_collection(getattr(a, role + '_summary'), directory / 'target.raw', directory / (role + '-payload.raw'), a.run_id + '-' + role)
        results[role] = {'marker_errors': verify_markers(markers, prep['nonces'][role], build_hash, required), 'stop_errors': stop_errors, 'setup_findings': log_errors, 'cached_unattend_password': password_status, 'cached_unattend_password_acceptable': password_status == 'removed_or_empty', 'target_snapshot_binding': 'unverified',
                        'turbo_compat32': handoff_turbo_compat32(directory, role)}
    bound = cross_phase_bound(directory, prep, a, results)
    if bound:
        for role in results:
            results[role]['target_snapshot_binding'] = 'proved'
    # These artifacts alone do not prove the required hardware and execution configuration.
    blockers = BLOCKERS + ['runner topology, setup log interpretation and platform gates require independent verification']
    if not bound:
        blockers.append('historical target snapshot binding requires independent verification')
    print(json.dumps({'run_id': a.run_id, 'evidence': results, 'acceptance': 'blocked', 'blockers': blockers}, indent=2))
    return 1


# ---------------------------------------------------------------------------
# quick: one command from an ISO to the installed system, built only from the
# existing steps. It adds no preparation logic of its own: each step below is a
# call to an existing function (or tool) plus a check of the files that step
# leaves behind. Those files are also what makes a rerun resumable.

QUICK_STEPS = ('import', 'stage', 'prepare', 'install', 'collect', 'boot')
QUICK_TITLES = {
    'import': 'convert the ISO to an install medium (od-image-tool import-install-media)',
    'stage': 'add the answer file and helper to the medium (stage-media)',
    'prepare': 'create payload disks, NVRAM and the empty target (prepare)',
    'install': 'run the Windows installation (launch-install --preserve-state)',
    'collect': 'collect logs and markers from the installed disk (windows_collect_logs.py)',
    'boot': 'boot the installed system once (launch-boot)',
}
QUICK_IMAGE_INDEX = 6  # the answer file generator's default install image (Pro)
QUICK_STAGE_TEMP = ('Autounattend.xml', 'answer.raw', 'root-answer.raw', 'install.raw',
                    'answer.raw.partial', 'root-answer.raw.partial', 'install.raw.partial')
QUICK_EPILOG = """\
steps, in order, each skipped when its files already show it finished:
  import, stage, prepare, install, collect, boot
A rerun with the same --out continues at the first unfinished step and never
overwrites finished work. Leftovers of an interrupted import, stage or prepare
(derived copies and *.partial files only) are removed with a message; an
install or boot attempt that did not finish is never touched: its evidence
stays and the run must be repeated with a new --run-id (the existing launcher
needs a pristine target disk). Two quick runs in one --out are refused
(<out>/.quick.lock).

The password is read only by the stage step and lives in plain text in
<out>/stage/Autounattend.xml and on the install media (<out>/media.raw copies,
the staged media and the answer images). Changing --password-file after stage
is finished has no effect: remove <out>/stage (and rerun) to stage again.
--password-file must be a regular file you own with no group or other
permission bits, outside the repository or under work/.

prepare, launch-install and launch-boot always exit 1 and record
"acceptance: blocked": that is the launcher's deliberate refusal to call a run
accepted without independent verification (see `verify`), not a failure.
quick therefore judges each step by the files it wrote (prepare.json status,
launch.json, handoffs), never by that exit code, bypasses none of the launcher
checks, and never claims acceptance. Exit codes: 0 all steps finished,
1 stopped at a step (message says why and how to continue), 2 error,
130 interrupted.

--build (CurrentBuild.UBR, for example 26100.1742) is only needed by the last
step: the guest marker contains its SHA-256. Without it quick asks
`od-image-tool install-editions --iso` for the <BUILD>.<SPBUILD> of the edition
image the answer file installs (index 6, Pro) and says so ("expectation taken
from the ISO metadata"); if the ISO does not state it, quick stops after the
install and the log collection and a rerun with --build boots.

The boot step will NOT show a desktop: the installed system is booted once with
the diagnostic OD8Boot task, which stops at the sign-in screen and shuts the
guest down. The desktop is visible only in the last frames of
<out>/runs/<run-id>/install-launch/frames (first sign-in). A desktop with one
command is `od-runner windows-install` (slices 3-4 of the install plan).
"""


class QuickStop(Exception):
    """A step stopped without an error; the message says how to continue."""

    def __init__(self, message, code=1):
        super().__init__(message)
        self.code = code


def _quick_say(message):
    print('[quick %s] %s' % (time.strftime('%H:%M:%S'), message), flush=True)


def _json_or_none(path):
    try:
        value = json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def quick_paths(a):
    out = Path(a.out).resolve()
    runs = out / 'runs'
    run = run_dir(runs, a.run_id)
    return SimpleNamespace(
        out=out, media=out / 'media.raw', import_report=out / 'import.json', stage=out / 'stage',
        manifest=out / 'payload-manifest.json', runs=runs, run=run, collect=out / 'collect',
        summary=out / 'collect' / (a.run_id + '-install') / 'logs' / 'summary.json', logs=out / 'quick-logs')


def quick_check_out(out):
    """The output directory holds a password-bearing answer file and 64-GiB disks: keep it private and out of Git."""
    work = (REPO / 'work').resolve()
    inside_repo = out == REPO or REPO in out.parents
    if inside_repo and not (out == work or work in out.parents):
        raise ValueError('--out inside the repository must be under work/ (ignored by Git)')
    if not out.exists():
        out.mkdir(mode=0o700, parents=True)
    info = out.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('--out must be an owner-private directory (mode 0700) owned by you')


@contextlib.contextmanager
def quick_lock(out):
    """One quick per --out: a second one would delete the first one's *.partial files and prepare leftovers."""
    descriptor = os.open(out / '.quick.lock', os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, 0o600)
    try:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as e:
            raise ValueError('another quick run uses %s (%s is locked)' % (out, out / '.quick.lock')) from e
        yield
    finally:
        os.close(descriptor)


def quick_check_password_file(path):
    """The password sits in plain text in the answer file, so its source must not be readable by others or tracked by Git."""
    work = (REPO / 'work').resolve()
    if (path == REPO or REPO in path.parents) and not (path == work or work in path.parents):
        raise ValueError('--password-file inside the repository must be under work/ (ignored by Git)')
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('--password-file must be a regular file you own with no group or other permission bits (chmod 600)')


def quick_iso_build(image_tool, iso, index=QUICK_IMAGE_INDEX):
    """<BUILD>.<SPBUILD> of an edition from the ISO's own metadata, or None when the tool or the ISO does not state it."""
    try:
        result = subprocess.run([str(image_tool), 'install-editions', '--iso', str(iso)], stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=600)
    except (OSError, subprocess.SubprocessError):
        return None
    if result.returncode:
        return None
    pairs = [line.split('=', 1) for line in result.stdout.splitlines() if '=' in line]
    value = dict(pairs).get('edition.%d.build' % index)
    return value if value is not None and re.fullmatch(r'[0-9]+\.[0-9]+', value, flags=re.ASCII) else None


def quick_media_identity(path):
    info = Path(path).stat()
    return {'path': str(Path(path).resolve()), 'size': info.st_size, 'mtime_ns': info.st_mtime_ns}


def quick_import_state(p, a):
    report = _json_or_none(p.import_report)
    if report is None:
        if p.media.exists():
            raise ValueError('%s exists but %s does not: it was not published by quick; remove it or choose another --out' % (p.media, p.import_report.name))
        return 'pending'
    if (report.get('status') != 'imported' or not p.media.is_file()
            or p.media.stat().st_size != report.get('media', {}).get('size')):
        raise ValueError('%s does not describe %s; remove both to import again' % (p.import_report.name, p.media.name))
    if a.iso.exists() and quick_media_identity(a.iso) != report.get('iso'):
        raise ValueError('--out already holds a medium imported from a different ISO (path, size or time differ); use another --out')
    return 'done'


def quick_stage_state(p, a):
    record = _json_or_none(p.stage / 'stage.json')
    if record is None:
        if (p.stage / 'stage.json').exists():
            raise ValueError('%s is not readable JSON; it is not deleted: remove %s yourself to stage again' % (p.stage / 'stage.json', p.stage))
        return 'pending'
    if (record.get('status') != 'staged' or not (p.stage / 'install.raw').is_file()
            or record.get('inputs', {}).get('install_media', {}).get('path') != str(p.media.resolve())):
        raise ValueError('%s does not describe the medium of this --out; remove %s to stage again' % (p.stage / 'stage.json', p.stage))
    if record.get('target_disk_id') != a.target_disk_id:
        raise ValueError('--out was staged for target DiskID %s, not %s' % (record.get('target_disk_id'), a.target_disk_id))
    return 'done'


def quick_prepare_state(p, a):
    record = _json_or_none(p.run / 'prepare.json')
    if record is not None and record.get('status') == 'prepared_but_blocked' and record.get('run_id') == a.run_id:
        return 'done'
    return 'pending'


def quick_attempt_state(directory, install):
    """done / pending / failed for an install-launch or boot-launch directory."""
    if not directory.exists():
        return 'pending', ''
    record = _json_or_none(directory / 'launch.json')
    if record is None:
        return 'failed', 'attempt directory without a readable launch.json'
    host, guest = record.get('host'), record.get('guest')
    handoff = directory / ('install-handoff.json' if install else 'boot-handoff.json')
    if (record.get('status') == 'finished' and host == {'status': 'exited', 'returncode': 0}
            and guest == {'stop_reason': 'Shutdown', 'runner_status': 'completed'}
            and record.get('handoff') == 'created' and handoff.is_file()):
        return 'done', ''
    detail = 'status=%s host=%s guest=%s' % (record.get('status'), json.dumps(host, sort_keys=True), json.dumps(guest, sort_keys=True))
    if record.get('handoff_error'):
        detail += ' handoff_error=%s' % record['handoff_error']
    return 'failed', detail


def quick_collect_state(p, a):
    """Same acceptance as launch-boot applies to the collector summary."""
    handoff = _json_or_none(p.run / 'install-launch' / 'install-handoff.json')
    if handoff is None or not p.summary.is_file():
        return 'pending'
    try:
        inspect_collection(p.summary, p.run / 'target.raw', p.run / 'install-payload.raw', a.run_id + '-install',
                           payload_sha256=handoff['install_payload']['sha256'])
        summary = json.loads(p.summary.read_text())
        if summary['images'][0]['before']['sha256'] != handoff['target']['sha256']:
            return 'pending'
    except (OSError, ValueError, KeyError, TypeError, IndexError):
        return 'pending'
    return 'done'


def quick_states(p, a):
    states = {'import': quick_import_state(p, a)}
    states['stage'] = quick_stage_state(p, a)
    states['prepare'] = quick_prepare_state(p, a)
    states['install'] = quick_attempt_state(p.run / 'install-launch', True)[0]
    states['collect'] = quick_collect_state(p, a)
    states['boot'] = quick_attempt_state(p.run / 'boot-launch', False)[0]
    return states


def quick_logged(p, name, function, *args, **kwargs):
    """Run an existing step with its JSON chatter appended to quick-logs/<name>.txt instead of the terminal."""
    p.logs.mkdir(mode=0o700, exist_ok=True)
    path = p.logs / (name + '.txt')
    with open(path, 'a') as stream:
        stream.write('--- %s ---\n' % time.strftime('%Y-%m-%d %H:%M:%S'))
        stream.flush()
        with contextlib.redirect_stdout(stream):
            try:
                return function(*args, **kwargs)
            finally:
                stream.flush()


def quick_remove_stage_leftovers(p):
    """An interrupted stage-media leaves only derived copies in its own directory; anything else is never touched."""
    if not p.stage.exists():
        return
    names = {child.name for child in p.stage.iterdir()}
    if not names <= set(QUICK_STAGE_TEMP) or 'stage.json' in names:
        raise ValueError('%s exists but holds unexpected files; remove it yourself' % p.stage)
    _quick_say('removing leftovers of an interrupted stage-media: %s' % (', '.join(sorted(names)) or 'empty directory'))
    for child in p.stage.iterdir():
        child.unlink()
    p.stage.rmdir()


def quick_remove_prepare_leftovers(p):
    """A prepare that did not finish created only fresh derived files; once a launch exists nothing is removed."""
    if not p.run.exists():
        return
    if (p.run / 'install-launch').exists():
        raise ValueError('%s holds an install attempt but no finished prepare record' % p.run)
    names = {child.name for child in p.run.iterdir()}
    known = {'prepare.json', 'install-payload.raw', 'boot-payload.raw', 'nvram.bin', 'target.raw'}
    known |= {name + '.partial' for name in known}
    if not names <= known:
        raise ValueError('%s exists but holds unexpected files; remove it yourself or use another --run-id' % p.run)
    _quick_say('removing leftovers of an unfinished prepare: %s' % ', '.join(sorted(names)))
    for child in p.run.iterdir():
        child.unlink()
    p.run.rmdir()


def quick_write_manifest(p):
    """The payload manifest prepare requires: exactly the repository's firstlogon.ps1, hashed now."""
    script = REPO / 'guest/windows/tests/firstlogon.ps1'
    expected = digest(script)
    if p.manifest.exists():
        manifest = _json_or_none(p.manifest) or {}
        files = manifest.get('files')
        if not isinstance(files, list) or len(files) != 1 or files[0].get('sha256') != expected:
            raise ValueError('%s does not match the current firstlogon.ps1; remove it to regenerate' % p.manifest)
        return
    record = {'version': 1, 'comment': 'generated by windows_install.py quick',
              'files': [{'path': 'OD8/firstlogon.ps1', 'source': str(script), 'sha256': expected}]}
    with open(p.manifest, 'x') as stream:
        json.dump(record, stream, indent=2, sort_keys=True)
        stream.write('\n')


def quick_step_import(p, a):
    partial = p.media.with_name(p.media.name + '.partial')
    if partial.exists():
        _quick_say('removing leftover of an interrupted import: %s' % partial.name)
        partial.unlink()
    identity = quick_media_identity(a.iso)
    report = command([a.image_tool, 'import-install-media', a.iso, p.media], image_tool=True)
    os.chmod(p.media, 0o600)
    record = {'schema_version': 1, 'status': 'imported', 'iso': identity,
              'media': {'path': str(p.media), 'size': p.media.stat().st_size}, 'report': report}
    p.import_report.write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')


def quick_step_stage(p, a):
    quick_remove_stage_leftovers(p)
    options = SimpleNamespace(install_media=p.media, image_tool=a.image_tool, password_file=a.password_file,
                              stage_dir=p.stage, target_disk_id=a.target_disk_id, product_key_file=None, compact_os='auto')
    quick_logged(p, 'stage', stage_media, options)


def quick_step_prepare(p, a):
    quick_remove_prepare_leftovers(p)
    quick_write_manifest(p)
    options = SimpleNamespace(rom=a.rom, manifest=p.manifest, runner=a.runner, image_tool=a.image_tool,
                              stage_dir=p.stage, target_disk_id=a.target_disk_id, out_root=p.runs, run_id=a.run_id)
    code = quick_logged(p, 'prepare', prepare, options)
    _quick_say('prepare exited %s by design (acceptance stays blocked); judging it by prepare.json' % code)


def quick_step_install(p, a):
    options = SimpleNamespace(out_root=p.runs, run_id=a.run_id, budget=a.budget, reset_restarts=a.reset_restarts,
                              wall_seconds=a.install_wall_seconds, parallel=a.parallel, write_cache=a.write_cache,
                              preserve_state=True, turbo_compat32=a.turbo_compat32)
    launch = p.run / 'install-launch'
    _quick_say('installation started; this takes hours and prints nothing until it ends (Ctrl-C kills it and loses the attempt)')
    _quick_say('watch: tail -f %s ; frames: %s ; guest serial: %s' % (launch / 'phase.jsonl', launch / 'frames', launch / 'com1.txt'))
    _quick_say('a frame dump converts to PNG with tools/build/display_raw_to_png.py')
    code = quick_logged(p, 'install', launch_install, options)
    _quick_say('launch-install exited %s by design (acceptance stays blocked); judging it by launch.json' % code)
    return code


def quick_step_collect(p, a):
    collector = REPO / 'tests/compat/windows_collect_logs.py'
    if p.summary.exists():
        _quick_say('collector summary exists but is not acceptable; collecting again (the collector replaces its own logs directory)')
    argv = [sys.executable, '-I', str(collector), '--run-id', a.run_id + '-install', '--target-image', str(p.run / 'target.raw'),
            '--payload-image', str(p.run / 'install-payload.raw'), '--out-root', str(p.collect), '--json', '--hash-images']
    result = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    p.logs.mkdir(mode=0o700, exist_ok=True)
    with open(p.logs / 'collect.txt', 'a') as stream:
        stream.write('--- %s exit %s ---\n%s\n%s\n' % (time.strftime('%Y-%m-%d %H:%M:%S'), result.returncode, result.stdout, result.stderr))
    if result.returncode:
        raise QuickStop('log collection failed with exit code %s (3: macOS did not mount the volume, 4: no Windows directory on it); '
                        'see %s; after fixing, rerun with the same --out to repeat only this step' % (result.returncode, p.logs / 'collect.txt'))


def quick_step_boot(p, a):
    options = SimpleNamespace(out_root=p.runs, run_id=a.run_id, budget=a.boot_budget, reset_restarts=a.reset_restarts,
                              wall_seconds=a.boot_wall_seconds, turbo_compat32=a.turbo_compat32, parallel=False,
                              install_summary=p.summary, build=a.build)
    boot = p.run / 'boot-launch'
    _quick_say('booting the installed system (budget %d instructions, wall limit %ds); frames: %s' % (a.boot_budget, a.boot_wall_seconds, boot / 'frames'))
    code = quick_logged(p, 'boot', launch_boot, options)
    _quick_say('launch-boot exited %s by design (acceptance stays blocked); judging it by launch.json' % code)
    return code


def quick_validate(a):
    if not ID.fullmatch(a.run_id) or a.run_id in ('.', '..'):
        raise ValueError('invalid --run-id')
    if not 1 <= a.budget <= 4_000_000_000_000 or not 1 <= a.boot_budget <= 1_000_000_000_000:
        raise ValueError('--budget must be 1..4000000000000 and --boot-budget 1..1000000000000')
    if not 0 <= a.reset_restarts <= 32 or not 0 <= a.install_wall_seconds <= 86400 or not 1 <= a.boot_wall_seconds <= 86400:
        raise ValueError('--reset-restarts 0..32, --install-wall-seconds 0..86400 (0 = no limit), --boot-wall-seconds 1..86400')
    if a.build is not None and not re.fullmatch(r'[0-9]+\.[0-9]+', a.build, flags=re.ASCII):
        raise ValueError('--build must be CurrentBuild.UBR, for example 26100.1742')
    for name in ('iso', 'password_file', 'rom', 'runner', 'image_tool'):
        setattr(a, name, Path(getattr(a, name)).resolve())
    for name in ('rom', 'runner', 'image_tool'):
        if not getattr(a, name).is_file():
            raise ValueError('--%s is not a file: %s' % (name.replace('_', '-'), getattr(a, name)))


def quick_preflight(p, a, states):
    """Cheap checks before a multi-hour step: the runner must accept the topology and options launch-install will use."""
    if 'pending' in (states['import'], states['stage'], states['prepare'], states['install']):
        if probe_runner_multi_disk(a.runner).get('multi_disk') == 'rejected_by_parser':
            raise ValueError('the runner rejected the three-disk topology; build it with --features s8-20-nvme-fixture (ISSUE-782)')
        if not probe_runner_tpm_handoff(a.runner):
            raise ValueError('the runner did not establish TPM state handoff support (needed by --preserve-state)')
        if a.turbo_compat32 and not probe_runner_turbo_compat32(a.runner, a.parallel):
            raise ValueError('the runner did not establish --turbo-compat32 support')
    if states['import'] == 'pending' and not a.iso.is_file():
        raise ValueError('--iso is not a file: %s' % a.iso)
    if states['stage'] == 'pending':
        if not a.password_file.is_file():
            raise ValueError('--password-file is not a file: %s' % a.password_file)
        quick_check_password_file(a.password_file)
    else:
        _quick_say('stage is finished: --password-file is not read; to change the password remove %s and rerun' % p.stage)
    if states['import'] == 'pending':
        needed = 3 * a.iso.stat().st_size + 40 * 1024**3
        free = shutil.disk_usage(p.out).free
        if free < needed:
            _quick_say('WARNING: %.0f GiB free in --out, staging needs roughly %.0f GiB at its peak (three copies of the medium plus the target; an estimate, not a measurement)'
                       % (free / 1024**3, needed / 1024**3))


def quick(a):
    quick_validate(a)
    p = quick_paths(a)
    quick_check_out(p.out)
    with quick_lock(p.out):
        return quick_locked(a, p)


def quick_locked(a, p):
    states = quick_states(p, a)
    _quick_say('out: %s   run id: %s   target DiskID: %d' % (p.out, a.run_id, a.target_disk_id))
    for number, step in enumerate(QUICK_STEPS, 1):
        _quick_say('step %d/%d %-8s %-7s %s' % (number, len(QUICK_STEPS), step, states[step], QUICK_TITLES[step]))
    quick_preflight(p, a, states)
    steps = (('import', quick_step_import), ('stage', quick_step_stage), ('prepare', quick_step_prepare),
             ('install', quick_step_install), ('collect', quick_step_collect), ('boot', quick_step_boot))
    try:
        for number, (step, function) in enumerate(steps, 1):
            state = states[step]
            if step == 'boot' and state == 'pending' and a.build is None:
                a.build = quick_iso_build(a.image_tool, a.iso) if a.iso.is_file() else None
                if a.build is not None:
                    _quick_say('build expectation %s taken from the ISO metadata (edition image %d, od-image-tool install-editions)' % (a.build, QUICK_IMAGE_INDEX))
            if step == 'boot' and state == 'pending' and a.build is None:
                raise QuickStop('install finished and logs are collected; the ISO does not state the build: to boot the installed system rerun with --build <CurrentBuild.UBR> (the same --out). Note: the boot step shows the sign-in screen and shuts down, not a desktop; the desktop is in the last frames of %s' % (p.run / 'install-launch' / 'frames'))
            if state == 'failed':
                detail = quick_attempt_state(p.run / ('install-launch' if step == 'install' else 'boot-launch'), step == 'install')[1]
                raise QuickStop('the %s attempt of run %s did not finish (%s). Its evidence stays in %s and is never reused: '
                                'repeat with a new --run-id (import and stage are reused)' % (step, a.run_id, detail, p.run))
            if state == 'done':
                continue
            _quick_say('step %d/%d %s: starting' % (number, len(steps), step))
            code = function(p, a)
            states = quick_states(p, a)
            if states[step] != 'done':
                if step in ('install', 'boot'):
                    detail = quick_attempt_state(p.run / ('install-launch' if step == 'install' else 'boot-launch'), step == 'install')[1]
                    raise QuickStop('step %s did not finish (%s); evidence in %s; repeat with a new --run-id' % (step, detail, p.run),
                                    130 if code == 130 else 1)
                raise QuickStop('step %s left no finished record; see %s' % (step, p.logs))
            _quick_say('step %d/%d %s: finished' % (number, len(steps), step))
    except QuickStop as stop:
        _quick_say('STOPPED: %s' % stop)
        return stop.code
    except KeyboardInterrupt:
        _quick_say('interrupted; rerun with the same --out to continue at the first unfinished step')
        return 130
    boot = p.run / 'boot-launch'
    _quick_say('all %d steps finished. This is NOT an S8-24 acceptance: run `verify` for that (see docs/testing/WINDOWS.md).' % len(QUICK_STEPS))
    _quick_say('the boot step ends at the sign-in screen and a shutdown (OD8Boot); the desktop is visible in the last frames of %s' % (p.run / 'install-launch' / 'frames'))
    _quick_say('installed disk: %s ; boot frames: %s ; boot serial: %s ; logs of every step: %s' % (p.run / 'target.raw', boot / 'frames', boot / 'com1.txt', p.logs))
    return 0


def main():
    p = argparse.ArgumentParser(description=__doc__)
    subs = p.add_subparsers(dest='action', required=True)
    for name in ('stage-media', 'prepare', 'launch-install', 'launch-boot', 'verify'):
        s = subs.add_parser(name)
        if name != 'stage-media':
            s.add_argument('--run-id', required=True)
            s.add_argument('--out-root', default='work/stage8')
        if name == 'stage-media':
            for option in ('stage-dir', 'install-media', 'password-file', 'image-tool'):
                s.add_argument('--' + option, required=True)
            s.add_argument('--target-disk-id', type=int, required=True, choices=range(3))
            s.add_argument('--product-key-file', default=None)
            s.add_argument('--compact-os', choices=('auto', 'disable'), default='auto')
        elif name == 'prepare':
            for option in ('rom', 'stage-dir', 'manifest', 'runner', 'image-tool'):
                s.add_argument('--' + option, required=True)
            s.add_argument('--target-disk-id', type=int, required=True, choices=range(3))
        elif name in ('launch-install', 'launch-boot'):
            s.add_argument('--budget', type=int, required=True)
            s.add_argument('--reset-restarts', type=int, default=4)
            s.add_argument('--wall-seconds', type=int, default=900,
                           help='host timeout in seconds' + ('; 0 disables the timeout' if name == 'launch-install' else ''))
            s.add_argument('--turbo-compat32', action='store_true', help='opt into the bounded native Compat32 diagnostic and record turbo statistics')
            if name == 'launch-install':
                s.add_argument('--parallel', action='store_true', help='explicitly request the experimental two-vCPU parallel runner profile')
                s.add_argument('--write-cache', action='store_true', help='enable the experimental NVMe write cache on the target only')
                s.add_argument('--preserve-state', action='store_true', help='request terminal TPM export for a later boot')
            else:
                s.add_argument('--install-summary', required=True)
                s.add_argument('--build', required=True)
        else:
            for option in ('install-summary', 'boot-summary', 'install-report', 'boot-report', 'build'):
                s.add_argument('--' + option, required=True)
    q = subs.add_parser('quick', description='ISO to an installed, booted Windows with one command, built only from the existing steps.',
                        epilog=QUICK_EPILOG, formatter_class=argparse.RawDescriptionHelpFormatter)
    for option, help_text in (('iso', 'Windows installation ISO'), ('password-file', 'file with the local user password (one line)'),
                              ('out', 'working directory (private; under work/ when inside the repository); rerun with the same value to resume'),
                              ('rom', 'firmware image built with tools/build/build_firmware.py --s8-20-nvme-fixture --out ...')):
        q.add_argument('--' + option, required=True, help=help_text)
    q.add_argument('--runner', default=str(REPO / 'target/release/od-runner'), help='od-runner built with --features s8-20-nvme-fixture (default: target/release/od-runner)')
    q.add_argument('--image-tool', default=str(REPO / 'target/release/od-image-tool'), help='od-image-tool (default: target/release/od-image-tool)')
    q.add_argument('--run-id', default='quick', help='run directory name under <out>/runs; use a new one to repeat an unfinished install (default: quick)')
    q.add_argument('--target-disk-id', type=int, default=1, choices=range(3), help='Setup DiskID of the target in the order media, target, payload (default: 1)')
    q.add_argument('--build', default=None, help='CurrentBuild.UBR of the installed Windows, needed only by the final boot step; by default taken from the ISO metadata (od-image-tool install-editions) when it states it')
    q.add_argument('--budget', type=int, default=4_000_000_000_000, help='instruction budget per boot of the install (default and maximum: 4000000000000)')
    q.add_argument('--boot-budget', type=int, default=1_000_000_000_000, help='instruction budget of the final boot (default and maximum: 1000000000000)')
    q.add_argument('--reset-restarts', type=int, default=8, help='guest Reset restarts allowed per run (default: 8, maximum 32)')
    q.add_argument('--install-wall-seconds', type=int, default=0, help='host time limit of the install in seconds; 0 = none (default)')
    q.add_argument('--boot-wall-seconds', type=int, default=3600, help='host time limit of the final boot in seconds (default: 3600)')
    q.add_argument('--parallel', action='store_true', help='experimental two-vCPU parallel profile for the install (as launch-install)')
    q.add_argument('--write-cache', action='store_true', help='experimental NVMe write cache on the target for the install (as launch-install)')
    q.add_argument('--turbo-compat32', action='store_true', help='native Compat32 diagnostic for install and boot (as launch-install and launch-boot)')
    a = p.parse_args()
    try:
        if a.action == 'quick':
            return quick(a)
        return (stage_media(a) if a.action == 'stage-media' else prepare(a) if a.action == 'prepare'
                else launch_install(a) if a.action == 'launch-install' else launch_boot(a) if a.action == 'launch-boot' else verify(a))
    except (OSError, ValueError, RuntimeError, KeyError, TypeError) as e:
        print('error: ' + str(e), file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())

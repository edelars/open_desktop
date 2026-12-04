#!/usr/bin/env python3
"""Prepare S8-24 inputs and inspect evidence; never start an unsupported VM."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys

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
    a = p.parse_args()
    try:
        return (stage_media(a) if a.action == 'stage-media' else prepare(a) if a.action == 'prepare'
                else launch_install(a) if a.action == 'launch-install' else launch_boot(a) if a.action == 'launch-boot' else verify(a))
    except (OSError, ValueError, RuntimeError, KeyError, TypeError) as e:
        print('error: ' + str(e), file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())

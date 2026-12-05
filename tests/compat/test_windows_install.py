#!/usr/bin/env python3
import hashlib
import importlib.util
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path
import shutil
from types import SimpleNamespace
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location('windows_install', Path(__file__).with_name('windows_install.py'))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


class MarkerTests(unittest.TestCase):
    def setUp(self):
        self.nonce = 'a' * 32
        self.build = hashlib.sha256(b'26100.1').hexdigest()

    def test_staging_inserts_identical_answer_at_both_paths_and_cleans_intermediates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            original, tool, password = root / 'source.raw', root / 'image-tool', root / 'secret'
            original.write_bytes(b'original media')
            tool.write_bytes(b'tool')
            password.write_bytes(b'private')
            stage = root / 'stage'
            opts = SimpleNamespace(install_media=original, image_tool=tool, password_file=password,
                                   stage_dir=stage, target_disk_id=1)
            key_file = root / 'private-selection-key-path'
            key_file.write_text('AAAAA-BBBBB-CCCCC-DDDDD-EEEEE\n')  # Synthetic shape only.
            opts.product_key_file = key_file
            paths = []
            def generator(args, **kwargs):
                self.assertEqual(args[args.index('--product-key-file') + 1], str(key_file))
                if getattr(opts, 'compact_os', 'auto') == 'disable':
                    self.assertEqual(args[args.index('--compact-os') + 1], 'disable')
                else:
                    self.assertNotIn('--compact-os', args)
                Path(args[args.index('--output') + 1]).write_bytes(b'canonical answer')
                return mock.Mock(returncode=0)
            def image_tool(args, **kwargs):
                _, action, source, dest, path, added = args
                self.assertEqual(action, 'add-install-file')
                source, dest, added = Path(source), Path(dest), Path(added)
                paths.append(path)
                input_sha, added_sha = m.digest(source), m.digest(added)
                dest.write_bytes(source.read_bytes() + path.encode() + added.read_bytes())
                return {'outcome': 'ok', 'verified': 'true', 'published': 'true',
                        'input_sha256': input_sha, 'added_file_sha256': added_sha, 'output_sha256': m.digest(dest)}
            with mock.patch.object(m.subprocess, 'run', side_effect=generator), mock.patch.object(m, 'command', side_effect=image_tool), mock.patch('builtins.print'):
                self.assertEqual(m.stage_media(opts), 0)
            self.assertEqual(paths, [r'sources\Autounattend.xml', 'Autounattend.xml', r'sources\od8prep.cmd'])
            record = json.loads((stage / 'stage.json').read_text())
            self.assertNotIn(str(key_file), json.dumps(record))
            self.assertNotIn('AAAAA-BBBBB-CCCCC-DDDDD-EEEEE', json.dumps(record))
            m.validate_dual_answer_stage(record)
            self.assertEqual(record['answer_report']['added_file_sha256'], record['root_answer_report']['added_file_sha256'])
            self.assertEqual(original.read_bytes(), b'original media')
            self.assertEqual((stage / 'install.raw').stat().st_mode & 0o777, 0o600)
            self.assertFalse((stage / 'answer.raw').exists())
            self.assertFalse((stage / 'root-answer.raw').exists())
            paths.clear()
            opts.stage_dir = root / 'compact-disabled-stage'
            opts.compact_os = 'disable'
            with mock.patch.object(m.subprocess, 'run', side_effect=generator), mock.patch.object(m, 'command', side_effect=image_tool), mock.patch('builtins.print'):
                self.assertEqual(m.stage_media(opts), 0)
            self.assertEqual(json.loads((opts.stage_dir / 'stage.json').read_text())['compact_os'], 'disable')
            self.assertEqual(paths, [r'sources\Autounattend.xml', 'Autounattend.xml', r'sources\od8prep.cmd'])
            paths.clear()
            opts.stage_dir = root / 'failed-stage'
            def bad_root(args, **kwargs):
                result = image_tool(args, **kwargs)
                if len(paths) == 2:
                    result['added_file_sha256'] = '0' * 64
                return result
            with mock.patch.object(m.subprocess, 'run', side_effect=generator), mock.patch.object(m, 'command', side_effect=bad_root), self.assertRaisesRegex(RuntimeError, 'root answer'):
                m.stage_media(opts)
            self.assertFalse((opts.stage_dir / 'stage.json').exists())
            self.assertFalse((opts.stage_dir / 'answer.raw').exists())
            self.assertFalse((opts.stage_dir / 'root-answer.raw').exists())
            self.assertEqual(original.read_bytes(), b'original media')

    def marker(self, phase, status='ok', value=None, nonce=None):
        return f'OD8 {nonce or self.nonce} {phase} {status} {value or self.build}\n'.encode()

    def test_shutdown_hashes_prefix(self):
        first = self.marker('firstlogon')
        data = first + self.marker('shutdown', value=hashlib.sha256(first).hexdigest())
        self.assertEqual(m.verify_markers(data, self.nonce, self.build, ('firstlogon', 'shutdown')), [])
        self.assertTrue(m.verify_markers(first + self.marker('shutdown'), self.nonce, self.build, ('firstlogon', 'shutdown')))

    def test_rejects_old_nonce_ambiguous_and_truncated(self):
        first = self.marker('firstlogon')
        for data in (self.marker('firstlogon', nonce='b' * 32), first + self.marker('firstlogon', status='fail'), first[:-1], first + b'broken\n'):
            with self.subTest(data=data):
                self.assertTrue(m.verify_markers(data, self.nonce, self.build, ('firstlogon',)))

    def test_rejects_duplicate_and_reordered_phases(self):
        first = self.marker('firstlogon')
        duplicate = first + first
        self.assertTrue(m.verify_markers(duplicate, self.nonce, self.build, ('firstlogon',)))
        boot = self.marker('boot')
        shutdown = self.marker('shutdown', value=hashlib.sha256(b'').hexdigest())
        self.assertTrue(m.verify_markers(shutdown + boot, self.nonce, self.build, ('boot', 'shutdown')))

    def test_build_hash_and_phase_identity(self):
        self.assertTrue(m.verify_markers(self.marker('boot'), self.nonce, self.build, ('firstlogon',)))
        self.assertTrue(m.verify_markers(self.marker('boot', value='f' * 64), self.nonce, self.build, ('boot',)))

    def test_image_tool_requires_verified_published_report(self):
        def fake(output):
            return mock.Mock(returncode=0, stdout=output, stderr='')
        with mock.patch.object(m.subprocess, 'run', return_value=fake('outcome=ok\nverified=true\npublished=true\n')):
            self.assertEqual(m.command(['tool'], image_tool=True)['outcome'], 'ok')
        for output in ('outcome=ok\nverified=false\npublished=true\n', 'outcome=ok\nverified=true\n', 'outcome=ok\noutcome=ok\nverified=true\npublished=true\n'):
            with self.subTest(output=output), mock.patch.object(m.subprocess, 'run', return_value=fake(output)), self.assertRaises(RuntimeError):
                m.command(['tool'], image_tool=True)

    def test_runner_probe_only_recognizes_scoped_single_disk_rejection(self):
        detail = '3 --disk options given, but the board has one NVMe controller; several disks need the multi-controller board (S8-20)'
        report = {'schema_version': 1, 'command': 'boot-firmware', 'status': 'invalid_input',
                  'exit': 'invalid_input', 'error': {'kind': 'arguments', 'detail': detail}}
        response = mock.Mock(returncode=3, stdout=json.dumps(report))
        with mock.patch.object(m.subprocess, 'run', return_value=response) as run:
            self.assertEqual(m.probe_runner_multi_disk('/runner'), {'multi_disk': 'rejected_by_parser'})
            args = run.call_args.args[0]
            self.assertEqual(args.count('--disk'), 3)
            self.assertEqual(args[args.index('--vcpus') + 1], '2')
            self.assertTrue(all(value.startswith('/dev/null/') for value in (args[args.index('--image') + 1], args[args.index('--com1-out') + 1], args[args.index('--disk') + 1], args[-1])))
            self.assertEqual(run.call_args.kwargs['timeout'], 5)
        for response in (mock.Mock(returncode=0, stdout=json.dumps(report)),
                         mock.Mock(returncode=3, stdout='not JSON'),
                         mock.Mock(returncode=3, stdout=json.dumps({**report, 'schema_version': 2})),
                         mock.Mock(returncode=3, stdout=json.dumps({**report, 'error': {'kind': 'arguments', 'detail': 'different error'}}))):
            with self.subTest(response=response), mock.patch.object(m.subprocess, 'run', return_value=response):
                self.assertEqual(m.probe_runner_multi_disk('/runner'), {'multi_disk': 'unknown'})
        with mock.patch.object(m.subprocess, 'run', side_effect=m.subprocess.TimeoutExpired('runner', 5)):
            self.assertEqual(m.probe_runner_multi_disk('/runner'), {'multi_disk': 'unknown'})

    def test_tpm_handoff_probe_fails_closed_for_old_runner(self):
        value = {'schema_version': 1, 'command': 'boot-firmware', 'status': 'invalid_input',
                 'exit': 'invalid_input', 'error': {'kind': 'tpm_state', 'detail': 'cannot resolve run paths'}}
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=3, stdout=json.dumps(value))) as invoke:
            self.assertTrue(m.probe_runner_tpm_handoff('/runner'))
            args = invoke.call_args.args[0]
            self.assertIn('--tpm-state-in', args); self.assertIn('--tpm-state-out', args)
            self.assertEqual(invoke.call_args.kwargs['timeout'], 5)
        value['error'] = {'kind': 'arguments', 'detail': 'unknown option'}
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=3, stdout=json.dumps(value))):
            self.assertFalse(m.probe_runner_tpm_handoff('/runner'))

    def test_turbo_compat32_probe_requires_exact_state_path_boundary(self):
        value = {'schema_version': 1, 'command': 'boot-firmware', 'status': 'invalid_input',
                 'exit': 'invalid_input', 'error': {'kind': 'tpm_state', 'detail': 'cannot resolve run paths'}}
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=3, stdout=json.dumps(value))) as invoke:
            self.assertTrue(m.probe_runner_turbo_compat32('/runner', True))
            args = invoke.call_args.args[0]
            self.assertIn('--turbo-compat32', args)
            self.assertIn('--turbo-stats', args)
            self.assertIn('--parallel', args)
            self.assertTrue(all(args[args.index(flag) + 1].startswith('/dev/null/') for flag in ('--image', '--com1-out', '--tpm-state-in', '--tpm-state-out')))
        value['error'] = {'kind': 'arguments', 'detail': 'unknown option'}
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=3, stdout=json.dumps(value))):
            self.assertFalse(m.probe_runner_turbo_compat32('/runner'))
        with mock.patch.object(m.subprocess, 'run', side_effect=m.subprocess.TimeoutExpired('runner', 5)):
            self.assertFalse(m.probe_runner_turbo_compat32('/runner'))

    def test_launch_entrypoints_parse_explicit_compat32_option(self):
        common = ['--run-id', 'case', '--budget', '1', '--turbo-compat32']
        for action, extra, handler in (
            ('launch-install', ['--parallel'], 'launch_install'),
            ('launch-boot', ['--install-summary', 'summary.json', '--build', '26100.1'], 'launch_boot'),
        ):
            with self.subTest(action=action), mock.patch.object(sys, 'argv', ['windows_install.py', action, *common, *extra]), mock.patch.object(m, handler, return_value=0) as launch:
                self.assertEqual(m.main(), 0)
                self.assertTrue(launch.call_args.args[0].turbo_compat32)
    def test_handoff_turbo_compat32_defaults_for_legacy_handoffs(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = Path(tmp).resolve()
            for name in ('install-launch', 'boot-launch'):
                (run / name).mkdir(mode=0o700)
            paths = {'install': run / 'install-launch/install-handoff.json', 'boot': run / 'boot-launch/boot-handoff.json'}
            self.assertEqual([m.handoff_turbo_compat32(run, role) for role in paths], [None, None])
            for content, expected in (({'schema_version': 1}, False), ({'turbo_compat32': False}, False),
                                      ({'turbo_compat32': True}, True), ({'turbo_compat32': 1}, None)):
                for role, path in paths.items():
                    path.write_text(json.dumps(content))
                    self.assertEqual(m.handoff_turbo_compat32(run, role), expected, (role, content))
            paths['boot'].write_text('[]')
            self.assertIsNone(m.handoff_turbo_compat32(run, 'boot'))

    def test_private_fingerprint_rejects_links(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            original = root / 'state'
            original.write_bytes(b'state')
            self.assertEqual(m.fingerprint_private(original)['sha256'], hashlib.sha256(b'state').hexdigest())
            link = root / 'symlink'
            link.symlink_to(original)
            with self.assertRaises((ValueError, OSError)):
                m.fingerprint_private(link)
            link.unlink()
            os.link(original, link)
            with self.assertRaises(ValueError):
                m.fingerprint_private(original)
            fifo = root / 'fifo'
            os.mkfifo(fifo)
            code = ("import importlib.util,sys; "
                    "s=importlib.util.spec_from_file_location('m',sys.argv[1]); "
                    "m=importlib.util.module_from_spec(s); s.loader.exec_module(m); "
                    "\ntry: m.fingerprint_private(sys.argv[2])\n"
                    "except (ValueError,OSError): sys.exit(0)\n"
                    "sys.exit(1)\n")
            result = subprocess.run([sys.executable, '-I', '-c', code, str(Path(m.__file__).resolve()), str(fifo)], timeout=3)
            self.assertEqual(result.returncode, 0)
            oversized = root / 'oversized.json'
            with oversized.open('wb') as stream:
                stream.truncate(4 * 1024 * 1024 + 1)
            with self.assertRaisesRegex(ValueError, 'bounded'):
                m.read_private_json(oversized)

    def test_collector_requires_run_and_payload_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            target, payload = root / 'target.raw', root / 'payload.raw'
            target.write_bytes(b'target')
            payload.write_bytes(b'payload')
            marker = root / 'payload/1/OD8/markers.txt'
            marker.parent.mkdir(parents=True)
            marker.write_bytes(self.marker('boot'))
            fp = lambda path: {'size': path.stat().st_size, 'sha256': m.digest(path)}
            def rec(role, image, files):
                return {'role': role, 'image': str(image), 'attached': True, 'detached': True, 'image_unchanged': True, 'before': fp(image), 'after': fp(image), 'files': files}
            entry = {'path': 'payload/1/OD8/markers.txt', 'copied': True, 'sha256': m.digest(marker)}
            summary = root / 'summary.json'
            data = {'run_id': 'run-boot', 'images': [rec('target', target, []), rec('payload', payload, [entry])]}
            summary.write_text(json.dumps(data))
            inspected = m.inspect_collection(summary, target, payload, 'run-boot')
            self.assertEqual(inspected[0], marker.read_bytes())
            self.assertEqual(inspected[2], 'missing')
            data['images'][0]['cached_unattend_password'] = 'removed_or_empty'
            summary.write_text(json.dumps(data))
            self.assertEqual(m.inspect_collection(summary, target, payload, 'run-boot')[2], 'removed_or_empty')
            data['images'][0]['cached_unattend_password'] = 'unexpected value'
            summary.write_text(json.dumps(data))
            self.assertEqual(m.inspect_collection(summary, target, payload, 'run-boot')[2], 'unparseable')
            with self.assertRaises(ValueError):
                m.inspect_collection(summary, target, payload, 'another-boot')
            payload.write_bytes(b'changed')
            with self.assertRaises(ValueError):
                m.inspect_collection(summary, target, payload, 'run-boot')

    def test_path_rejects_traversal(self):
        with tempfile.TemporaryDirectory() as root:
            for name in ('../foo', '.', '..', '/tmp/x', ''):
                with self.subTest(name=name), self.assertRaises(ValueError):
                    m.run_dir(root, name)

    def test_launch_checks_inputs_claims_once_and_keeps_guest_status_separate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            run = root / 'run-1'
            run.mkdir(mode=0o700)
            stage = root / 'stage'
            stage.mkdir()
            paths = {'runner': root / 'runner', 'rom': root / 'firmware', 'staged_media': stage / 'install.raw'}
            for name, path in paths.items():
                path.write_bytes(name.encode())
            payload, nvram, target = run / 'install-payload.raw', run / 'nvram.bin', run / 'target.raw'
            payload.write_bytes(b'payload')
            nvram.write_bytes(b'nvram')
            with target.open('wb') as f:
                f.truncate(64 * 1024**3)
            media_hash = m.digest(paths['staged_media'])
            report_base = {'outcome': 'ok', 'verified': 'true', 'published': 'true'}
            answer_hash, source_hash = 'a' * 64, 'b' * 64
            first_hash, root_hash = 'c' * 64, 'd' * 64
            helper_hash = m.digest(m.REPO / 'tools/build/od8prep.cmd')
            stage_info = {'schema_version': 2, 'status': 'staged', 'target_disk_id': 2, 'image_sha256': media_hash,
                          'answer_paths': [r'sources\Autounattend.xml', 'Autounattend.xml'],
                          'answer_report': {**report_base, 'input_sha256': source_hash, 'output_sha256': first_hash, 'added_file_sha256': answer_hash},
                          'root_answer_report': {**report_base, 'input_sha256': first_hash, 'output_sha256': root_hash, 'added_file_sha256': answer_hash},
                          'helper_report': {**report_base, 'input_sha256': root_hash, 'output_sha256': media_hash, 'added_file_sha256': helper_hash},
                          'inputs': {'generator': {'sha256': m.digest(m.REPO / 'tools/build/make_windows_unattend.py')},
                                     'partition_helper': {'sha256': helper_hash}, 'answer_file': {'sha256': answer_hash}, 'install_media': {'sha256': source_hash}}}
            (stage / 'stage.json').write_text(json.dumps(stage_info))
            prep = {'schema_version': 1, 'run_id': 'run-1', 'status': 'prepared_but_blocked', 'target_disk_id': 2,
                    'runner_probe': {'multi_disk': 'unknown'},
                    'inputs': {k: {'path': str(v), 'sha256': m.digest(v)} for k, v in paths.items()},
                    'install_payload_report': {'output_sha256': m.digest(payload)},
                    'nvram_report': {'snapshot_sha256': m.digest(nvram)}}
            (run / 'prepare.json').write_text(json.dumps(prep))
            opts = SimpleNamespace(out_root=root, run_id='run-1', budget=100, reset_restarts=3, wall_seconds=30)
            stage_info['schema_version'] = 1
            (stage / 'stage.json').write_text(json.dumps(stage_info))
            with mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'dual answer'):
                m.launch_install(opts)
            invoke.assert_not_called()
            stage_info['schema_version'] = 2
            stage_info['root_answer_report']['added_file_sha256'] = 'e' * 64
            (stage / 'stage.json').write_text(json.dumps(stage_info))
            with mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'hash chain'):
                m.launch_install(opts)
            invoke.assert_not_called()
            stage_info['root_answer_report']['added_file_sha256'] = answer_hash
            (stage / 'stage.json').write_text(json.dumps(stage_info))
            with target.open('r+b') as f:
                f.write(b'changed')
            with mock.patch.object(m.subprocess, 'run') as invoke, self.assertRaisesRegex(ValueError, 'pristine'):
                m.launch_install(opts)
            invoke.assert_not_called()
            self.assertFalse((run / 'install-launch').exists())
            with target.open('r+b') as f:
                f.truncate(0)
                f.truncate(64 * 1024**3)
            payload.write_bytes(b'tampered')
            with mock.patch.object(m.subprocess, 'run') as invoke, self.assertRaisesRegex(ValueError, 'changed'):
                m.launch_install(opts)
            invoke.assert_not_called()
            payload.write_bytes(b'payload')
            stage_info['inputs']['generator']['sha256'] = 'old'
            (stage / 'stage.json').write_text(json.dumps(stage_info))
            with mock.patch.object(m.subprocess, 'run') as invoke, self.assertRaisesRegex(ValueError, 'generator'):
                m.launch_install(opts)
            invoke.assert_not_called()
            stage_info['inputs']['generator']['sha256'] = m.digest(m.REPO / 'tools/build/make_windows_unattend.py')
            (stage / 'stage.json').write_text(json.dumps(stage_info))
            opts.preserve_state = True
            opts.budget = 4_000_000_000_001
            with mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'budget'):
                m.launch_install(opts)
            invoke.assert_not_called()
            opts.budget = 4_000_000_000_000
            with mock.patch.object(m, 'probe_runner_tpm_handoff', return_value=False), mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'TPM state handoff'):
                m.launch_install(opts)
            invoke.assert_not_called()
            self.assertFalse((run / 'install-launch').exists())
            failed = mock.Mock(returncode=5)
            failed.communicate.return_value = (json.dumps({'command': 'boot-firmware', 'status': 'error'}), '')
            opts.wall_seconds = 0
            with mock.patch.object(m, 'probe_runner_tpm_handoff', return_value=True), mock.patch.object(m.subprocess, 'Popen', return_value=failed) as invoke, mock.patch('builtins.print'):
                self.assertEqual(m.launch_install(opts), 1)
            failed.communicate.assert_called_once_with(timeout=None)
            self.assertIsNone(json.loads((run / 'install-launch/launch.json').read_text())['wall_seconds'])
            self.assertIn('--tpm-state-out', invoke.call_args.args[0])
            self.assertEqual(invoke.call_args.args[0][invoke.call_args.args[0].index('--budget') + 1], '4000000000000')
            self.assertEqual(invoke.call_args.args[0][invoke.call_args.args[0].index('--framebuffer-max-files') + 1], '64')
            self.assertEqual(json.loads((run / 'install-launch/launch.json').read_text())['handoff'], 'unavailable')
            self.assertFalse((run / 'install-launch/install-handoff.json').exists())
            shutil.rmtree(run / 'install-launch')
            opts.wall_seconds = 30
            opts.preserve_state = False
            opts.budget = 1_000_000_000_001
            with mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'budget'):
                m.launch_install(opts)
            invoke.assert_not_called()
            opts.budget = 100
            fake = mock.Mock(returncode=5)
            fake.communicate.return_value = (json.dumps({'command': 'boot-firmware', 'status': 'error', 'stop_reason': 'Reset'}), '')
            with mock.patch.object(m, 'probe_runner_turbo_compat32') as turbo_probe, mock.patch.object(m.subprocess, 'Popen', return_value=fake) as invoke, mock.patch('builtins.print'):
                self.assertEqual(m.launch_install(opts), 1)
            args = invoke.call_args.args[0]
            self.assertNotIn('--parallel', args)
            # Without the opt-in neither flag is forwarded and the capability probe never runs.
            self.assertEqual((args.count('--turbo-compat32'), args.count('--turbo-stats')), (0, 0))
            turbo_probe.assert_not_called()
            disks = [args[i + 1] for i, x in enumerate(args) if x == '--disk']
            self.assertEqual(disks, [str(paths['staged_media']) + ',ro', str(target), str(payload)])
            self.assertEqual(args[args.index('--nvram-out') + 1], str(run / 'install-launch/nvram-final.bin'))
            fake.communicate.assert_called_once_with(timeout=30)
            report = json.loads((run / 'install-launch/launch.json').read_text())
            self.assertEqual(report['host'], {'status': 'exited', 'returncode': 5})
            self.assertEqual(report['guest']['stop_reason'], 'Reset')
            self.assertEqual(report['acceptance'], 'blocked')
            self.assertEqual(report['argv'], args)
            self.assertEqual(report['wall_seconds'], 30)
            self.assertEqual(args[args.index('--framebuffer-max-files') + 1], '16')
            with self.assertRaises(FileExistsError):
                m.launch_install(opts)
            # Explicit opt-in retains exactly the same diagnostic artifacts and disks.
            shutil.rmtree(run / 'install-launch')
            opts.parallel = True
            opts.write_cache = True
            parallel_runner = mock.Mock(returncode=5)
            parallel_runner.communicate.return_value = (json.dumps({'command': 'boot-firmware', 'status': 'error', 'stop_reason': 'Reset'}), '')
            with mock.patch.object(m.subprocess, 'Popen', return_value=parallel_runner) as parallel_invoke, mock.patch('builtins.print'):
                self.assertEqual(m.launch_install(opts), 1)
            parallel_args = parallel_invoke.call_args.args[0]
            self.assertEqual(parallel_args[:-3], args)
            self.assertEqual(parallel_args[-3:], ['--parallel', '--disk-write-cache', str(target)])
            parallel_report = json.loads((run / 'install-launch/launch.json').read_text())
            self.assertEqual(parallel_report['argv'], parallel_args)
            self.assertEqual(parallel_report['acceptance'], 'blocked')
            # Capability failure occurs before the one-attempt claim; both 2i and 2p forward the opt-in.
            shutil.rmtree(run / 'install-launch')
            opts.turbo_compat32 = True
            with mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=False), mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'turbo-compat32'):
                m.launch_install(opts)
            invoke.assert_not_called()
            self.assertFalse((run / 'install-launch').exists())
            for parallel in (False, True):
                opts.parallel = parallel
                with mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=True) as probe, mock.patch.object(m.subprocess, 'Popen', return_value=parallel_runner) as invoke, mock.patch('builtins.print'):
                    self.assertEqual(m.launch_install(opts), 1)
                probe.assert_called_once_with(paths['runner'], parallel)
                launched = invoke.call_args.args[0]
                self.assertEqual(launched.count('--turbo-compat32'), 1)
                self.assertEqual(launched.count('--turbo-stats'), 1)
                self.assertEqual(launched.count('--parallel'), int(parallel))
                self.assertEqual(json.loads((run / 'install-launch/launch.json').read_text())['argv'], launched)
                shutil.rmtree(run / 'install-launch')
            # The phase's opt-in reaches the install handoff writer.
            for opted in (True, False):
                opts.turbo_compat32 = opted
                opts.preserve_state = True
                with mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=True), mock.patch.object(m, 'probe_runner_tpm_handoff', return_value=True), \
                     mock.patch.object(m, 'create_install_handoff') as create, mock.patch.object(m.subprocess, 'Popen', return_value=parallel_runner), mock.patch('builtins.print'):
                    self.assertEqual(m.launch_install(opts), 1)
                self.assertIs(create.call_args.kwargs['turbo_compat32'], opted)
                shutil.rmtree(run / 'install-launch')
            opts.preserve_state = False
            opts.turbo_compat32 = False
            opts.parallel = False
            # A fresh attempt fixture checks that timeout output remains available.
            error = m.subprocess.TimeoutExpired('runner', 30, output=b'partial out', stderr=b'partial err')
            fake = mock.Mock()
            fake.communicate.side_effect = [error, (b'partial out', b'partial err')]
            with mock.patch.object(m.subprocess, 'Popen', return_value=fake), mock.patch('builtins.print'):
                self.assertEqual(m.launch_install(opts), 1)
            fake.kill.assert_called_once_with()
            report = json.loads((run / 'install-launch/launch.json').read_text())
            self.assertEqual(report['host']['status'], 'timeout')
            self.assertEqual((run / 'install-launch/runner-stdout.json').read_bytes(), b'partial out')
            self.assertEqual((run / 'install-launch/runner-stderr.txt').read_bytes(), b'partial err')
            # Interrupt the launcher itself: the runner is killed and reaped before
            # the terminal status is published, without inferring a guest stop.
            shutil.rmtree(run / 'install-launch')
            fake = mock.Mock()
            def interrupt_then_complete(*args, **kwargs):
                if fake.communicate.call_count == 1:
                    raise KeyboardInterrupt()
                fake.kill.assert_called_once_with()
                return (b'partial interrupt out', b'partial interrupt err')
            fake.communicate.side_effect = interrupt_then_complete
            with mock.patch.object(m.subprocess, 'Popen', return_value=fake), mock.patch('builtins.print'):
                self.assertEqual(m.launch_install(opts), 130)
            report = json.loads((run / 'install-launch/launch.json').read_text())
            self.assertEqual(report['status'], 'finished')
            self.assertEqual(report['host'], {'status': 'interrupted', 'returncode': 130})
            self.assertEqual(report['guest'], {'stop_reason': None})
            self.assertEqual(report['acceptance'], 'blocked')
            self.assertEqual(fake.communicate.call_count, 2)
            self.assertEqual((run / 'install-launch/runner-stdout.json').read_bytes(), b'partial interrupt out')
            self.assertEqual((run / 'install-launch/runner-stderr.txt').read_bytes(), b'partial interrupt err')
            # A second launch cannot overwrite the interrupted attempt.
            before = (run / 'install-launch/launch.json').read_bytes()
            with self.assertRaises(FileExistsError):
                m.launch_install(opts)
            self.assertEqual((run / 'install-launch/launch.json').read_bytes(), before)
            # End-to-end SIGINT delivered only to the wrapper, not its child.
            shutil.rmtree(run / 'install-launch')
            pid_file = root / 'child.pid'
            fake_program = ("#!/usr/bin/env python3\nimport os, sys, time\n"
                            + "open(" + repr(str(pid_file)) + ", 'w').write(str(os.getpid()))\n"
                            + "open(sys.argv[sys.argv.index('--phase-log')+1], 'w').write('phase evidence')\n"
                            + "open(sys.argv[sys.argv.index('--stop-snapshot')+1], 'w').write('stop evidence')\n"
                            + "print('partial', flush=True)\ntime.sleep(30)\n")
            paths['runner'].write_text(fake_program)
            paths['runner'].chmod(0o700)
            prep['inputs']['runner']['sha256'] = m.digest(paths['runner'])
            (run / 'prepare.json').write_text(json.dumps(prep))
            wrapper = subprocess.Popen([sys.executable, '-I', str(Path(m.__file__)), 'launch-install',
                                        '--out-root', str(root), '--run-id', 'run-1', '--budget', '100',
                                        '--reset-restarts', '3', '--wall-seconds', '30'],
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            child_pid = None
            child_reaped = False
            try:
                deadline = time.monotonic() + 10
                while not pid_file.exists() and wrapper.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertTrue(pid_file.exists(), 'fake runner did not start')
                child_pid = int(pid_file.read_text())
                os.kill(wrapper.pid, signal.SIGINT)
                wrapper.communicate(timeout=10)
                self.assertEqual(wrapper.returncode, 130)
                with self.assertRaises(ProcessLookupError):
                    os.kill(child_pid, 0)
                child_reaped = True
                result = json.loads((run / 'install-launch/launch.json').read_text())
                self.assertEqual(result['host'], {'status': 'interrupted', 'returncode': 130})
                self.assertEqual(result['guest'], {'stop_reason': None})
                self.assertEqual(result['acceptance'], 'blocked')
                self.assertEqual((run / 'install-launch/phase.jsonl').read_text(), 'phase evidence')
                self.assertEqual((run / 'install-launch/stop.json').read_text(), 'stop evidence')
            finally:
                if wrapper.poll() is None:
                    wrapper.kill()
                    wrapper.wait()
                if child_pid is not None and not child_reaped:
                    try:
                        os.kill(child_pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass

    def test_launch_refuses_rejected_runner_before_creating_attempt(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = Path(tmp) / 'run-1'
            run.mkdir(mode=0o700)
            prep = {'schema_version': 1, 'run_id': 'run-1', 'status': 'prepared_but_blocked', 'target_disk_id': 0,
                    'runner_probe': {'multi_disk': 'rejected_by_parser'}}
            (run / 'prepare.json').write_text(json.dumps(prep))
            opts = SimpleNamespace(out_root=tmp, run_id='run-1', budget=1, reset_restarts=0, wall_seconds=1)
            with mock.patch.object(m.subprocess, 'run') as invoke, self.assertRaisesRegex(ValueError, 'rejected'):
                m.launch_install(opts)
            invoke.assert_not_called()
            self.assertFalse((run / 'install-launch').exists())

    def test_install_handoff_and_boot_require_bound_state_and_fresh_payload(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            run = root / 'case'
            run.mkdir(mode=0o700)
            install = run / 'install-launch'
            install.mkdir(mode=0o700)
            runner, rom = root / 'runner', root / 'rom'
            runner.write_bytes(b'runner'); rom.write_bytes(b'rom')
            target = run / 'target.raw'
            with target.open('wb') as stream:
                stream.truncate(64 * 1024**3)
            install_payload, boot_payload = run / 'install-payload.raw', run / 'boot-payload.raw'
            install_payload.write_bytes(b'install payload'); boot_payload.write_bytes(b'fresh boot payload')
            media = root / 'install.raw'
            media.write_bytes(b'installer')
            nvram, tpm = install / 'nvram-final.bin', install / 'tpm-final.bin'
            nvram.write_bytes(b'nvram'); tpm.write_bytes(b'tpm')
            report = {'command': 'boot-firmware', 'status': 'completed', 'exit': 'stopped', 'stop_reason': 'Shutdown',
                      'tpm_state': {'written': True}, 'nvram_snapshot_sha256': m.digest(nvram), 'image_sha256': m.digest(rom),
                      'nvme_candidate': {'disks': [{'ordinal': i, 'path': str(path), 'read_only': ro}
                                                    for i, (path, ro) in enumerate(((media, True), (target, False), (install_payload, False)))]}}
            (install / 'runner-stdout.json').write_text(json.dumps(report))
            prep = {'schema_version': 1, 'run_id': 'case', 'status': 'prepared_but_blocked',
                    'nonces': {'install': self.nonce, 'boot': 'b' * 32},
                    'inputs': {'runner': {'path': str(runner), 'sha256': m.digest(runner)},
                               'rom': {'path': str(rom), 'sha256': m.digest(rom)},
                               'staged_media': {'path': str(media), 'sha256': m.digest(media)},
                               'manifest': {'sha256': 'f' * 64}},
                    'boot_payload_report': {'output_sha256': m.digest(boot_payload), 'nonce_present': 'true', 'manifest_sha256': 'f' * 64}}
            (run / 'prepare.json').write_text(json.dumps(prep))
            attempt = {'run_id': 'case', 'status': 'finished', 'host': {'status': 'exited', 'returncode': 0},
                       'guest': {'stop_reason': 'Shutdown', 'runner_status': 'completed'}, 'handoff': 'created'}
            (install / 'launch.json').write_text(json.dumps(attempt))
            real_fingerprint = m.fingerprint_private
            def fingerprint(path):
                if Path(path) == target:
                    info = target.stat()
                    return {'size': info.st_size, 'sha256': 'a' * 64, 'device': info.st_dev, 'inode': info.st_ino}
                return real_fingerprint(path)
            before = target.stat()
            report['tpm_state'] = {'written': False, 'reason': 'not_shutdown'}
            (install / 'runner-stdout.json').write_text(json.dumps(report))
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaisesRegex(ValueError, 'TPM export'):
                m.create_install_handoff(run, prep, attempt, (before.st_dev, before.st_ino))
            self.assertFalse((install / 'install-handoff.json').exists())
            report['tpm_state'] = {'written': True}
            (install / 'runner-stdout.json').write_text(json.dumps(report))
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint):
                m.create_install_handoff(run, prep, attempt, (before.st_dev, before.st_ino), turbo_compat32=True)
            self.assertIs(json.loads((install / 'install-handoff.json').read_text())['turbo_compat32'], True)
            (install / 'install-handoff.json').unlink()
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint):
                m.create_install_handoff(run, prep, attempt, (before.st_dev, before.st_ino))
            handoff = json.loads((install / 'install-handoff.json').read_text())
            self.assertIs(handoff['turbo_compat32'], False)
            # A handoff written before the field existed must stay consumable by launch-boot.
            legacy = dict(handoff)
            del legacy['turbo_compat32']
            (install / 'install-handoff.json').write_text(json.dumps(legacy, indent=2, sort_keys=True) + '\n')
            logs = root / 'collected'
            marker = logs / 'payload/1/OD8/markers.txt'
            marker.parent.mkdir(parents=True)
            first = self.marker('firstlogon')
            marker.write_bytes(first + self.marker('shutdown', value=hashlib.sha256(first).hexdigest()))
            def record(role, path, fp, files):
                return {'role': role, 'image': str(path), 'attached': True, 'detached': True,
                        'image_unchanged': True, 'before': fp, 'after': fp, 'files': files}
            payload_fp = {'size': install_payload.stat().st_size, 'sha256': m.digest(install_payload)}
            target_fp = {'size': target.stat().st_size, 'sha256': handoff['target']['sha256']}
            summary = {'run_id': 'case-install', 'images': [record('target', target, target_fp, []),
                       record('payload', install_payload, payload_fp, [{'path': 'payload/1/OD8/markers.txt',
                              'copied': True, 'sha256': m.digest(marker)}])]}
            summary_path = logs / 'summary.json'
            summary_path.write_text(json.dumps(summary))
            opts = SimpleNamespace(out_root=root, run_id='case', build='26100.1', install_summary=summary_path,
                                   budget=100, reset_restarts=2, wall_seconds=30, parallel=False)
            opts.wall_seconds = 0
            with self.assertRaisesRegex(ValueError, 'wall timeout'):
                m.launch_boot(opts)
            opts.wall_seconds = 30
            opts.budget = 1_000_000_000_001
            with mock.patch.object(m, 'fingerprint_private') as checked, self.assertRaisesRegex(ValueError, 'budget'):
                m.launch_boot(opts)
            checked.assert_not_called()
            opts.budget = 100
            # Metadata FIFOs must fail before any guest launch, without a writer.
            code = ("import importlib.util,sys; from types import SimpleNamespace; "
                    "s=importlib.util.spec_from_file_location('m',sys.argv[1]); "
                    "m=importlib.util.module_from_spec(s); s.loader.exec_module(m); "
                    "\ndef forbidden(*a,**k): raise AssertionError('guest started')\n"
                    "m.subprocess.Popen=forbidden\n"
                    "a=SimpleNamespace(out_root=sys.argv[2],run_id='case',build='26100.1',"
                    "install_summary=sys.argv[3],budget=100,reset_restarts=2,wall_seconds=30,parallel=False)\n"
                    "try: m.launch_boot(a)\n"
                    "except (ValueError,OSError): sys.exit(0)\n"
                    "sys.exit(1)\n")
            for metadata in (run / 'prepare.json', install / 'launch.json', install / 'install-handoff.json', install / 'runner-stdout.json'):
                saved = metadata.with_name(metadata.name + '.saved')
                metadata.rename(saved)
                os.mkfifo(metadata)
                try:
                    result = subprocess.run([sys.executable, '-I', '-c', code, str(Path(m.__file__).resolve()), str(root), str(summary_path)], timeout=3)
                    self.assertEqual(result.returncode, 0, metadata.name)
                finally:
                    metadata.unlink()
                    saved.rename(metadata)
            opts.parallel = True
            with mock.patch.object(m, 'fingerprint_private') as checked, self.assertRaisesRegex(ValueError, 'parallel mode'):
                m.launch_boot(opts)
            checked.assert_not_called()
            opts.parallel = False
            original_report = (install / 'runner-stdout.json').read_bytes()
            (install / 'runner-stdout.json').write_bytes(original_report + b' ')
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaisesRegex(ValueError, 'report identity'):
                m.launch_boot(opts)
            (install / 'runner-stdout.json').write_bytes(original_report)
            def changed_target(path):
                value = fingerprint(path)
                if Path(path) == target:
                    value['sha256'] = 'b' * 64
                return value
            with mock.patch.object(m, 'fingerprint_private', side_effect=changed_target), self.assertRaisesRegex(ValueError, 'target changed'):
                m.launch_boot(opts)
            boot_payload.write_bytes(b'old or changed payload')
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaisesRegex(ValueError, 'boot payload'):
                m.launch_boot(opts)
            self.assertFalse((run / 'boot-launch').exists())
            boot_payload.write_bytes(b'fresh boot payload')
            tpm.write_bytes(b'tampered')
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaisesRegex(ValueError, 'tpm changed'):
                m.launch_boot(opts)
            self.assertFalse((run / 'boot-launch').exists())
            tpm.write_bytes(b'tpm')
            marker.write_bytes(first + self.marker('shutdown', value='0' * 64))
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaisesRegex(ValueError, 'collector file identity'):
                m.launch_boot(opts)
            self.assertFalse((run / 'boot-launch').exists())
            summary['images'][1]['files'][0]['sha256'] = m.digest(marker)
            summary_path.write_text(json.dumps(summary))
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaisesRegex(ValueError, 'install markers'):
                m.launch_boot(opts)
            marker.write_bytes(first + self.marker('shutdown', value=hashlib.sha256(first).hexdigest()))
            summary['images'][1]['files'][0]['sha256'] = m.digest(marker)
            summary_path.write_text(json.dumps(summary))
            # Restoring bytes alone does not restore the fingerprinted file's content identity only;
            # handoff binds inode, length and SHA, so this is the same local file/content.
            fake = mock.Mock(returncode=0)
            def boot_complete(*args, **kwargs):
                boot_dir = run / 'boot-launch'
                (boot_dir / 'nvram-final.bin').write_bytes(b'boot nvram')
                (boot_dir / 'tpm-final.bin').write_bytes(b'boot tpm')
                boot_report = {'command': 'boot-firmware', 'status': 'completed', 'exit': 'stopped',
                               'stop_reason': 'Shutdown', 'tpm_state': {'written': True},
                               'nvram_snapshot_sha256': m.digest(boot_dir / 'nvram-final.bin'),
                               'image_sha256': m.digest(rom),
                               'nvme_candidate': {'disks': [{'ordinal': i, 'path': str(path), 'read_only': False}
                                                              for i, path in enumerate((boot_payload, target))]}}
                return json.dumps(boot_report), ''
            fake.communicate.side_effect = boot_complete
            # Without the opt-in the legacy install handoff is consumed, no Compat32 flag is passed and no probe runs.
            opts.turbo_compat32 = False
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), mock.patch.object(m, 'probe_runner_turbo_compat32') as turbo_probe, mock.patch.object(m.subprocess, 'Popen', return_value=fake) as invoke, mock.patch('builtins.print'):
                self.assertEqual(m.launch_boot(opts), 1)
            turbo_probe.assert_not_called()
            plain_args = invoke.call_args.args[0]
            self.assertEqual((plain_args.count('--turbo-compat32'), plain_args.count('--turbo-stats')), (0, 0))
            self.assertIs(json.loads((run / 'boot-launch/boot-handoff.json').read_text())['turbo_compat32'], False)
            shutil.rmtree(run / 'boot-launch')
            opts.turbo_compat32 = True
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=False), mock.patch.object(m.subprocess, 'Popen') as invoke, self.assertRaisesRegex(ValueError, 'turbo-compat32'):
                m.launch_boot(opts)
            invoke.assert_not_called()
            self.assertFalse((run / 'boot-launch').exists())
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=True) as probe, mock.patch.object(m.subprocess, 'Popen', return_value=fake) as invoke, mock.patch('builtins.print'):
                self.assertEqual(m.launch_boot(opts), 1)
            probe.assert_called_once_with(runner)
            args = invoke.call_args.args[0]
            self.assertEqual(args.count('--turbo-compat32'), 1)
            self.assertEqual(args.count('--turbo-stats'), 1)
            disks = [args[i + 1] for i, x in enumerate(args) if x == '--disk']
            self.assertEqual(disks, [str(boot_payload), str(target)])
            self.assertEqual(args[args.index('--tpm-state-in') + 1], str(tpm))
            self.assertEqual(args[args.index('--nvram-in') + 1], str(nvram))
            recorded = json.loads((run / 'boot-launch/launch.json').read_text())
            self.assertEqual(recorded['acceptance'], 'blocked')
            self.assertEqual(recorded['argv'], args)
            opts.turbo_compat32 = False
            boot_handoff = json.loads((run / 'boot-launch/boot-handoff.json').read_text())
            self.assertIs(boot_handoff['turbo_compat32'], True)
            self.assertEqual(boot_handoff['target_before'], handoff['target'])
            self.assertEqual(boot_handoff['boot_payload_before'], fingerprint(boot_payload))
            self.assertEqual(boot_handoff['install_handoff'], m.read_private_json(install / 'install-handoff.json')[1])
            self.assertEqual(boot_handoff['tpm']['sha256'], m.digest(run / 'boot-launch/tpm-final.bin'))
            self.assertEqual(boot_handoff['nvram']['sha256'], m.digest(run / 'boot-launch/nvram-final.bin'))
            boot_summary = root / 'boot-summary.json'
            boot_summary.write_text(json.dumps({'images': [{'before': {'sha256': boot_handoff['target']['sha256']}},
                                                          {'before': {'sha256': boot_handoff['boot_payload']['sha256']}}]}))
            opts.install_report = install / 'runner-stdout.json'
            opts.boot_report = run / 'boot-launch/runner-stdout.json'
            opts.boot_summary = boot_summary
            results = {role: {'marker_errors': [], 'stop_errors': []} for role in ('install', 'boot')}
            # Different modes in the two phases (install off, boot on) are legitimate and do not break the binding.
            self.assertTrue(m.cross_phase_bound(run, prep, opts, results))
            for bound in (True, False):
                with mock.patch.object(m, 'cross_phase_bound', return_value=bound), \
                     mock.patch.object(m, 'inspect_collection', return_value=(b'', [], 'removed_or_empty')), \
                     mock.patch.object(m, 'verify_markers', return_value=[]), mock.patch('builtins.print') as printed:
                    self.assertEqual(m.verify(opts), 1)
                verified = json.loads(printed.call_args.args[0])
                self.assertEqual(verified['acceptance'], 'blocked')
                self.assertEqual(any('historical target snapshot binding' in item for item in verified['blockers']), not bound)
                self.assertTrue(any('platform gates' in item for item in verified['blockers']))
                # Each phase reports its own opt-in; the legacy install handoff has no field and reads as False.
                self.assertEqual({k: v['turbo_compat32'] for k, v in verified['evidence'].items()}, {'install': False, 'boot': True})
            # The recorded value is read per phase straight from each handoff.
            self.assertEqual(m.handoff_turbo_compat32(run, 'install'), False)
            self.assertEqual(m.handoff_turbo_compat32(run, 'boot'), True)
            boot_summary.write_text(json.dumps({'images': [{'before': {'sha256': '0' * 64}},
                                                          {'before': {'sha256': boot_handoff['boot_payload']['sha256']}}]}))
            self.assertFalse(m.cross_phase_bound(run, prep, opts, results))
            boot_summary.write_text(json.dumps({'images': [{'before': {'sha256': boot_handoff['target']['sha256']}},
                                                          {'before': {'sha256': boot_handoff['boot_payload']['sha256']}}]}))
            self.assertTrue(m.cross_phase_bound(run, prep, opts, results))
            prep['nonces']['boot'] = prep['nonces']['install']
            self.assertFalse(m.cross_phase_bound(run, prep, opts, results))
            with self.assertRaisesRegex(ValueError, 'Shutdown'):
                m.create_boot_handoff(run, prep, handoff, boot_handoff['install_handoff'],
                                      fingerprint(boot_payload), {'status': 'finished', 'host': {'status': 'exited', 'returncode': 1}})
            with mock.patch.object(m, 'fingerprint_private', side_effect=fingerprint), self.assertRaises(FileExistsError):
                m.launch_boot(opts)


REAL_ISO_BUILD = m.quick_iso_build


class QuickTests(unittest.TestCase):
    """quick only orchestrates existing steps: every step function is replaced, no runner and no ISO are used."""

    def setUp(self):
        import contextlib
        import io
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        for name in ('image.iso', 'password', 'rom.img', 'od-runner', 'od-image-tool'):
            (self.root / name).write_bytes(b'x' * 16)
        os.chmod(self.root / 'password', 0o600)
        self.out = self.root / 'out'
        self.calls = []
        self.expected_build = '26100.1'
        self.fail_install = False
        self.collect_code = 0
        self.output = io.StringIO()
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(contextlib.redirect_stdout(self.output))
        for name, value in (('probe_runner_multi_disk', {'multi_disk': 'unknown'}), ('probe_runner_tpm_handoff', True),
                            ('probe_runner_turbo_compat32', True)):
            stack.enter_context(mock.patch.object(m, name, return_value=value))
        self.iso_build = None
        stack.enter_context(mock.patch.object(m, 'quick_iso_build', side_effect=lambda tool, iso, *rest: self.iso_build))
        stack.enter_context(mock.patch.object(m, 'command', side_effect=self.fake_import))
        stack.enter_context(mock.patch.object(m, 'stage_media', side_effect=self.fake_stage))
        stack.enter_context(mock.patch.object(m, 'prepare', side_effect=self.fake_prepare))
        stack.enter_context(mock.patch.object(m, 'launch_install', side_effect=self.fake_install))
        stack.enter_context(mock.patch.object(m, 'launch_boot', side_effect=self.fake_boot))
        stack.enter_context(mock.patch.object(m, 'inspect_collection', return_value=(b'', [], 'removed_or_empty')))
        stack.enter_context(mock.patch.object(m.subprocess, 'run', side_effect=self.fake_collect))

    def args(self, **override):
        values = dict(iso=self.root / 'image.iso', password_file=self.root / 'password', out=self.out, rom=self.root / 'rom.img',
                      runner=self.root / 'od-runner', image_tool=self.root / 'od-image-tool', run_id='quick', target_disk_id=1,
                      build='26100.1', budget=4_000_000_000_000, boot_budget=1_000_000_000_000, reset_restarts=8,
                      install_wall_seconds=0, boot_wall_seconds=3600, parallel=True, write_cache=True, turbo_compat32=True)
        values.update(override)
        return SimpleNamespace(**values)

    def fake_import(self, args, image_tool=False):
        self.assertTrue(image_tool)
        self.assertEqual(args[1], 'import-install-media')
        self.calls.append('import')
        Path(args[3]).write_bytes(b'medium')
        return {'outcome': 'ok', 'verified': 'true', 'published': 'true'}

    def fake_stage(self, opts):
        self.calls.append('stage')
        self.assertEqual((opts.target_disk_id, opts.compact_os, opts.product_key_file), (1, 'auto', None))
        opts.stage_dir.mkdir(mode=0o700)
        (opts.stage_dir / 'install.raw').write_bytes(b'staged')
        (opts.stage_dir / 'stage.json').write_text(json.dumps(
            {'status': 'staged', 'target_disk_id': opts.target_disk_id,
             'inputs': {'install_media': {'path': str(Path(opts.install_media).resolve())}}}))
        return 0

    def fake_prepare(self, opts):
        self.calls.append('prepare')
        manifest = json.loads(Path(opts.manifest).read_text())
        self.assertEqual([f['path'] for f in manifest['files']], ['OD8/firstlogon.ps1'])
        self.assertEqual(manifest['files'][0]['sha256'], m.digest(m.REPO / 'guest/windows/tests/firstlogon.ps1'))
        run = Path(opts.out_root) / opts.run_id
        run.mkdir(mode=0o700, parents=True)
        (run / 'prepare.json').write_text(json.dumps({'status': 'prepared_but_blocked', 'run_id': opts.run_id}))
        (run / 'target.raw').write_bytes(b'')
        return 1  # by design: acceptance stays blocked

    def fake_install(self, opts):
        self.calls.append('install')
        self.assertEqual((opts.preserve_state, opts.parallel, opts.write_cache, opts.turbo_compat32), (True, True, True, True))
        self.assertEqual((opts.budget, opts.reset_restarts, opts.wall_seconds), (4_000_000_000_000, 8, 0))
        launch = Path(opts.out_root) / opts.run_id / 'install-launch'
        launch.mkdir(mode=0o700)
        if self.fail_install:
            (launch / 'launch.json').write_text(json.dumps({'status': 'finished', 'host': {'status': 'timeout'}, 'guest': {'stop_reason': None}}))
            return 1
        (launch / 'launch.json').write_text(json.dumps({
            'status': 'finished', 'host': {'status': 'exited', 'returncode': 0},
            'guest': {'stop_reason': 'Shutdown', 'runner_status': 'completed'}, 'handoff': 'created'}))
        (launch / 'install-handoff.json').write_text(json.dumps({'install_payload': {'sha256': 'p'}, 'target': {'sha256': 't'}}))
        return 1

    def fake_collect(self, argv, **kwargs):
        self.calls.append('collect')
        self.assertEqual(argv[2].endswith('windows_collect_logs.py'), True)
        self.assertIn('--hash-images', argv)
        run_id, root = argv[argv.index('--run-id') + 1], Path(argv[argv.index('--out-root') + 1])
        self.assertTrue(run_id.endswith('-install'))
        if self.collect_code == 0:
            logs = root / run_id / 'logs'
            logs.mkdir(parents=True, exist_ok=True)
            (logs / 'summary.json').write_text(json.dumps({'images': [{'before': {'sha256': 't'}}, {'before': {'sha256': 'p'}}]}))
        return mock.Mock(returncode=self.collect_code, stdout='', stderr='')

    def fake_boot(self, opts):
        self.calls.append('boot')
        self.assertEqual((opts.build, opts.parallel, opts.budget, opts.wall_seconds, opts.turbo_compat32), (self.expected_build, False, 1_000_000_000_000, 3600, True))
        self.assertEqual(Path(opts.install_summary), self.out / 'collect' / (opts.run_id + '-install') / 'logs/summary.json')
        launch = Path(opts.out_root) / opts.run_id / 'boot-launch'
        launch.mkdir(mode=0o700)
        (launch / 'launch.json').write_text(json.dumps({
            'status': 'finished', 'host': {'status': 'exited', 'returncode': 0},
            'guest': {'stop_reason': 'Shutdown', 'runner_status': 'completed'}, 'handoff': 'created'}))
        (launch / 'boot-handoff.json').write_text('{}')
        return 1

    def run_quick(self, **override):
        self.output.truncate(0)
        self.output.seek(0)
        self.calls.clear()
        return m.quick(self.args(**override))

    def test_arguments_parse_with_documented_defaults_and_passthrough(self):
        argv = ['windows_install.py', 'quick', '--iso', 'a.iso', '--password-file', 'pw', '--out', 'o', '--rom', 'rom']
        with mock.patch.object(sys, 'argv', argv), mock.patch.object(m, 'quick', return_value=0) as quick:
            self.assertEqual(m.main(), 0)
        a = quick.call_args.args[0]
        self.assertEqual((a.run_id, a.target_disk_id, a.build, a.budget, a.boot_budget, a.reset_restarts, a.install_wall_seconds, a.boot_wall_seconds),
                         ('quick', 1, None, 4_000_000_000_000, 1_000_000_000_000, 8, 0, 3600))
        self.assertEqual((a.parallel, a.write_cache, a.turbo_compat32), (False, False, False))
        self.assertTrue(a.runner.endswith('target/release/od-runner') and a.image_tool.endswith('target/release/od-image-tool'))
        argv += ['--parallel', '--write-cache', '--turbo-compat32', '--install-wall-seconds', '7200', '--run-id', 'again', '--build', '26100.1742']
        with mock.patch.object(sys, 'argv', argv), mock.patch.object(m, 'quick', return_value=0) as quick:
            m.main()
        a = quick.call_args.args[0]
        self.assertEqual((a.parallel, a.write_cache, a.turbo_compat32, a.install_wall_seconds, a.run_id, a.build), (True, True, True, 7200, 'again', '26100.1742'))
        for missing in ('--iso', '--password-file', '--out', '--rom'):
            trimmed = [x for i, x in enumerate(argv) if not (x == missing or (i and argv[i - 1] == missing))]
            with self.subTest(missing=missing), mock.patch.object(sys, 'argv', trimmed), mock.patch('sys.stderr'), self.assertRaises(SystemExit):
                m.main()

    def test_invalid_values_are_refused_before_any_step(self):
        for override in ({'run_id': '../x'}, {'budget': 4_000_000_000_001}, {'boot_budget': 0}, {'reset_restarts': 33},
                         {'boot_wall_seconds': 0}, {'build': 'abc'}, {'rom': self.root / 'missing'}):
            with self.subTest(override=override), self.assertRaises(ValueError):
                self.run_quick(**override)
            self.assertEqual(self.calls, [])

    def test_steps_run_in_order_and_blocked_exit_codes_do_not_stop_the_chain(self):
        self.assertEqual(self.run_quick(), 0)
        self.assertEqual(self.calls, ['import', 'stage', 'prepare', 'install', 'collect', 'boot'])
        text = self.output.getvalue()
        self.assertIn('NOT an S8-24 acceptance', text)
        self.assertIn('by design (acceptance stays blocked)', text)
        for name in ('stage', 'prepare', 'install', 'boot'):
            self.assertTrue((self.out / 'quick-logs' / (name + '.txt')).is_file())
        self.assertEqual(oct(self.out.stat().st_mode & 0o777), '0o700')

    def test_rerun_after_success_does_nothing_and_overwrites_nothing(self):
        self.assertEqual(self.run_quick(), 0)
        before = {p: p.read_bytes() for p in self.out.rglob('*') if p.is_file() and 'quick-logs' not in p.parts}
        self.assertEqual(self.run_quick(), 0)
        self.assertEqual(self.calls, [])
        self.assertEqual(before, {p: p.read_bytes() for p in self.out.rglob('*') if p.is_file() and 'quick-logs' not in p.parts})

    def test_unfinished_install_is_kept_and_only_a_new_run_id_continues(self):
        self.fail_install = True
        self.assertEqual(self.run_quick(), 1)
        self.assertEqual(self.calls, ['import', 'stage', 'prepare', 'install'])
        self.assertIn('new --run-id', self.output.getvalue())
        evidence = (self.out / 'runs/quick/install-launch/launch.json').read_bytes()
        self.assertEqual(self.run_quick(), 1)  # resumed: nothing is rerun, the attempt is not touched
        self.assertEqual(self.calls, [])
        self.assertEqual((self.out / 'runs/quick/install-launch/launch.json').read_bytes(), evidence)
        self.fail_install = False
        # a new run id reuses the medium and the staging, and repeats prepare and install
        def fake_collect_second(argv, **kwargs):
            self.assertEqual(argv[argv.index('--run-id') + 1], 'second-install')
            logs = Path(argv[argv.index('--out-root') + 1]) / 'second-install/logs'
            logs.mkdir(parents=True)
            (logs / 'summary.json').write_text(json.dumps({'images': [{'before': {'sha256': 't'}}]}))
            self.calls.append('collect')
            return mock.Mock(returncode=0, stdout='', stderr='')
        with mock.patch.object(m.subprocess, 'run', side_effect=fake_collect_second), \
                mock.patch.object(m, 'launch_boot', side_effect=lambda opts: self.calls.append('boot') or 1):
            self.run_quick(run_id='second', build=None)
        self.assertEqual(self.calls, ['prepare', 'install', 'collect'])

    def test_boot_needs_build_and_resumes_at_boot(self):
        self.assertEqual(self.run_quick(build=None), 1)
        self.assertEqual(self.calls, ['import', 'stage', 'prepare', 'install', 'collect'])
        self.assertIn('--build', self.output.getvalue())
        self.assertEqual(self.run_quick(), 0)
        self.assertEqual(self.calls, ['boot'])

    def test_failed_log_collection_is_retried_alone(self):
        self.collect_code = 3
        self.assertEqual(self.run_quick(), 1)
        self.assertEqual(self.calls[-1], 'collect')
        self.assertIn('exit code 3', self.output.getvalue())
        self.collect_code = 0
        self.assertEqual(self.run_quick(), 0)
        self.assertEqual(self.calls, ['collect', 'boot'])

    def test_interrupted_leftovers_of_stage_and_prepare_are_replaced_but_unknown_files_are_refused(self):
        self.assertEqual(self.run_quick(build=None, run_id='first'), 1)
        shutil.rmtree(self.out / 'stage')
        (self.out / 'stage').mkdir(mode=0o700)
        (self.out / 'stage/Autounattend.xml').write_text('secret')
        shutil.rmtree(self.out / 'runs/first')
        (self.out / 'runs/first').mkdir()
        (self.out / 'runs/first/prepare.json').write_text('{"status": "preparing"}')
        self.run_quick(build=None, run_id='first')
        self.assertEqual(self.calls[:3], ['stage', 'prepare', 'install'])
        self.assertIn('removing leftovers', self.output.getvalue())
        self.assertFalse((self.out / 'stage/Autounattend.xml').exists())
        shutil.rmtree(self.out / 'stage')
        (self.out / 'stage').mkdir(mode=0o700)
        (self.out / 'stage/mine.txt').write_text('user data')
        with self.assertRaisesRegex(ValueError, 'unexpected files'):
            self.run_quick(build=None, run_id='first')
        self.assertEqual((self.out / 'stage/mine.txt').read_text(), 'user data')

    def test_prepare_leftovers_with_an_install_attempt_are_never_removed(self):
        self.assertEqual(self.run_quick(build=None), 1)
        (self.out / 'runs/quick/prepare.json').write_text('{"status": "preparing"}')
        with self.assertRaisesRegex(ValueError, 'install attempt'):
            self.run_quick(build=None)
        self.assertTrue((self.out / 'runs/quick/install-launch/launch.json').is_file())

    def test_medium_from_another_iso_or_unpublished_medium_is_refused(self):
        self.assertEqual(self.run_quick(build=None), 1)
        (self.root / 'other.iso').write_bytes(b'y' * 32)
        with self.assertRaisesRegex(ValueError, 'different ISO'):
            self.run_quick(iso=self.root / 'other.iso')
        (self.out / 'import.json').unlink()
        with self.assertRaisesRegex(ValueError, 'not published by quick'):
            self.run_quick()
        self.assertEqual(self.calls, [])

    def test_out_directory_must_be_private_and_outside_tracked_tree(self):
        loose = self.root / 'loose'
        loose.mkdir(mode=0o755)
        os.chmod(loose, 0o755)
        with self.assertRaisesRegex(ValueError, 'owner-private'):
            self.run_quick(out=loose)
        with self.assertRaisesRegex(ValueError, 'under work/'):
            self.run_quick(out=m.REPO / 'tests' / 'quick-out-never-created')
        self.assertFalse((m.REPO / 'tests' / 'quick-out-never-created').exists())
        self.assertEqual(self.calls, [])

    def test_runner_without_the_three_disk_topology_is_refused_before_the_import(self):
        with mock.patch.object(m, 'probe_runner_multi_disk', return_value={'multi_disk': 'rejected_by_parser'}), \
                self.assertRaisesRegex(ValueError, 's8-20-nvme-fixture'):
            self.run_quick()
        self.assertEqual(self.calls, [])

    def test_ctrl_c_during_install_returns_130_and_a_new_run_id_continues(self):
        def interrupted(opts):
            self.calls.append('install')
            (Path(opts.out_root) / opts.run_id / 'install-launch').mkdir(mode=0o700)
            raise KeyboardInterrupt
        with mock.patch.object(m, 'launch_install', side_effect=interrupted):
            self.assertEqual(self.run_quick(build=None), 130)
        self.assertEqual(self.calls, ['import', 'stage', 'prepare', 'install'])
        self.assertIn('rerun with the same --out', self.output.getvalue())
        evidence = (self.out / 'runs/quick/install-launch')
        self.assertTrue(evidence.is_dir())
        self.assertEqual(self.run_quick(build=None), 1)  # same run id: attempt is kept, never reused
        self.assertEqual(self.calls, [])
        self.assertTrue(evidence.is_dir())
        def fake_collect_second(argv, **kwargs):
            logs = Path(argv[argv.index('--out-root') + 1]) / 'second-install/logs'
            logs.mkdir(parents=True)
            (logs / 'summary.json').write_text(json.dumps({'images': [{'before': {'sha256': 't'}}]}))
            self.calls.append('collect')
            return mock.Mock(returncode=0, stdout='', stderr='')
        with mock.patch.object(m.subprocess, 'run', side_effect=fake_collect_second):
            self.assertEqual(self.run_quick(build=None, run_id='second'), 1)
        self.assertEqual(self.calls, ['prepare', 'install', 'collect'])

    def test_corrupt_stage_json_is_not_deleted(self):
        self.assertEqual(self.run_quick(build=None), 1)
        (self.out / 'stage/stage.json').write_text('{not json')
        with self.assertRaisesRegex(ValueError, 'is not readable JSON; it is not deleted'):
            self.run_quick(build=None)
        self.assertEqual((self.out / 'stage/stage.json').read_text(), '{not json')
        self.assertTrue((self.out / 'stage/install.raw').is_file())

    def test_target_disk_id_that_differs_from_the_staging_is_refused(self):
        self.assertEqual(self.run_quick(build=None), 1)
        with self.assertRaisesRegex(ValueError, 'staged for target DiskID 1, not 2'):
            self.run_quick(build=None, target_disk_id=2)
        self.assertEqual(self.calls, [])

    def test_leftover_partial_medium_is_removed_before_import(self):
        self.out.mkdir(mode=0o700)
        (self.out / 'media.raw.partial').write_bytes(b'half')
        self.assertEqual(self.run_quick(build=None), 1)
        self.assertEqual(self.calls[0], 'import')
        self.assertFalse((self.out / 'media.raw.partial').exists())
        self.assertIn('removing leftover of an interrupted import', self.output.getvalue())

    def test_prepare_partial_files_are_replaced_but_a_stranger_is_not(self):
        self.assertEqual(self.run_quick(build=None, run_id='first'), 1)
        shutil.rmtree(self.out / 'runs/first')
        (self.out / 'runs/first').mkdir()
        (self.out / 'runs/first/install-payload.raw.partial').write_bytes(b'half')
        (self.out / 'runs/first/nvram.bin.partial').write_bytes(b'half')
        self.run_quick(build=None, run_id='first')
        self.assertEqual(self.calls[:2], ['prepare', 'install'])
        shutil.rmtree(self.out / 'runs/first')
        (self.out / 'runs/first').mkdir()
        (self.out / 'runs/first/notes.txt').write_text('mine')
        with self.assertRaisesRegex(ValueError, 'unexpected files'):
            self.run_quick(build=None, run_id='first')
        self.assertEqual((self.out / 'runs/first/notes.txt').read_text(), 'mine')

    def test_two_quick_runs_in_one_out_are_refused(self):
        self.out.mkdir(mode=0o700)
        with m.quick_lock(self.out):
            with self.assertRaisesRegex(ValueError, 'another quick run'):
                self.run_quick()
        self.assertEqual(self.calls, [])
        self.assertEqual(self.run_quick(build=None), 1)  # the lock is released on exit
        self.assertEqual(self.calls[0], 'import')

    def test_password_file_must_be_private_and_not_tracked(self):
        os.chmod(self.root / 'password', 0o644)
        with self.assertRaisesRegex(ValueError, 'no group or other permission bits'):
            self.run_quick()
        self.assertEqual(self.calls, [])
        os.chmod(self.root / 'password', 0o600)
        with self.assertRaisesRegex(ValueError, 'must be under work/'):
            m.quick_check_password_file(m.REPO / 'tests' / 'quick-password-never-read')
        # after stage the file is not read at all: a loosened mode no longer matters, and the rerun says so
        self.assertEqual(self.run_quick(build=None), 1)
        os.chmod(self.root / 'password', 0o644)
        self.run_quick(build=None)
        self.assertIn('--password-file is not read', self.output.getvalue())

    def test_build_is_taken_from_the_iso_metadata_when_not_given(self):
        self.iso_build = '26100.1742'
        self.expected_build = '26100.1742'
        self.assertEqual(self.run_quick(build=None), 0)
        self.assertEqual(self.calls[-1], 'boot')
        self.assertIn('build expectation 26100.1742 taken from the ISO metadata', self.output.getvalue())

    def test_missing_build_in_the_iso_metadata_keeps_the_stop_after_collect(self):
        self.iso_build = None
        self.assertEqual(self.run_quick(build=None), 1)
        self.assertEqual(self.calls[-1], 'collect')
        self.assertIn('the ISO does not state the build', self.output.getvalue())
        self.assertIn('not a desktop', self.output.getvalue())

    def test_iso_build_parser_reads_the_edition_line_only(self):
        output = 'command=install-editions\neditions=2\nedition.1.name=Home\nedition.1.build=26100.1\nedition.6.name=Pro\n'
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout=output, stderr='')) as run:
            self.assertEqual(REAL_ISO_BUILD(self.root / 'tool', self.root / 'a.iso', 1), '26100.1')
            self.assertEqual(run.call_args.args[0][1:], ['install-editions', '--iso', str(self.root / 'a.iso')])
            self.assertIsNone(REAL_ISO_BUILD(self.root / 'tool', self.root / 'a.iso', 6))  # no build key: not stated
            self.assertIsNone(REAL_ISO_BUILD(self.root / 'tool', self.root / 'a.iso', 7))
        bad = 'edition.6.build=not-a-build\n'
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout=bad, stderr='')):
            self.assertIsNone(REAL_ISO_BUILD(self.root / 'tool', self.root / 'a.iso'))
        with mock.patch.object(m.subprocess, 'run', return_value=mock.Mock(returncode=2, stdout='', stderr='usage')):
            self.assertIsNone(REAL_ISO_BUILD(self.root / 'tool', self.root / 'a.iso'))
        with mock.patch.object(m.subprocess, 'run', side_effect=OSError):
            self.assertIsNone(REAL_ISO_BUILD(self.root / 'tool', self.root / 'a.iso'))

if __name__ == '__main__':
    unittest.main()

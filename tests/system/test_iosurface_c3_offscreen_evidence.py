#!/usr/bin/env python3
import signal
import json
import os
import subprocess
from pathlib import Path
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

from iosurface_c3_offscreen_smoke import (
    acceptable_helper_snapshot,
    cleanup_pass,
    broker_pid_matches_job,
    can_signal_helper_rescue,
    main,
    matches_broker_process,
    matches_app_process,
    matches_helper_process,
    observe_broker_teardown,
    parse_job_pid,
    parse_service,
    process_snapshot,
    same_process,
    same_executable_path,
    select_kill_target,
)


class IOSurfaceC3OffscreenEvidenceTests(unittest.TestCase):
    def test_executable_checks_canonicalize_tmp_alias_without_relaxing_argv(self):
        if Path('/tmp').resolve() != Path('/private/tmp').resolve():
            self.skipTest('/tmp is not the macOS /private/tmp alias on this host')
        expected_helper = Path('/private/tmp/od-s1017-c3-offscreen/run/od-vmhost')
        observed_helper = Path('/tmp/od-s1017-c3-offscreen/run/od-vmhost')
        image = Path('/private/tmp/fixture.odfw')
        label = 'dev.opendesk.s10-17.501.run'
        helper = {'uid': 501, 'euid': 501,
                  'command': f'{observed_helper} --iosurface-gpu-offscreen-fixture {image}'}
        broker = {'uid': 501, 'euid': 501,
                  'command': f'{observed_helper} --iosurface-broker --service {label} --app-pid 77'}
        app_path = Path('/private/tmp/od-s1017-c3-offscreen/run/OpenDesktop')
        observed_app_path = Path('/tmp/od-s1017-c3-offscreen/run/OpenDesktop')
        app = {'uid': 501, 'euid': 501,
               'command': f'{observed_app_path} --iosurface-relay-smoke-gpu-offscreen-hold {image}'}

        self.assertTrue(same_executable_path(observed_helper, expected_helper))
        self.assertTrue(matches_helper_process(helper, expected_helper, image, 501))
        self.assertTrue(matches_broker_process(broker, expected_helper, label, 77, 501))
        self.assertTrue(matches_app_process(app, app_path,
                                            '--iosurface-relay-smoke-gpu-offscreen-hold', image, 501))
        self.assertFalse(matches_broker_process(broker, expected_helper, label, 78, 501))
        self.assertFalse(matches_helper_process(
            dict(helper, command=f'{observed_helper} --iosurface-gpu-offscreen-fixture /other/image'),
            expected_helper, image, 501))

    def test_process_snapshot_accepts_ps_status_one_when_pid_has_no_row(self):
        gone = SimpleNamespace(returncode=1, stdout='', stderr='')
        with patch('iosurface_c3_offscreen_smoke.subprocess.run', return_value=gone):
            self.assertIsNone(process_snapshot(77119))

    def test_process_snapshot_preserves_valid_row_and_rejects_other_ps_errors(self):
        row = SimpleNamespace(returncode=1, stdout='77119 1 501 501 0 /signed/helper --arg\n', stderr='')
        with patch('iosurface_c3_offscreen_smoke.subprocess.run', return_value=row):
            self.assertEqual(process_snapshot(77119), {
                'pid': 77119, 'ppid': 1, 'uid': 501, 'euid': 501, 'nice': 0,
                'command': '/signed/helper --arg'})
        error = SimpleNamespace(returncode=1, stdout='', stderr='ps: invalid option')
        with patch('iosurface_c3_offscreen_smoke.subprocess.run', return_value=error):
            with self.assertRaises(RuntimeError):
                process_snapshot(77119)

    def test_process_snapshot_uses_supported_macos_ps_columns_for_current_and_absent_pid(self):
        try:
            current = process_snapshot(os.getpid())
        except (OSError, RuntimeError) as error:
            self.skipTest(f'host process inspection is unavailable: {error}')
        self.assertIsNotNone(current)
        self.assertEqual(current['pid'], os.getpid())
        self.assertEqual(current['uid'], os.getuid())
        self.assertEqual(current['euid'], os.geteuid())
        self.assertIn('command', current)
        child = subprocess.Popen(['/usr/bin/true'])
        absent_pid = child.pid
        child.wait()
        self.assertIsNone(process_snapshot(absent_pid))

    def test_service_parser_requires_run_owned_label(self):
        self.assertEqual(parse_service('C3 SERVICE dev.opendesk.s10-17.501.run HELPER=123'),
                         ('dev.opendesk.s10-17.501.run', 123))
        self.assertIsNone(parse_service('C3 SERVICE dev.opendesk.other.501.run HELPER=123'))
        self.assertIsNone(parse_service('C3 SERVICE dev.opendesk.s10-17.501.run HELPER=abc'))

    def test_broker_pid_is_parsed_from_launchctl_service_record(self):
        self.assertEqual(parse_job_pid('service = broker\n\tpid = 456\n'), 456)
        with self.assertRaises(AssertionError):
            parse_job_pid('service = broker\n')

    def test_kill_targets_are_exact_owned_pid_for_only_injected_modes(self):
        app = select_kill_target('app', app_pid=100, helper_pid=200, broker_pid=300)
        helper = select_kill_target('helper', app_pid=100, helper_pid=200, broker_pid=300)
        broker = select_kill_target('broker', app_pid=100, helper_pid=200, broker_pid=300)
        self.assertEqual((app['role'], app['pid'], app['signal_number']), ('app', 100, signal.SIGKILL))
        self.assertEqual((helper['role'], helper['pid'], helper['signal_number']),
                         ('vmhost_helper', 200, signal.SIGKILL))
        self.assertEqual((broker['role'], broker['pid'], broker['signal_number']),
                         ('launchd_service_pid', 300, signal.SIGKILL))
        for mode in ('invalid-image', 'normal', 'fresh'):
            with self.subTest(mode=mode), self.assertRaises(ValueError):
                select_kill_target(mode, app_pid=100, helper_pid=200, broker_pid=300)
        with self.assertRaises(ValueError):
            select_kill_target('helper', app_pid=100, helper_pid=0, broker_pid=300)

    def test_process_identity_comparison_detects_pid_or_owner_change(self):
        identity = {'pid': 22, 'uid': 501, 'euid': 501, 'command': '/app/helper'}
        self.assertTrue(same_process(identity, dict(identity, ppid=1, nice=0)))
        self.assertFalse(same_process(identity, dict(identity, pid=23)))
        self.assertFalse(same_process(identity, dict(identity, uid=0)))
        self.assertFalse(same_process(identity, dict(identity, command='/other/helper')))
        self.assertFalse(same_process(identity, None))

    def test_invalid_image_accepts_fast_helper_exit_snapshot_but_other_modes_require_live_helper(self):
        helper = Path('/signed/OpenDesktop.app/Contents/Helpers/od-vmhost')
        image = Path('/fixture.odfw')
        self.assertTrue(acceptable_helper_snapshot('invalid-image', None, helper, image, 501))
        self.assertFalse(acceptable_helper_snapshot('normal', None, helper, image, 501))
        self.assertTrue(acceptable_helper_snapshot('normal', {
            'uid': 501, 'euid': 501,
            'command': f'{helper} --iosurface-gpu-offscreen-fixture {image}'}, helper, image, 501))
        self.assertFalse(acceptable_helper_snapshot('invalid-image', {
            'uid': 501, 'euid': 501, 'command': '/unrelated/process'}, helper, image, 501))

    def test_broker_signal_identity_requires_bundled_executable_and_exact_label(self):
        helper = Path('/signed/OpenDesktop.app/Contents/Helpers/od-vmhost')
        label = 'dev.opendesk.s10-17.501.run'
        valid = {'uid': 501, 'euid': 501,
                 'command': f'{helper} --iosurface-broker --service {label} --app-pid 10 --app-euid 501'}
        self.assertTrue(matches_broker_process(valid, helper, label, 10, 501))
        self.assertFalse(matches_broker_process(dict(valid, command=valid['command'].replace(label, 'other')),
                                                helper, label, 10, 501))
        self.assertFalse(matches_broker_process(dict(valid, command='/other/od-vmhost --service ' + label),
                                                helper, label, 10, 501))
        self.assertFalse(matches_broker_process(dict(valid, command=valid['command'].replace('--app-pid 10', '--app-pid 11')),
                                                helper, label, 10, 501))
        self.assertFalse(matches_broker_process(dict(valid, uid=0), helper, label, 10, 501))

    def test_helper_rescue_requires_fresh_exact_observed_identity(self):
        helper = Path('/signed/OpenDesktop.app/Contents/Helpers/od-vmhost')
        image = Path('/fixture.odfw')
        live = {'pid': 88, 'uid': 501, 'euid': 501,
                'command': f'{helper} --iosurface-gpu-offscreen-fixture {image}'}
        self.assertTrue(can_signal_helper_rescue(live, dict(live), helper, image, 501))
        self.assertFalse(can_signal_helper_rescue(None, live, helper, image, 501))
        self.assertFalse(can_signal_helper_rescue(live, dict(live, command='/other/process'), helper, image, 501))

    def test_broker_rescue_requires_launchctl_to_keep_the_same_pid_mapping(self):
        self.assertTrue(broker_pid_matches_job(SimpleNamespace(returncode=0, stdout='pid = 900\n'), 900))
        self.assertFalse(broker_pid_matches_job(SimpleNamespace(returncode=0, stdout='pid = 901\n'), 900))
        self.assertFalse(broker_pid_matches_job(SimpleNamespace(returncode=113, stdout=''), 900))

    def test_natural_broker_teardown_passes_without_rescue(self):
        rescue = Mock()
        result = observe_broker_teardown(lambda: SimpleNamespace(returncode=113), rescue,
                                         lambda: SimpleNamespace(returncode=113))
        self.assertTrue(result['natural_absence'])
        self.assertFalse(result['rescue_attempted'])
        rescue.assert_not_called()
        self.assertTrue(cleanup_pass(True, True, result['natural_absence'], True))

    def test_rescue_bootout_after_natural_timeout_is_recorded_but_never_passes(self):
        rescue = Mock(return_value=SimpleNamespace(returncode=0))
        result = observe_broker_teardown(lambda: (_ for _ in ()).throw(AssertionError('timeout')),
                                         rescue, lambda: SimpleNamespace(returncode=113))
        self.assertFalse(result['natural_absence'])
        self.assertTrue(result['rescue_attempted'])
        self.assertTrue(result['rescue_absence'])
        self.assertEqual(result['rescue_bootout_returncode'], 0)
        self.assertFalse(cleanup_pass(True, True, result['natural_absence'], True,
                                      rescue_attempted=result['rescue_attempted']))

    def test_cleanup_exceptions_are_reported_and_broker_pid_must_be_gone(self):
        result = observe_broker_teardown(lambda: (_ for _ in ()).throw(AssertionError('timeout')),
                                         lambda: (_ for _ in ()).throw(OSError()),
                                         lambda: (_ for _ in ()).throw(AssertionError('still registered')))
        self.assertEqual(result['rescue_error_type'], 'OSError')
        self.assertFalse(result['rescue_absence'])
        self.assertFalse(cleanup_pass(True, True, True, False))

    def test_preflight_failure_writes_redacted_failure_sidecar(self):
        with tempfile.TemporaryDirectory(prefix='c3-evidence-test-') as temp:
            root = Path(temp)
            output = root / 'trace.log'
            metadata = root / 'trace.json'
            argv = ['iosurface_c3_offscreen_smoke.py', str(root / 'missing.app'), str(root / 'missing.odfw'),
                    '--output', str(output), '--metadata-output', str(metadata)]
            with patch('sys.argv', argv), self.assertRaises(FileNotFoundError):
                main()
            evidence = json.loads(metadata.read_text())
            self.assertEqual(evidence['status'], 'fail')
            self.assertEqual(evidence['error_type'], 'FileNotFoundError')
            self.assertFalse(evidence['fixture']['exists'])
            self.assertIn('C3 OFFSCREEN PROCESS MATRIX FAIL', output.read_text())
            serialized = metadata.read_text()
            self.assertNotIn('token', serialized.lower())
            self.assertNotIn('hmac', serialized.lower())

    def test_fast_invalid_image_snapshots_and_keyboard_interrupt_preserve_mode_evidence(self):
        class FakeProcess:
            pid = 424242

            def poll(self):
                return 1

            def wait(self, timeout=None):
                return 1

        with tempfile.TemporaryDirectory(prefix='c3-lifecycle-test-') as temp:
            root = Path(temp)
            app = root / 'OpenDesktop.app'
            executable = app / 'Contents/MacOS/OpenDesktop'
            helper = app / 'Contents/Helpers/od-vmhost'
            fixture = root / 'fixture.odfw'
            executable.parent.mkdir(parents=True)
            helper.parent.mkdir(parents=True)
            executable.write_bytes(b'app')
            helper.write_bytes(b'helper')
            fixture.write_bytes(b'fixture')
            output = root / 'trace.log'
            metadata = root / 'trace.json'
            argv = ['iosurface_c3_offscreen_smoke.py', str(app), str(fixture),
                    '--output', str(output), '--metadata-output', str(metadata)]

            launches = 0

            def launch(command, stdout, stderr):
                nonlocal launches
                launches += 1
                if launches == 1:
                    stdout.write('C3 SERVICE dev.opendesk.s10-17.501.run HELPER=434343\n')
                    stdout.flush()
                    return FakeProcess()
                raise KeyboardInterrupt()

            def immediate_wait(predicate, timeout):
                result = predicate()
                if result is None or result is False:
                    raise AssertionError('mocked wait condition was not met')
                return result

            job_results = [SimpleNamespace(returncode=0, stdout='service = broker\n'),
                           SimpleNamespace(returncode=113, stdout='')]
            with patch('sys.argv', argv), patch('iosurface_c3_offscreen_smoke.code_signature', return_value={
                    'Identifier': 'test', 'CDHash': 'abc', 'Signature': 'adhoc'}), \
                 patch('iosurface_c3_offscreen_smoke.subprocess.Popen', side_effect=launch), \
                 patch('iosurface_c3_offscreen_smoke.process_snapshot', return_value=None), \
                 patch('iosurface_c3_offscreen_smoke.job', side_effect=job_results), \
                 patch('iosurface_c3_offscreen_smoke.wait_for', side_effect=immediate_wait), \
                 self.assertRaises(KeyboardInterrupt):
                main()

            evidence = json.loads(metadata.read_text())
            self.assertEqual(evidence['status'], 'fail')
            self.assertEqual([mode['mode'] for mode in evidence['modes']], ['invalid-image', 'normal'])
            self.assertIsNone(evidence['modes'][0]['app_process'])
            self.assertEqual(evidence['modes'][0]['broker_snapshot_status'],
                             'launchd-job-had-no-live-pid-before-snapshot')
            self.assertTrue((root / 'trace.modes' / 'invalid-image.log').is_file())
            self.assertIn('C3 OFFSCREEN PROCESS MATRIX FAIL', output.read_text())

    def test_main_records_cleanup_snapshot_errors_and_keeps_raw_mode_log(self):
        class FakeProcess:
            pid = 424242

            def poll(self):
                return 1

            def wait(self, timeout=None):
                return 1

        with tempfile.TemporaryDirectory(prefix='c3-cleanup-test-') as temp:
            root = Path(temp)
            app = root / 'OpenDesktop.app'
            executable = app / 'Contents/MacOS/OpenDesktop'
            helper = app / 'Contents/Helpers/od-vmhost'
            fixture = root / 'fixture.odfw'
            executable.parent.mkdir(parents=True)
            helper.parent.mkdir(parents=True)
            executable.write_bytes(b'app')
            helper.write_bytes(b'helper')
            fixture.write_bytes(b'fixture')
            output = root / 'trace.log'
            metadata = root / 'trace.json'
            argv = ['iosurface_c3_offscreen_smoke.py', str(app), str(fixture),
                    '--output', str(output), '--metadata-output', str(metadata)]
            process_identity = {'pid': 424242, 'ppid': 1, 'uid': 501, 'euid': 501, 'nice': 0,
                                'command': f'{executable} --iosurface-relay-smoke-gpu-offscreen {root}/missing.odfw'}

            def immediate_wait(predicate, timeout):
                result = predicate()
                if result is None or result is False:
                    raise AssertionError('mocked startup wait timed out')
                return result

            with patch('sys.argv', argv), patch('iosurface_c3_offscreen_smoke.code_signature', return_value={
                    'Identifier': 'test', 'CDHash': 'abc', 'Signature': 'adhoc'}), \
                 patch('iosurface_c3_offscreen_smoke.subprocess.Popen', return_value=FakeProcess()), \
                 patch('iosurface_c3_offscreen_smoke.process_snapshot',
                       side_effect=[process_identity, OSError('snapshot unavailable')]), \
                 patch('iosurface_c3_offscreen_smoke.wait_for', side_effect=immediate_wait), \
                 self.assertRaises(AssertionError):
                main()

            evidence = json.loads(metadata.read_text())
            first_mode = evidence['modes'][0]
            self.assertEqual(first_mode['mode'], 'invalid-image')
            self.assertFalse(first_mode['cleanup']['completed'])
            self.assertIn({'step': 'snapshot_app_cleanup', 'error_type': 'OSError'},
                          first_mode['cleanup']['errors'])
            self.assertTrue((root / 'trace.modes' / 'invalid-image.log').is_file())


if __name__ == '__main__':
    unittest.main()

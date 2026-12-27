import os
import runpy
import subprocess
import tempfile
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path('tools/bench/background_slow_window_runner.py').resolve()

class Process:
    pid = 123
    returncode = None
    hung = False
    killed = False
    def poll(self): return self.returncode
    def terminate(self):
        if not self.hung: self.returncode = -15
    def kill(self): self.killed = True; self.returncode = -9
    def wait(self, timeout=None):
        if self.returncode is None: raise subprocess.TimeoutExpired('runner', timeout)
        return self.returncode

def case(marker, expected, report_mode=None, advance=1, hung=False, failure=None):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        runner, com = root / 'runner', root / 'com1'
        runner.write_bytes(b'runner')
        com.write_bytes(b'')
        state = {'time': 0, 'steps': 0}
        process = Process()
        process.hung = hung
        def clock(): return state['time']
        def sleep(_):
            if failure: raise failure
            state['time'] += advance
            state['steps'] += 1
            if state['steps'] == 1:
                com.write_bytes(marker)
            if state['steps'] == 2 and report_mode:
                data = com.read_bytes()
                offset = data.index(b'Running Background Blur') + len(b'Running Background Blur\r\n') - 1
                if report_mode == 'bad_offset': offset = -1
                end = 65_500_000_000 if report_mode != 'bad_time' else 80_000_000_000
                pid = 123 if report_mode != 'bad_pid' else 999
                retired = -1 if report_mode == 'bad_retired' else 10
                text = (f'background-slow-window-v1\nrun_id={root.name} pid={pid} marker_offset={offset} '
                        f'marker_retired={retired} start_retired=20 end_retired=30 start_ns=55500000000 '
                        f'end_ns={end} duration_ns={end-55500000000}\nturbo profile: test\n')
                (root / 'background-slow-window.txt').write_text(text)
        def spawn(*args, **kwargs):
            assert 'OD_BACKGROUND_PC_WALL_OFFSET' not in kwargs['env']
            assert 'OD_BACKGROUND_PC_SECTION' not in kwargs['env']
            return process
        with patch.dict(os.environ, {'OD_SECTION_RUNNER': str(runner), 'OD_BACKGROUND_PC_WALL_OFFSET': '180', 'OD_BACKGROUND_PC_SECTION': 'horizon'}), \
             patch('sys.argv', [str(SCRIPT), '--com1-live', str(com)]), \
             patch('os.getuid', return_value=501), patch('os.geteuid', return_value=501), \
             patch('os.getpriority', return_value=-5), patch('subprocess.Popen', side_effect=spawn), \
             patch('time.monotonic', side_effect=clock), patch('time.sleep', side_effect=sleep):
            try: runpy.run_path(str(SCRIPT), run_name='__main__')
            except (SystemExit, OSError, KeyboardInterrupt): pass
        log = (root / 'section-observation.txt').read_text()
        if expected: assert f'stop_reason={expected}' in log, log
        assert process.returncode == (-9 if hung else -15)
        if hung: assert process.killed
        if expected == 'report_ready': assert 'report_sha256=' in log
        print(expected, 'OK')

background = b'  Running Object Detection\r\n  Running Background Blur\r\n'
case(background, 'report_ready', 'good')
case(background, 'invalid_report', 'bad_pid')
case(background, 'invalid_report', 'bad_time')
case(background, 'invalid_report', 'bad_offset')
case(background, 'invalid_report', 'bad_retired')
case(b'  Running Ray Tracer\r\n', 'invalid_order')
case(background + b'  Running Unknown Future\r\n', 'later_marker')
case(b'', 'global_cap', advance=100)
case(b'  Running Object Detection\r\n', 'object_cap', advance=100)
case(background, 'background_cap', advance=100)
case(b'', None, failure=OSError('read failed'))
case(b'', None, failure=KeyboardInterrupt())
case(b'', 'global_cap', advance=100, hung=True)

HDR = (b'  Running Object Detection\r\n  Running Background Blur\r\n'
       b'  Running Horizon Detection\r\n  Running Object Remover\r\n  Running HDR\r\n')

def slow_case(section, marker, expected, report_mode=None, advance=1, seal=b'', extra_env=None,
              extra_args=(), uid=501, priority=-5, change_runner=False):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        runner, com = root / 'runner', root / 'com1'
        runner.write_bytes(b'runner')
        com.write_bytes(b'')
        state = {'time': 0, 'steps': 0}
        process = Process()
        def terminate():
            if seal: com.write_bytes(com.read_bytes() + seal)
            process.returncode = -15
        process.terminate = terminate
        def sleep(_):
            retired_mode = 'OD_OBJECT_REMOVER_SLOW_RETIRED' in (extra_env or {})
            state['time'] += (1 if retired_mode else 65) if state['steps'] == 1 and report_mode else advance
            state['steps'] += 1
            if state['steps'] == 1: com.write_bytes(marker)
            if state['steps'] == 1 and change_runner: runner.write_bytes(b'changed runner')
            if state['steps'] == 2 and report_mode:
                target = b'HDR' if section == 'hdr' else b'Object Remover'
                offset = marker.index(b'Running ' + target) + len(b'Running ' + target + b'\r\n') - 1
                if report_mode == 'bad_offset': offset -= 1
                if report_mode == 'bad_marker':
                    offset = marker.index(b'Running Object Detection') + len(b'Running Object Detection\r\n') - 1
                pid = 999 if report_mode == 'bad_pid' else 123
                retired = -1 if report_mode == 'bad_retired' else 10
                start_retired, end_retired = (9, 8) if report_mode == 'bad_retired_order' else (20, 30)
                if report_mode == 'bad_retired_mismatch': start_retired = 21
                retired_mode = 'OD_OBJECT_REMOVER_SLOW_RETIRED' in (extra_env or {})
                start = 100_000_000 if retired_mode else 55_500_000_000
                end = (900_000_000 if retired_mode else 65_500_000_000)
                if report_mode == 'bad_time': end = 80_000_000_000
                if report_mode == 'bad_retired_interval': end = start
                header = 'background' if report_mode == 'bad_header' else section.replace('_', '-')
                report_header = f'{header}-slow-window-v1'
                if retired_mode and report_mode != 'bad_header':
                    report_header = 'object-remover-slow-retired-v1'
                (root / 'background-slow-window.txt').write_text(
                    f'{report_header}\nrun_id={root.name} pid={pid} marker_offset={offset} '
                    f'marker_retired={retired} start_retired={start_retired} end_retired={end_retired} start_ns={start} '
                    f'end_ns={end} duration_ns={end-start}\nturbo profile: test\n')
        def spawn(*args, **kwargs):
            assert kwargs['env']['OD_BACKGROUND_SLOW_SECTION'] == section
            assert kwargs['env']['OD_BACKGROUND_SLOW_WINDOW_OUT'] == str(root / 'background-slow-window.txt')
            expected_retired = (extra_env or {}).get('OD_OBJECT_REMOVER_SLOW_RETIRED')
            assert kwargs['env'].get('OD_OBJECT_REMOVER_SLOW_RETIRED') == expected_retired
            return process
        env = {'OD_SECTION_RUNNER': str(runner), 'OD_BACKGROUND_SLOW_SECTION': section}
        env.update(extra_env or {})
        with patch.dict(os.environ, env, clear=True), patch('sys.argv', [str(SCRIPT), '--com1-live', str(com), *extra_args]), \
             patch('os.getuid', return_value=uid), patch('os.geteuid', return_value=uid), \
             patch('os.getpriority', return_value=priority), patch('subprocess.Popen', side_effect=spawn), \
             patch('time.monotonic', side_effect=lambda: state['time']), patch('time.sleep', side_effect=sleep):
            try: runpy.run_path(str(SCRIPT), run_name='__main__')
            except SystemExit: pass
        log = root / 'section-observation.txt'
        if expected in ('mixed', 'refused'):
            assert not log.exists() and process.returncode is None
        else:
            assert f'stop_reason={expected}' in log.read_text(), log.read_text()
            assert process.returncode == -15
            assert ('report_sha256=' in log.read_text()) == (expected == 'report_ready')
            assert f'uid={uid} euid={uid}' in log.read_text()
            if expected == 'invalid_report':
                assert (root / 'background-slow-window.txt').is_file()


def hdr_case(marker, expected, report_mode=None, advance=1, seal=b'', extra_env=None, extra_args=(), uid=501):
    return slow_case('hdr', marker, expected, report_mode, advance, seal, extra_env, extra_args, uid)

hdr_case(HDR, 'report_ready', 'good')
for mode in ('bad_offset', 'bad_pid', 'bad_retired', 'bad_time', 'bad_header'):
    hdr_case(HDR, 'invalid_report', mode)
hdr_case(HDR, 'invalid_seal', 'good', seal=b'  Running Photo Filter\n')
hdr_case(HDR, 'invalid_seal', 'good', seal=b'  Multi-Core\r\n')
hdr_case(HDR, 'invalid_seal', 'good', seal=b'  Running Photo')
hdr_case(HDR + b'  Running Photo Filter\n', 'invalid_order')
hdr_case(HDR + b'  Multi-Core\r\n', 'invalid_order')
hdr_case(HDR.replace(b'  Running Object Remover\r\n', b''), 'invalid_order')
hdr_case(HDR.replace(b'  Running HDR\r\n', b'  Running HDR'), 'Object Remover_cap', advance=200)
hdr_case(HDR, 'HDR_cap', advance=100)
hdr_case(b'', 'global_cap', advance=1000)
hdr_case(b'  Running Object Detection\n', 'Object Detection_cap', advance=200)
hdr_case(HDR.split(b'  Running Horizon Detection')[0], 'Background Blur_cap', advance=1000)
hdr_case(HDR.split(b'  Running Object Remover')[0], 'Horizon Detection_cap', advance=1000)
hdr_case(HDR.split(b'  Running HDR')[0], 'Object Remover_cap', advance=1000)
hdr_case(HDR, 'mixed', extra_env={'OD_TURBO_PC_MAP_OUT': 'bad'})
hdr_case(HDR, 'mixed', extra_args=['--turbo-profile'])
hdr_case(HDR, 'report_ready', 'good', uid=502)

OBJECT_REMOVER = (b'  Running Object Detection\r\n  Running Background Blur\r\n'
                 b'  Running Horizon Detection\r\n  Running Object Remover\r\n')

def object_remover_case(marker, expected, report_mode=None, advance=1, seal=b'', extra_env=None, extra_args=(),
                        uid=501, priority=-5, change_runner=False):
    return slow_case('object_remover', marker, expected, report_mode, advance, seal,
                     extra_env, extra_args, uid, priority, change_runner)


object_remover_case(OBJECT_REMOVER, 'report_ready', 'good')
object_remover_case(OBJECT_REMOVER, 'report_ready', 'good',
                    extra_env={'OD_OBJECT_REMOVER_SLOW_RETIRED': '10:20:30'})
object_remover_case(OBJECT_REMOVER, 'invalid_report', 'bad_retired_mismatch',
                    extra_env={'OD_OBJECT_REMOVER_SLOW_RETIRED': '10:20:30'})
for mode in ('bad_offset', 'bad_marker', 'bad_pid', 'bad_retired', 'bad_retired_order', 'bad_time',
             'bad_retired_interval', 'bad_header'):
    object_remover_case(OBJECT_REMOVER, 'invalid_report', mode)
for retired in ('', '10:20', '10:20:30:40', '0:1:2', '2:1:3', '1:1:2', '1:2:2',
                '+1:2:3', '١:2:3', '18446744073709551616:18446744073709551617:18446744073709551618'):
    object_remover_case(OBJECT_REMOVER, 'refused', extra_env={'OD_OBJECT_REMOVER_SLOW_RETIRED': retired})
slow_case('hdr', HDR, 'refused', extra_env={'OD_OBJECT_REMOVER_SLOW_RETIRED': '10:20:30'})
object_remover_case(OBJECT_REMOVER, 'invalid_seal', 'good', seal=b'  Running HDR\r\n')
object_remover_case(OBJECT_REMOVER.replace(b'  Running Horizon Detection\r\n', b''), 'invalid_order')
object_remover_case(OBJECT_REMOVER + b'  Running HDR\r\n', 'invalid_order')
object_remover_case(OBJECT_REMOVER, 'Object Remover_cap', advance=200)
object_remover_case(OBJECT_REMOVER.split(b'  Running Object Remover')[0], 'Horizon Detection_cap', advance=100)
object_remover_case(OBJECT_REMOVER[:-2], 'Horizon Detection_cap', advance=100)
object_remover_case(b'  Running Object Detection\r\n', 'Object Detection_cap', advance=200)
object_remover_case(b'', 'global_cap', advance=1000)
object_remover_case(OBJECT_REMOVER, 'mixed', extra_env={'OD_TURBO_PC_MAP_OUT': 'bad'})
object_remover_case(OBJECT_REMOVER, 'mixed', extra_args=['--turbo-profile'])
object_remover_case(OBJECT_REMOVER, 'refused', uid=0)
object_remover_case(OBJECT_REMOVER, 'incorrect_priority', priority=0)
object_remover_case(OBJECT_REMOVER, 'runner_changed', change_runner=True)
object_remover_case(OBJECT_REMOVER, 'report_ready', 'good', uid=502)

with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    runner, com = root / 'runner', root / 'com1'
    runner.write_bytes(b'runner')
    (root / 'section-observation.txt').mkdir()
    with patch.dict(os.environ, {'OD_SECTION_RUNNER': str(runner), 'OD_BACKGROUND_SLOW_SECTION': 'hdr'}, clear=True), \
         patch('sys.argv', [str(SCRIPT), '--com1-live', str(com)]), \
         patch('os.getuid', return_value=501), patch('os.geteuid', return_value=501), \
         patch('subprocess.Popen') as spawn:
        try:
            runpy.run_path(str(SCRIPT), run_name='__main__')
        except IsADirectoryError:
            pass
        else:
            raise AssertionError('expected log open failure')
        spawn.assert_not_called()

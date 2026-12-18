import hashlib
import json
import os
import runpy
import subprocess
import tempfile
from pathlib import Path
from unittest.mock import patch
from com1_lf_interval import load_run

SCRIPT = Path('tools/bench/background_lf_runner.py').resolve()

class Process:
    pid = 123
    returncode = None
    hung = False
    exit_on_terminate = False
    def poll(self): return self.returncode
    def terminate(self):
        if self.exit_on_terminate: self.returncode = 5
        elif not self.hung: self.returncode = -15
    def kill(self): self.returncode = -9
    def wait(self, timeout=None):
        if self.returncode is None: raise subprocess.TimeoutExpired('runner', timeout)
        return self.returncode

def case(markers, expected, natural=False, failure=None, hung=False, advance=1, cap='180',
         section='background', final_markers=None, proof=None, exit_on_terminate=False, interval_check=False,
         mutate_runner=False, priority=-5, output_budget=None, native_elapsed=400):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        runner, com = root / 'runner', root / 'com1-live.txt'
        runner.write_bytes(b'runner')
        com.write_bytes(b'')
        (root / 'stdout.txt').write_text('{}')
        state = {'time': 0, 'steps': 0}
        process = Process()
        process.hung = hung
        process.exit_on_terminate = exit_on_terminate
        def clock(): return state['time']
        def sleep(_):
            if failure: raise failure
            state['time'] += advance
            state['steps'] += 1
            if state['steps'] == 1: com.write_bytes(markers)
            if natural and state['steps'] == 2:
                if final_markers is not None: com.write_bytes(final_markers)
                if mutate_runner: runner.write_bytes(b'changed')
                if interval_check:
                    data = com.read_bytes()
                    offsets = [i for i, byte in enumerate(data) if byte == 10]
                    trace = 'com1-lf-v1 dropped=0 clock_error=false\n'
                    trace += ''.join(f'lf {offset} {10 * (i + 1)} {100 * (i + 1)}\n' for i, offset in enumerate(offsets))
                    final_ns = 500 + native_elapsed if section == 'hdr' else 900
                    trace += f'end 1000 {final_ns} BudgetExhausted {len(data)}\n'
                    (root / 'com1-lf-trace.txt').write_text(trace)
                    budget = 1_538_253_543_377 if section == 'hdr' else 1_409_510_102_652
                    (root / 'stdout.txt').write_text(json.dumps({'budget': budget if output_budget is None else output_budget, 'retired': 1000,
                        'exit': 'budget_exhausted', 'exit_detail': 'BudgetExhausted', 'com1_bytes': len(data)}))
                    (root / 'summary.json').write_text(json.dumps({'budget': budget, 'retired': 1000,
                        'exit': 5, 'console_sha256': hashlib.sha256(data).hexdigest()}))
                else:
                    (root / 'com1-lf-trace.txt').write_text('trace')
                process.returncode = 5
        def spawn(*args, **kwargs):
            for key in ('OD_FETCH_CACHE_STATS', 'OD_FETCH_CACHE_SWEEP', 'OD_FETCH_CACHE_TAG',
                        'OD_BACKGROUND_SLOW_WINDOW_OUT', 'OD_BACKGROUND_SLOW_SECTION', 'OD_TURBO_PC_MAP_OUT', 'OD_TURBO_PC_DETAIL_RIP',
                        'OD_TURBO_PC_MAP_RUNNER_SHA256', 'OD_TURBO_PC_MAP_SOURCE_SHA256',
                        'OD_BACKGROUND_PC_SNAPSHOT_OUT', 'OD_BACKGROUND_PC_TRIGGER', 'OD_BACKGROUND_PC_DETAIL_TARGET',
                        'OD_BACKGROUND_PC_REQUEST_FD', 'OD_BACKGROUND_PC_WALL_OFFSET','OD_BACKGROUND_PC_SECTION'):
                assert key not in kwargs['env']
            assert kwargs['env']['OD_COM1_LF_TRACE_OUT'] == str(root / 'com1-lf-trace.txt')
            return process
        environment = dict(os.environ)
        environment.pop('OD_BACKGROUND_LF_CAP', None)
        environment.update({'OD_SECTION_RUNNER': str(runner), 'OD_BACKGROUND_LF_SECTION': section,
                                    'OD_FETCH_CACHE_STATS':'stale', 'OD_FETCH_CACHE_SWEEP':'stale', 'OD_FETCH_CACHE_TAG':'2m',
                                    'OD_BACKGROUND_SLOW_WINDOW_OUT':'stale', 'OD_BACKGROUND_SLOW_SECTION':'hdr', 'OD_TURBO_PC_MAP_OUT':'stale', 'OD_TURBO_PC_DETAIL_RIP':'stale',
                                    'OD_TURBO_PC_MAP_RUNNER_SHA256':'stale', 'OD_TURBO_PC_MAP_SOURCE_SHA256':'stale',
                                    'OD_BACKGROUND_PC_SNAPSHOT_OUT':'stale', 'OD_BACKGROUND_PC_TRIGGER':'retired', 'OD_BACKGROUND_PC_WALL_OFFSET':'180','OD_BACKGROUND_PC_SECTION':'horizon',
                                    'OD_BACKGROUND_PC_DETAIL_TARGET':'0x4000', 'OD_BACKGROUND_PC_REQUEST_FD':'42'})
        if section == 'background': environment['OD_BACKGROUND_LF_CAP'] = cap
        with patch.dict(os.environ, environment, clear=True), \
             patch('sys.argv', [str(SCRIPT), '--com1-live', str(com)] + (['--budget','1538253543377'] if section=='hdr' else [])), \
             patch('os.getuid', return_value=501), patch('os.geteuid', return_value=501), \
             patch('os.getpriority', return_value=priority), patch('subprocess.Popen', side_effect=spawn), \
             patch('time.monotonic', side_effect=clock), patch('time.sleep', side_effect=sleep):
            try: runpy.run_path(str(SCRIPT), run_name='__main__')
            except (SystemExit, OSError, KeyboardInterrupt): pass
        log = (root / 'section-observation.txt').read_text()
        if expected: assert f'cap_or_next={expected}' in log, log
        assert f'background_cap={3600 if section != "background" else cap}' in log
        if expected == 'background_cap' and cap == '600': assert state['time'] == 700
        assert process.returncode == (5 if natural or exit_on_terminate else -9 if hung else -15)
        assert (root / 'runner-proof.json').exists() == (natural if proof is None else proof)
        if interval_check and proof is not False:
            budget = 1_538_253_543_377 if section == 'hdr' else 1_409_510_102_652
            marker = '  Running HDR' if section == 'hdr' else '  Running Object Remover'
            result, _ = load_run(root, hashlib.sha256(b'runner').hexdigest(), budget, 1000, marker, False)
            assert result['marker_retired'] == (50 if section == 'hdr' else 40) and result['final_retired'] == 1000
            try:
                load_run(root, hashlib.sha256(b'runner').hexdigest(), budget, 1001, marker, False)
            except ValueError: pass
            else: raise AssertionError('mismatched observed retired accepted')
        print(expected or 'cleanup/natural', 'OK')

bg = b'  Running Object Detection\r\n  Running Background Blur\r\n'
case(bg, None, natural=True)
case(b'', 'global_cap', advance=100)
case(b'  Running Object Detection\r\n', 'object_cap', advance=100)
case(bg, 'background_cap', advance=100)
case(bg, 'background_cap', advance=100, cap='600')
case(b'  Running Ray Tracer\r\n', 'invalid_order')
case(bg + b'  Running Future\r\n', 'later_marker')
case(b'', None, failure=OSError('read failed'))
case(b'', None, failure=KeyboardInterrupt())
case(b'', 'global_cap', advance=100, hung=True)
horizon = bg + b'  Running Horizon Detection\r\n'
case(horizon, None, natural=True, section='horizon')
case(bg, None, natural=True, section='horizon', final_markers=horizon)
case(bg, 'invalid_final_order', natural=True, section='horizon', proof=False)
case(horizon, 'invalid_final_order', natural=True, section='horizon',
     final_markers=horizon + b'  Running Object Remover\r\n', proof=False)
case(horizon, 'invalid_final_order', natural=True, section='horizon',
     final_markers=horizon + b'  Running Obj', proof=False)
for partial in (b'  Ru', b'  Running', b'ordinary partial line'):
    case(horizon, 'invalid_final_order', natural=True, section='horizon',
         final_markers=horizon + partial, proof=False)
case(bg + b'  Running Horizon Detection', 'background_cap', section='horizon', advance=100)
case(horizon, 'horizon_cap', section='horizon', advance=100)
case(bg, 'background_cap', section='horizon', advance=100)
case(b'', 'global_cap', section='horizon', advance=100)
case(b'  Running Object Detection\r\n  Running Horizon Detection\r\n', 'invalid_order', section='horizon')
case(bg + b'  Running Background Blur\r\n', 'invalid_order', section='horizon')
case(horizon + b'  Running Object Remover\r\n', 'later_marker', section='horizon')
case(horizon + b'  Running Object Remover\r\n', 'later_marker', section='horizon', exit_on_terminate=True)
case(b'', None, failure=OSError('read failed'), section='horizon')
case(b'', 'global_cap', advance=100, hung=True, section='horizon')
remover = horizon + b'  Running Object Remover\r\n'
case(remover, None, natural=True, section='object_remover', interval_check=True)
case(horizon, None, natural=True, section='object_remover', final_markers=remover)
case(horizon, 'invalid_final_order', natural=True, section='object_remover', proof=False)
for final in (remover + b'  Running HDR\r\n', remover + b'  Running Object Remover\n',
              remover + b'  Running HD', remover + b'partial'):
    case(remover, 'invalid_final_order', natural=True, section='object_remover', final_markers=final, proof=False)
case(bg + b'  Running Object Remover\n', 'invalid_order', section='object_remover')
case(horizon + b'  Running Horizon Detection\n', 'invalid_order', section='object_remover')
case(remover + b'  Running HDR\n', 'later_marker', section='object_remover')
case(remover + b'  Running HDR\n', 'later_marker', section='object_remover', exit_on_terminate=True)
case(remover, 'remover_cap', section='object_remover', advance=100)
case(horizon, 'horizon_cap', section='object_remover', advance=100)
case(bg, 'background_cap', section='object_remover', advance=100)
case(b'  Running Object Detection\n', 'object_cap', section='object_remover', advance=100)
case(b'', 'global_cap', section='object_remover', advance=100)
case(remover, None, natural=True, section='object_remover', mutate_runner=True, proof=False)
case(b'', None, section='object_remover', priority=0, proof=False)
hdr = remover + b'  Running HDR\r\n'
case(hdr, None, natural=True, section='hdr', interval_check=True)
case(hdr, None, natural=True, section='hdr', interval_check=True, native_elapsed=179_999_999_999)
case(hdr, 'invalid_proof', natural=True, section='hdr', interval_check=True, native_elapsed=180_000_000_000, proof=False)
case(hdr, 'invalid_proof', natural=True, section='hdr', interval_check=True, output_budget=1, proof=False)
case(hdr, 'invalid_proof', natural=True, section='hdr', interval_check=True, output_budget=True, proof=False)
case(hdr, 'invalid_proof', natural=True, section='hdr', proof=False)
case(remover, 'invalid_final_order', natural=True, section='hdr', final_markers=hdr, proof=False)
for final in (hdr + b'  Running Photo Filter\n', hdr + b'  Multi-Core\r\n', hdr + b'partial'):
    case(hdr, 'invalid_final_order', natural=True, section='hdr', final_markers=final, proof=False)
case(hdr + b'  Multi-Core\r\n', 'later_marker', section='hdr')
case(hdr + b'  Running Photo Filter\n', 'later_marker', section='hdr')
case(bg + b'  Running Object Remover\n', 'invalid_order', section='hdr')
case(hdr, 'hdr_cap', section='hdr', advance=100)
case(remover, 'remover_cap', section='hdr', advance=100)
case(horizon, 'horizon_cap', section='hdr', advance=100)
case(bg, 'background_cap', section='hdr', advance=100)
case(b'  Running Object Detection\n', 'object_cap', section='hdr', advance=100)
case(b'', 'global_cap', section='hdr', advance=1000)
case(hdr, None, natural=True, section='hdr', mutate_runner=True, proof=False)
case(b'', None, section='hdr', priority=0, proof=False)
for budget_args in ([], ['--budget','0'], ['--budget','-1'], ['--budget','nan'], ['--budget'],
                    ['--budget','1','--budget','2'], ['--budget=1','--budget','1']):
    with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION':'hdr'}, clear=True), \
         patch('sys.argv',[str(SCRIPT),*budget_args]), patch('subprocess.Popen') as spawn:
        try: runpy.run_path(str(SCRIPT),run_name='__main__')
        except SystemExit: pass
        else: raise AssertionError('invalid HDR budget accepted')
        spawn.assert_not_called()
for flag in ('--turbo-profile', '--turbo-stats', '--op-histogram-out=x', '--sample-rip=x', '--mark-rip=x'):
    with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION':'object_remover'}, clear=True), \
         patch('sys.argv', [str(SCRIPT), flag]), patch('subprocess.Popen') as spawn:
        try: runpy.run_path(str(SCRIPT), run_name='__main__')
        except SystemExit: pass
        else: raise AssertionError('profiling argument accepted')
        assert not spawn.called
print('profiling flag rejected before spawn OK')
with patch.dict(os.environ, {'OD_BACKGROUND_LF_CAP':'601'}), patch('sys.argv', [str(SCRIPT)]), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT), run_name='__main__')
    except SystemExit: pass
    assert not spawn.called
print('invalid cap rejected before spawn OK')
with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION':'horizon', 'OD_BACKGROUND_LF_CAP':'180'}), patch('sys.argv', [str(SCRIPT)]), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT), run_name='__main__')
    except SystemExit: pass
    assert not spawn.called
print('horizon cap override rejected before spawn OK')
with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION':'object_remover', 'OD_BACKGROUND_LF_CAP':'180'}), patch('sys.argv', [str(SCRIPT)]), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT), run_name='__main__')
    except SystemExit: pass
    assert not spawn.called
print('object remover cap override rejected before spawn OK')
for flag in ('--turbo-profile', '--turbo-stats', '--op-histogram-out=x', '--sample-rip=x',
             '--mark-rip=x', '--block-stats', '--trace-call=x', '--trace-system-table=x', '--parallel', '--no-turbo'):
    with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION': 'hdr'}, clear=True), \
         patch('sys.argv', [str(SCRIPT), '--budget', '42', flag]), patch('subprocess.Popen') as spawn:
        try: runpy.run_path(str(SCRIPT), run_name='__main__')
        except SystemExit as error: assert str(error) == f'profiling argument forbidden in timing run: {flag}'
        else: raise AssertionError('HDR diagnostic argument accepted')
        spawn.assert_not_called()
with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION': 'hdr', 'OD_BACKGROUND_LF_CAP': '180'}, clear=True), \
     patch('sys.argv', [str(SCRIPT), '--budget', '42']), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT), run_name='__main__')
    except SystemExit as error: assert str(error) == 'Background LF cap override is incompatible with this section'
    else: raise AssertionError('HDR cap override accepted')
    spawn.assert_not_called()
for existing in ('com1-live.txt', 'com1-lf-trace.txt', 'runner-proof.json'):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'runner').write_bytes(b'runner')
        (root / existing).write_text('stale')
        with patch.dict(os.environ, {'OD_BACKGROUND_LF_SECTION': 'hdr', 'OD_SECTION_RUNNER': str(root / 'runner')}, clear=True), \
             patch('sys.argv', [str(SCRIPT), '--budget', '42', '--com1-live', str(root / 'com1-live.txt')]), \
             patch('os.getuid', return_value=501), patch('os.geteuid', return_value=501), \
             patch('subprocess.Popen') as spawn:
            try: runpy.run_path(str(SCRIPT), run_name='__main__')
            except SystemExit as error: assert str(error) == 'new COM1, trace and proof paths required'
            else: raise AssertionError('HDR stale artifact accepted')
            spawn.assert_not_called()

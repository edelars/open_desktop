import hashlib, os, runpy, tempfile
from pathlib import Path
from unittest.mock import patch

script = Path('docs/reports/data/geekbench-background-monitor.py').resolve()
class Proc:
    def __init__(self, sample=False): self.pid=123; self.returncode=None; self.sample=sample
    def poll(self): return self.returncode
    def terminate(self): self.returncode=-15
    def kill(self): self.returncode=-9
    def wait(self, timeout=None):
        if self.returncode is None: self.returncode=0
        return self.returncode

def case(lines, increment, expected, race=False, complete=False):
    with tempfile.TemporaryDirectory() as d:
        p=Path(d); runner=p/'runner'; runner.write_bytes(b'runner'); com=p/'com'; com.write_text('')
        state={'t':0, 'n':0, 'samples':[]}
        def clock(): return state['t']
        def sleep(_):
            state['t']+=increment; state['n']+=1
            if state['n'] in lines: com.write_text(lines[state['n']])
        def spawn(cmd, **kw):
            sample=cmd[0]=='/usr/bin/sample'; obj=Proc(sample)
            if sample:
                state['samples'].append(obj)
                if race or complete:
                    Path(cmd[-1]).write_bytes(b'valid sample')
                    def completed_at_boundary():
                        if race:
                            com.write_text('  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n')
                        obj.returncode=0
                        return 0
                    obj.poll=completed_at_boundary
            return obj
        with patch.dict(os.environ, {'OD_SECTION_RUNNER':str(runner)}), patch('sys.argv',[str(script),'--com1-live',str(com)]), patch('os.getuid',return_value=501), patch('os.geteuid',return_value=501), patch('os.getpriority',return_value=-5), patch('subprocess.Popen',side_effect=spawn), patch('time.monotonic',side_effect=clock), patch('time.sleep',side_effect=sleep):
            try: runpy.run_path(str(script), run_name='__main__')
            except SystemExit: pass
        log=(p/'section-observation.txt').read_text(); assert f'stop_reason={expected}' in log, log
        if state['samples']:
            assert all(s.returncode is not None for s in state['samples'])
            if complete:
                assert f'sample_1_exit=0' in log, log
                assert hashlib.sha256(b'valid sample').hexdigest() in log, log
                assert 'unusable=boundary_or_runner_exit' not in log, log
            else:
                assert 'unusable=boundary_or_runner_exit' in log, log
        print(expected, 'OK')
case({}, 100, 'global_cap')
case({1:'  Running Object Detection\n'},100,'object_cap')
case({1:'  Running Horizon Detection\n'},1,'invalid_marker_order')
case({1:'  Running Object Detection\n  Running Background Blur\n',3:'  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n'},1,'horizon')
case({1:'  Running Object Detection\n  Running Background Blur\n'},100,'background_cap')
case({1:'  Running Background Blur\n  Running Object Detection\n'},1,'invalid_marker_order')
case({1:'  Running Object Detection\n  Running Background Blur\n  Running Horizon Det'},100,'background_cap')
case({1:'  Running Object Detection\n  Running Background Blur\n'},1,'horizon',race=True)
case({1:'  Running Object Detection\n  Running Background Blur\n',4:'  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n'},1,'horizon',complete=True)
for name in ('Ray Tracer', 'Structure from Motion', 'Unknown Future'):
    case({1:f'  Running {name}\n'}, 1, 'invalid_marker_order')

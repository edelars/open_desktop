import datetime
import contextlib
import io
import json
import os
import runpy
import subprocess
import tempfile
from pathlib import Path
from unittest.mock import patch
from background_phase_analyze import analyze

SCRIPT = Path('tools/bench/background_phase_runner.py').resolve()
BG = b'  Running Object Detection\r\n  Running Background Blur\r\n'
NEXT = BG + b'  Running Horizon Detection\r\n'

class Process:
    pid = 123
    def __init__(self, state, sample=False, hung=False, fail=False):
        self.state=state; self.sample=sample; self.hung=hung; self.fail=fail; self.returncode=None; self.start=state['time']
    def poll(self):
        if self.sample and self.returncode is None and not self.hung and self.state['time'] >= self.start + 4:
            self.returncode=1 if self.fail else 0
        return self.returncode
    def terminate(self):
        if not self.hung: self.returncode=-15
    def kill(self): self.returncode=-9
    def wait(self, timeout=None):
        if self.poll() is None: raise subprocess.TimeoutExpired('child', timeout)
        return self.returncode

def case(kind):
    with tempfile.TemporaryDirectory() as temp:
        root=Path(temp); runner=root/'runner'; runner.write_bytes(b'runner'); com=root/'com1-live.txt'; com.write_bytes(b'')
        state={'time':0, 'samples':[], 'runner':None}; process=Process(state, hung=kind=='hung'); state['runner']=process
        def clock(): return state['time']
        def ns(): return state['time']*1_000_000_000
        def wall(): return 1_000_000_000_000+ns()
        def stamp(seconds): return datetime.datetime.fromtimestamp(seconds,datetime.timezone.utc).strftime('%Y-%m-%d %H:%M:%S.%f %z')
        def spawn(cmd, **kwargs):
            if cmd[0] != '/usr/bin/sample':
                for key in ('OD_BACKGROUND_PC_TRIGGER','OD_TURBO_PC_MAP_OUT','OD_COM1_LF_TRACE_OUT','OD_BACKGROUND_PC_WALL_OFFSET','OD_BACKGROUND_PC_SECTION'):
                    assert key not in kwargs['env']
                return process
            child=Process(state, sample=True, hung=kind=='cap_during' or (kind=='hung_sample' and not state['samples']), fail=kind=='failed_sample' and not state['samples'])
            state['samples'].append(child)
            text=(f'Process: runner [123]\nLaunch Time: {stamp(1000)}\nDate/Time: {stamp(1000+state["time"])}\n'
                  'Call graph:\n    3 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n'
                  '    + 2 ???  (in <unknown binary>)  [0x1010]\n    + 1 named  (in runner)  [0x5000]\n'
                  '    3 Thread_2\n      3 other\nSort by top of stack, same collapsed (when >= 5):\n')
            Path(cmd[-1]).write_text(text)
            return child
        def sleep(_):
            if kind=='exception': raise OSError('injected')
            state['time'] += 101 if kind=='missed' else 1
            if state['time'] >= 1 and not com.read_bytes() and kind!='global_cap':
                com.write_bytes(b'  Running Object Detection\r\n' if kind=='object_cap' else BG)
            if kind=='later' and state['samples'] and state['time'] >= 62: com.write_bytes(NEXT)
            if kind=='partial' and state['samples'] and state['time']==62: com.write_bytes(BG+b'  Running Horizon Detection')
            if kind=='partial' and state['time']==63:
                assert process.returncode is None
                com.write_bytes(NEXT)
            if kind=='early' and state['time'] >= 10: com.write_bytes(NEXT)
            if kind=='repeat' and state['time'] >= 2: com.write_bytes(BG + b'  Running Background Blur\r\n')
            if kind=='cap_during' and state['samples']: state['time']=602
            if kind=='exit_during' and state['samples']: process.returncode=0
            if kind=='mutate' and state['time']==70: (root/'background-phase-60s.txt').write_text('changed')
        environment={'OD_SECTION_RUNNER':str(runner), 'OD_BACKGROUND_PC_TRIGGER':'retired', 'OD_TURBO_PC_MAP_OUT':'stale', 'OD_COM1_LF_TRACE_OUT':'stale', 'OD_BACKGROUND_PC_WALL_OFFSET':'180','OD_BACKGROUND_PC_SECTION':'horizon'}
        with patch.dict(os.environ,environment), patch('sys.argv',[str(SCRIPT),'--com1-live',str(com)]), \
             patch('os.getuid',return_value=501), patch('os.geteuid',return_value=501), \
             patch('os.getpriority',return_value=-5), patch('subprocess.Popen',side_effect=spawn), \
             patch('time.monotonic',side_effect=clock), patch('time.monotonic_ns',side_effect=ns), \
             patch('time.time_ns',side_effect=wall), patch('time.sleep',side_effect=sleep):
            try: runpy.run_path(str(SCRIPT),run_name='__main__')
            except (SystemExit, OSError): pass
        events=[json.loads(x) for x in (root/'background-phase-events.jsonl').read_text().splitlines()]
        samples=[e for e in events if e['event']=='sample']; stop=[e for e in events if e['event']=='stop'][0]
        assert len(samples)==5, (kind,samples)
        assert process.returncode is not None
        if kind=='normal':
            assert stop['reason']=='background_cap'
            assert [e['offset_s'] for e in samples]==[60,180,300,450,550]
            assert all(e['usable'] and e['main_total']==3 and e['anonymous']==2 for e in samples)
            assert all(e['before']['last_running']==e['after']['last_running']=='Background Blur' for e in samples)
            assert (root/'background-phase-seal.json').exists()
            assert all(b.start >= a.start + 4 for a,b in zip(state['samples'],state['samples'][1:]))
            with contextlib.redirect_stdout(io.StringIO()) as output: analyze(root)
            assert output.getvalue().count('main_total=3') == 5
        if kind in ('later','partial','cap_during','exit_during'):
            assert samples[0]['error']=='interrupted' and not samples[0]['usable']
        if kind=='cap_during': assert state['samples'][0].returncode == -9
        if kind=='failed_sample': assert samples[0]['error']=='boundary, duration or exit' and not samples[0]['usable']
        if kind=='hung_sample':
            assert samples[0]['error']=='timeout' and state['samples'][0].returncode == -9
            assert all(e['usable'] for e in samples[1:])
        if kind=='repeat': assert stop['reason']=='later_marker' and not state['samples']
        if kind=='missed': assert all(not e['usable'] and e['error'] in ('missed_or_overlap','not_reached') for e in samples)
        if kind=='hung': assert process.returncode==-9
        if kind in ('global_cap','object_cap'): assert stop['reason']==kind
        if kind=='mutate': assert not (root/'background-phase-seal.json').exists()
        print(kind, 'OK')

for kind in ('normal','later','partial','early','cap_during','exit_during','failed_sample','hung_sample','repeat','missed','hung','mutate','exception','global_cap','object_cap'):
    case(kind)
with patch('sys.argv',[str(SCRIPT),'--turbo-profile']), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT),run_name='__main__')
    except SystemExit: pass
    assert not spawn.called
print('profile rejection OK')

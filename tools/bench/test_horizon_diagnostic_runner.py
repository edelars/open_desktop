import datetime
import hashlib
import importlib.util
import json
import os
import runpy
import subprocess
import tempfile
import turbo_pc_map
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path('tools/bench/horizon_diagnostic_runner.py').resolve()
OBJ = b'  Running Object Detection\r\n'
BG = OBJ + b'  Running Background Blur\r\n'
HOR = BG + b'  Running Horizon Detection\r\n'
NEXT = HOR + b'  Running Object Remover\r\n'
HDR = NEXT + b'  Running HDR\r\n'

class Process:
    pid = 123
    def __init__(self, state, sample=False, hung=False, fail=False):
        self.state=state; self.sample=sample; self.hung=hung; self.fail=fail; self.returncode=None; self.start=state['time']; self.end=None
    def poll(self):
        if self.sample and self.returncode is None and not self.hung and self.state['time'] >= self.start + 4:
            self.returncode=1 if self.fail else 0
            self.end=self.state['time']
        return self.returncode
    def terminate(self):
        if not self.hung: self.returncode=-15; self.end=self.state['time']
    def kill(self): self.returncode=-9; self.end=self.state['time']
    def wait(self, timeout=None):
        if self.poll() is None: raise subprocess.TimeoutExpired('child',timeout)
        return self.returncode

def case(kind):
    with tempfile.TemporaryDirectory() as temp:
        remover_mode = kind.startswith('remover_')
        root=Path(temp); runner=root/'runner'; runner.write_bytes(b'runner'); com=root/'com1-live.txt'; com.write_bytes(b'')
        state={'time':0,'samples':[]}; process=Process(state,hung=kind=='hung_runner')
        def clock(): return state['time']
        def ns(): return int(state['time']*1_000_000_000)
        def wall(): return 1_000_000_000_000+ns()
        def stamp(seconds): return datetime.datetime.fromtimestamp(seconds,datetime.timezone.utc).strftime('%Y-%m-%d %H:%M:%S.%f %z')
        def spawn(cmd,**kwargs):
            if cmd[0]!='/usr/bin/sample':
                for key in ('OD_BACKGROUND_PC_TRIGGER','OD_TURBO_PC_MAP_OUT','OD_COM1_LF_TRACE_OUT','OD_BACKGROUND_PC_WALL_OFFSET','OD_BACKGROUND_PC_SECTION'):
                    assert key not in kwargs['env']
                return process
            child=Process(state,sample=True,hung=kind in ('cap_during','horizon_cap_during','global_cap_during') or (kind=='hung_sample' and not state['samples']),fail=kind=='failed_sample' and not state['samples'])
            state['samples'].append(child)
            sample=(f'Process: runner [123]\nLaunch Time: {stamp(1000)}\nDate/Time: {stamp(1000+state["time"])}\n'
                    'Call graph:\n    3 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n'
                    '    + 2 ???  (in <unknown binary>)  [0x1010]\n    + 1 named  (in runner)  [0x5000]\n'
                    '    3 Thread_2\n      3 other\nSort by top of stack, same collapsed (when >= 5):\n')
            Path(cmd[-1]).write_text(sample)
            if kind in ('race','remover_race') and len(state['samples'])==1:
                original=child.poll
                def poll():
                    result=original()
                    if result==0: com.write_bytes(NEXT if remover_mode else HOR)
                    return result
                child.poll=poll
            if kind=='remover_mutate_prefix' and len(state['samples'])==1:
                original=child.poll
                def poll():
                    result=original()
                    if result==0: com.write_bytes(b'noise\n'+HOR)
                    return result
                child.poll=poll
            return child
        def sleep(_):
            if kind=='exception': raise OSError('injected')
            state['time']+=101 if kind=='missed' else 1
            now=state['time']
            if now>=1 and not com.read_bytes() and kind!='global_cap':
                com.write_bytes(OBJ if kind in ('object_cap','remover_object_cap') else
                                BG if kind=='remover_background_cap' else HOR if kind=='horizon_cap_during' or remover_mode else BG)
            if kind in ('transition','partial') and state['samples'] and now==1253:
                com.write_bytes(HOR if kind=='transition' else BG+b'  Running Horizon Detection')
            if kind=='partial' and now==1254:
                assert process.returncode is None; com.write_bytes(HOR)
            if kind in ('transition','partial','race') and now>=1322: com.write_bytes(NEXT)
            if kind=='early' and now>=10: com.write_bytes(HOR)
            if kind=='repeat' and now>=2: com.write_bytes(BG+b'  Running Background Blur\r\n')
            if kind=='invalid' and now>=2: com.write_bytes(BG+b'  Running Unknown Future\r\n')
            if kind=='early_horizon' and now>=2: com.write_bytes(b'  Running Horizon Detection\r\n')
            if kind=='cap_during' and state['samples']: state['time']=3602
            if kind=='horizon_cap_during' and state['samples']: state['time']=182
            if kind=='global_cap_during' and state['samples']: state['time']=5401
            if kind=='exit_during' and state['samples']: process.returncode=0
            if kind=='mutate' and now==1260: (root/'horizon-phase-background-1250s.txt').write_text('changed')
            if kind=='remover_normal' and now==4000: com.write_bytes(NEXT)
            if kind=='remover_normal' and now==4070: com.write_bytes(HDR)
            if kind=='remover_transition' and now==453: com.write_bytes(NEXT)
            if kind in ('remover_transition','remover_race','remover_before_start') and now==525: com.write_bytes(HDR)
            if kind=='remover_mutate_prefix' and now==500: com.write_bytes(HDR)
            if kind=='remover_partial' and now==453: com.write_bytes(HOR+b'  Running Object Remover')
            if kind=='remover_partial' and now==454: com.write_bytes(NEXT)
            if kind=='remover_partial' and now==525: com.write_bytes(HDR)
            if kind=='remover_invalid' and now==2: com.write_bytes(HOR+b'  Running Unknown\r\n')
            if kind=='remover_repeat' and now==2: com.write_bytes(HOR+b'  Running Horizon Detection\r\n')
            if kind=='remover_limit' and now==2: com.write_bytes(NEXT)
            if kind=='remover_horizon_cap': state['time']+=99
            if kind=='remover_global_cap': state['time']+=99; com.write_bytes(b'')
            if kind in ('remover_object_cap','remover_background_cap'): state['time']+=99
        environment={'OD_SECTION_RUNNER':str(runner),'OD_BACKGROUND_PC_TRIGGER':'retired','OD_TURBO_PC_MAP_OUT':'stale','OD_COM1_LF_TRACE_OUT':'stale','OD_BACKGROUND_PC_WALL_OFFSET':'450','OD_BACKGROUND_PC_SECTION':'horizon'}
        if remover_mode: environment['OD_HORIZON_DIAGNOSTIC_MODE']='object_remover'
        original_read = Path.read_bytes
        def read_bytes(path):
            if kind == 'remover_before_start' and path == com and state['time'] == 451:
                state['reads_451'] = state.get('reads_451', 0) + 1
                if state['reads_451'] == 3: com.write_bytes(NEXT)
            if kind == 'boundary_error' and path == com and state['samples'] and state['samples'][0].returncode == 0:
                raise OSError('after completed sample')
            return original_read(path)
        error = None
        with patch.dict(os.environ,environment), patch('sys.argv',[str(SCRIPT),'--com1-live',str(com)]), \
             patch('os.getuid',return_value=501), patch('os.geteuid',return_value=501), \
             patch('os.getpriority',return_value=-5), patch('subprocess.Popen',side_effect=spawn), \
             patch('time.monotonic',side_effect=clock), patch('time.monotonic_ns',side_effect=ns), \
             patch('time.time_ns',side_effect=wall), patch('time.sleep',side_effect=sleep), \
             patch.object(Path,'read_bytes',read_bytes):
            try: runpy.run_path(str(SCRIPT),run_name='__main__')
            except (SystemExit,OSError) as exc: error = exc
        events_path=root/'horizon-phase-events.jsonl'; events=[json.loads(x) for x in events_path.read_text().splitlines()]
        samples=[e for e in events if e['event']=='sample']; stop=next(e for e in events if e['event']=='stop')
        assert len(samples)==(5 if kind=='boundary_error' else 6), (kind,samples)
        assert process.returncode is not None
        if kind=='boundary_error':
            assert isinstance(error,OSError) and str(error)=='after completed sample'
            assert state['samples'][0].returncode == 0 and process.returncode == -15
        if kind=='normal':
            assert stop['reason']=='background_cap'
            good=[e for e in samples if e['stage']=='background']
            assert [e['offset_s'] for e in good]==[1250,1650,2450,3250]
            assert all(e['usable'] and e['main_total']==3 and e['anonymous']==2 for e in good)
            assert all(e['before']['last_running']==e['after']['last_running']=='Background Blur' for e in good)
            seal=json.loads((root/'horizon-phase-seal.json').read_text())
            assert seal['events_sha256']==hashlib.sha256(events_path.read_bytes()).hexdigest()
            assert all(a.end is not None and b.start>=a.end for a,b in zip(state['samples'],state['samples'][1:]))
        if kind in ('transition','partial'):
            bg=next(e for e in samples if e['stage']=='background' and e['offset_s']==1250)
            assert bg['error']=='stage_changed' and not bg['usable']
            assert all(e['usable'] for e in samples if e['stage']=='horizon')
            assert stop['reason']=='next_section'
        if kind=='race':
            bg=next(e for e in samples if e['stage']=='background' and e['offset_s']==1250)
            assert not bg['usable'] and bg['error']=='boundary, duration or exit'
        if kind in ('cap_during','exit_during'):
            assert next(e for e in samples if e['stage']=='background' and e['offset_s']==1250)['error']=='interrupted'
        if kind=='horizon_cap_during':
            assert stop['reason']=='horizon_cap' and next(e for e in samples if e['stage']=='horizon' and e['offset_s']==1)['error']=='interrupted'
        if kind=='global_cap_during':
            assert stop['reason']=='global_cap' and next(e for e in samples if e['stage']=='background' and e['offset_s']==1250)['error']=='interrupted'
        if kind=='cap_during': assert state['samples'][0].returncode==-9
        if kind=='failed_sample': assert next(e for e in samples if e['stage']=='background' and e['offset_s']==1250)['usable'] is False
        if kind=='hung_sample':
            bg=[e for e in samples if e['stage']=='background']
            assert bg[0]['error']=='timeout' and state['samples'][0].returncode==-9
            assert all(e['usable'] for e in bg[1:])
        if kind in ('repeat','invalid','early_horizon'): assert stop['reason']=='invalid_order' and not state['samples']
        if kind=='missed': assert all(not e['usable'] and e['error'] in ('missed_or_overlap','not_reached') for e in samples)
        if kind=='hung_runner': assert process.returncode==-9
        if kind in ('global_cap','object_cap'): assert stop['reason']==kind
        if kind=='early': assert stop['reason']=='horizon_cap'
        if kind=='mutate': assert not (root/'horizon-phase-seal.json').exists()
        if remover_mode:
            launch=next(e for e in events if e['event']=='launch')
            assert launch['diagnostic_mode']=='object_remover'
            assert {(e['stage'],e['offset_s']) for e in samples} == {('horizon',s) for s in (450,1250,2450,3650)} | {('remover',s) for s in (1,60)}
            assert all(a.end is not None and b.start>=a.end for a,b in zip(state['samples'],state['samples'][1:]))
            if kind=='remover_normal':
                assert stop['reason']=='next_section'
                assert all(e['usable'] for e in samples)
                transcript=com.read_bytes()
                seal=json.loads((root/'horizon-phase-seal.json').read_text())
                assert seal['com1_sha256']==hashlib.sha256(transcript).hexdigest()
                assert seal['events_sha256']==hashlib.sha256(events_path.read_bytes()).hexdigest()
                for e in samples:
                    expected='Horizon Detection' if e['stage']=='horizon' else 'Object Remover'
                    assert e['before']['last_running']==e['after']['last_running']==expected
                    for edge in ('before','after'):
                        bound=e[edge]; prefix=transcript[:bound['complete_bytes']]
                        assert prefix.endswith(b'\n') and hashlib.sha256(prefix).hexdigest()==bound['complete_sha256']
                    assert seal['usable_samples'][e['file']]==hashlib.sha256(Path(e['file']).read_bytes()).hexdigest()
                assert [e['stage'] for e in events if e['event']=='marker']==['object','background','horizon','remover']
            if kind in ('remover_transition','remover_partial','remover_race'):
                first=next(e for e in samples if e['stage']=='horizon' and e['offset_s']==450)
                assert not first['usable'] and first['error'] in ('stage_changed','boundary, duration or exit')
                assert all(e['usable'] for e in samples if e['stage']=='remover')
                assert stop['reason']=='next_section'
            if kind=='remover_before_start':
                first=next(e for e in samples if e['stage']=='horizon' and e['offset_s']==450)
                assert not first['usable'] and first['error']=='boundary_before_start'
                assert all(e['usable'] for e in samples if e['stage']=='remover')
                assert stop['reason']=='next_section'
            if kind=='remover_mutate_prefix':
                first=next(e for e in samples if e['stage']=='horizon' and e['offset_s']==450)
                assert not first['usable'] and first['error']=='transcript changed during sample'
            if kind in ('remover_invalid','remover_repeat'): assert stop['reason']=='invalid_order'
            if kind=='remover_limit': assert stop['reason']=='remover_cap'
            if kind=='remover_horizon_cap': assert stop['reason']=='horizon_cap'
            if kind=='remover_global_cap': assert stop['reason']=='global_cap'
            if kind=='remover_object_cap': assert stop['reason']=='object_cap'
            if kind=='remover_background_cap': assert stop['reason']=='background_cap'
        print(kind,'OK')

for kind in ('normal','transition','partial','race','early','cap_during','horizon_cap_during','global_cap_during','exit_during','failed_sample','hung_sample','repeat','invalid','early_horizon','missed','hung_runner','mutate','exception','boundary_error','global_cap','object_cap'):
    case(kind)
for kind in ('remover_normal','remover_transition','remover_partial','remover_race','remover_invalid',
             'remover_repeat','remover_limit','remover_horizon_cap','remover_global_cap',
             'remover_before_start','remover_mutate_prefix','remover_object_cap','remover_background_cap'):
    case(kind)
with patch('sys.argv',[str(SCRIPT),'--turbo-profile']), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT),run_name='__main__')
    except SystemExit: pass
    assert not spawn.called
print('profile rejection OK')
with patch.dict(os.environ, {'OD_HORIZON_DIAGNOSTIC_MODE':'unknown'}), patch('sys.argv',[str(SCRIPT)]), patch('subprocess.Popen') as spawn:
    try: runpy.run_path(str(SCRIPT),run_name='__main__')
    except SystemExit: pass
    assert not spawn.called
print('unknown mode rejected OK')


def hdr_case(kind):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp); runner = root/'runner'; runner.write_bytes(b'runner')
        com = root/'com1-live.txt'; com.write_bytes(b'')
        state = {'time': 0, 'samples': []}; process = Process(state)
        if kind in ('stop_multi', 'stop_next', 'stop_partial'):
            terminate = process.terminate
            def terminate_with_output():
                tail = {'stop_multi':b'  Multi-Core\r\n', 'stop_next':b'  Running Photo Filter\r\n',
                        'stop_partial':b'  Running Photo'}[kind]
                com.write_bytes(com.read_bytes() + tail)
                terminate()
            process.terminate = terminate_with_output
        def clock(): return state['time']
        def ns(): return int(state['time'] * 1_000_000_000)
        def wall(): return 1_000_000_000_000 + ns()
        def stamp(t): return datetime.datetime.fromtimestamp(t, datetime.timezone.utc).strftime('%Y-%m-%d %H:%M:%S.%f %z')
        def spawn(cmd, **kwargs):
            if cmd[0] != '/usr/bin/sample': return process
            child = Process(state, sample=True, fail=kind == 'failed' and not state['samples'])
            state['samples'].append(child)
            Path(cmd[-1]).write_text(f'Process: runner [123]\nLaunch Time: {stamp(1000)}\nDate/Time: {stamp(1000 + state["time"])}\n'
                'Call graph:\n    3 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n'
                '    + 2 ???  (in <unknown binary>)  [0x1010]\n    + 1 named  (in runner)  [0x5000]\n'
                '    3 Thread_2\n      3 other\nSort by top of stack, same collapsed (when >= 5):\n')
            return child
        approval = root/'next-stage-approval.json'
        stages = {'Photo Filter':b'  Running Photo Filter\r\n', 'Ray Tracer':b'  Running Ray Tracer\r\n',
                  'Structure from Motion':b'  Running Structure from Motion\r\n'}
        def sleep(_):
            state['time'] += 1
            if state['time'] == 1:
                if kind == 'global': state['time'] = 36001; return
                com.write_bytes(HDR if kind == 'skipped' else OBJ)
                if kind == 'early': approval.write_text('{}')
            if state['time'] == 2: com.write_bytes(BG)
            if state['time'] == 3: com.write_bytes(HOR)
            if state['time'] == 4 and kind != 'late': com.write_bytes(NEXT)
            if state['time'] == 5 and kind != 'late': com.write_bytes(HDR)
            if kind == 'late_horizon_cap' and state['time'] == 4: state['time'] = 4504
            if kind == 'late_remover_cap' and state['time'] == 5: state['time'] = 5405
            if kind == 'transcript_changed' and state['time'] == 6: com.write_bytes(b'noise\n' + HDR)
            if kind == 'late' and state['time'] == 270: com.write_bytes(NEXT)
            if kind == 'late' and state['time'] == 605: com.write_bytes(HDR)
            if kind == 'missed' and state['time'] == 10: state['time'] = 70
            events = [json.loads(line) for line in (root/'horizon-phase-events.jsonl').read_text().splitlines()]
            offers = [e for e in events if e['event'] == 'approval_offer']
            accepted = [e for e in events if e['event'] == 'approval']
            if kind == 'unauthorized' and state['time'] == 10: com.write_bytes(HDR + stages['Photo Filter'])
            if kind == 'standalone' and state['time'] == 10: com.write_bytes(HDR + b'  Multi-Core\r\n')
            if kind == 'failed' and state['time'] == 70: approval.write_text('{}')
            if kind in ('allow', 'bad', 'bad_token', 'bad_target', 'extended', 'multi', 'late_approval', 'changed_approval') and offers and len(offers) > len(accepted) and not approval.exists():
                offer = offers[-1]
                payload = {k:offer[k] for k in ('run_id', 'pid', 'stage', 'next_section', 'token')}
                if kind == 'bad': payload['pid'] = 999
                if kind == 'bad_token': payload['token'] = '0'*32
                if kind == 'bad_target': payload['next_section'] = 'Ray Tracer'
                approval.write_text(json.dumps(payload))
            if accepted and len(accepted) > state.get('transitions', 0):
                state['transitions'] = len(accepted)
                if kind == 'extended': state['time'] += 7201; return
                com.write_bytes(com.read_bytes() + stages[accepted[-1]['next_section']])
                if kind == 'multi': com.write_bytes(com.read_bytes() + b'  Running Multi-Core\r\n')
        original_load = json.load
        def approval_load(f):
            payload = original_load(f)
            if kind == 'late_approval': state['time'] = 186
            if kind == 'changed_approval': com.write_bytes(com.read_bytes() + stages['Photo Filter'])
            return payload
        original_validate = turbo_pc_map.validate_sample
        def validate_with_delay(data, bounds):
            result = original_validate(data, bounds)
            if kind == 'late_offer' and len(state['samples']) == 2: state['time'] = 186
            return result
        with patch.dict(os.environ, {'OD_SECTION_RUNNER':str(runner), 'OD_HORIZON_DIAGNOSTIC_MODE':'hdr'}, clear=True), \
             patch('sys.argv', [str(SCRIPT), '--com1-live', str(com)]), patch('os.getuid', return_value=501), \
             patch('os.geteuid', return_value=501), patch('os.getpriority', return_value=-5), \
             patch('subprocess.Popen', side_effect=spawn), patch('time.monotonic', side_effect=clock), \
             patch('time.monotonic_ns', side_effect=ns), patch('time.time_ns', side_effect=wall), \
             patch('time.sleep', side_effect=sleep), patch('json.load', side_effect=approval_load), \
             patch.object(turbo_pc_map, 'validate_sample', side_effect=validate_with_delay):
            try: runpy.run_path(str(SCRIPT), run_name='__main__')
            except SystemExit: pass
        events = [json.loads(line) for line in (root/'horizon-phase-events.jsonl').read_text().splitlines()]
        stop = next(e for e in events if e['event'] == 'stop')
        offers = [e for e in events if e['event'] == 'approval_offer']
        approvals = [e for e in events if e['event'] == 'approval']
        expected = {'normal':'hdr_cap', 'early':'invalid_approval', 'failed':'invalid_approval', 'late':'hdr_cap', 'missed':'hdr_cap',
                    'bad':'invalid_approval', 'bad_token':'invalid_approval', 'bad_target':'invalid_approval',
                    'skipped':'missed_marker', 'transcript_changed':'transcript_changed',
                    'late_horizon_cap':'horizon_cap', 'late_remover_cap':'remover_cap',
                    'late_approval':'hdr_cap', 'late_offer':'hdr_cap', 'changed_approval':'terminal_boundary_changed',
                    'stop_multi':'terminal_boundary_changed', 'stop_next':'terminal_boundary_changed',
                    'stop_partial':'terminal_boundary_changed', 'standalone':'multi_core',
                    'unauthorized':'next_section', 'extended':'hdr_cap',
                    'global':'global_cap', 'multi':'invalid_order', 'allow':'structure_from_motion_cap'}
        assert stop['reason'] == expected[kind], (kind, stop)
        if kind in ('early','failed','unauthorized','global','late_offer'): assert not approvals
        if kind == 'late_offer': assert not offers
        if kind == 'failed': assert not offers
        if kind == 'missed': assert not offers
        if kind == 'late':
            assert all(any(e['event']=='sample' and e['stage']==stage and e['offset_s']==n and e['usable'] for e in events)
                       for stage, n in (('horizon',250), ('remover',300), ('hdr',1), ('hdr',60)))
        if kind == 'normal': assert len(offers) == 1 and not approvals
        if kind == 'allow':
            assert len(offers) == len(approvals) == 3
            assert [e['next_section'] for e in approvals] == list(stages)
            for stage in ('hdr','photo_filter','ray_tracer','structure_from_motion'):
                assert all(any(e['event']=='sample' and e['stage']==stage and e['offset_s']==n and e['usable'] for e in events) for n in (1,60))
        assert (root/'horizon-phase-seal.json').exists()
        if kind in ('normal', 'allow', 'late', 'unauthorized', 'standalone', 'late_approval'):
            spec = importlib.util.spec_from_file_location('hdr_replay', 'work/debian-bench/verify_hdr_phase.py')
            replay = importlib.util.module_from_spec(spec); spec.loader.exec_module(replay)
            result = replay.verify(root, hashlib.sha256(b'runner').hexdigest())
            assert result['stop_reason'] == expected[kind]
            original = (root/'com1-live.txt').read_bytes()
            (root/'com1-live.txt').write_bytes(original + b'tamper')
            try: replay.verify(root, hashlib.sha256(b'runner').hexdigest())
            except ValueError: pass
            else: raise AssertionError('replay accepted changed transcript')
            (root/'com1-live.txt').write_bytes(original)
            if kind == 'normal':
                fake = original + b'  Running Multi-Core\n'
                (root/'com1-live.txt').write_bytes(fake)
                altered = [dict(e) for e in events]
                altered[-1]['boundary'] = dict(altered[-1]['boundary'], complete_bytes=len(fake),
                                               complete_sha256=hashlib.sha256(fake).hexdigest(), last_running='Multi-Core')
                event_bytes = ''.join(json.dumps(e, sort_keys=True) + '\n' for e in altered).encode()
                (root/'horizon-phase-events.jsonl').write_bytes(event_bytes)
                seal_path = root/'horizon-phase-seal.json'; seal = json.loads(seal_path.read_text())
                seal.update(events_sha256=hashlib.sha256(event_bytes).hexdigest(), com1_sha256=hashlib.sha256(fake).hexdigest())
                seal_path.write_text(json.dumps(seal))
                try: replay.verify(root, hashlib.sha256(b'runner').hexdigest())
                except ValueError: pass
                else: raise AssertionError('replay accepted forged terminal section')
            if kind == 'allow':
                altered = [dict(e) for e in events]
                next(e for e in altered if e['event'] == 'approval')['token'] = '0'*32
                event_bytes = ''.join(json.dumps(e, sort_keys=True) + '\n' for e in altered).encode()
                (root/'horizon-phase-events.jsonl').write_bytes(event_bytes)
                seal_path = root/'horizon-phase-seal.json'; seal = json.loads(seal_path.read_text())
                seal['events_sha256'] = hashlib.sha256(event_bytes).hexdigest()
                seal_path.write_text(json.dumps(seal))
                try: replay.verify(root, hashlib.sha256(b'runner').hexdigest())
                except ValueError: pass
                else: raise AssertionError('replay accepted forged approval')
        print('hdr', kind, 'OK')

for kind in ('normal', 'early', 'failed', 'bad', 'bad_token', 'bad_target', 'skipped', 'transcript_changed',
             'late_horizon_cap', 'late_remover_cap', 'unauthorized', 'extended', 'global', 'multi', 'allow', 'late', 'missed',
             'late_approval', 'late_offer', 'changed_approval', 'stop_multi', 'stop_next', 'stop_partial', 'standalone'):
    hdr_case(kind)

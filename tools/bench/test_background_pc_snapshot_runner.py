import hashlib
import datetime
import json
import os
import runpy
import socket
import subprocess
import tempfile
from pathlib import Path
from unittest.mock import patch
import turbo_pc_map

SCRIPT = Path('tools/bench/background_pc_snapshot_runner.py').resolve()
O = b'  Running Object Detection\r\n'
BG = O + b'  Running Background Blur\r\n'
NEXT = BG + b'  Running Horizon Detection\r\n'
REMOVER = NEXT + b'  Running Object Remover\r\n'

class Process:
    pid = 123
    def __init__(self): self.returncode = None; self.hung = False
    def poll(self): return self.returncode
    def terminate(self):
        if not self.hung: self.returncode = -15
    def kill(self): self.returncode = -9
    def wait(self, timeout=None):
        if self.returncode is None: raise subprocess.TimeoutExpired('child', timeout)
        return self.returncode

class FakeSocket:
    def __init__(self): self.sent = b''; self.closed = False
    def fileno(self): return 42
    def sendall(self, data): self.sent += data
    def shutdown(self, how): pass
    def close(self): self.closed = True

def case(marker, expected, ready=None, advance=1, interrupted=False, failure=None, hung=False, real=False, detail=False, retired=False, wall180=False, wall450=False, fault=None, skew=False, horizon=False, remover=False, sample_mode=None, sample_exit=0, unreadable=False):
    with tempfile.TemporaryDirectory() as d:
        root=Path(d); runner=root/'runner'; runner.write_bytes(b'runner'); source=root/'source'; source.write_bytes(b'source'); com=root/'com1-live.txt'; com.write_bytes(b'')
        rs=hashlib.sha256(b'runner').hexdigest(); ss=hashlib.sha256(b'source').hexdigest()
        state={'time':0, 'step':0, 'sample':None, 'spawned':[], 'sample_read':0}; process=Process(); process.hung=hung
        sample_path = root/'background-pc-sample.txt'
        wall = 60 if horizon or remover else 450 if wall450 else 180 if wall180 else None
        target_line = b'Running Object Remover' if remover else b'Running Horizon Detection' if horizon else b'Running Background Blur'
        parent_socket, child_socket = FakeSocket(), FakeSocket()
        def clock(): return state['time'] - .25 if retired or (skew and state['step'] == 1) else state['time']
        def mono_ns(): return int(state['time']*1_000_000_000)
        def wall_ns(): return 1_000_000_000_000 + mono_ns()
        def sleep(_):
            if failure: raise failure
            state['time']+=advance; state['step']+=1
            if fault == 'miss_sample' and state['time'] == wall: state['time'] = wall + 4
            if state['step']==1: com.write_bytes(marker)
            if state['sample'] and not sample_exit and not interrupted and fault != 'hung_sample' and state['time'] >= (14 if retired else wall + 5 if wall else 320): state['sample'].returncode=0
            if interrupted and state['time'] >= (wall + 3 if horizon else 317): com.write_bytes(NEXT + b'  Running Object Remover\r\n' if horizon else NEXT)
            if marker == (REMOVER if remover else NEXT if horizon else BG) and fault != 'no_pre' and state['time'] >= (10 if retired else wall - 4 if wall else 311) and not (root/'background-pc.pre').exists():
                data=com.read_bytes(); offset=data.index(target_line)+len(target_line+b'\r\n')-1
                pre_retired = 20_750_000_010 if retired else 15
                trigger_fields = ' trigger=retired target_delta=20750000000 max_overshoot=10000000 post_limit=21089273976 pre_overshoot=0' if retired else f' trigger=wall sample_offset={wall} pre_offset={wall-5}{" section=object_remover" if remover else " section=horizon" if horizon else ""}' if wall else ''
                text=(f'background-pc-pre-v1\nrun_id={root.name} pid=123 marker_offset={offset} marker_retired=10 '
                      f'pre_retired={pre_retired} pre_ns={wall-5 if wall else 310}000000000 pre_mono=311000000000 pre_seq=1 pre_gen=0 '
                      f'anchor_wall=1000000000000 engine=0 arena_base=0x1000 runner_sha256={rs} source_sha256={ss}{trigger_fields}\n')
                (root/'background-pc.pre').write_text(text)
            if ready and state['time'] >= (17 if retired else wall + 7 if wall else 327) and not (root/'background-pc.ready').exists():
                data=com.read_bytes(); offset=data.index(target_line)+len(target_line+b'\r\n')-1
                if ready=='bad_offset': offset=-1
                if real:
                    footer = 1319 if ready == 'early_footer' else 1327
                    header_source = '0'*64 if ready == 'map_bad_source' else ss
                    footer_mono = (footer-1000)*1000000000 - (100_000_000 if ready == 'drift' else 0)
                    m=(f'pc-map-v1 pid=123 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 '
                       f'anchor_wall_ns=1000000000000 dropped=0 runner_sha256={rs} source_sha256={header_source}\n'
                       f'block 0 0 1310000000000 310000000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso\n'
                       f'end wall_ns={footer*1000000000} mono_ns={footer_mono}\n').encode()
                else: m=b'pc-map test'
                (root/'background-pc.map').write_bytes(m)
                detail_fields = ''
                if detail:
                    body=(f'pc-detail-v1 pid=123 engine=0 target=0x4000 dropped=0 anchor_wall_ns=1000000000000 runner_sha256={rs} source_sha256={ss}\n'
                          'capture 0 0 0x1010 0x4000 4\nregion 0x4000 0 4\nguest-bytes 90909090\n'
                          'word 0 0x00000000\nword 1 0x00000000\nword 2 0x00000000\nword 3 0x00000000\nend-capture\nend-detail\n').encode()
                    (root/'background-pc.detail').write_bytes(body)
                    digest = hashlib.sha256(body).hexdigest() if ready != 'bad_detail' else '0'*64
                    detail_fields = f' detail_target=0x4000 detail_sha256={digest}'
                pid=999 if ready=='bad_pid' else 123
                src='0'*64 if ready=='bad_source' else ss
                snap_retired = 20_800_000_010 if retired else 20
                trigger_fields = ' trigger=retired target_delta=20750000000 max_overshoot=10000000 post_limit=21089273976' if retired else f' trigger=wall sample_offset={wall} pre_offset={wall-5} pre_ns={wall-5}000000000{" section=object_remover" if remover else " section=horizon" if horizon else ""}' if wall else ''
                text=(f'background-pc-snapshot-v2\nrun_id={root.name} pid={pid} marker_offset={offset} '
                      f'marker_retired=10 snapshot_retired={snap_retired} snapshot_ns={wall+5 if wall else 326}000000000 '
                      f'pre_mono=311000000000 pre_seq=1 pre_gen=0 post_mono=326000000000 post_seq=1 post_gen=0 '
                      f'anchor_wall=1000000000000 engine=0 arena_base=0x1000 runner_sha256={rs} '
                      f'source_sha256={src} map_sha256={hashlib.sha256(m).hexdigest()}{detail_fields}{trigger_fields}\n')
                (root/'background-pc.ready').write_text(text)
        def spawn(cmd, **kwargs):
            state['spawned'].append(list(cmd))
            if '/usr/bin/sample' not in cmd: return process
            assert cmd[-4:-2] == ['4', '-file'] or cmd[-3:] == ['4', '-file', cmd[-1]], cmd
            child=Process(); state['sample']=child
            child.returncode = sample_exit if sample_exit else None
            state['sample_start'] = state['time']
            if real:
                def stamp(seconds):
                    return datetime.datetime.fromtimestamp(seconds, datetime.timezone.utc).strftime('%Y-%m-%d %H:%M:%S.%f %z')
                text=(f'Process: runner [123]\nLaunch Time: {stamp(1000)}\nDate/Time: {stamp(1000+state["time"])}\n'
                      'Call graph:\n    3 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n'
                      '    + 2 ???  (in <unknown binary>)  [0x1010]\n    + 1 named  (in runner)  [0x5000]\n'
                      '    3 Thread_2\n      3 other\nSort by top of stack, same collapsed (when >= 5):\n')
                Path(cmd[-1]).write_text(text)
            else: Path(cmd[-1]).write_bytes(b'sample')
            if unreadable: Path(cmd[-1]).chmod(0o600)
            return child
        actual_validate = turbo_pc_map.validate_sample
        actual_main = turbo_pc_map.main_thread_pcs
        actual_correlate = turbo_pc_map.correlate_causal
        original_read = Path.read_bytes
        def read_bytes(path):
            if path == sample_path: state['sample_read'] += 1
            data=original_read(path)
            if ready == 'mutate' and path == root/'background-pc.map' and not state.get('mutated'):
                state['mutated']=True; path.write_bytes(b'mutated')
            if ready == 'mutate_detail' and path == root/'background-pc.detail' and not state.get('mutated'):
                state['mutated']=True; path.write_bytes(b'mutated')
            return data
        with patch.dict(os.environ, {'OD_SECTION_RUNNER':str(runner), 'OD_PC_SNAPSHOT_SOURCE_MANIFEST':str(source), **({'OD_SAMPLE_VIA_SUDO_NICE': sample_mode} if sample_mode is not None else {}), **({'OD_BACKGROUND_PC_DETAIL_TARGET':'0x4000'} if detail else {}), **({'OD_BACKGROUND_PC_TRIGGER':'retired'} if retired else {}), **({'OD_BACKGROUND_PC_WALL_OFFSET':str(wall)} if wall else {}), **({'OD_BACKGROUND_PC_SECTION':'object_remover' if remover else 'horizon'} if horizon or remover else {})}), \
             patch('sys.argv',[str(SCRIPT),'--com1-live',str(com),'--turbo-profile']), \
             patch('os.getuid',return_value=501), patch('os.geteuid',return_value=501), \
             patch('os.getpriority',return_value=-5), patch('shutil.which',return_value='/usr/bin/sudo'), patch('subprocess.Popen',side_effect=spawn), \
             patch('os.access',return_value=not unreadable), \
             patch('socket.socketpair',return_value=(parent_socket, child_socket)), \
             patch('time.monotonic',side_effect=clock), patch('time.monotonic_ns',side_effect=mono_ns), \
             patch('time.time_ns',side_effect=wall_ns), patch('time.sleep',side_effect=sleep), \
             patch.object(Path,'read_bytes',read_bytes), \
             patch.object(turbo_pc_map,'validate_sample',side_effect=actual_validate if real else lambda *a: 'sample'), \
             patch.object(turbo_pc_map,'main_thread_pcs',side_effect=actual_main if real else lambda *a: (3,{0x1010:2})), \
             patch.object(turbo_pc_map,'correlate_causal',side_effect=actual_correlate if real else lambda *a: {0x1010:('block',)}):
            try: runpy.run_path(str(SCRIPT),run_name='__main__')
            except (SystemExit, OSError, KeyboardInterrupt): pass
        log=(root/'section-observation.txt').read_text()
        assert state['spawned'][0][0] == str(runner), state['spawned']
        assert 'sudo' not in state['spawned'][0], state['spawned']
        sample_argv = state['spawned'][1] if len(state['spawned']) > 1 else None
        if sample_argv is not None:
            expected_prefix = ['sudo', '-n', 'nice', '-n', '0', '/usr/bin/sample'] if sample_mode == '1' else ['/usr/bin/sample']
            assert sample_argv[:len(expected_prefix)] == expected_prefix, sample_argv
            assert sample_argv[-4] == str(process.pid), sample_argv
            assert f'sample_argv={json.dumps(sample_argv)}' in log, log
        if sample_exit:
            assert f'sample_exit={sample_exit}' in log, log
        if unreadable:
            assert expected == 'sample_unreadable' and 'sample_file_mode=0600' in log and 'sample_file_readable=false' in log, log
            assert state['sample_read'] == 0, state
        if expected in ('snapshot_ready', 'invalid_sample', 'sample_unreadable'):
            assert f'sample_exit={sample_exit}' in log, log
        if expected: assert f'stop_reason={"snapshot_pending_seal" if ready in ("mutate", "mutate_detail") else expected}' in log, log
        assert process.returncode == (-9 if hung else -15)
        if interrupted and horizon:
            assert state['sample'] is not None
        assert parent_socket.closed and child_socket.closed
        if ready: assert parent_socket.sent == b'S'
        assert (root/'background-pc-bounds.json').exists() == (expected=='snapshot_ready' and ready not in ('mutate', 'mutate_detail'))
        if remover and expected == 'snapshot_ready':
            sealed = json.loads((root/'background-pc-bounds.json').read_text())
            assert sealed['section'] == sealed['pre']['section'] == sealed['post']['section'] == 'object_remover'
            assert 'object_remover_seen_mono_ns' in sealed
            assert 'horizon_seen_mono_ns' not in sealed and 'background_seen_mono_ns' not in sealed
        if ready:
            sample_clock=json.loads((root/'background-pc-sample-clock.json').read_text())
            map_clock=json.loads((root/'background-pc-map-clock.json').read_text())
            assert sample_clock['anchor_wall_ns'] == 1_000_000_000_000
            assert sample_clock['end_mono_ns'] > sample_clock['start_mono_ns']
            if real:
                assert map_clock['map_anchor_wall_ns'] == 1_000_000_000_000
                assert map_clock['map_footer_wall_minus_mono_ns'] == (100_000_000 if ready=='drift' else 0)
                assert map_clock['sample_start_wall_minus_mono_ns'] == 0
                assert map_clock['sample_end_wall_minus_mono_ns'] == 0
        if state['sample']: assert state['sample'].returncode is not None
        if retired and fault == 'hung_sample': assert state['time'] == 19
        if retired and expected == 'post_timeout': assert state['time'] == 26
        if retired:
            assert state['sample_start'] == 10
            assert 'sample_start=10.0' in log
        if skew: assert state['sample_start'] == wall + .25
        if wall450 and marker == b'': assert state['time'] == 2400
        print(expected or 'cleanup', 'OK')

case(BG,'snapshot_ready',ready='good')
case(BG,'snapshot_ready',ready='good',sample_mode='1')
case(BG,'invalid_sample',sample_mode='1',sample_exit=255)
case(BG,'sample_unreadable',sample_mode='1',unreadable=True)

for sample_mode, sudo_path in (('true', '/usr/bin/sudo'), ('1', None)):
    with patch.dict(os.environ, {'OD_SECTION_RUNNER':'/tmp/runner', 'OD_PC_SNAPSHOT_SOURCE_MANIFEST':'/tmp/source', 'OD_SAMPLE_VIA_SUDO_NICE':sample_mode}, clear=True), \
         patch('sys.argv',[str(SCRIPT),'--com1-live','/tmp/com1','--turbo-profile']), \
         patch('shutil.which',return_value=sudo_path), patch('subprocess.Popen') as spawn:
        try: runpy.run_path(str(SCRIPT),run_name='__main__')
        except SystemExit: pass
        else: raise AssertionError('invalid or unavailable sudo sampling accepted')
        spawn.assert_not_called()
case(BG,'invalid_snapshot',ready='bad_pid')
case(BG,'invalid_snapshot',ready='bad_source')
case(BG,'invalid_snapshot',ready='bad_offset')
case(b'', 'global_cap', advance=100)
case(O, 'object_cap', advance=100)
case(BG, 'background_cap', advance=1000)
case(b'  Running Ray Tracer\r\n', 'invalid_or_later_marker')
case(BG, 'invalid_or_later_marker', interrupted=True)
case(b'', None, failure=OSError('read failed'))
case(b'', None, failure=KeyboardInterrupt())
case(b'', 'global_cap', advance=100, hung=True)
case(BG,'snapshot_ready',ready='good',real=True)
case(BG,'invalid_snapshot',ready='map_bad_source',real=True)
case(BG,'invalid_snapshot',ready='early_footer',real=True)
case(BG,'snapshot_ready',ready='drift',real=True)
case(BG,'snapshot_ready',ready='mutate',real=True)
case(BG,'snapshot_ready',ready='good',real=True,detail=True)
case(BG,'invalid_snapshot',ready='bad_detail',real=True,detail=True)
case(BG,'snapshot_ready',ready='mutate_detail',real=True,detail=True)
case(BG,'snapshot_ready',ready='good',real=True,detail=True,retired=True)
case(BG,'sample_timeout',retired=True,detail=True,fault='hung_sample')
case(BG,'post_timeout',retired=True,detail=True)
case(BG,'snapshot_ready',ready='good',wall180=True)
case(BG,'snapshot_ready',ready='good',wall180=True,advance=.25,skew=True)
case(BG,'pre_timeout',wall180=True,fault='no_pre')
case(BG,'missed_sample',wall180=True,fault='miss_sample')
case(BG,'sample_timeout',wall180=True,fault='hung_sample')
case(BG,'post_timeout',wall180=True)
case(BG,'snapshot_ready',ready='good',wall450=True)
case(BG,'snapshot_ready',ready='good',wall450=True,real=True)
case(BG,'snapshot_ready',ready='good',wall450=True,advance=.25,skew=True)
case(BG,'pre_timeout',wall450=True,fault='no_pre')
case(BG,'missed_sample',wall450=True,fault='miss_sample')
case(BG,'sample_timeout',wall450=True,fault='hung_sample')
case(BG,'post_timeout',wall450=True)
case(b'', 'global_cap', advance=100, wall450=True)

for extra in ({'OD_BACKGROUND_PC_WALL_OFFSET':'181'},
              {'OD_BACKGROUND_PC_WALL_OFFSET':'451'},
              {'OD_BACKGROUND_PC_WALL_OFFSET':'450', 'OD_BACKGROUND_PC_TRIGGER':'retired', 'OD_BACKGROUND_PC_DETAIL_TARGET':'0x4000'},
              {'OD_BACKGROUND_PC_WALL_OFFSET':'180', 'OD_BACKGROUND_PC_TRIGGER':'retired', 'OD_BACKGROUND_PC_DETAIL_TARGET':'0x4000'}):
    with patch.dict(os.environ, {'OD_SECTION_RUNNER':'/tmp/runner', 'OD_PC_SNAPSHOT_SOURCE_MANIFEST':'/tmp/source', **extra}, clear=True), \
         patch('sys.argv',[str(SCRIPT),'--com1-live','/tmp/com1','--turbo-profile']), \
         patch('subprocess.Popen') as spawn:
        try: runpy.run_path(str(SCRIPT),run_name='__main__')
        except SystemExit: pass
        else: raise AssertionError('invalid trigger accepted')
        spawn.assert_not_called()

case(NEXT, 'snapshot_ready', ready='good', horizon=True)
case(NEXT, 'pre_timeout', fault='no_pre', horizon=True)
case(NEXT, 'sample_timeout', fault='hung_sample', horizon=True)
case(O + b'  Running Horizon Detection\n', 'invalid_or_later_marker', horizon=True)
case(NEXT + b'  Running Object Remover\n', 'invalid_or_later_marker', horizon=True)
case(NEXT + b'  Running Horizon Detection\n', 'invalid_or_later_marker', horizon=True)
case(BG, 'background_cap', horizon=True, advance=20)
case(NEXT, 'snapshot_ready', ready='good', horizon=True, real=True)
case(NEXT, 'invalid_or_later_marker', interrupted=True, horizon=True)

case(REMOVER, 'snapshot_ready', ready='good', remover=True)
case(REMOVER, 'pre_timeout', fault='no_pre', remover=True)
case(O + b'  Running Horizon Detection\n  Running Object Remover\n', 'invalid_or_later_marker', remover=True)
case(REMOVER + b'  Running HDR\n', 'invalid_or_later_marker', remover=True)
case(NEXT, 'horizon_cap', remover=True, advance=100)
case(BG, 'background_cap', remover=True, advance=100)
case(O, 'object_cap', remover=True, advance=100)
case(b'', 'global_cap', remover=True, advance=100)

case(REMOVER, 'remover_cap', remover=True, advance=200)
for extra in ({'OD_BACKGROUND_PC_SECTION':'object_remover'},
              {'OD_BACKGROUND_PC_SECTION':'object_remover', 'OD_BACKGROUND_PC_WALL_OFFSET':'180'},
              {'OD_BACKGROUND_PC_SECTION':'object_remover', 'OD_BACKGROUND_PC_WALL_OFFSET':'60', 'OD_BACKGROUND_PC_DETAIL_TARGET':'0x4000'},
              {'OD_BACKGROUND_PC_SECTION':'object_remover', 'OD_BACKGROUND_PC_WALL_OFFSET':'60', 'OD_BACKGROUND_PC_TRIGGER':'retired', 'OD_BACKGROUND_PC_DETAIL_TARGET':'0x4000'}):
    with patch.dict(os.environ, {'OD_SECTION_RUNNER':'/tmp/runner', 'OD_PC_SNAPSHOT_SOURCE_MANIFEST':'/tmp/source', **extra}, clear=True), \
         patch('sys.argv',[str(SCRIPT),'--com1-live','/tmp/com1','--turbo-profile']), \
         patch('subprocess.Popen') as spawn:
        try: runpy.run_path(str(SCRIPT),run_name='__main__')
        except SystemExit: pass
        else: raise AssertionError('invalid remover configuration accepted')
        spawn.assert_not_called()

import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
from unittest.mock import patch

SCRIPT = Path('tools/bench/multicore_asset_runner.py').resolve()
SIG = '410fb64610a8010f85f9feffff'
SINGLE = ('File Compression','Navigation','HTML5 Browser','PDF Renderer','Photo Library','Clang','Text Processing',
          'Asset Compression','Object Detection','Background Blur','Horizon Detection','Object Remover',
          'HDR','Photo Filter','Ray Tracer','Structure from Motion')
def transcript(names): return b''.join(b'  Running '+x.encode()+b'\r\n' for x in names)
S = b'Single-Core\r\n' + transcript(SINGLE)
M = S + b'Multi-Core\r\n' + transcript(SINGLE[:8])

class Process:
    pid = 123
    def __init__(self, state, hung=False): self.state=state; self.returncode=None; self.hung=hung; self.terminated=False; self.killed=False
    def poll(self): return self.returncode
    def terminate(self):
        self.terminated=True
        if not self.hung: self.returncode=-15
    def kill(self): self.killed=True; self.returncode=-9
    def wait(self, timeout=None):
        if self.returncode is None: raise subprocess.TimeoutExpired('runner', timeout)
        return self.returncode


def case(kind):
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp); runner=root/'runner'; runner.write_bytes(b'runner'); com=root/'com1-live.txt'
        args=['boot-firmware','--image','/tmp/fw','--disk',str(root/'esp.raw'),'--disk',str(root/'working.raw'),
              '--disk-write-cache',str(root/'working.raw'),'--nvme-pci','--nvram-in',str(root/'seed.nv'),
              '--nvram-out',str(root/'nvram.out'),'--com1-out',str(root/'com1.bin'),'--com1-live',str(com),
              '--budget','6000000000000','--ram-mib','4096','--cpu-loop','unified','--guest','windows',
              '--msr-unknown','gp','--page-fault-signature',SIG,'--parallel','--vcpus','4']
        if kind=='bad_signature': args[args.index(SIG)]='00'
        if kind=='bad_vcpus': args[args.index('--vcpus')+1]='1'
        if kind=='missing_parallel': args.remove('--parallel')
        if kind=='bad_budget': args[args.index('--budget')+1]='1'
        if kind=='profile': args.append('--turbo-profile')
        if kind=='other_diagnostic': args.extend(['--sample-rip','1'])
        if kind=='host_stop': args.append('--stop-on-sigterm')
        if kind=='wrong_cache': args[args.index('--disk-write-cache')+1]=str(root/'esp.raw')
        if kind=='duplicate_signature': args.extend(['--page-fault-signature',SIG])
        if kind=='stale': com.write_bytes(b'old')
        state={'time':0,'n':0}; proc=Process(state,hung=kind=='hung')
        if kind in ('terminate_append', 'terminate_partial', 'terminate_mutate'):
            original_terminate = proc.terminate
            def terminate():
                if kind == 'terminate_mutate': com.write_bytes(b'changed\n')
                else: com.write_bytes(com.read_bytes() + (b'  Running Navigation\n' if kind == 'terminate_append' else b'partial'))
                original_terminate()
            proc.terminate = terminate
        def clock(): return state['time']
        def ns(): return int(state['time']*10**9)
        def spawn(cmd, **kwargs):
            assert cmd == [str(runner), *args]
            assert set(kwargs) == {'env'}
            assert all(k not in kwargs['env'] for k in ('OD_TURBO_PC_MAP_OUT','OD_FPSR_MICRO_DIAG','OD_COM1_LF_TRACE_OUT','OD_BACKGROUND_PC_TRIGGER','OD_BACKGROUND_SLOW_SECTION'))
            return proc
        def sleep(_):
            state['time']+=1; state['n']+=1; n=state['n']
            if kind=='boot_cap': state['time']=900; return
            if n==1:
                if kind=='invalid': com.write_bytes(b'Single-Core\n  Running Navigation\n'); return
                if kind=='partial': com.write_bytes(M+b'  Running Object Detection'); return
                if kind=='boot_late': state['time']=901; com.write_bytes(b'Single-Core\n'); return
                if kind in ('single_only', 'section_transition_late'): com.write_bytes(S); return
                if kind in ('early_drain','early_end','early_heading'): com.write_bytes(b'Single-Core\n  Running File Compression\n'); return
                com.write_bytes(M)
            if kind=='section_cap' and n==2: state['time']=9002
            if kind=='section_late' and n==2: state['time']=9002; com.write_bytes(M+b'  Running Object Detection\n')
            if kind=='section_transition_late' and n==2: state['time']=9002; com.write_bytes(S+b'Multi-Core\n')
            if kind=='global_cap' and n==2: state['time']=36001
            if kind=='partial' and n==2: assert proc.poll() is None; com.write_bytes(M+b'  Running Object Detection\n')
            if kind in ('next','hung','terminate_append','terminate_partial','terminate_mutate') and n==2: com.write_bytes(M+b'  Running Object Detection\n')
            if kind=='batch_extra' and n==2: com.write_bytes(M+b'  Running Object Detection\n  Running Background Blur\n')
            if kind=='wrong_next' and n==2: com.write_bytes(M+b'  Running Horizon Detection\n')
            if kind=='duplicate' and n==2: com.write_bytes(M+b'  Running Asset Compression\n')
            if kind=='mutated' and n==2: com.write_bytes(b'changed\n'+M)
            if kind in ('drain_natural','drain_timeout','drain_next','drain_end') and n==2:
                com.write_bytes(M+(b'ODBENCH-END mode=geekbench seconds=3800 status=255\r\n' if kind=='drain_end' else b'[ 1] geekbench: segfault at deadbeef\r\n'))
            if kind in ('drain_natural','drain_end') and n==4: proc.returncode=0
            if kind=='drain_timeout' and n==3: state['time']=123
            if kind=='drain_next' and n==3: com.write_bytes(com.read_bytes()+b'  Running Object Detection\r\n')
            if kind in ('early_drain','early_end') and n==2:
                com.write_bytes(com.read_bytes()+(b'[1] segfault at dead\n' if kind=='early_drain' else b'ODBENCH-END mode=geekbench seconds=2 status=1\n')+b'  Running Navigation\n')
            if kind=='early_heading' and n==2:
                com.write_bytes(com.read_bytes()+b'[1] segfault at dead\nMulti-Core\n')
            if kind=='natural_tail' and n==2: com.write_bytes(M+b'ODBENCH-END mode=geekbench seconds=1 status=255\n'); proc.returncode=0
        env={'OD_SECTION_RUNNER':str(runner),'OD_TURBO_PC_MAP_OUT':'bad','OD_FPSR_MICRO_DIAG':'bad','OD_BACKGROUND_SLOW_SECTION':'hdr',
             'OD_COM1_LF_TRACE_OUT':'bad','OD_BACKGROUND_PC_TRIGGER':'bad'}
        invalid={'bad_signature','bad_vcpus','missing_parallel','bad_budget','profile','other_diagnostic','host_stop','wrong_cache','duplicate_signature','stale','root'}
        with patch.dict(os.environ,env,clear=True), patch('sys.argv',[str(SCRIPT),*args]), \
             patch('os.getuid',return_value=0 if kind=='root' else 501),patch('os.geteuid',return_value=0 if kind=='root' else 501), \
             patch('os.getpriority',return_value=0 if kind=='priority' else -5), \
             patch('subprocess.Popen',side_effect=spawn) as started, patch('time.monotonic',side_effect=clock), \
             patch('time.monotonic_ns',side_effect=ns), patch('time.sleep',side_effect=sleep):
            try: runpy.run_path(str(SCRIPT),run_name='__main__')
            except SystemExit: pass
        if kind in invalid:
            assert not started.called and not (root/'multicore-asset-events.jsonl').exists(), kind
            return
        events=[json.loads(x) for x in (root/'multicore-asset-events.jsonl').read_text().splitlines()]
        stop=events[-1]; markers=[x for x in events if x['event']=='marker']; drains=[x for x in events if x['event']=='drain']
        expected={'next':'next_running','hung':'next_running','partial':'next_running','invalid':'invalid_order',
                  'wrong_next':'invalid_order','duplicate':'invalid_order','mutated':'transcript_changed','priority':'incorrect_priority',
                  'boot_cap':'boot_cap','boot_late':'boot_cap','section_cap':'section_cap','section_late':'next_running','section_transition_late':'section_cap',
                  'global_cap':'global_cap','drain_natural':'natural_exit','drain_end':'natural_exit',
                  'drain_timeout':'drain_timeout','drain_next':'drain_next_marker','natural_tail':'natural_exit','single_only':'section_cap',
                  'terminate_append':'next_running','terminate_partial':'next_running','terminate_mutate':'next_running',
                  'batch_extra':'next_running','early_drain':'drain_next_marker','early_end':'drain_next_marker','early_heading':'drain_next_marker'}
        assert stop['trigger_reason']==expected[kind],(kind,stop)
        assert stop['reason']==(expected[kind] if stop['final_valid'] else 'invalid_final_transcript'),(kind,stop)
        assert stop['runner_sha256_after']==hashlib.sha256(b'runner').hexdigest()
        if kind in ('terminate_append','terminate_partial','terminate_mutate','batch_extra','early_drain','early_end','early_heading'):
            assert not stop['final_valid'], (kind, stop)
        if kind in ('next','partial','drain_natural','drain_end','drain_next','natural_tail'):
            assert stop['final_valid'], (kind, stop)
        if kind in ('drain_natural','drain_end','natural_tail'):
            assert not proc.terminated and stop['natural_exit'] and len(drains)==1
        if kind=='drain_timeout': assert proc.terminated and len(drains)==1
        if kind=='drain_next': assert proc.terminated and len(drains)==1
        if kind=='hung': assert proc.killed and stop['runner_exit']==-9
        if kind in ('next','partial','drain_natural','drain_end'):
            assert [(e['kind'],e['name']) for e in markers]==[('heading','Single-Core')]+[('running',x) for x in SINGLE]+[('heading','Multi-Core')]+[('running',x) for x in SINGLE[:8]]
            data=com.read_bytes()
            for event in markers:
                prefix=data[:event['complete_bytes']]
                assert prefix.endswith(b'\n') and hashlib.sha256(prefix).hexdigest()==event['complete_sha256']
        print(kind,'OK')

for name in ('bad_signature','bad_vcpus','missing_parallel','bad_budget','profile','other_diagnostic','host_stop','wrong_cache','duplicate_signature','stale','root',
             'next','hung','partial','invalid','wrong_next','duplicate','mutated','priority','boot_cap','boot_late',
             'section_cap','section_late','section_transition_late','global_cap','drain_natural','drain_end','drain_timeout','drain_next','natural_tail',
             'terminate_append','terminate_partial','terminate_mutate','batch_extra','early_drain','early_end','early_heading'):
    case(name)

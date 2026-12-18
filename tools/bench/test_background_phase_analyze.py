import contextlib
import hashlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from background_phase_analyze import analyze, cluster, main_tree

SAMPLE = '''Process: runner [123]
Launch Time: 1970-01-01 00:16:40.000000 +0000
Date/Time: 1970-01-01 00:16:41.000000 +0000
Call graph:
    3 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)
    + 2 ???  (in <unknown binary>)  [0x1010]
    + ! 1 helper  (in runner) + 4  [0x5010]
    + !   1 deep  (in runner) + 8  [0x5020]
    + 1 named  (in runner) + 4  [0x5030]
    3 Thread_2
      3 other
Sort by top of stack, same collapsed (when >= 5):
'''

class PhaseAnalysisTests(unittest.TestCase):
    def test_deep_sample_connectors_and_invalid_nodes(self):
        # Connector sequence and depth follow the macOS sample's first nested '+'.
        connectors = ['! ', '  ', '  ', '  ', '  ', '  ', '  ', '  ', ': ', '| ', '+ ']
        lines = ['    3 Thread_1 DispatchQueue_1: com.apple.main-thread']
        for depth in range(11):
            lines.append('    + ' + ''.join(connectors[:depth]) + f'3 frame{depth} (in runner) + 4 [0x1000]')
        prefix = '    + ' + ''.join(connectors)
        lines += [prefix + '2 leaf (in runner) + 4 [0x2000]',
                  prefix + '1 ??? (in <unknown binary>) [0x3000]', '    1 Thread_2']
        sample = '\n'.join(lines)
        total, anon, exclusive, inclusive = main_tree(sample)
        self.assertEqual(total, 3)
        self.assertEqual(dict(anon), {0x3000: 1})
        self.assertEqual(dict(exclusive), {'leaf (in runner)': 2})
        self.assertEqual(dict(inclusive), {**{f'frame{i} (in runner)': 3 for i in range(11)},
                                           'leaf (in runner)': 2})
        for bad in (
            sample.replace(prefix + '2 leaf', prefix + '-2 leaf'),
            sample.replace(prefix + '2 leaf', prefix + '0 leaf'),
            sample.replace(prefix + '2 leaf', prefix + '4 leaf'),
            sample.replace(prefix + '2 leaf', prefix + '? 2 leaf'),
            sample.replace(prefix + '2 leaf', prefix + '  2 leaf'),
            sample.replace(prefix + '2 leaf', prefix + '+2 leaf'),
            sample.replace('    3 Thread_1', '    0 Thread_1'),
        ):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError): main_tree(bad)

    def test_exclusive_and_inclusive_are_distinct(self):
        total, anon, leaves, inclusive=main_tree(SAMPLE)
        self.assertEqual((total,dict(anon)),(3,{0x1010:1}))
        self.assertEqual(sum(leaves.values()),2)
        self.assertEqual(sum(inclusive.values()),3)
        self.assertEqual(cluster({0x1000:2,0x2000:3,0x20000:4},65536)[0],5)
        with self.assertRaises(ValueError): main_tree(SAMPLE.replace('    + ! 1 helper','    + ! 3 helper'))
        with self.assertRaises(ValueError): main_tree(SAMPLE.replace('    + ! 1 helper','    + !? 1 helper'))

    def test_sealed_window_and_mutation(self):
        with tempfile.TemporaryDirectory() as temp:
            d=Path(temp); sample=d/'sample.txt'; sample.write_text(SAMPLE)
            transcript=d/'com1-live.txt'; transcript.write_bytes(b'  Running Object Detection\r\n  Running Background Blur\r\n')
            sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
            launch={'event':'launch','run_id':d.name,'pid':123,'uid':501,'nice':-5,'runner_sha256':'r','runner_launch_wall_ns':1_000_000_000_000}
            stop={'event':'stop','runner_sha256_after':'r'}
            boundary={'complete_bytes':len(transcript.read_bytes()),'complete_sha256':sha(transcript),'last_running':'Background Blur'}
            marker={'event':'marker','stage':'background','observed_mono_ns':0}
            entry={'event':'sample','offset_s':60,'usable':True,'file':str(sample),'pid':123,'runner_sha256':'r',
                   'sample_sha256':sha(sample),'runner_launch_wall_ns':1_000_000_000_000,
                   'start_wall_ns':1_001_000_000_000,'end_wall_ns':1_005_000_000_000,
                   'start_mono_ns':60_000_000_000,'end_mono_ns':64_000_000_000,'before':boundary,'after':boundary}
            missing=[{'event':'sample','offset_s':n,'usable':False,'error':'not_reached'} for n in (180,300,450,550)]
            events=d/'background-phase-events.jsonl'; events.write_text(''.join(json.dumps(x)+'\n' for x in [launch,marker,entry,*missing,stop]))
            seal={'run_id':d.name,'pid':123,'runner_sha256':'r','events_sha256':sha(events),'com1_sha256':sha(transcript),'usable_samples':{str(sample):sha(sample)}}
            (d/'background-phase-seal.json').write_text(json.dumps(seal))
            with contextlib.redirect_stdout(io.StringIO()) as output: analyze(d)
            self.assertIn('main_total=3 root_anon_inclusive=2 anon_exclusive=1 named_exclusive=2',output.getvalue())
            for changed in (dict(launch, uid=0), dict(launch, nice=0), dict(launch, run_id='wrong'), dict(launch, runner_launch_wall_ns=999)):
                events.write_text(''.join(json.dumps(x)+'\n' for x in [changed,marker,entry,*missing,stop])); seal['events_sha256']=sha(events)
                (d/'background-phase-seal.json').write_text(json.dumps(seal))
                with self.assertRaises(ValueError): analyze(d)
            events.write_text(''.join(json.dumps(x)+'\n' for x in [marker,launch,entry,*missing,stop])); seal['events_sha256']=sha(events)
            (d/'background-phase-seal.json').write_text(json.dumps(seal))
            with self.assertRaises(ValueError): analyze(d)
            events.write_text(''.join(json.dumps(x)+'\n' for x in [launch,marker,entry,*missing,stop])); seal['events_sha256']=sha(events)
            (d/'background-phase-seal.json').write_text(json.dumps(seal))
            sample.write_text('changed')
            with self.assertRaises(ValueError): analyze(d)

if __name__=='__main__': unittest.main()

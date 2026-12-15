import json
from pathlib import Path
import tempfile
import unittest
from com1_lf_interval import digest, interval, load_run


class IntervalTests(unittest.TestCase):
    def setUp(self):
        self.com = b'boot\n  Running Object Detection\r\n'
        self.offset = len(self.com)-1
        self.summary = {'retired':200, 'exit':5}
        self.trace = f'com1-lf-v1 dropped=0 clock_error=false\nlf 4 10 100\nlf {self.offset} 100 200\nend 200 900 BudgetExhausted {len(self.com)}\n'

    def test_valid(self):
        result = interval(self.trace, self.com, self.summary, '  Running Object Detection')
        self.assertEqual((result['marker_retired'], result['section_retired'], result['section_elapsed_ns']), (100, 100, 700))

    def test_marker_requires_one_lf_delimited_line(self):
        marker = '  Running Object Detection'
        for terminator in (b'\n', b'\r\n'):
            transcript = b'boot\n' + marker.encode() + terminator
            trace = self.trace.replace(str(self.offset), str(len(transcript) - 1))
            trace = trace.replace(f'BudgetExhausted {len(self.com)}', f'BudgetExhausted {len(transcript)}')
            with self.subTest(terminator=terminator):
                self.assertEqual(interval(trace, transcript, self.summary, marker)['marker_lf_offset'], len(transcript) - 1)
        for invalid in (b'prefix\r' + marker.encode() + b'\n', marker.encode() + b'\r\r\n',
                        marker.encode() + b'\r'):
            transcript = b'boot\n' + invalid
            offsets = [i for i, byte in enumerate(transcript) if byte == 10]
            trace = ('com1-lf-v1 dropped=0 clock_error=false\n'
                     + ''.join(f'lf {offset} {10 if n == 0 else 100} {100 if n == 0 else 200}\n'
                               for n, offset in enumerate(offsets))
                     + f'end 200 900 BudgetExhausted {len(transcript)}\n')
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                interval(trace, transcript, self.summary, marker)

    def test_later_core_heading_fails_closed_without_running(self):
        for heading in (b'Single-Core', b'Multi-Core'):
            transcript = self.com + b'  ' + heading + b'\r\n'
            trace = self.trace.replace(f'end 200 900 BudgetExhausted {len(self.com)}',
                                       f'lf {len(transcript)-1} 150 500\nend 200 900 BudgetExhausted {len(transcript)}')
            with self.subTest(heading=heading), self.assertRaises(ValueError):
                interval(trace, transcript, self.summary, '  Running Object Detection')

    def test_ambiguous_later_running_fragment_fails_closed(self):
        transcript = self.com + b'prefix\r  Running Background Blur\n'
        trace = self.trace.replace(f'end 200 900 BudgetExhausted {len(self.com)}',
                                   f'lf {len(transcript)-1} 150 500\nend 200 900 BudgetExhausted {len(transcript)}')
        with self.assertRaises(ValueError):
            interval(trace, transcript, self.summary, '  Running Object Detection')

    def test_invalid_trace_fails_closed(self):
        for trace in (self.trace.replace('dropped=0', 'dropped=1'), self.trace.replace('clock_error=false', 'clock_error=true'), self.trace.replace('end 200', 'end 199'), self.trace.replace('BudgetExhausted', 'Halted'), self.trace + 'lf 0 1 2\n', self.trace.replace(f'lf {self.offset}', 'lf 0')):
            with self.assertRaises(ValueError):
                interval(trace, self.com, self.summary, '  Running Object Detection')
        with self.assertRaises(ValueError):
            interval(self.trace, self.com*2, self.summary, '  Running Object Detection')
        later = self.com + b'  Running Background Blur\n'
        trace = self.trace.replace(f'end 200 900 BudgetExhausted {len(self.com)}', f'lf {len(later)-1} 150 500\nend 200 900 BudgetExhausted {len(later)}')
        with self.assertRaises(ValueError):
            interval(trace, later, self.summary, '  Running Object Detection')


class RunBindingTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.run = Path(self.tmp.name) / 'run-a'
        self.run.mkdir()
        self.sha = 'a' * 64
        transcript = b'boot\n  Running Object Detection\n'
        trace = (f'com1-lf-v1 dropped=0 clock_error=false\nlf 4 10 100\n'
                 f'lf {len(transcript)-1} 100 200\nend 200 900 BudgetExhausted {len(transcript)}\n')
        self.put('com1-live.txt', transcript)
        self.put('com1-lf-trace.txt', trace.encode())
        self.put('summary.json', json.dumps({'budget': 201, 'retired': 200, 'exit': 5, 'console_sha256': digest(transcript)}).encode())
        self.put('stdout.txt', json.dumps({'budget': 201, 'retired': 200, 'exit': 'budget_exhausted', 'exit_detail': 'BudgetExhausted', 'com1_bytes': len(transcript)}).encode())
        self.put('runner-proof.json', json.dumps({'run_id': 'run-a', 'pid': 42, 'nice': -5, 'runner_sha256_before': self.sha, 'runner_sha256_after': self.sha, 'trace_sha256': digest(trace.encode()), 'transcript_sha256': digest(transcript), 'stdout_sha256': digest((self.run / 'stdout.txt').read_bytes())}).encode())
        self.put('section-observation.txt', b'pid=42 nice=-5\nrunner_exit=5\n')
        _, hashes = self.load(False)
        self.put('com1-lf-manifest.json', json.dumps({'version': 1, 'run_id': 'run-a', 'runner_sha256': self.sha, 'budget': 201, 'final_retired': 200, 'artifacts': hashes}).encode())

    def put(self, name, data):
        (self.run / name).write_bytes(data)

    def load(self, verify=True):
        return load_run(self.run, self.sha, 201, 200, '  Running Object Detection', verify)

    def test_horizon_marker_and_requested_budget(self):
        budget, retired = 1_345_220_857_754, 1_345_220_857_753
        transcript = b'  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n'
        offsets = [i for i, byte in enumerate(transcript) if byte == 10]
        trace = (f'com1-lf-v1 dropped=0 clock_error=false\nlf {offsets[0]} 10 100\n'
                 f'lf {offsets[1]} 20 200\nlf {offsets[2]} 30 300\n'
                 f'end {retired} 900 BudgetExhausted {len(transcript)}\n').encode()
        self.put('com1-live.txt', transcript)
        self.put('com1-lf-trace.txt', trace)
        self.put('summary.json', json.dumps({'budget': budget, 'retired': retired, 'exit': 5,
                                             'console_sha256': digest(transcript)}).encode())
        self.put('stdout.txt', json.dumps({'budget': budget, 'retired': retired, 'exit': 'budget_exhausted',
                                           'exit_detail': 'BudgetExhausted', 'com1_bytes': len(transcript)}).encode())
        proof = json.loads((self.run / 'runner-proof.json').read_text())
        proof.update(trace_sha256=digest(trace), transcript_sha256=digest(transcript),
                     stdout_sha256=digest((self.run / 'stdout.txt').read_bytes()))
        self.put('runner-proof.json', json.dumps(proof).encode())
        result, _ = load_run(self.run, self.sha, budget, retired, '  Running Horizon Detection', False)
        self.assertEqual((result['marker_lf_offset'], result['marker_retired'], result['final_retired'],
                          result['section_retired']), (offsets[2], 30, retired, retired - 30))
        with self.assertRaises(ValueError):
            load_run(self.run, self.sha, budget, retired + 1, '  Running Horizon Detection', False)

    def test_manifest_detects_changed_artifacts_and_run(self):
        self.assertEqual(self.load()[0]['section_retired'], 100)
        for name in ('com1-lf-trace.txt', 'com1-live.txt', 'stdout.txt', 'summary.json', 'runner-proof.json', 'section-observation.txt'):
            original = (self.run / name).read_bytes()
            self.put(name, original + b' ')
            with self.assertRaises(ValueError): self.load()
            self.put(name, original)
        moved = self.run.with_name('run-b')
        self.run.rename(moved)
        self.run = moved
        with self.assertRaises(ValueError): self.load()

    def test_semantics_reject_host_stop_and_invalid_proof_even_before_seal(self):
        stdout = json.loads((self.run / 'stdout.txt').read_text())
        for change in ({'host_stop': True}, {'exit': 'stopped', 'exit_detail': 'Shutdown'}, {'stop_reason': 'signal'}, {'budget': 202}):
            changed = json.dumps(stdout | change).encode()
            self.put('stdout.txt', changed)
            proof = json.loads((self.run / 'runner-proof.json').read_text())
            proof['stdout_sha256'] = digest(changed)
            self.put('runner-proof.json', json.dumps(proof).encode())
            with self.assertRaises(ValueError): self.load(False)
        self.put('stdout.txt', json.dumps(stdout).encode())
        proof = json.loads((self.run / 'runner-proof.json').read_text())
        proof['stdout_sha256'] = digest((self.run / 'stdout.txt').read_bytes())
        original_trace = (self.run / 'com1-lf-trace.txt').read_bytes()
        self.put('com1-lf-trace.txt', original_trace.replace(b'100 200', b'101 201'))
        self.put('runner-proof.json', json.dumps(proof).encode())
        with self.assertRaises(ValueError): self.load(False)
        self.put('com1-lf-trace.txt', original_trace)
        for change in ({'pid': 43}, {'runner_sha256_after': 'b' * 64}, {'run_id': 'run-b'}, {'nice': 0}):
            self.put('runner-proof.json', json.dumps(proof | change).encode())
            with self.assertRaises(ValueError): self.load(False)

if __name__ == '__main__':
    unittest.main()

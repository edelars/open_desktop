import contextlib
import datetime
import hashlib
import io
import unittest
import json
import tempfile
from pathlib import Path
from unittest.mock import patch
import turbo_pc_map
from turbo_pc_map import correlate, correlate_causal, correlate_detail, main_thread_pcs, main_tree, validate_bounds_mode, validate_causal_bounds, validate_horizon_transcript, validate_retired_pre, validate_sample

ANCHOR = 1_000_000_000
START = 1_400_000_000
END = 1_500_000_000

class CorrelationTests(unittest.TestCase):
    def test_horizon_never_downgrades_to_legacy(self):
        for field in ({'section': 'horizon'}, {'horizon_seen_mono_ns': 1}, {'wall_sample_offset': 60},
                      {'com1_sha256': 'x'}, {'pre': {'section': 'horizon'}}, {'post': {'section': 'horizon'}}):
            with self.assertRaises(ValueError): validate_bounds_mode(field)
            validate_bounds_mode(dict(field, mode='causal-v1'))
        validate_bounds_mode({})
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'bounds.json').write_text(json.dumps({}))
            (root / 'map.pre').write_text('background-pc-pre-v1\nsection=horizon\n')
            with patch('sys.argv', ['turbo_pc_map.py', str(root/'map.map'), str(root/'sample'), str(root/'bounds.json'), '--strict-provenance']):
                with self.assertRaisesRegex(ValueError, 'section sidecar'):
                    turbo_pc_map.main()
    def test_horizon_transcript_complete_and_ordered(self):
        data = b'  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n'
        bounds = {'pre': {'marker_offset': str(len(data) - 1)}, 'com1_sha256': hashlib.sha256(data).hexdigest()}
        validate_horizon_transcript(data, bounds)
        with self.assertRaises(ValueError):
            validate_horizon_transcript(data + b'  Running Object Remover\n', bounds)
        for bad in (data.replace(b'Background Blur', b'Other Stage'), data + b'  Running Object Remover\n'):
            with self.assertRaises(ValueError):
                validate_horizon_transcript(bad, dict(bounds, com1_sha256=hashlib.sha256(bad).hexdigest()))
        with self.assertRaises(ValueError):
            validate_horizon_transcript(data, dict(bounds, pre={'marker_offset': '0'}))
    def test_horizon_wall_60_strict_bounds(self):
        pre = dict(section='horizon', trigger='wall', sample_offset='60', pre_offset='55', pre_ns='55000000000',
                   run_id='run', pid='42', runner_sha256='runner', source_sha256='source', marker_offset='1',
                   marker_retired='2', pre_retired='3', anchor_wall='3', engine='0', arena_base='0x1000',
                   pre_mono='4', pre_seq='5', pre_gen='0')
        post = dict(pre, snapshot_retired='4', snapshot_ns='60000000000', map_sha256='map')
        bounds = dict(section='horizon', pre=pre, post=post, run_id='run', pid=42, runner_sha256='runner',
                      source_sha256='source', map_sha256='map', wall_sample_offset=60, horizon_seen_mono_ns=0,
                      pre_seen_mono_ns=59_000_000_000, start_mono_ns=60_000_000_000,
                      sample_spawn_end_mono_ns=60_100_000_000, end_mono_ns=64_000_000_000,
                      request_sent_mono_ns=64_100_000_000, post_seen_mono_ns=65_000_000_000)
        validate_causal_bounds(bounds)
        validate_causal_bounds(dict(bounds, pre=dict(pre, pre_ns='58000000000'),
                                    post=dict(post, pre_ns='58000000000', snapshot_ns='85000000000'),
                                    start_mono_ns=62_000_000_000, sample_spawn_end_mono_ns=62_000_000_000,
                                    end_mono_ns=66_000_000_000, request_sent_mono_ns=66_100_000_000,
                                    post_seen_mono_ns=67_000_000_000))
        invalid = [dict(bounds, section='unknown'), dict(bounds, section=None),
                   {k: v for k, v in bounds.items() if k != 'section'},
                   {k: v for k, v in bounds.items() if k != 'horizon_seen_mono_ns'},
                   dict(bounds, background_seen_mono_ns=0), dict(bounds, wall_sample_offset=180),
                   dict(bounds, detail_target='0x4000'), dict(bounds, start_mono_ns=59_999_999_999),
                   dict(bounds, sample_spawn_end_mono_ns=62_000_000_001),
                   dict(bounds, horizon_seen_mono_ns=59_000_000_001),
                   dict(bounds, end_mono_ns=63_499_999_999), dict(bounds, run_id='wrong')]
        for change in (dict(section='background'), dict(trigger='retired'), dict(target_delta='1'),
                       dict(detail_target='0x4000'), dict(pre_ns='54999999999'), dict(pre_ns='58000000001')):
            invalid.append(dict(bounds, pre=dict(pre, **change)))
        invalid.append(dict(bounds, pre={k: v for k, v in pre.items() if k != 'section'}))
        for change in (dict(section='background'), dict(trigger='retired'), dict(snapshot_ns='59999999999'),
                       dict(snapshot_ns='85000000001'), dict(detail_sha256='bad'), dict(pid='43')):
            invalid.append(dict(bounds, post=dict(post, **change)))
        invalid.append(dict(bounds, post={k: v for k, v in post.items() if k != 'section'}))
        for case in invalid:
            with self.subTest(case=case):
                with self.assertRaises((ValueError, KeyError)): validate_causal_bounds(case)

    def test_remover_strict_proof_and_transcript(self):
        data = b'  Running Object Detection\n  Running Background Blur\n  Running Horizon Detection\n  Running Object Remover\n'
        pre = dict(section='object_remover', trigger='wall', sample_offset='60', pre_offset='55', pre_ns='55000000000',
                   run_id='run', pid='42', runner_sha256='runner', source_sha256='source', marker_offset=str(len(data)-1),
                   marker_retired='2', pre_retired='3', anchor_wall='3', engine='0', arena_base='0x1000',
                   pre_mono='4', pre_seq='5', pre_gen='0')
        post = dict(pre, snapshot_retired='4', snapshot_ns='85000000000', map_sha256='map')
        bounds = dict(mode='causal-v1', section='object_remover', pre=pre, post=post, run_id='run', pid=42,
                      runner_sha256='runner', source_sha256='source', map_sha256='map', wall_sample_offset=60,
                      object_remover_seen_mono_ns=0, pre_seen_mono_ns=59_000_000_000,
                      start_mono_ns=60_000_000_000, sample_spawn_end_mono_ns=60_100_000_000,
                      end_mono_ns=64_000_000_000, request_sent_mono_ns=64_100_000_000,
                      post_seen_mono_ns=65_000_000_000, com1_sha256=hashlib.sha256(data).hexdigest())
        validate_bounds_mode(bounds); validate_causal_bounds(bounds); validate_horizon_transcript(data, bounds)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); (root / 'bounds.json').write_text(json.dumps(bounds))
            with patch('sys.argv', ['turbo_pc_map.py', str(root/'map.map'), str(root/'sample'), str(root/'bounds.json')]):
                with self.assertRaisesRegex(ValueError, 'requires strict provenance'): turbo_pc_map.main()
        for field in ({'section':'object_remover'}, {'object_remover_seen_mono_ns':0}, {'pre':{'section':'object_remover'}}):
            with self.assertRaises(ValueError): validate_bounds_mode(field)
        for bad in (data.replace(b'  Running Background Blur\n', b''), data.replace(b'  Running Horizon Detection\n', b''),
                    data + b'  Running HDR\n', data + b'  Running Object Remover\n', data + b'partial'):
            with self.assertRaises(ValueError):
                validate_horizon_transcript(bad, dict(bounds, com1_sha256=hashlib.sha256(bad).hexdigest()))
        invalid = [dict(bounds, horizon_seen_mono_ns=0), dict(bounds, background_seen_mono_ns=0),
                   {k:v for k,v in bounds.items() if k != 'object_remover_seen_mono_ns'},
                   dict(bounds, section='horizon'), dict(bounds, wall_sample_offset=180),
                   dict(bounds, pre=dict(pre, section='horizon')), dict(bounds, post=dict(post, section='horizon')),
                   dict(bounds, pre=dict(pre, pre_ns='54999999999')), dict(bounds, post=dict(post, snapshot_ns='85000000001')),
                   dict(bounds, pre=dict(pre, detail_target='0x4000')), dict(bounds, pre=dict(pre, trigger='retired')),
                   dict(bounds, start_mono_ns=62_000_000_001), dict(bounds, request_sent_mono_ns=64_099_999_999)]
        for bad in invalid:
            with self.subTest(bad=bad):
                with self.assertRaises((ValueError, KeyError)): validate_causal_bounds(bad)

    def test_wall_450_exact_boundaries_and_provenance(self):
        pre = dict(trigger='wall', sample_offset='450', pre_offset='445', pre_ns='445000000000',
                   run_id='run', pid='42', runner_sha256='runner', source_sha256='source', marker_offset='1',
                   marker_retired='2', pre_retired='3', anchor_wall='3', engine='0', arena_base='0x1000',
                   pre_mono='4', pre_seq='5', pre_gen='0')
        post = dict(pre, snapshot_retired='4', snapshot_ns='475000000000', map_sha256='map')
        bounds = dict(pre=pre, post=post, run_id='run', pid=42, runner_sha256='runner', source_sha256='source',
                      map_sha256='map', wall_sample_offset=450, background_seen_mono_ns=0,
                      pre_seen_mono_ns=449_000_000_000, start_mono_ns=450_000_000_000,
                      sample_spawn_end_mono_ns=450_100_000_000, end_mono_ns=454_000_000_000,
                      request_sent_mono_ns=454_100_000_000, post_seen_mono_ns=455_000_000_000)
        validate_causal_bounds(bounds)
        for ns in ('444999999999', '448000000001'):
            with self.assertRaises(ValueError): validate_causal_bounds(dict(bounds, pre=dict(pre,pre_ns=ns), post=dict(post,pre_ns=ns)))
        validate_causal_bounds(dict(bounds, pre=dict(pre,pre_ns='448000000000'), post=dict(post,pre_ns='448000000000')))
        for changed in (dict(snapshot_ns='475000000001'), dict(sample_offset='180'), dict(pre_offset='175')):
            with self.assertRaises(ValueError): validate_causal_bounds(dict(bounds,post=dict(post,**changed)))
        for changed in (dict(start_mono_ns=449_999_999_999), dict(sample_spawn_end_mono_ns=452_000_000_001), dict(wall_sample_offset=315)):
            with self.assertRaises(ValueError): validate_causal_bounds(dict(bounds,**changed))

    def test_wall_180_bounds_and_sidecar_binding(self):
        pre = dict(trigger='wall', sample_offset='180', pre_offset='175', pre_ns='175000000000',
                   run_id='run', pid='42', runner_sha256='runner', source_sha256='source',
                   marker_offset='1', marker_retired='2', pre_retired='3', anchor_wall='3', engine='0',
                   arena_base='0x1000', pre_mono='4', pre_seq='5', pre_gen='0')
        post = dict(pre, snapshot_retired='4', snapshot_ns='185000000000', map_sha256='map')
        bounds = dict(pre=pre, post=post, run_id='run', pid=42, runner_sha256='runner', source_sha256='source',
                      map_sha256='map', wall_sample_offset=180, background_seen_mono_ns=0,
                      pre_seen_mono_ns=179_000_000_000, start_mono_ns=180_000_000_000,
                      sample_spawn_end_mono_ns=180_100_000_000,
                      end_mono_ns=184_000_000_000, request_sent_mono_ns=184_100_000_000,
                      post_seen_mono_ns=185_000_000_000)
        validate_causal_bounds(bounds)
        for change in (dict(wall_sample_offset=315), dict(start_mono_ns=179_999_999_999),
                       dict(start_mono_ns=182_000_000_001), dict(end_mono_ns=188_000_000_001)):
            with self.assertRaises(ValueError): validate_causal_bounds(dict(bounds, **change))
        for change in (dict(pre_ns='178000000001'), dict(sample_offset='315'), dict(trigger='retired')):
            with self.assertRaises((ValueError, KeyError)): validate_causal_bounds(dict(bounds, post=dict(post, **change)))
        pre_bytes = ('background-pc-pre-v1\n' + ' '.join(f'{k}={v}' for k,v in pre.items()) + '\n').encode()
        ready_bytes = ('background-pc-snapshot-v2\n' + ' '.join(f'{k}={v}' for k,v in post.items()) + '\n').encode()
        sealed = dict(bounds, pre_sha256=hashlib.sha256(pre_bytes).hexdigest(), ready_sha256=hashlib.sha256(ready_bytes).hexdigest())
        validate_causal_bounds(sealed, pre_bytes, ready_bytes)
        with self.assertRaises(ValueError): validate_causal_bounds(sealed, pre_bytes, ready_bytes + b' ')

    def test_retired_trigger_exact_and_overshoot(self):
        pre = dict(trigger='retired', target_delta='20750000000', max_overshoot='10000000', post_limit='21089273976', marker_retired='10', pre_retired='20750000010', pre_overshoot='0')
        validate_retired_pre(pre)
        for change in (dict(pre_retired='20750000009'), dict(pre_retired='20760000011', pre_overshoot='10000001'),
                       dict(pre_overshoot='1'), dict(trigger='wall')):
            with self.assertRaises(ValueError): validate_retired_pre(dict(pre, **change))
        pre.update(run_id='run', pid='42', runner_sha256='runner', source_sha256='source',
                   marker_offset='1', anchor_wall='3', engine='0', arena_base='0x1000',
                   pre_mono='4', pre_seq='5', pre_gen='0', pre_ns='1')
        post = dict(pre, snapshot_retired='20800000010', snapshot_ns='2', map_sha256='map')
        bounds = dict(pre=pre, post=post, run_id='run', pid=42, runner_sha256='runner', source_sha256='source',
                      map_sha256='map', pre_seen_mono_ns=1, start_mono_ns=2, end_mono_ns=3,
                      request_sent_mono_ns=100_000_003, post_seen_mono_ns=100_000_004)
        validate_causal_bounds(bounds)
        for change in (dict(snapshot_retired='21089273987'), dict(trigger='wall'), dict(snapshot_ns='0')):
            with self.assertRaises(ValueError): validate_causal_bounds(dict(bounds, post=dict(post, **change)))

    def test_detail_join_excludes_mutable_and_unowned_words(self):
        header = 'pc-detail-v1 pid=42 engine=0 target=0x4000 dropped=0 anchor_wall_ns=1000 runner_sha256=abc source_sha256=src'
        detail = [header, 'capture 0 0 0x1010 0x4000 4', 'region 0x4000 1 3', 'mutable-link 2',
                  'guest-bytes 90909090', 'word 0 0x00000000', 'word 1 0x00000000',
                  'word 2 0x00000000', 'word 3 0x00000000', 'end-capture', 'end-detail']
        event = 'block 0 0 1000 100 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        bounds = dict(pid=42, runner_sha256='abc', source_sha256='src', post=dict(detail_target='0x4000', engine='0', anchor_wall='1000'))
        owner = ('block', 0x1010, 0x1020, 0x4000, 0x4004, 8, 'User', 'Tso', 0, 0)
        owners = {0x1010:owner, 0x1014:owner, 0x1018:owner, 0x101c:owner, 0x1020:('unknown',)}
        result = correlate_detail(detail, ['header',event], owners, bounds)
        self.assertEqual([result[p][0] for p in owners], ['excluded','region','excluded','excluded','unknown'])
        for changed in (detail[:-1], [*detail[:4], 'guest-bytes 90', *detail[5:]],
                        [*detail[:3], 'region 0x4001 2 4', *detail[3:]],
                        [detail[0], 'capture 0 1 0x1010 0x4000 4', *detail[2:]],
                        [detail[0], 'capture 0 0 0x1014 0x4000 4', *detail[2:]],
                        [detail[0].replace('target=0x4000', 'target=0x4001'), *detail[1:]]):
            with self.assertRaises(ValueError): correlate_detail(changed, ['header',event], owners, bounds)
        self.assertEqual(correlate_detail(detail, ['header'], owners, bounds)[0x1014], ('unknown',))

    def test_bounds_mode_fails_closed(self):
        validate_bounds_mode({})
        validate_bounds_mode({'mode': 'causal-v1'})
        with self.assertRaises(ValueError): validate_bounds_mode({'mode': 'causual-v1'})

    def test_causal_proof_rejects_reordered_watcher_times_and_identity(self):
        pre = dict(run_id='run', pid='42', runner_sha256='runner', source_sha256='source',
                   marker_offset='1', marker_retired='2', anchor_wall='3', engine='0',
                   arena_base='0x1000', pre_mono='4', pre_seq='5', pre_gen='0')
        post = dict(pre, map_sha256='map')
        bounds = dict(pre=pre, post=post, run_id='run', pid=42, runner_sha256='runner',
                      source_sha256='source', map_sha256='map', pre_seen_mono_ns=1,
                      start_mono_ns=2, end_mono_ns=3, request_sent_mono_ns=100_000_003,
                      post_seen_mono_ns=100_000_004)
        validate_causal_bounds(bounds)
        for changed in (dict(pre_seen_mono_ns=4), dict(request_sent_mono_ns=2),
                        dict(post_seen_mono_ns=100_000_002), dict(run_id='other')):
            with self.assertRaises(ValueError): validate_causal_bounds(dict(bounds, **changed))
        pre_bytes = ('background-pc-pre-v1\n' + ' '.join(f'{k}={v}' for k, v in pre.items()) + '\n').encode()
        ready_bytes = ('background-pc-snapshot-v2\n' + ' '.join(f'{k}={v}' for k, v in post.items()) + '\n').encode()
        sealed = dict(bounds, pre_sha256=hashlib.sha256(pre_bytes).hexdigest(), ready_sha256=hashlib.sha256(ready_bytes).hexdigest())
        validate_causal_bounds(sealed, pre_bytes, ready_bytes)
        with self.assertRaises(ValueError): validate_causal_bounds(sealed, pre_bytes + b' ', ready_bytes)

    def test_causal_interval_uses_monotonic_sequence_not_wall_clock(self):
        header = 'pc-map-v1 pid=42 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 anchor_wall_ns=1000 dropped=0 runner_sha256=abc source_sha256=src'
        before = 'block 0 0 1000000000 100 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        footer = 'end wall_ns=2000000000 mono_ns=500'
        pre = {'anchor_wall':'1000', 'engine':'0', 'arena_base':'0x1000', 'pre_mono':'200', 'pre_seq':'1', 'pre_gen':'0'}
        post = dict(pre, post_mono='400', post_seq='1', post_gen='0')
        self.assertEqual(correlate_causal([header, before, footer], [0x1010], pre, post, 42, 'abc', 'src')[0x1010][0], 'block')
        reset = 'reset 1 1 1 300'
        self.assertEqual(correlate_causal([header, before, reset, footer], [0x1010], pre, dict(post, post_seq='2', post_gen='1'), 42, 'abc', 'src')[0x1010], ('ambiguous',))
        overlap = 'block 1 0 1 300 0x1010 0x1020 0x5000 0x5004 0x9 User Tso'
        self.assertEqual(correlate_causal([header, before, overlap, footer], [0x1010], pre, dict(post, post_seq='2'), 42, 'abc', 'src')[0x1010], ('ambiguous',))
        with self.assertRaises(ValueError):
            correlate_causal([header, before, footer], [0x1010], pre, dict(post, post_mono='199'), 42, 'abc', 'src')
        with self.assertRaises(ValueError):
            correlate_causal([header, before, footer], [0x1010], pre, dict(post, pre_seq='2'), 42, 'abc', 'src')
        with self.assertRaises(ValueError):
            correlate_causal([header, before, footer], [0x1010], pre, post, 42, 'abc', 'wrong')

    def test_causal_retained_history_after_pre_is_unknown(self):
        header = 'pc-map-v1 pid=42 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 anchor_wall_ns=1000 dropped=2 runner_sha256=abc source_sha256=src'
        event = 'block 2 0 3000 300 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        footer = 'end wall_ns=4000 mono_ns=500'
        pre = {'anchor_wall':'1000', 'engine':'0', 'arena_base':'0x1000', 'pre_mono':'200', 'pre_seq':'1', 'pre_gen':'0'}
        post = dict(pre, post_mono='400', post_seq='3', post_gen='0')
        self.assertEqual(correlate_causal([header, event, footer], [0x1010], pre, post, 42, 'abc', 'src')[0x1010], ('unknown',))
    def test_main_thread_counts_all_direct_branches_and_sums_duplicate_pc(self):
        sample = '''Call graph:
    10 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)
    + 1 ???  (in <unknown binary>)  [0x1010]
    + 2 ???  (in <unknown binary>)  [0x1010]
    + 3 ???  (in <unknown binary>)  [0x1020]
    + 4 named  (in runner)  [0x5000]
    +   4 nested  (in runner)  [0x6000]
    10 Thread_2
      10 other  [0x7777]
'''
        self.assertEqual(main_thread_pcs(sample), (10, {0x1010: 3, 0x1020: 3}))
        with self.assertRaises(ValueError):
            main_thread_pcs(sample.replace('    10 Thread_1', '    11 Thread_1'))
        with self.assertRaises(ValueError):
            main_thread_pcs(sample.replace('[0x1020]', 'missing'))

    def test_exclusive_main_tree_counts_self_and_root_only_matches_root_mode(self):
        sample = '''Call graph:
    10 Thread_1 DispatchQueue_1: com.apple.main-thread  (serial)
    + 6 ???  (in <unknown binary>)  [0x1010]
    + 4 named  (in runner)
    10 Thread_2
'''
        self.assertEqual(main_thread_pcs(sample), (10, {0x1010: 6}))
        self.assertEqual(main_tree(sample)[:2], (10, {0x1010: 6}))

    def test_exclusive_nested_anonymous_frames_under_named_root_sum_duplicate_pc(self):
        sample = '''Call graph:
    10 Thread_1 DispatchQueue_1: com.apple.main-thread  (serial)
    + 10 named_root  (in runner)
    + ! 6 ???  (in <unknown binary>)  [0x1010]
    + !   4 named_child  (in runner)
    + ! 4 ???  (in <unknown binary>)  [0x1010]
    10 Thread_2
'''
        self.assertEqual(main_thread_pcs(sample), (10, {}))
        total, anonymous, named_exclusive, _ = main_tree(sample)
        self.assertEqual((total, anonymous, named_exclusive), (10, {0x1010: 6}, {'named_child  (in runner)': 4}))

    def test_exclusive_main_tree_rejects_inconsistent_or_incomplete_counts(self):
        count_mismatch = '''Call graph:
    10 Thread_1 DispatchQueue_1: com.apple.main-thread  (serial)
    + 9 named  (in runner)
    10 Thread_2
'''
        child_exceeds_parent = '''Call graph:
    10 Thread_1 DispatchQueue_1: com.apple.main-thread  (serial)
    + 10 parent  (in runner)
    + ! 11 child  (in runner)
    10 Thread_2
'''
        for sample in (count_mismatch, child_exceeds_parent):
            with self.subTest(sample=sample), self.assertRaises(ValueError):
                main_tree(sample)

    def test_anonymous_frame_with_multiple_addresses_is_rejected(self):
        sample = '''Call graph:
    10 Thread_1 DispatchQueue_1: com.apple.main-thread  (serial)
    + 10 ???  (in <unknown binary>)  [0x1010, 0x1020]
    10 Thread_2
'''
        with self.assertRaisesRegex(ValueError, 'multiple addresses'):
            main_thread_pcs(sample)
        with self.assertRaisesRegex(ValueError, 'multiple addresses'):
            main_tree(sample)
        for address_text in ('[0x1010oops]', '[0x1010, junk]'):
            malformed = sample.replace('[0x1010, 0x1020]', address_text)
            with self.subTest(address_text=address_text), self.assertRaisesRegex(ValueError, 'malformed'):
                main_thread_pcs(malformed)
            with self.subTest(tree_address_text=address_text), self.assertRaisesRegex(ValueError, 'malformed'):
                main_tree(malformed)

    def test_cli_exclusive_mode_is_explicit_and_root_mode_is_unchanged(self):
        launch = datetime.datetime.fromisoformat('2026-12-11T15:00:00-03:00')
        observed = datetime.datetime.fromisoformat('2026-12-11T15:01:00-03:00')
        launch_ns = int(launch.timestamp() * 1_000_000_000)
        start_ns = int(observed.timestamp() * 1_000_000_000)
        sample = (f'Process: od-runner [42]\nLaunch Time: {launch:%Y-%m-%d %H:%M:%S.%f %z}\n'
                  f'Date/Time: {observed:%Y-%m-%d %H:%M:%S.%f %z}\n'
                  'Sort by top of stack, same collapsed (when >= 5):\nCall graph:\n'
                  '    10 Thread_1 DispatchQueue_1: com.apple.main-thread  (serial)\n'
                  '    + 10 named_root  (in runner)\n'
                  '    + ! 6 ???  (in <unknown binary>)  [0x1010]\n'
                  '    + !   4 named_child  (in runner)\n'
                  '    + ! 4 ???  (in <unknown binary>)  [0x1010]\n'
                  '    10 Thread_2\n').encode()
        start_mono = 60_000_000_000
        end_mono = 61_000_000_000
        end_ns = start_ns + 1_000_000_000
        footer_ns = end_ns + 200_000_000
        event_ns = start_ns - 200_000_000
        event_mono = event_ns - launch_ns
        map_bytes = (f'pc-map-v1 pid=42 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 anchor_wall_ns={launch_ns} dropped=0 runner_sha256=abc\n'
                     f'block 0 0 {event_ns} {event_mono} 0x1010 0x1020 0x4000 0x4004 0x8 User Tso\n'
                     f'end wall_ns={footer_ns} mono_ns={end_mono + 200_000_000}\n').encode()
        bounds = {'pid': 42, 'runner_sha256': 'abc', 'runner_launch_wall_ns': launch_ns,
                  'sample_sha256': hashlib.sha256(sample).hexdigest(), 'anchor_wall_ns': launch_ns,
                  'anchor_mono_ns': 0, 'start_wall_ns': start_ns, 'end_wall_ns': end_ns,
                  'start_mono_ns': start_mono, 'end_mono_ns': end_mono}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'map').write_bytes(map_bytes)
            (root / 'sample').write_bytes(sample)
            (root / 'bounds.json').write_text(json.dumps(bounds))
            for extra, expected in (([], 'main_total=10 mapped=0'),
                                    (['--exclusive-main-pcs'], 'mode=exclusive-main-pcs main_total=10 mapped=6')):
                output = io.StringIO()
                argv = ['turbo_pc_map.py', str(root/'map'), str(root/'sample'), str(root/'bounds.json'), *extra]
                with patch('sys.argv', argv), contextlib.redirect_stdout(output):
                    turbo_pc_map.main()
                self.assertIn(expected, output.getvalue())

    def test_source_hash_is_checked_when_requested(self):
        header = f'pc-map-v1 pid=42 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 anchor_wall_ns={ANCHOR} dropped=0 runner_sha256=abc source_sha256=source'
        footer = 'end wall_ns=2000000000 mono_ns=1000000000'
        event = 'block 0 0 1100000000 100000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        with self.assertRaises(ValueError):
            correlate([header, event, footer], [0x1010], START, END, 42, 'abc', ANCHOR, START-ANCHOR, END-ANCHOR, 'wrong')
    def run_map(self, events, pcs=(0x1010,), start=START, end=END, dropped=0):
        header = f'pc-map-v1 pid=42 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 anchor_wall_ns={ANCHOR} dropped={dropped} runner_sha256=abc'
        footer = 'end wall_ns=2000000000 mono_ns=1000000000'
        return correlate([header, *events, footer], pcs, start, end, 42, 'abc', ANCHOR, start-ANCHOR, end-ANCHOR)

    def test_endpoints_stubs_and_padding(self):
        event = 'block 0 0 1100000000 100000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        result = self.run_map([event], (0x100f, 0x1010, 0x101f, 0x1020))
        self.assertEqual([result[x][0] for x in (0x100f, 0x1010, 0x101f, 0x1020)], ['unknown', 'block', 'block', 'unknown'])

    def test_reset_and_reuse_within_clock_margin_are_ambiguous(self):
        before = 'block 0 0 1100000000 100000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        reset = 'reset 1 1 1540000000 540000000'
        after = 'block 2 1 1550000000 550000000 0x1010 0x1020 0x5000 0x5004 0x9 Supervisor Relaxed'
        self.assertEqual(self.run_map([before, reset, after])[0x1010], ('ambiguous',))
        self.assertEqual(self.run_map([before, 'block 1 0 1540000000 540000000 0x1010 0x1020 0x5000 0x5004 0x9 User Tso'])[0x1010], ('ambiguous',))
        late_publication = 'block 0 0 1350000000 350000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        self.assertEqual(self.run_map([late_publication])[0x1010], ('ambiguous',))

    def test_reuse_before_window_and_truncation(self):
        reset = 'reset 10 1 1050000000 50000000'
        event = 'block 11 1 1100000000 100000000 0x1010 0x1020 0x5000 0x5004 0x9 User Tso'
        self.assertEqual(self.run_map([reset, event], dropped=10)[0x1010][3], 0x5000)
        self.assertEqual(self.run_map([event], start=1150000000, dropped=11)[0x1010], ('unknown',))
        self.assertEqual(self.run_map([reset], dropped=10)[0x1010], ('unknown',))

    def test_clock_and_history_errors(self):
        before = 'block 0 0 1100000000 100000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        with self.assertRaises(ValueError):
            self.run_map(['block 0 0 1100000000 9999999999 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'])
        with self.assertRaises(ValueError):
            self.run_map(['block 10 0 1100000000 100000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'])
        with self.assertRaises(ValueError):
            self.run_map([before, 'block 1 2 1150000000 150000000 0x1020 0x1030 0x5000 0x5004 0x9 User Tso'])
        with self.assertRaises(ValueError):
            self.run_map([before, 'block 1 0 1150000000 90000000 0x1020 0x1030 0x5000 0x5004 0x9 User Tso'])

    def test_footer_must_be_unique_and_last(self):
        header = f'pc-map-v1 pid=42 engine=0 arena_base=0x1000 arena_size=4096 stubs_end=0x1010 anchor_wall_ns={ANCHOR} dropped=0 runner_sha256=abc'
        footer = 'end wall_ns=2000000000 mono_ns=1000000000'
        event = 'block 0 0 1100000000 100000000 0x1010 0x1020 0x4000 0x4004 0x8 User Tso'
        for tail in ([footer, footer], [footer, event]):
            with self.assertRaises(ValueError):
                correlate([header, *tail], [0x1010], START, END, 42, 'abc', ANCHOR, START-ANCHOR, END-ANCHOR)

    def test_sample_digest_and_pid(self):
        sample = b'Process: od-runner [42]\nLaunch Time: 2026-12-11 15:00:00.000 -0300\nDate/Time: 2026-12-11 15:01:00.000 -0300\nSort by top of stack, same collapsed (when >= 5):\n'
        import datetime
        launch = int(datetime.datetime.fromisoformat('2026-12-11T15:00:00-03:00').timestamp()*1e9)
        start = launch + 60_000_000_000
        bounds = {'pid':42, 'sample_sha256':hashlib.sha256(sample).hexdigest(), 'runner_launch_wall_ns':launch, 'start_wall_ns':start, 'end_wall_ns':start+4_000_000_000}
        validate_sample(sample, bounds)
        with self.assertRaises(ValueError):
            validate_sample(sample+b'x', bounds)
        with self.assertRaises(ValueError):
            validate_sample(sample, dict(bounds, pid=43))
        with self.assertRaises(ValueError):
            validate_sample(sample, dict(bounds, runner_launch_wall_ns=launch+20_000_000_000))

if __name__ == '__main__':
    unittest.main()

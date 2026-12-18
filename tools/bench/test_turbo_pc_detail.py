import unittest
from turbo_pc_detail import parse_detail, describe

HEADER = 'pc-detail-v1 pid=42 engine=0 target=0x4000 dropped=0 anchor_wall_ns=1000 runner_sha256=abc source_sha256=def'
MAP_HEADER = {'pid':'42', 'engine':'0', 'anchor_wall_ns':'1000', 'runner_sha256':'abc', 'source_sha256':'def'}
DETAIL = [HEADER, 'capture 12 3 0x1010 0x4000 5', 'region 0x4000 1 3', 'region 0x4001 3 3', 'region 0x4002 3 4', 'mutable-link 2', 'word 0 0x00000001', 'word 1 0x00000002', 'word 2 0x00000003', 'word 3 0x00000004', 'word 4 0x00000005', 'end-capture', 'end-detail']
BLOCK = ('block', 0x1010, 0x1024, 0x4000, 0x4005, 7, 'User', 'Tso', 12, 3)

class DetailTests(unittest.TestCase):
    def test_regions_zero_emission_tail_and_patch(self):
        captures = parse_detail(DETAIL, MAP_HEADER)
        with_bytes = DETAIL[:6] + ['guest-bytes 9090909090'] + DETAIL[6:]
        self.assertEqual(next(iter(parse_detail(with_bytes, MAP_HEADER).values()))['guest_bytes'], b'\x90' * 5)
        with self.assertRaises(ValueError): parse_detail(DETAIL[:6] + ['guest-bytes 90', 'guest-bytes 90'] + DETAIL[6:], MAP_HEADER)
        self.assertEqual(describe(0x1010, BLOCK, captures)[0], 'shared-or-unknown')
        self.assertEqual(describe(0x1014, BLOCK, captures), ('emission', 0x4000, 1, 3, 1, '0x2'))
        self.assertEqual(describe(0x1018, BLOCK, captures)[-1], 'mutable-link')
        self.assertEqual(describe(0x101c, BLOCK, captures)[1], 0x4002)
        self.assertEqual(describe(0x1020, BLOCK, captures)[0], 'shared-or-unknown')
        self.assertEqual(describe(0x1015, BLOCK, captures)[0], 'unknown-detail')

    def test_identity_reuse_and_bad_history(self):
        captures = parse_detail(DETAIL, MAP_HEADER)
        self.assertEqual(describe(0x1014, BLOCK[:-1] + (4,), captures), ('unknown-detail',))
        self.assertEqual(describe(0x1014, ('ambiguous',), captures), ('ambiguous',))
        corrupt_end = BLOCK[:4] + (0x4002,) + BLOCK[5:]
        self.assertEqual(describe(0x1014, corrupt_end, captures), ('unknown-detail',))
        below = DETAIL.copy(); below[2] = 'region 0x3fff 1 3'
        nonmonotonic = DETAIL.copy(); nonmonotonic[3] = 'region 0x4000 3 3'
        for broken in (below, nonmonotonic):
            with self.assertRaises(ValueError):
                parse_detail(broken, MAP_HEADER)
        for lines in (DETAIL[:-2], DETAIL + ['end-detail'], DETAIL[:-1] + DETAIL[1:], [HEADER.replace('0x4000', '0x5000'), *DETAIL[1:]]):
            with self.assertRaises(ValueError):
                parse_detail(lines, MAP_HEADER)
        for altered in (dict(MAP_HEADER, pid='43'), dict(MAP_HEADER, anchor_wall_ns='1001'), dict(MAP_HEADER, source_sha256='stale'), dict(MAP_HEADER, runner_sha256='stale')):
            with self.assertRaises(ValueError):
                parse_detail(DETAIL, altered)

if __name__ == '__main__':
    unittest.main()

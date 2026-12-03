import ctypes
import importlib.util
import os
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('probe', os.path.join(os.path.dirname(__file__), 's11_27_namespace_probe.py'))
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


class ProbeTests(unittest.TestCase):
    def test_direct_return_and_sticky_failure(self):
        values = iter([0, 5, 0])
        def invoke(_fd, flags):
            self.assertEqual(flags, 3)
            ctypes.set_errno(42)
            return next(values)
        obs = probe.Observations(invoke)
        for scenario in ('one', 'two', 'three'):
            obs.sync(1, scenario)
        self.assertTrue(obs.failed)
        self.assertEqual([r['raw_return'] for r in obs.results], [0, 5, 0])
        self.assertEqual(obs.results[1]['errno_after'], 42)
        self.assertEqual(obs.results[1]['errno_sentinel'], probe.SENTINEL)

    def test_zero_result_is_not_durable_ack(self):
        with tempfile.TemporaryDirectory() as parent:
            root = os.path.join(os.path.realpath(parent), 'probe')
            result = probe.run(root, lambda _fd, _flags: 0)
            self.assertFalse(result['any_sync_failed'])
            self.assertFalse(result['durable_ack_proven'])
            self.assertTrue(all(result['checks'].values()))

    def test_root_rejections(self):
        with tempfile.TemporaryDirectory() as parent:
            parent = os.path.realpath(parent)
            with self.assertRaises(ValueError):
                probe.validate_root(parent)
            with self.assertRaises(ValueError):
                probe.validate_root('relative')
            os.symlink(parent, os.path.join(parent, 'link'))
            with self.assertRaises(ValueError):
                probe.validate_root(os.path.join(parent, 'link', 'new'))

    def test_cross_volume_rejected(self):
        with patch.object(probe.os, 'fstat', side_effect=[type('S', (), {'st_dev': 1})(), type('S', (), {'st_dev': 2})()]):
            with self.assertRaises(ValueError):
                probe.same_volume(1, 2)

    def test_dry_run_never_invokes_sync_or_creates_root(self):
        with tempfile.TemporaryDirectory() as parent:
            root = os.path.join(os.path.realpath(parent), 'new')
            with patch.object(probe.sys, 'argv', ['probe', '--root', root]), patch.object(probe, 'run', side_effect=AssertionError):
                self.assertEqual(probe.main(), 0)
            self.assertFalse(os.path.exists(root))


if __name__ == '__main__':
    unittest.main()

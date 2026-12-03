#!/usr/bin/env python3
"""Host-only Control v3 process tests using the real ABI and generated firmware.

Run after building debug od-vmhost/od-host: python3 tests/system/vmhost_control_v3_product_smoke.py
The temporary app layout and ad-hoc signature supply a resource location only;
no tools admission or publisher trust is asserted.
"""
import fcntl
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / 'apps/.build/debug/od-vmhost'


def frame(kind, request, payload):
    return struct.pack('<4sHHII', b'ODCP', 3, kind, request, len(payload)) + payload


def recv_exact(sock, count):
    data = b''
    while len(data) < count:
        part = sock.recv(count - len(data))
        if not part:
            raise EOFError('unexpected control EOF')
        data += part
    return data


def receive(sock):
    magic, version, kind, ident, size = struct.unpack('<4sHHII', recv_exact(sock, 16))
    assert magic == b'ODCP' and version == 3
    return kind, ident, recv_exact(sock, size)


def config(memory=256):
    return struct.pack('<IIHHBBBBBBH', 64, memory, 1, 1, 0, 0, 0, 0, 0, 0, 0) + bytes(4 * 256 + 8 * 68) + bytes(8)


class Host:
    def __init__(self, binary, bundle):
        self.sock, child = socket.socketpair()
        self.sock.settimeout(20)
        child.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1024)
        dup = fcntl.fcntl(child.fileno(), fcntl.F_DUPFD, 10)
        try:
            self.pid = os.posix_spawn(str(binary), [str(binary), '--control-v3', '--socket-fd', '3', '--bundle', str(bundle)], os.environ,
                                      file_actions=[(os.POSIX_SPAWN_DUP2, dup, 3)])
        finally:
            os.close(dup)
            child.close()
        self.waited = False

    def send(self, kind, ident, payload):
        self.sock.sendall(frame(kind, ident, payload))

    def wait(self):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.waited = True
                return os.waitstatus_to_exitcode(status)
            time.sleep(0.01)
        raise TimeoutError('VMHost did not exit')

    def close(self):
        self.sock.close()
        if not self.waited:
            os.kill(self.pid, 9)
            os.waitpid(self.pid, 0)

    def hello(self, required=1, optional=0, media=0):
        self.send(1, 0, struct.pack('<IIIIIIQ', 64, required, optional, 0, 0x10000, media, 0))
        return receive(self.sock)


class ProductRoute(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory(prefix='od-v3-')
        root = Path(cls.temp.name)
        cls.app = root / 'OpenDesktop.app'
        cls.binary = cls.app / 'Contents/Helpers/od-vmhost'
        cls.binary.parent.mkdir(parents=True)
        shutil.copy2(BINARY, cls.binary)
        subprocess.run(['codesign', '--force', '--sign', '-', str(cls.binary)], check=True, capture_output=True)
        firmware = cls.app / 'Contents/Resources/Firmware/firmware.bin'
        firmware.parent.mkdir(parents=True)
        subprocess.run(['python3', str(ROOT / 'tools/build/build_firmware.py'), '--smoke', '--out', str(firmware)], check=True, capture_output=True)
        cls.bundle = root / 'machine.odvm'
        cls.bundle.mkdir()

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def setUp(self):
        self.host = Host(self.binary, self.bundle)

    def tearDown(self):
        self.host.close()

    def handshake(self):
        kind, ident, p = self.host.hello()
        self.assertEqual((kind, ident), (2, 0))
        self.assertEqual(struct.unpack('<IIIIIIQ', p)[:3], (64, 1, 0x10000))
        self.assertEqual(struct.unpack_from('<II', p, 16), (0, 0))

    def test_replay_and_unselected_tools(self):
        self.handshake()
        self.host.send(3, 1, config())
        kind, ident, p = receive(self.host.sock)
        self.assertEqual((kind, ident, struct.unpack('<HHIQQ', p)), (64, 1, (3, 0, 0, 1, 0)))
        self.host.send(3, 1, config(258))
        self.assertEqual(struct.unpack('<HHIQQ', receive(self.host.sock)[2])[1], 2)
        self.host.send(4, 2, struct.pack('<QH6x', 1, 1) + b'a')
        self.assertEqual(struct.unpack_from('<I', receive(self.host.sock)[2])[0], 7)
        self.host.send(9, 3, struct.pack('<QQ', 0, 1))
        self.assertEqual(receive(self.host.sock)[:2], (64, 3))
        self.assertEqual(self.host.wait(), 0)

    def test_start_then_stop_before_output_fence(self):
        self.handshake()
        self.host.send(3, 1, config())
        receive(self.host.sock)
        self.host.sock.sendall(frame(6, 2, struct.pack('<QQQ', 0, 1, 0)) + frame(9, 3, struct.pack('<QQ', 0, 1)))
        a, b = receive(self.host.sock), receive(self.host.sock)
        self.assertEqual((a[0], a[1], b[0], b[1]), (64, 2, 64, 3))
        self.assertEqual(self.host.wait(), 0)

    def test_backpressure_stop_before_fence(self):
        self.handshake()
        self.host.send(3, 1, config())
        receive(self.host.sock)
        unsupported = lambda ident: frame(4, ident, struct.pack('<QH6x', 1, 1) + b'a')
        self.host.sock.sendall(b''.join(unsupported(i) for i in range(2, 514)) +
                               frame(6, 514, struct.pack('<QQQ', 0, 1, 0)) +
                               frame(6, 514, struct.pack('<QQQ', 0, 1, 0)) +
                               unsupported(515) + frame(9, 516, struct.pack('<QQ', 0, 1)))
        for ident in range(2, 514):
            kind, rid, payload = receive(self.host.sock)
            self.assertEqual((kind, rid, struct.unpack_from('<I', payload)[0]), (255, ident, 7))
        self.assertEqual(receive(self.host.sock)[:2], (64, 514))
        kind, ident, payload = receive(self.host.sock)
        self.assertEqual((kind, ident, struct.unpack_from('<H', payload, 2)[0]), (64, 514, 1))
        kind, ident, payload = receive(self.host.sock)
        self.assertEqual((kind, ident, struct.unpack_from('<I', payload)[0]), (255, 515, 27))
        self.assertEqual(receive(self.host.sock)[:2], (64, 516))
        self.assertEqual(self.host.wait(), 0)

    def test_terminal_after_start_ack(self):
        self.handshake()
        self.host.send(3, 1, config())
        receive(self.host.sock)
        self.host.send(6, 2, struct.pack('<QQQ', 0, 1, 0))
        self.assertEqual(receive(self.host.sock)[:2], (64, 2))
        kind, ident, payload = receive(self.host.sock)
        self.assertEqual((kind, ident), (255, 0))
        code, failed, flags, _, _, _, outcome, _ = struct.unpack('<IHHIHHQQ', payload)
        self.assertEqual((code, failed, flags, outcome), (31, 0, 2, 3))
        self.assertEqual(self.host.wait(), 0)

    def test_configure_attempt_and_replay_eviction(self):
        self.handshake()
        self.host.send(3, 1, config(257))
        kind, ident, payload = receive(self.host.sock)
        self.assertEqual((kind, ident, struct.unpack_from('<I', payload)[0], struct.unpack_from('<Q', payload, 16)[0]), (255, 1, 4, 4))
        self.host.send(3, 2, config())
        self.assertEqual(struct.unpack_from('<I', receive(self.host.sock)[2])[0], 3)
        for ident in range(3, 67):
            self.host.send(4, ident, struct.pack('<QH6x', 0, 1) + b'a')
            self.assertEqual(struct.unpack_from('<I', receive(self.host.sock)[2])[0], 7)
        self.host.send(3, 1, config(257))
        self.assertEqual(struct.unpack_from('<I', receive(self.host.sock)[2])[0], 29)
        self.host.send(9, 66, bytes(16))
        self.assertEqual(struct.unpack_from('<I', receive(self.host.sock)[2])[0], 28)
        self.host.send(9, 67, bytes(16))
        self.assertEqual(receive(self.host.sock)[:2], (64, 67))
        self.assertEqual(self.host.wait(), 0)

    def test_tools_prepare_production_trust_and_replay(self):
        kind, ident, payload = self.host.hello(required=3, media=0x10000)
        self.assertEqual((kind, ident), (2, 0))
        self.assertEqual(struct.unpack_from('<II', payload, 4), (3, 0x10000))
        self.assertEqual(struct.unpack_from('<II', payload, 16), (0x10000, 0))
        self.host.send(3, 1, config())
        receive(self.host.sock)
        prepare = struct.pack('<QH6x', 1, 1) + b'a'
        self.host.send(4, 2, prepare)
        kind, ident, payload = receive(self.host.sock)
        self.assertEqual((kind, ident, struct.unpack('<HHIQQ', payload)), (64, 2, (4, 0, 0, 1, 1)))
        self.assertEqual(struct.unpack('<QQIIII', receive(self.host.sock)[2]), (1, 1, 2, 1, 0, 0))
        self.assertEqual(struct.unpack('<QQIIII', receive(self.host.sock)[2]), (1, 1, 2, 4, 16, 0))
        self.host.send(4, 2, prepare)
        self.assertEqual(struct.unpack('<HHIQQ', receive(self.host.sock)[2]), (4, 2, 0, 1, 1))
        self.host.send(4, 3, prepare)
        self.assertEqual(struct.unpack('<HHIQQ', receive(self.host.sock)[2]), (4, 0, 0, 1, 2))
        self.assertEqual(struct.unpack('<QQIIII', receive(self.host.sock)[2]), (1, 2, 3, 1, 0, 0))
        self.assertEqual(struct.unpack('<QQIIII', receive(self.host.sock)[2]), (1, 2, 3, 4, 16, 0))
        self.host.send(9, 4, struct.pack('<QQ', 0, 1))
        self.assertEqual(receive(self.host.sock)[:2], (64, 4))
        self.assertEqual(self.host.wait(), 0)

    def test_stop_joins_preparation_before_ack(self):
        self.host.hello(required=3, media=0x10000)
        self.host.send(3, 1, config())
        receive(self.host.sock)
        self.host.sock.sendall(frame(4, 2, struct.pack('<QH6x', 1, 1) + b'a') +
                               frame(9, 3, struct.pack('<QQ', 0, 1)))
        self.assertEqual(receive(self.host.sock)[:2], (64, 2))
        self.assertEqual(struct.unpack('<QQIIII', receive(self.host.sock)[2]), (1, 1, 2, 1, 0, 0))
        terminal = struct.unpack('<QQIIII', receive(self.host.sock)[2])
        self.assertEqual(terminal[:3], (1, 1, 2))
        self.assertIn(terminal[3:5], ((4, 16), (5, 0)))
        self.assertEqual(receive(self.host.sock)[:2], (64, 3))
        self.assertEqual(self.host.wait(), 0)

    def test_ancillary_is_fatal(self):
        self.handshake()
        read_fd, write_fd = os.pipe()
        try:
            self.host.sock.sendmsg([frame(9, 1, bytes(16))], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, struct.pack('i', write_fd))])
            self.assertEqual(self.host.sock.recv(1), b'')
            self.assertEqual(self.host.wait(), 4)
        finally:
            os.close(read_fd)
            os.close(write_fd)

    def test_invalid_request_gap_is_fatal(self):
        self.handshake()
        self.host.send(9, 2, bytes(16))
        self.assertEqual(self.host.sock.recv(1), b'')
        self.assertEqual(self.host.wait(), 4)


if __name__ == '__main__':
    unittest.main()

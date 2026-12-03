#!/usr/bin/env python3
"""Opt-in macOS namespace observation; never establishes crash durability."""
import argparse
import ctypes
import json
import os
import platform
import subprocess
import sys

FLAGS = 3  # Darwin SYNC_VOLUME_FULLSYNC | SYNC_VOLUME_WAIT
SENTINEL = 0x1234


def validate_root(path):
    if not os.path.isabs(path) or os.path.normpath(path) != path:
        raise ValueError('root must be an absolute normalized path')
    parent, name = os.path.split(path)
    if not name or os.path.realpath(parent) != parent:
        raise ValueError('root parent must be canonical and root must have a name')
    if os.path.lexists(path):
        raise ValueError('root must not already exist')
    return parent, name


def same_volume(*fds):
    if len({os.fstat(fd).st_dev for fd in fds}) != 1:
        raise ValueError('all owned descriptors must be on the same volume')


class Observations:
    def __init__(self, invoke):
        self.invoke = invoke
        self.failed = False
        self.results = []

    def sync(self, fd, scenario):
        ctypes.set_errno(SENTINEL)
        raw = self.invoke(fd, FLAGS)
        observed_errno = ctypes.get_errno()
        self.failed |= raw != 0
        self.results.append({'scenario': scenario, 'raw_return': raw,
                             'errno_after': observed_errno, 'errno_sentinel': SENTINEL})


def command(*args):
    try:
        return subprocess.run(args, text=True, capture_output=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return 'unavailable'


def write_file(directory, name, content):
    fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=directory)
    try:
        view = memoryview(content)
        while view:
            n = os.write(fd, view)
            if n == 0:
                raise OSError('short write')
            view = view[n:]
        os.fsync(fd)
    finally:
        os.close(fd)


def check(directory, name, expected):
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=directory)
    with os.fdopen(fd, 'rb') as stream:
        return stream.read() == expected


def run(root, invoke):
    parent, name = validate_root(root)
    parent_fd = os.open(parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    root_fd = left = right = None
    try:
        os.mkdir(name, 0o700, dir_fd=parent_fd)
        root_fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent_fd)
        os.mkdir('left', 0o700, dir_fd=root_fd)
        os.mkdir('right', 0o700, dir_fd=root_fd)
        left = os.open('left', os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=root_fd)
        right = os.open('right', os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=root_fd)
        same_volume(parent_fd, root_fd, left, right)
        obs = Observations(invoke)
        checks = {}
        write_file(left, 'new.tmp', b'new-name')
        os.rename('new.tmp', 'new', src_dir_fd=left, dst_dir_fd=left)
        obs.sync(root_fd, 'new-name')
        checks['new-name'] = check(left, 'new', b'new-name')
        write_file(left, 'replace', b'old')
        write_file(left, 'replace.tmp', b'replacement')
        os.rename('replace.tmp', 'replace', src_dir_fd=left, dst_dir_fd=left)
        obs.sync(root_fd, 'replacement')
        checks['replacement'] = check(left, 'replace', b'replacement')
        write_file(left, 'move.tmp', b'cross-directory')
        os.rename('move.tmp', 'moved', src_dir_fd=left, dst_dir_fd=right)
        obs.sync(root_fd, 'cross-directory')
        checks['cross-directory'] = check(right, 'moved', b'cross-directory')
        try:
            os.stat('move.tmp', dir_fd=left, follow_symlinks=False)
            checks['cross-directory-source-absent'] = False
        except FileNotFoundError:
            checks['cross-directory-source-absent'] = True
        fs = os.fstatvfs(root_fd)
        return {'root': root, 'device': os.fstat(root_fd).st_dev,
                'filesystem_statvfs': {'block_size': fs.f_bsize, 'flags': fs.f_flag},
                'mount_table': command('/sbin/mount'),
                'os': platform.platform(), 'sdk_path': command('/usr/bin/xcrun', '--show-sdk-path'),
                'sdk_version': command('/usr/bin/xcrun', '--show-sdk-version'),
                'results': obs.results, 'checks': checks, 'any_sync_failed': obs.failed,
                'durable_ack_proven': False}
    finally:
        for fd in (right, left, root_fd, parent_fd):
            if fd is not None:
                os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--execute', action='store_true', help='actually request whole-volume sync')
    parser.add_argument('--root', required=True, help='absolute path to a NEW disposable directory')
    args = parser.parse_args()
    try:
        validate_root(args.root)
        if not args.execute:
            print('Dry run: no directories created and no volume synchronized.')
            return 0
        if sys.platform != 'darwin':
            raise ValueError('execution requires macOS')
        libc = ctypes.CDLL(None, use_errno=True)
        fn = libc.fsync_volume_np
        fn.argtypes = [ctypes.c_int, ctypes.c_int]
        fn.restype = ctypes.c_int
        result = run(args.root, fn)
        print(json.dumps(result, indent=2))
        return int(result['any_sync_failed'] or not all(result['checks'].values()))
    except (ValueError, OSError) as exc:
        print(f'probe failed: {exc}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())

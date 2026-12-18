#!/usr/bin/env python3
"""Attribute stable sampled JIT PCs to emission regions, never to instruction retirement."""
import argparse
import hashlib
import json
import re
from pathlib import Path
from turbo_pc_map import correlate, validate_sample


def parse_detail(lines, map_header):
    if not lines or not lines[0].startswith('pc-detail-v1 '):
        raise ValueError('missing detail header')
    header = dict(item.split('=', 1) for item in lines[0].split()[1:])
    if any(header.get(key) != map_header.get(key) or key not in map_header
           for key in ('pid', 'engine', 'anchor_wall_ns', 'runner_sha256', 'source_sha256')):
        raise ValueError('detail map session mismatch')
    captures = {}
    current = None
    ended = False
    for line in lines[1:]:
        parts = line.split()
        if not parts:
            continue
        if ended:
            raise ValueError('data after detail footer')
        if parts[0] == 'end-detail':
            if len(parts) != 1 or current is not None:
                raise ValueError('invalid detail footer')
            ended = True
        elif parts[0] == 'capture':
            if current is not None or len(parts) != 6:
                raise ValueError('invalid capture header')
            seq, gen, base, rip, size = int(parts[1]), int(parts[2]), int(parts[3], 16), int(parts[4], 16), int(parts[5])
            key = (seq, gen, base, rip)
            if key in captures or size < 1 or rip != int(header['target'], 16):
                raise ValueError('duplicate or empty capture')
            current = {'key': key, 'size': size, 'regions': [], 'links': set(), 'words': []}
        elif parts[0] == 'region' and current is not None and len(parts) == 4:
            rip, start, end = int(parts[1], 16), int(parts[2]), int(parts[3])
            prev = current['regions'][-1][2] if current['regions'] else 0
            prev_rip = current['regions'][-1][0] if current['regions'] else None
            if (rip < current['key'][3] or (prev_rip is not None and rip <= prev_rip)
                    or not (prev <= start <= end <= current['size'])):
                raise ValueError('invalid detail region')
            current['regions'].append((rip, start, end))
        elif parts[0] == 'mutable-link' and current is not None and len(parts) == 2:
            index = int(parts[1])
            if not (0 <= index < current['size']) or index in current['links']:
                raise ValueError('invalid mutable link')
            current['links'].add(index)
        elif parts[0] == 'guest-bytes' and current is not None and len(parts) == 2:
            if 'guest_bytes' in current: raise ValueError('duplicate guest bytes')
            current['guest_bytes'] = None if parts[1] == 'invalid' else bytes.fromhex(parts[1])
        elif parts[0] == 'word' and current is not None and len(parts) == 3:
            index, word = int(parts[1]), int(parts[2], 16)
            if index != len(current['words']) or index >= current['size'] or not 0 <= word <= 0xffffffff:
                raise ValueError('invalid detail word')
            current['words'].append(word)
        elif parts[0] == 'end-capture' and current is not None and len(parts) == 1:
            if len(current['words']) != current['size']:
                raise ValueError('incomplete detail words')
            captures[current['key']] = current
            current = None
        else:
            raise ValueError('invalid detail record')
    if not ended:
        raise ValueError('missing detail footer')
    return captures


def describe(pc, block, captures):
    if block[0] != 'block':
        return (block[0],)
    _, base, end, rip, guest_end, _, _, _, seq, gen = block
    capture = captures.get((seq, gen, base, rip))
    if (capture is None or base + 4 * capture['size'] != end or (pc - base) % 4
            or any(not rip <= region_rip < guest_end for region_rip, _, _ in capture['regions'])):
        return ('unknown-detail',)
    index = (pc - base) // 4
    regions = [(guest, start, stop) for guest, start, stop in capture['regions'] if start <= index < stop]
    if len(regions) != 1:
        return ('shared-or-unknown', index)
    guest, start, stop = regions[0]
    return ('emission', guest, start, stop, index, 'mutable-link' if index in capture['links'] else hex(capture['words'][index]))


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('map', type=Path)
    ap.add_argument('detail', type=Path)
    ap.add_argument('sample', type=Path)
    ap.add_argument('bounds', type=Path)
    args = ap.parse_args()
    bounds = json.loads(args.bounds.read_text())
    map_bytes, detail_bytes = args.map.read_bytes(), args.detail.read_bytes()
    if hashlib.sha256(map_bytes).hexdigest() != bounds['map_sha256'] or hashlib.sha256(detail_bytes).hexdigest() != bounds['detail_sha256']:
        raise ValueError('map or detail digest mismatch')
    sample = validate_sample(args.sample.read_bytes(), bounds)
    top = sample.split('Sort by top of stack, same collapsed (when >= 5):', 1)[1]
    pcs = {int(addr, 16): int(count) for addr, count in re.findall(r'\?\?\?.*?\[(0x[0-9a-fA-F]+)\]\s+(\d+)', top)}
    map_lines = map_bytes.decode().splitlines()
    header = dict(item.split('=', 1) for item in map_lines[0].split()[1:])
    blocks = correlate(map_lines, pcs, bounds['start_wall_ns'], bounds['end_wall_ns'], bounds['pid'], bounds['runner_sha256'], bounds['anchor_wall_ns'], bounds['start_mono_ns'] - bounds['anchor_mono_ns'], bounds['end_mono_ns'] - bounds['anchor_mono_ns'])
    captures = parse_detail(detail_bytes.decode().splitlines(), header)
    for pc in sorted(pcs, key=pcs.get, reverse=True):
        print(hex(pc), pcs[pc], *describe(pc, blocks[pc], captures))


if __name__ == '__main__':
    main()

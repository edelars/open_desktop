#!/usr/bin/env python3
"""Correlate one same-process macOS sample with a bounded Turbo block publication map."""
import argparse
import bisect
from collections import Counter
import datetime
import hashlib
import json
import re
from pathlib import Path


def correlate(lines, pcs, start, end, expected_pid, expected_sha, sample_anchor_wall, sample_start_delta, sample_end_delta, expected_source_sha=None):
    header = dict(item.split('=', 1) for item in lines[0].split()[1:])
    if not lines[0].startswith('pc-map-v1 ') or int(header['pid']) != expected_pid or header['runner_sha256'] != expected_sha:
        raise ValueError('map process or runner hash does not match sample')
    if expected_source_sha is not None and header.get('source_sha256') != expected_source_sha:
        raise ValueError('map source hash does not match sample')
    tolerance = 50_000_000
    margin = 2 * tolerance
    if (start >= end or sample_start_delta >= sample_end_delta
            or abs(start - sample_anchor_wall - sample_start_delta) > tolerance
            or abs(end - sample_anchor_wall - sample_end_delta) > tolerance):
        raise ValueError('sample wall/monotonic clocks disagree')
    window_start, window_end = start - margin, end + margin
    anchor = int(header['anchor_wall_ns'])
    arena = int(header['arena_base'], 16)
    arena_end = arena + int(header['arena_size'])
    stubs_end = int(header['stubs_end'], 16)
    events = []
    footer = None
    for line in lines[1:]:
        parts = line.split()
        if not parts:
            continue
        if footer is not None:
            raise ValueError('data after map footer')
        if parts[0] == 'end':
            footer = dict(item.split('=', 1) for item in parts[1:]); continue
        if parts[0] not in ('reset', 'block'):
            raise ValueError('invalid event')
        seq, gen, wall, mono = map(int, parts[1:5])
        if wall == 0 or abs((wall - anchor) - mono) > 50_000_000:
            raise ValueError('map wall/monotonic clocks disagree')
        if not events:
            if seq != int(header['dropped']) or (seq == 0 and gen != (1 if parts[0] == 'reset' else 0)):
                raise ValueError('map history starts at the wrong sequence or generation')
        else:
            prev_seq, prev_gen, prev_wall, prev_mono, _ = events[-1]
            if (seq != prev_seq + 1 or wall < prev_wall or mono < prev_mono
                    or gen != prev_gen + (1 if parts[0] == 'reset' else 0)):
                raise ValueError('map history is not ordered')
        if parts[0] == 'reset':
            events.append((seq, gen, wall, mono, None)); continue
        if len(parts) != 12:
            raise ValueError('invalid block event')
        base, limit, rip, guest_end, page = (int(x, 16) for x in parts[5:10])
        if not (stubs_end <= base < limit <= arena_end):
            raise ValueError('block outside executable arena')
        events.append((seq, gen, wall, mono, (base, limit, rip, guest_end, page, parts[10], parts[11])))
    if footer is None or abs((int(footer['wall_ns']) - anchor) - int(footer['mono_ns'])) > 50_000_000:
        raise ValueError('missing footer or clock discontinuity')
    if (int(footer['wall_ns']) < window_end
            or (events and (int(footer['wall_ns']) < events[-1][2]
                            or int(footer['mono_ns']) < events[-1][3]))):
        raise ValueError('sample or map history extends past map snapshot')
    if not events or (int(header['dropped']) and window_start <= events[0][2]):
        return {pc: ('unknown',) for pc in pcs}
    sample_reset = any(block is None and window_start <= wall <= window_end for _, _, wall, _, block in events)
    active_generation = max((gen for _, gen, wall, _, _ in events if wall < window_start), default=None)
    sorted_pcs = sorted(pcs)
    prior = {pc: [] for pc in pcs}
    overlap = set()
    for seq, gen, wall, _, block in events:
        if block is None or wall > window_end:
            continue
        base, limit, *_ = block
        lo, hi = bisect.bisect_left(sorted_pcs, base), bisect.bisect_left(sorted_pcs, limit)
        for pc in sorted_pcs[lo:hi]:
            if wall < window_start and gen == active_generation:
                prior[pc].append((seq, block))
            if window_start <= wall <= window_end:
                overlap.add(pc)
    result = {}
    for pc in pcs:
        if pc < arena or pc >= arena_end or arena <= pc < stubs_end:
            result[pc] = ('unknown',)
        elif sample_reset or pc in overlap or len(prior[pc]) > 1:
            result[pc] = ('ambiguous',)
        elif prior[pc]:
            result[pc] = ('block', *prior[pc][0][1], prior[pc][0][0], active_generation)
        else:
            result[pc] = ('unknown',)
    return result


def validate_bounds_mode(bounds):
    if 'mode' in bounds and bounds['mode'] != 'causal-v1':
        raise ValueError('unrecognized bounds mode')
    horizon_fields = ('section' in bounds or 'horizon_seen_mono_ns' in bounds or 'object_remover_seen_mono_ns' in bounds
                      or 'com1_sha256' in bounds or str(bounds.get('wall_sample_offset')) == '60'
                      or any('section' in bounds.get(key, {}) for key in ('pre', 'post')))
    if horizon_fields and bounds.get('mode') != 'causal-v1':
        raise ValueError('Horizon evidence requires causal mode')


def validate_retired_pre(pre):
    if (pre.get('trigger') != 'retired' or int(pre['target_delta']) != 20_750_000_000
        or int(pre['max_overshoot']) != 10_000_000 or int(pre['post_limit']) != 21_089_273_976):
        raise ValueError('invalid retired trigger')
    delta = int(pre['pre_retired']) - int(pre['marker_retired'])
    if not (20_750_000_000 <= delta <= 20_760_000_000 and int(pre['pre_overshoot']) == delta - 20_750_000_000):
        raise ValueError('retired trigger overshoot')


def validate_horizon_transcript(data, bounds):
    """Bind a section marker to the final COM1 transcript."""
    if hashlib.sha256(data).hexdigest() != bounds['com1_sha256']:
        raise ValueError('COM1 digest mismatch')
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer', 'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    names = []
    offset = 0
    section = bounds.get('section', 'horizon')
    if section not in ('horizon', 'object_remover'): raise ValueError('invalid transcript section')
    if section == 'object_remover' and (not data or not data.endswith(b'\n')): raise ValueError('incomplete COM1 transcript')
    target = 'Object Remover' if section == 'object_remover' else 'Horizon Detection'
    target_offset = None
    for line in data.splitlines(keepends=True):
        offset += len(line)
        if not line.endswith(b'\n'):
            continue
        match = re.match(rb'^\s*Running ([^\r\n]+)', line)
        if match:
            name = match.group(1).decode('ascii', 'replace')
            names.append(name)
            if name == target: target_offset = offset - 1
    try:
        index = names.index('Object Detection')
    except ValueError as error:
        raise ValueError('missing Object marker') from error
    if (not all(name in earlier for name in names[:index])
        or names[index:] != ['Object Detection', 'Background Blur', 'Horizon Detection'] + (['Object Remover'] if section == 'object_remover' else [])
        or target_offset != int(bounds['pre']['marker_offset'])):
        raise ValueError('invalid Horizon transcript order or marker')


def validate_causal_bounds(bounds, pre_bytes=None, ready_bytes=None):
    """Validate the same-watcher causal proof and optionally bind exact sidecars."""
    pre, post = bounds['pre'], bounds['post']
    section = bounds.get('section')
    if section is not None:
        if (section not in ('horizon', 'object_remover') or pre.get('section') != section or post.get('section') != section
            or pre.get('trigger') != 'wall' or bounds.get('wall_sample_offset') != 60
            or section + '_seen_mono_ns' not in bounds
            or any(key in bounds for key in ('background_seen_mono_ns', 'horizon_seen_mono_ns', 'object_remover_seen_mono_ns') if key != section + '_seen_mono_ns')
            or any(key.startswith('detail_') for obj in (bounds, pre, post) for key in obj)
            or any(key in pre or key in post for key in ('target_delta', 'max_overshoot', 'post_limit', 'pre_overshoot'))):
            raise ValueError('invalid horizon section or mixed trigger')
    elif ('section' in bounds or 'section' in pre or 'section' in post
          or 'horizon_seen_mono_ns' in bounds or 'object_remover_seen_mono_ns' in bounds):
        raise ValueError('missing or mixed section')
    if pre.get('trigger') == 'retired':
        if 'wall_sample_offset' in bounds: raise ValueError('mixed trigger modes')
        validate_retired_pre(pre)
        if (any(pre[k] != post.get(k) for k in ('trigger', 'target_delta', 'max_overshoot', 'post_limit'))
            or not int(pre['pre_retired']) <= int(post['snapshot_retired']) <= int(pre['marker_retired']) + int(pre['post_limit'])
            or int(post['snapshot_ns']) < int(pre['pre_ns'])):
            raise ValueError('retired post boundary mismatch')
    elif pre.get('trigger') == 'wall':
        offset = bounds.get('wall_sample_offset')
        if offset not in ((60,) if section is not None else (180, 450)):
            raise ValueError('unsupported wall sample offset')
        seen_key = section + '_seen_mono_ns' if section is not None else 'background_seen_mono_ns'
        section_seen = bounds[seen_key]
        if (any(key in pre or key in post for key in ('target_delta', 'max_overshoot', 'post_limit'))
            or any(pre.get(k) != post.get(k) for k in ('trigger', 'sample_offset', 'pre_offset', 'pre_ns'))
            or pre.get('sample_offset') != str(offset) or pre.get('pre_offset') != str(offset - 5)
            or not (offset - 5) * 1_000_000_000 <= int(pre['pre_ns']) <= (offset - 2) * 1_000_000_000
            or not offset * 1_000_000_000 <= int(post['snapshot_ns']) <= (offset + 25) * 1_000_000_000
            or int(post['snapshot_ns']) < int(pre['pre_ns'])
            or not 0 <= int(pre['marker_retired']) <= int(pre['pre_retired']) <= int(post['snapshot_retired'])
            or not 0 <= section_seen <= bounds['pre_seen_mono_ns']
            or not section_seen + offset * 1_000_000_000 <= bounds['start_mono_ns'] <= section_seen + (offset + 2) * 1_000_000_000
            or not bounds['start_mono_ns'] <= bounds['sample_spawn_end_mono_ns'] <= section_seen + (offset + 2) * 1_000_000_000
            or not 3_500_000_000 <= bounds['end_mono_ns'] - bounds['start_mono_ns'] <= 8_000_000_000):
            raise ValueError('wall trigger boundary mismatch')
    elif 'trigger' in pre or 'trigger' in post or 'wall_sample_offset' in bounds:
        raise ValueError('unrecognized trigger')
    for key in ('run_id', 'runner_sha256', 'source_sha256'):
        if pre[key] != bounds[key] or post[key] != bounds[key]:
            raise ValueError('checkpoint identity mismatch')
    if int(pre['pid']) != bounds['pid'] or int(post['pid']) != bounds['pid']:
        raise ValueError('checkpoint PID mismatch')
    for key in ('marker_offset', 'marker_retired', 'anchor_wall', 'engine', 'arena_base', 'pre_mono', 'pre_seq', 'pre_gen'):
        if pre[key] != post[key]: raise ValueError('checkpoint identity mismatch')
    start, end = bounds['start_mono_ns'], bounds['end_mono_ns']
    seen, request, received = bounds['pre_seen_mono_ns'], bounds['request_sent_mono_ns'], bounds['post_seen_mono_ns']
    if not (0 <= seen <= start < end and end + 100_000_000 <= request <= end + 3_000_000_000
            and request <= received <= request + 10_000_000_000 and received <= seen + 30_000_000_000):
        raise ValueError('invalid causal watcher interval')
    if post['map_sha256'] != bounds['map_sha256']:
        raise ValueError('map digest binding mismatch')
    for data, version, fields, digest_key in ((pre_bytes, 'background-pc-pre-v1', pre, 'pre_sha256'),
                                               (ready_bytes, 'background-pc-snapshot-v2', post, 'ready_sha256')):
        if data is not None:
            lines = data.decode().splitlines()
            parsed = dict(item.split('=', 1) for item in ' '.join(lines[1:]).split())
            if not lines or lines[0] != version or parsed != fields or hashlib.sha256(data).hexdigest() != bounds[digest_key]:
                raise ValueError('sidecar digest or content mismatch')


def correlate_causal(lines, pcs, pre, post, expected_pid, runner_sha, source_sha):
    """Attribute only publications stable throughout causally bracketed map time."""
    header = dict(item.split('=', 1) for item in lines[0].split()[1:])
    if (not lines[0].startswith('pc-map-v1 ') or int(header['pid']) != expected_pid
        or header['runner_sha256'] != runner_sha or header.get('source_sha256') != source_sha):
        raise ValueError('map identity mismatch')
    for key in ('anchor_wall', 'engine', 'arena_base', 'pre_mono', 'pre_seq', 'pre_gen'):
        if pre[key] != post[key]: raise ValueError('pre/post checkpoint identity mismatch')
    if (int(header['anchor_wall_ns']) != int(pre['anchor_wall']) or header['engine'] != pre['engine']
        or int(header['arena_base'], 16) != int(pre['arena_base'], 16)):
        raise ValueError('checkpoint/map identity mismatch')
    pre_mono, post_mono = int(pre['pre_mono']), int(post['post_mono'])
    pre_seq, post_seq = int(pre['pre_seq']), int(post['post_seq'])
    pre_gen, post_gen = int(pre['pre_gen']), int(post['post_gen'])
    if min(pre_mono, pre_seq, pre_gen) < 0 or post_mono <= pre_mono or post_seq < pre_seq or post_gen < pre_gen:
        raise ValueError('invalid checkpoint interval')
    arena = int(header['arena_base'], 16); arena_end = arena + int(header['arena_size']); stubs_end = int(header['stubs_end'], 16)
    dropped = int(header['dropped']); events = []; footer = None
    for line in lines[1:]:
        parts = line.split()
        if not parts: continue
        if footer is not None: raise ValueError('data after map footer')
        if parts[0] == 'end': footer = dict(item.split('=', 1) for item in parts[1:]); continue
        if parts[0] not in ('reset', 'block'): raise ValueError('invalid event')
        seq, gen, mono = int(parts[1]), int(parts[2]), int(parts[4])
        if not events:
            if seq != dropped or (seq == 0 and gen != (1 if parts[0] == 'reset' else 0)):
                raise ValueError('invalid first event')
        else:
            prev_seq, prev_gen, prev_mono, _ = events[-1]
            if seq != prev_seq + 1 or mono < prev_mono or gen != prev_gen + (1 if parts[0] == 'reset' else 0):
                raise ValueError('invalid event sequence')
        block = None
        if parts[0] == 'block':
            if len(parts) != 12: raise ValueError('invalid block event')
            base, limit, rip, guest_end, page = (int(x, 16) for x in parts[5:10])
            if not (stubs_end <= base < limit <= arena_end): raise ValueError('block outside arena')
            block = (base, limit, rip, guest_end, page, parts[10], parts[11])
        if (seq < pre_seq and mono > pre_mono) or (seq >= pre_seq and mono < pre_mono) or mono > post_mono:
            raise ValueError('event outside checkpoint sequence')
        events.append((seq, gen, mono, block))
    if (footer is None or int(footer['mono_ns']) < post_mono or dropped + len(events) != post_seq
        or (events and events[-1][1] != post_gen) or (not events and post_seq == 0 and post_gen != 0)):
        raise ValueError('snapshot footer or post checkpoint mismatch')
    prior_events = [event for event in events if event[0] < pre_seq]
    if prior_events and prior_events[-1][1] != pre_gen: raise ValueError('pre generation mismatch')
    if pre_seq == 0 and pre_gen != 0: raise ValueError('invalid initial generation')
    if dropped > pre_seq: return {pc: ('unknown',) for pc in pcs}
    overlap_reset = any(block is None and seq >= pre_seq for seq, _, _, block in events)
    sorted_pcs = sorted(pcs); prior = {pc: [] for pc in pcs}; overlap = set()
    for seq, gen, _, block in events:
        if block is None: continue
        lo, hi = bisect.bisect_left(sorted_pcs, block[0]), bisect.bisect_left(sorted_pcs, block[1])
        for pc in sorted_pcs[lo:hi]:
            if seq < pre_seq and gen == pre_gen: prior[pc].append((seq, block))
            if seq >= pre_seq: overlap.add(pc)
    result = {}
    for pc in pcs:
        if pc < arena or pc >= arena_end or pc < stubs_end: result[pc] = ('unknown',)
        elif overlap_reset or pc in overlap or len(prior[pc]) > 1: result[pc] = ('ambiguous',)
        elif prior[pc]: result[pc] = ('block', *prior[pc][0][1], prior[pc][0][0], pre_gen)
        else: result[pc] = ('unknown',)
    return result


def correlate_detail(lines, map_lines, owners, bounds):
    """Classify PCs only through a retained, causally stable exact capture."""
    if not lines or not lines[0].startswith('pc-detail-v1 '): raise ValueError('invalid detail header')
    header = dict(item.split('=', 1) for item in lines[0].split()[1:])
    post = bounds['post']; target = int(post['detail_target'], 16)
    if (int(header['pid']) != bounds['pid'] or header['engine'] != post['engine']
        or int(header['target'], 16) != target or header['anchor_wall_ns'] != post['anchor_wall']
        or header['runner_sha256'] != bounds['runner_sha256'] or header['source_sha256'] != bounds['source_sha256']):
        raise ValueError('detail identity mismatch')
    events = {}
    for line in map_lines[1:]:
        parts = line.split()
        if parts and parts[0] == 'block': events[int(parts[1])] = parts
    captures = {}; current = None; ended = False
    for line in lines[1:]:
        parts = line.split()
        if not parts: continue
        if ended: raise ValueError('data after detail footer')
        if parts[0] == 'end-detail' and current is None: ended = True; continue
        if parts[0] == 'capture' and current is None and len(parts) == 6:
            seq, gen, base, rip, words = int(parts[1]), int(parts[2]), int(parts[3],16), int(parts[4],16), int(parts[5])
            if seq in captures or words <= 0: raise ValueError('invalid capture')
            current = {'seq':seq, 'gen':gen, 'base':base, 'rip':rip, 'words':words, 'regions':[], 'links':set(), 'code':{}, 'bytes':None}
        elif current is not None and parts[0] == 'region' and len(parts) == 4:
            current['regions'].append((int(parts[1],16), int(parts[2]), int(parts[3])))
        elif current is not None and parts[0] == 'mutable-link' and len(parts) == 2:
            index = int(parts[1]);
            if index in current['links']: raise ValueError('duplicate mutable link')
            current['links'].add(index)
        elif current is not None and parts[0] == 'guest-bytes' and len(parts) == 2:
            if current['bytes'] is not None: raise ValueError('duplicate guest bytes')
            current['bytes'] = bytes.fromhex(parts[1]) if parts[1] != 'invalid' else b''
        elif current is not None and parts[0] == 'word' and len(parts) == 3:
            index = int(parts[1]); word = int(parts[2],16)
            if index in current['code'] or not 0 <= word <= 0xffffffff: raise ValueError('invalid detail word')
            current['code'][index] = word
        elif current is not None and parts[0] == 'end-capture' and len(parts) == 1:
            seq = current['seq']; event = events.get(seq)
            if event is None:
                current = None; continue
            if (int(event[2]) != current['gen'] or int(event[5],16) != current['base']
                or int(event[7],16) != current['rip'] or current['rip'] != target
                or int(event[6],16) - current['base'] != 4 * current['words']
                or current['bytes'] is None or len(current['bytes']) != int(event[8],16) - target
                or set(current['code']) != set(range(current['words']))
                or any(i < 0 or i >= current['words'] for i in current['links'])):
                raise ValueError('detail capture does not match retained block')
            prev_end = 0; previous_rip = target - 1
            for rip, start, end in current['regions']:
                if not (previous_rip < rip < int(event[8],16) and prev_end <= start <= end <= current['words']):
                    raise ValueError('invalid detail regions')
                previous_rip, prev_end = rip, end
            captures[seq] = current; current = None
        else: raise ValueError('invalid detail record')
    if not ended or current is not None: raise ValueError('incomplete detail')
    result = {}
    for pc, owner in owners.items():
        if owner[0] != 'block' or owner[-2] not in captures:
            result[pc] = ('unknown',); continue
        capture = captures[owner[-2]]
        if owner[-1] != capture['gen'] or owner[1] != capture['base'] or pc < capture['base'] or (pc - capture['base']) % 4:
            result[pc] = ('unknown',); continue
        word = (pc - capture['base']) // 4
        matches = [rip for rip, start, end in capture['regions'] if start <= word < end]
        result[pc] = ('region', matches[0]) if len(matches) == 1 and word not in capture['links'] else ('excluded',)
    return result


def validate_sample(sample_bytes, bounds):
    if hashlib.sha256(sample_bytes).hexdigest() != bounds['sample_sha256']:
        raise ValueError('sample digest mismatch')
    sample = sample_bytes.decode('utf-8', errors='strict')
    match = re.search(r'^Process:\s+.*\[(\d+)\]', sample, re.M)
    if not match or int(match.group(1)) != bounds['pid']:
        raise ValueError('sample PID mismatch')
    def sample_time(label):
        found = re.search(r'^' + re.escape(label) + r':\s+(.+)$', sample, re.M)
        if not found:
            raise ValueError('sample timestamp missing: ' + label)
        try:
            return int(datetime.datetime.strptime(found.group(1), '%Y-%m-%d %H:%M:%S.%f %z').timestamp() * 1_000_000_000)
        except ValueError as error:
            raise ValueError('invalid sample timestamp: ' + label) from error
    launch = sample_time('Launch Time')
    observed = sample_time('Date/Time')
    if abs(launch - bounds['runner_launch_wall_ns']) > 3_000_000_000:
        raise ValueError('sample process launch mismatch')
    if not (bounds['start_wall_ns'] - 2_000_000_000 <= observed <= bounds['end_wall_ns'] + 2_000_000_000):
        raise ValueError('sample timestamp outside bounds')
    if 'Sort by top of stack, same collapsed (when >= 5):' not in sample:
        raise ValueError('sample top-of-stack section missing')
    return sample


def main_thread_pcs(sample):
    lines = sample.splitlines()
    headers = [(i, re.match(r'^\s*(\d+) Thread_\d+\s+DispatchQueue_1: com\.apple\.main-thread\b', line))
               for i, line in enumerate(lines)]
    headers = [(i, m) for i, m in headers if m]
    if len(headers) != 1:
        raise ValueError('sample must contain exactly one main-thread call graph')
    index, match = headers[0]
    total = int(match.group(1))
    pcs, direct = {}, 0
    for line in lines[index + 1:]:
        if re.match(r'^\s*\d+ Thread_', line) or line.startswith('Total number in stack'):
            break
        root = re.match(r'^    \+ (\d+) (.*)$', line)
        if not root:
            continue
        count, detail = int(root.group(1)), root.group(2)
        if count <= 0:
            raise ValueError('invalid main-thread branch count')
        direct += count
        if detail.startswith('???'):
            addresses = _bracketed_addresses(detail)
            if not addresses:
                raise ValueError('anonymous main-thread branch missing address')
            if len(addresses) != 1:
                raise ValueError('anonymous main-thread branch has multiple addresses')
            pc = int(addresses[0], 16)
            pcs[pc] = pcs.get(pc, 0) + count
    if total <= 0 or direct != total:
        raise ValueError('main-thread direct branch count mismatch')
    return total, pcs


def _bracketed_addresses(text):
    addresses = []
    for group in re.findall(r'\[([^\]]*)\]', text):
        if '0x' not in group.lower():
            continue
        parts = [part.strip() for part in group.split(',')]
        if any(re.fullmatch(r'0x[0-9a-fA-F]+', part) is None for part in parts):
            raise ValueError('malformed anonymous frame address')
        addresses.extend(parts)
    return addresses


def main_tree(sample):
    """Return total, exclusive anonymous PCs, named exclusive and named inclusive counts."""
    lines = sample.splitlines()
    headers = [(i, re.match(r'^\s*(\d+) Thread_\d+\s+DispatchQueue_1: com\.apple\.main-thread\b', line))
               for i, line in enumerate(lines)]
    headers = [(i, match) for i, match in headers if match]
    if len(headers) != 1:
        raise ValueError('main-thread header missing or duplicated')
    index, match = headers[0]
    total = int(match.group(1))
    nodes = []
    stack = []
    if total <= 0:
        raise ValueError('invalid main-thread count')
    for line in lines[index + 1:]:
        if re.match(r'^\s*\d+ Thread_', line) or line.startswith('Total number in stack'):
            break
        match = re.match(r'^    \+ ((?:[!:|+] |  )*)(\d+) (.+)$', line)
        if not match:
            if re.match(r'^\s*\+', line):
                raise ValueError('unrecognized stack node')
            continue
        indent, count, text = match.group(1), int(match.group(2)), match.group(3)
        if len(indent) % 2 or count <= 0:
            raise ValueError('invalid stack indentation or count')
        depth = len(indent) // 2
        if depth > len(stack):
            raise ValueError('stack depth jumped')
        stack = stack[:depth]
        if depth and not stack:
            raise ValueError('orphan stack node')
        node = {'count': count, 'child': 0, 'text': text, 'depth': depth}
        if stack:
            stack[-1]['child'] += count
        nodes.append(node)
        stack.append(node)
    if sum(node['count'] for node in nodes if node['depth'] == 0) != total:
        raise ValueError('root count mismatch')
    if any(node['child'] > node['count'] for node in nodes):
        raise ValueError('children exceed parent')
    named_exclusive, named_inclusive, anonymous = Counter(), Counter(), Counter()
    for node in nodes:
        exclusive = node['count'] - node['child']
        text = node['text']
        is_anonymous = text.startswith('???') or '(in <unknown binary>)' in text
        if is_anonymous:
            addresses = _bracketed_addresses(text)
            if exclusive and not addresses:
                raise ValueError('anonymous exclusive node lacks PC')
            if exclusive and len(addresses) != 1:
                raise ValueError('anonymous exclusive node has multiple addresses')
            if exclusive:
                anonymous[int(addresses[0], 16)] += exclusive
        else:
            symbol = re.sub(r'\s+\+\s+\d+\s+\[0x[0-9a-fA-F]+\].*$', '', text)
            named_inclusive[symbol] += node['count']
            named_exclusive[symbol] += exclusive
    if sum(named_exclusive.values()) + sum(anonymous.values()) != total:
        raise ValueError('exclusive count mismatch')
    return total, anonymous, +named_exclusive, +named_inclusive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('map', type=Path)
    parser.add_argument('sample', type=Path)
    parser.add_argument('bounds', type=Path, help='JSON pid, runner_sha256, anchor_wall_ns, anchor_mono_ns, start_wall_ns, end_wall_ns, start_mono_ns, end_mono_ns')
    parser.add_argument('--strict-provenance', action='store_true', help='require map digest and source SHA in bounds')
    parser.add_argument('--exclusive-main-pcs', action='store_true', help='attribute exclusive anonymous PCs across the full main-thread call tree')
    args = parser.parse_args()
    bounds = json.loads(args.bounds.read_text())
    validate_bounds_mode(bounds)
    if bounds.get('section') == 'object_remover' and not args.strict_provenance:
        raise ValueError('Object Remover evidence requires strict provenance')
    if args.strict_provenance and bounds.get('mode') != 'causal-v1':
        for suffix in ('.pre', '.ready'):
            sidecar = args.map.with_suffix(suffix)
            if sidecar.exists() and any(token.startswith(b'section=') for token in sidecar.read_bytes().split()):
                raise ValueError('section sidecar requires causal mode')
    sample = validate_sample(args.sample.read_bytes(), bounds)
    if args.exclusive_main_pcs:
        total, pcs, _, _ = main_tree(sample)
    else:
        total, pcs = main_thread_pcs(sample)
    map_bytes = args.map.read_bytes()
    if args.strict_provenance and ('map_sha256' not in bounds or 'source_sha256' not in bounds):
        raise ValueError('strict provenance requires map digest and source SHA')
    if 'map_sha256' in bounds and hashlib.sha256(map_bytes).hexdigest() != bounds['map_sha256']:
        raise ValueError('map digest mismatch')
    if bounds.get('mode') == 'causal-v1':
        pre_bytes = args.map.with_suffix('.pre').read_bytes() if args.strict_provenance else None
        ready_bytes = args.map.with_suffix('.ready').read_bytes() if args.strict_provenance else None
        validate_causal_bounds(bounds, pre_bytes, ready_bytes)
        if args.strict_provenance and bounds.get('section') in ('horizon', 'object_remover'):
            validate_horizon_transcript((args.bounds.parent / 'com1-live.txt').read_bytes(), bounds)
        result = correlate_causal(map_bytes.decode().splitlines(), pcs, bounds['pre'], bounds['post'], bounds['pid'], bounds['runner_sha256'], bounds['source_sha256'])
        if 'detail_target' in bounds:
            detail_bytes = args.map.with_suffix('.detail').read_bytes()
            if (bounds['post']['detail_target'] != bounds['detail_target'] or bounds['post']['detail_sha256'] != bounds['detail_sha256']
                or hashlib.sha256(detail_bytes).hexdigest() != bounds['detail_sha256']):
                raise ValueError('detail digest or target mismatch')
            detail = correlate_detail(detail_bytes.decode().splitlines(), map_bytes.decode().splitlines(), result, bounds)
            counts = {}
            for pc, entry in detail.items(): counts[entry] = counts.get(entry, 0) + pcs[pc]
            for entry, count in sorted(counts.items(), key=lambda item: -item[1]):
                print('detail', count, *entry)
    else:
        result = correlate(map_bytes.decode().splitlines(), pcs, bounds['start_wall_ns'], bounds['end_wall_ns'], bounds['pid'], bounds['runner_sha256'], bounds['anchor_wall_ns'], bounds['start_mono_ns'] - bounds['anchor_mono_ns'], bounds['end_mono_ns'] - bounds['anchor_mono_ns'], bounds.get('source_sha256'))
    mapped = sum(count for pc, count in pcs.items() if result[pc][0] == 'block')
    ambiguous = sum(count for pc, count in pcs.items() if result[pc][0] == 'ambiguous')
    if args.exclusive_main_pcs:
        print(f'mode=exclusive-main-pcs main_total={total} mapped={mapped} ambiguous={ambiguous} unknown_or_named={total-mapped-ambiguous}')
    else:
        print(f'main_total={total} mapped={mapped} ambiguous={ambiguous} unknown_or_named={total-mapped-ambiguous}')
    for pc in sorted(pcs, key=pcs.get, reverse=True):
        print(hex(pc), pcs[pc], *result[pc])


if __name__ == '__main__':
    main()

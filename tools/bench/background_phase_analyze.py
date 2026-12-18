#!/usr/bin/python3
"""Read sealed phase windows; separate exclusive leaves from inclusive stacks."""
import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path
from turbo_pc_map import main_thread_pcs, validate_sample


def main_tree(sample):
    lines = sample.splitlines()
    headers = [(i, re.match(r'^\s*(\d+) Thread_\d+\s+DispatchQueue_1: com\.apple\.main-thread\b', line))
               for i, line in enumerate(lines)]
    headers = [(i, match) for i, match in headers if match]
    if len(headers) != 1: raise ValueError('main-thread header missing or duplicated')
    index, match = headers[0]; total = int(match.group(1)); nodes = []; stack = []
    if total <= 0: raise ValueError('invalid main-thread count')
    for line in lines[index+1:]:
        if re.match(r'^\s*\d+ Thread_', line) or line.startswith('Total number in stack'): break
        match = re.match(r'^    \+ ((?:[!:|+] |  )*)(\d+) (.+)$', line)
        if not match:
            if re.match(r'^\s*\+', line): raise ValueError('unrecognized stack node')
            continue
        indent, count, text = match.group(1), int(match.group(2)), match.group(3)
        if len(indent) % 2 or count <= 0: raise ValueError('invalid stack indentation or count')
        depth = len(indent)//2
        if depth > len(stack): raise ValueError('stack depth jumped')
        stack = stack[:depth]
        if depth and not stack: raise ValueError('orphan stack node')
        node = {'count':count, 'child':0, 'text':text, 'depth':depth}
        if stack: stack[-1]['child'] += count
        nodes.append(node); stack.append(node)
    if sum(n['count'] for n in nodes if n['depth']==0) != total: raise ValueError('root count mismatch')
    if any(n['child'] > n['count'] for n in nodes): raise ValueError('children exceed parent')
    named_exclusive, named_inclusive, anonymous = Counter(), Counter(), Counter()
    for node in nodes:
        exclusive = node['count'] - node['child']; text = node['text']
        is_anon = text.startswith('???') or '(in <unknown binary>)' in text
        if is_anon:
            address = re.search(r'\[(0x[0-9a-fA-F]+)\]', text)
            if exclusive and not address: raise ValueError('anonymous exclusive node lacks PC')
            if exclusive: anonymous[int(address.group(1),16)] += exclusive
        else:
            symbol = re.sub(r'\s+\+\s+\d+\s+\[0x[0-9a-fA-F]+\].*$', '', text)
            named_inclusive[symbol] += node['count']
            named_exclusive[symbol] += exclusive
    if sum(named_exclusive.values()) + sum(anonymous.values()) != total: raise ValueError('exclusive count mismatch')
    return total, anonymous, +named_exclusive, +named_inclusive


def cluster(pcs, width):
    ordered = sorted(pcs); left = 0; running = 0; best = (0, None, None)
    for right, pc in enumerate(ordered):
        running += pcs[pc]
        while pc - ordered[left] >= width:
            running -= pcs[ordered[left]]; left += 1
        if running > best[0]: best = (running, ordered[left], pc)
    return best


def valid_background(prefix):
    earlier = {'File Compression', 'Navigation', 'HTML5 Browser', 'PDF Renderer',
               'Photo Library', 'Clang', 'Text Processing', 'Asset Compression'}
    names = [m.group(1).decode('ascii', 'replace') for line in prefix.splitlines()
             if (m := re.match(rb'^\s*Running ([^\r\n]+)', line))]
    stage = 0
    for name in names:
        if stage == 0 and name in earlier: continue
        if stage == 0 and name == 'Object Detection': stage = 1; continue
        if stage == 1 and name == 'Background Blur': stage = 2; continue
        return False
    return stage == 2


def analyze(run_dir):
    run = Path(run_dir); digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
    seal = json.loads((run/'background-phase-seal.json').read_text())
    events_path = run/'background-phase-events.jsonl'
    event_bytes = events_path.read_bytes()
    if seal['run_id'] != run.name or hashlib.sha256(event_bytes).hexdigest() != seal['events_sha256']: raise ValueError('seal mismatch')
    events = [json.loads(line) for line in event_bytes.decode().splitlines()]
    launch = [e for e in events if e['event']=='launch']
    stop = [e for e in events if e['event']=='stop']
    if (len(launch)!=1 or len(stop)!=1 or events[0]['event']!='launch' or events[-1]['event']!='stop'
        or launch[0]['run_id']!=run.name or not isinstance(launch[0]['uid'],int) or launch[0]['uid']<=0 or launch[0]['nice']!=-5 or launch[0]['pid']!=seal['pid'] or
        launch[0]['runner_sha256']!=seal['runner_sha256'] or stop[0]['runner_sha256_after']!=seal['runner_sha256']):
        raise ValueError('runner identity mismatch')
    markers = [e for e in events if e['event']=='marker' and e['stage']=='background']
    samples = [e for e in events if e['event']=='sample']
    if sorted(e['offset_s'] for e in samples) != [60,180,300,450,550]: raise ValueError('window set mismatch')
    usable = [e for e in samples if e['usable']]
    if len({e['file'] for e in usable}) != len(usable) or {e['file'] for e in usable} != set(seal['usable_samples']):
        raise ValueError('sample seal set mismatch')
    ordered = sorted(usable, key=lambda e:e['start_mono_ns'])
    if any(a['end_mono_ns'] > b['start_mono_ns'] for a,b in zip(ordered,ordered[1:])):
        raise ValueError('sample windows overlap')
    transcript = (run/'com1-live.txt').read_bytes() if (run/'com1-live.txt').exists() else b''
    if hashlib.sha256(transcript).hexdigest() != seal['com1_sha256'] and any(e['usable'] for e in samples):
        raise ValueError('transcript digest mismatch')
    for e in sorted(samples,key=lambda x:x['offset_s']):
        if not e['usable']:
            print(f"offset={e['offset_s']} unusable={e['error']}"); continue
        path = Path(e['file'])
        if len(markers) != 1: raise ValueError('background marker missing or duplicate')
        elapsed = e['start_mono_ns'] - markers[0]['observed_mono_ns']
        if not (e['offset_s']*1_000_000_000 <= elapsed <= (e['offset_s']+2)*1_000_000_000
                and 3_500_000_000 <= e['end_mono_ns'] - e['start_mono_ns'] <= 8_000_000_000):
            raise ValueError('sample interval mismatch')
        if e['before']['complete_bytes'] > e['after']['complete_bytes']: raise ValueError('reversed transcript boundary')
        for boundary in (e['before'], e['after']):
            length = boundary['complete_bytes']
            if (not 0 < length <= len(transcript) or transcript[length-1:length] != b'\n'
                or hashlib.sha256(transcript[:length]).hexdigest() != boundary['complete_sha256']
                or boundary['last_running'] != 'Background Blur' or not valid_background(transcript[:length])):
                raise ValueError('sample transcript boundary mismatch')
        sample_bytes = path.read_bytes()
        if (path.resolve().parent != run.resolve() or e['pid']!=seal['pid'] or e['runner_sha256']!=seal['runner_sha256']
            or e['runner_launch_wall_ns'] != launch[0]['runner_launch_wall_ns']
            or seal['usable_samples'].get(str(path)) != e['sample_sha256'] or hashlib.sha256(sample_bytes).hexdigest()!=e['sample_sha256']):
            raise ValueError('sample identity or digest mismatch')
        sample=validate_sample(sample_bytes, e)
        total, root_anon = main_thread_pcs(sample)
        tree_total, anon, leaves, inclusive = main_tree(sample)
        if total != tree_total: raise ValueError('main totals disagree')
        print(f"offset={e['offset_s']} main_total={total} root_anon_inclusive={sum(root_anon.values())} anon_exclusive={sum(anon.values())} named_exclusive={sum(leaves.values())}")
        for width in (65536,98304):
            count, lo, hi = cluster(anon,width)
            print(f'  anon_exclusive_cluster_width={width} count={count} lo={hex(lo) if lo is not None else None} hi={hex(hi) if hi is not None else None}')
        for label, counts in (('named_exclusive',leaves),('named_inclusive_nonadditive',inclusive)):
            for symbol,count in counts.most_common(10): print(f'  {label} count={count} {symbol}')

if __name__ == '__main__':
    if len(sys.argv)!=2: sys.exit('usage: background_phase_analyze.py RUN_DIR')
    analyze(sys.argv[1])

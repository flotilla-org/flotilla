"""Replay a visible workspace key after switching to its other parent."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys


def trial(path, profile, audit, keys=None):
    if not audit:
        env = dict(os.environ, WH_BENCH_COPIES='1', WH_BENCH_PLACEMENT='1', WH_FOURTH_MOVES='[]',
                   WH_SPATIAL_INPUT='120 k 1 0 0;130 k 0 0 0;162 k 1 0 0;'
                                    '380 k 1 0 0;390 k 1 0 0;400 k 0 0 0;440 k 1 0 0')
        for name in ('WH_BENCH_MARK', 'WH_BENCH_SIBLING', 'WH_BENCH_CURRENT'):
            env.pop(name, None)
        if keys:
            env.update(WH_BENCH_SIBLING=keys[0], WH_BENCH_CURRENT=keys[1])
        subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), path,
                        '--check-reference', '--add', profile, '--mirror-hosts'], env=env, check=True)
    log = (path / 'output.log').read_text()
    if 'Prism unavailable' in log or 'panicked' in log or 'Prism Metal' not in log:
        raise ValueError(f'Invalid renderer in {path}')
    visible = {i: {} for i in (169, 440, 529)}
    for frame, key in re.findall(r'^Occurrence frame=(\d+) key=(\d+\.\d+\.\d+)$', log, re.M):
        item = int(key.split('.')[-1])
        if item and item in visible[int(frame)]:
            raise ValueError(f'Duplicate mark within one branch at {frame}')
        if item:
            visible[int(frame)][item] = key
    common = set.intersection(*(set(row) for row in visible.values()))
    pairs = [(visible[169][i], visible[440][i]) for i in sorted(common)
             if visible[440][i] == visible[529][i] and visible[169][i].split('.')[0] != visible[440][i].split('.')[0]]
    if not pairs:
        raise ValueError(f'No shared visible subject across distinct branches in {path}')
    if not keys:
        return pairs
    if keys not in pairs or re.findall(r'^Occurrence request=(\d+) key=(.*)$', log, re.M) != [
            ('442', keys[0]), ('529', keys[1])]:
        raise ValueError(f'Replay did not exercise the original occurrences in {path}')
    focus = dict(re.findall(r'^Mark frame=(\d+) visible=\d+ focus=(.*)$', log, re.M))
    # The window narrows on step 450. Until a compatible projection arrives
    # the placement tree deliberately omits all marks, including focus.
    expected = focus.get('442')
    if (not expected or any(focus.get(str(i)) != expected for i in (*range(440, 450), *range(495, 530)))
            or any(key != expected for frame, key in focus.items() if 450 <= int(frame) < 495)):
        raise ValueError(f'Wrong focus after sibling request in {path}')
    item = keys[1].split('.')[-1]
    if re.findall(r'^Overview key opened=(\d) item=(\d+)$', log, re.M) != [('1', item)]:
        raise ValueError(f'Wrong activation in {path}')
    print(profile.stem, 'ignored', keys[0], 'opened', keys[1])


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    args.root.mkdir(parents=True, exist_ok=True)
for mode in ('3D Scatter', 'Islands'):
    doc = args.root / (mode + '.json')
    if not args.audit:
        doc.write_text(json.dumps(dict(name='Copies', levels=[dict(by='host', profile=mode, many='each')],
                                       members='Grid', kinds=[])))
    candidates = trial(args.root / mode / 'observe', doc, args.audit)
    trial(args.root / mode / 'invoke', doc, args.audit, candidates[0])

# The second host owns the latter 111 tiles. A direction must never
# resolve to a sibling at the same cluster number in the first half.
nested = args.root / 'nested'
if not args.audit:
    profile = args.root / 'nested.json'
    profile.write_text(json.dumps(dict(name='Nested', levels=[dict(by='host', profile='Index', many='each')],
                                       members='Wall', kinds=[])))
    env = dict(os.environ, WH_BENCH_PLACEMENT='1', WH_FOURTH_MOVES='[]',
               WH_SPATIAL_INPUT='380 k 1 0 0;390 k 1 0 0;400 k 0 0 0;'
                                '440 k 1 0 0;490 k 0 1 0;530 k 0 0 0')
    env.pop('WH_BENCH_MARK', None)
    subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), nested,
                    '--add', profile, '--mirror-hosts'], env=env, check=True)
log = (nested / 'output.log').read_text()
steps = re.findall(r'^Overview key .*?accept=(\d) item=(\d+) index=(\d+)$', log, re.M)
if (len(steps) != 3 or [a for a, _, _ in steps] != ['0', '0', '1']
        or steps[0][1] == steps[1][1] or steps[1][1:] != steps[2][1:]
        or any(not 111 <= int(i) < 222 for _, _, i in steps)
        or re.findall(r'^Overview key opened=(\d) item=(\d+)$', log, re.M) != [('1', steps[2][1])]):
    raise ValueError(f'Unexpected nested activation: {steps}')
held = re.findall(r'^Placement frame=(\d+) visible=111 selected=1 focused=1$', log, re.M)
if list(map(int, held)) != list(range(440, 530)):
    raise ValueError('Second parent did not retain one focused tile across resize')
print('Nested Wall indices', [i for _, _, i in steps])

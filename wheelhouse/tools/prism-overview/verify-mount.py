"""Compare signed Globe draws with and without a keyboard focus attachment."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
root = args.root
here = Path(__file__).parent
events = ('128 s 815 450 -420;150 k 1 0 0;380 p 910 450 0;381 m 820 480 0;382 m 635 510 0;'
          '383 r 635 510 0;410 k 1 0 0;465 s 815 450 420;500 k 0 1 0;580 k 0 1 0;600 k 0 0 0')

if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    root.mkdir(parents=True, exist_ok=True)
    fixture = root / 'globe.json'
    profile = json.loads((here / 'review.json').read_text())
    profile['levels'] = [{'by': 'project', 'profile': 'Globe'}, {'by': 'convoy', 'profile': 'Review'}]
    fixture.write_text(json.dumps(profile))
    env = dict(os.environ, WH_BENCH_PREVIEWS='1', WH_BENCH_PLACEMENT='1',
               WH_BENCH_PANEL_PROBES='1', WH_SPATIAL_INPUT=events)
    env.pop('WH_GLOBE_MAPPING', None)
    env.pop('WH_GLOBE_FOCUS', None)
    for mode in ['off', 'on']:
        if mode == 'on':
            env['WH_GLOBE_FOCUS'] = '1'
        subprocess.run([sys.executable, here / 'demo.py', root / mode, '--check-reference', '--add', fixture],
                       env=env, check=True)


def interaction(path):
    log = (path / 'output.log').read_text()
    if 'Prism Metal' not in log or 'Prism unavailable' in log or 'panicked' in log:
        raise ValueError(f'Invalid renderer in {path}')
    lines = re.findall(r'^(?:Placement |Overview key |Probe ).*$', log, re.M)
    if sum(row.startswith('Placement ') for row in lines) != 720 or 'opened=1' not in log or 'drag=1' not in log:
        raise ValueError(f'Incomplete replay in {path}')
    return lines


if interaction(root / 'off') != interaction(root / 'on'):
    raise ValueError('Focus geometry changed interaction or preview demand')

log = (root / 'on' / 'output.log').read_text()
poses = {int(frame): (tile, page, clip) for frame, tile, page, clip in
         re.findall(r'^Mount frame=(\d+) tile=(\d+) page=(\d+) visible=1 clip=(.*)$', log, re.M)}
if poses[179][:2] != poses[449][:2] or poses[179][2] == poses[449][2] or poses[449][2] == poses[499][2]:
    raise ValueError('Expected the same occurrence from different camera poses')
if poses[539][0] == poses[449][0] or poses[580][1] == poses[539][1]:
    raise ValueError('Keyboard did not move to another tile and another page')

def differences(folder):
    changed = {}
    for phase in range(8):
        a, b = [(folder / mode / f'phase-{phase}.ppm').read_bytes() for mode in ('off', 'on')]
        if a == b:
            continue
        header, size, depth, pixels = a.split(b'\n', 3)
        width, height = map(int, size.split())
        if not b.startswith(a[:-len(pixels)]) or len(a) != len(b) or len(pixels) != width * height * 3:
            raise ValueError('Framing changed')
        other = b[-len(pixels):]
        affected = {i // 3 for i, (x, y) in enumerate(zip(pixels, other)) if x != y}
        xs = [i % width for i in affected]
        ys = [i // width for i in affected]
        if max(xs) - min(xs) > width / 8 or max(ys) - min(ys) > height / 6:
            raise ValueError(f'Unexpectedly broad change at phase {phase}')
        changed[phase] = (min(xs), min(ys), max(xs), max(ys))
        print(f'phase {phase}: {len(affected)} changed pixels at {min(xs)},{min(ys)}–{max(xs)},{max(ys)}')
    return changed


boxes = differences(root)
changed = list(boxes)
if changed != [1, 4, 5] or changed != [i for i in range(8) if 90 * i + 89 in poses]:
    raise ValueError(f'Expected changes only on focused phases, got {changed}')

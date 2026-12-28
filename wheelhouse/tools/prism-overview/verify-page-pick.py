"""Click through a decorative pin in the signed globe replay."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

here = Path(__file__).parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
parser.add_argument('--skipped', action='store_true', help='exercise a missing drawable and a moving target')
parser.add_argument('--translate', action='store_true', help='also move the viewport during a click')
parser.add_argument('--occlusion', action='store_true', help='repeat the click with a solid pin and then click again')
args = parser.parse_args()
worlds = ['world', 'translated'] if args.translate else ['world']
root = args.root

if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    root.mkdir(parents=True, exist_ok=True)
    fixture = root / 'globe.json'
    profile = json.loads((here / 'review.json').read_text())
    profile['levels'] = [{'by': 'project', 'profile': 'Globe'}, {'by': 'convoy', 'profile': 'Review'}]
    fixture.write_text(json.dumps(profile))
    env = {k: v for k, v in os.environ.items() if not k.startswith('WH_BENCH_')}
    # Use the close-up pin footprint from verify-mount. Mouse press/release
    # should reach the same occurrence as the keyboard cursor below it.
    events = '128 s 815 450 -420;150 k 1 0 0;163 m 1160 810 0;165 p 1160 810 0;171 r 1160 810 0'
    env.update(WH_BENCH_PANEL_PROBES='1', WH_BENCH_PREVIEWS='1', WH_BENCH_PLACEMENT='1',
               WH_GLOBE_MAPPING='surface', WH_GLOBE_FOCUS='1', WH_SPATIAL_INPUT=events)
    for mode in ['native', *worlds] + (['skipped', 'drift'] if args.skipped else []) + (['solid'] if args.occlusion else []):
        if mode == 'skipped':
            env['WH_SPATIAL_INPUT'] = events + ';164 u 0 0 0'
        if mode == 'drift':
            env['WH_SPATIAL_INPUT'] = (events + ';166 v 280 0 0;172 v 0 0 0;'
                                       '174 p 1160 810 0;177 r 1160 810 0')
        if mode == 'solid':
            env.update(WH_GLOBE_FOCUS='solid', WH_SPATIAL_INPUT=events + ';174 p 1160 810 0;177 r 1160 810 0')
        if mode == 'translated':
            # First move the rectangle and the pointer together. Restore its
            # origin on release while the previous image is still displayed.
            env['WH_SPATIAL_INPUT'] = (events.split(';163')[0] + ';162 v -180 -90 0;163 m 980 720 0;'
                                       '165 p 980 720 0;171 v 0 0 0;171 r 980 720 0')
        if mode != 'native':
            env.update(WH_BENCH_PAGE_PRESENT='1', WH_BENCH_WORLD_PAGES=str((root / mode).resolve()))
        subprocess.run([sys.executable, here / 'demo.py', root / mode, '--check-reference', '--add', fixture],
                       env=env, check=True)


def activated(mode):
    log = (root / mode / 'output.log').read_text()
    if 'Prism Metal' not in log or any(x in log for x in ('panicked', 'trial failed', 'Prism unavailable', 'World page saturated')):
        raise ValueError(f'Bad replay in {mode}')
    focus, = re.findall(r'^Overview key dx=1 dy=0 accept=0 item=(\d+)', log, re.M)
    clicked, = re.findall(r'^Spatial mode=2 .*drag=0 hit=1 click=1 item=(\d+)', log, re.M)
    opened, = re.findall(r'^Overview pointer opened=1 item=(\d+)', log, re.M)
    if focus != clicked or clicked != opened:
        raise ValueError(f'Focus {focus}, click {clicked}, opened {opened}')
    if mode in worlds:
        shown = {int(f): int(src) for f, src in re.findall(r'^World page shown frame=(\d+) source=(\d+)', log, re.M)}
        picks = {int(f): (int(src), int(page)) for f, src, page in
                 re.findall(r'^World pick frame=(\d+) source=(\d+) page=(\d+)', log, re.M)}
        for f in (163, 165, 171):
            if picks[f] != (shown[f - 1], 0) or (f <= 165 and not re.search(rf'^Mount frame={f-1} .*page=0 visible=1', log, re.M)):
                raise ValueError(f'Missing preceding focus page for event at {f}')
            print('input', f, 'against image from', picks[f][0])
    return opened


native = activated('native')
for mode in worlds:
    world = activated(mode)
    if native != world:
        raise ValueError(f'Different activations {native} and {world}')
    print('Native and', mode, 'opened', native)

if args.translate:
    def contacts(mode):
        log = (root / mode / 'output.log').read_text()
        return re.findall(r'^World pick frame=(163|165|171) .* at=(\S+) hit=(\S+)', log, re.M)

    baseline, translated = map(contacts, worlds)
    if len(baseline) != 3 or baseline != translated:
        raise ValueError(f'Contacts moved in page coordinates {baseline} vs {translated}')
    print('Translated globe retained all three pointer contacts')

if args.occlusion:
    log = (root / 'solid' / 'output.log').read_text()
    shown, = re.findall(r'^World page shown frame=164 source=(\d+)', log, re.M)
    if not re.search(rf'^World blocked frame=165 source={shown}$', log, re.M):
        raise ValueError('Solid marker did not intercept press against displayed frame')
    if not re.search(r'^World pick frame=171 .* page=0 ', log, re.M):
        raise ValueError('Expected the underlying page to be visible again at release')
    if log.count('World blocked release') != 1 or 'World blocked release frame=171\n' not in log:
        raise ValueError('Expected exactly one blocked gesture')
    if 'Overview pointer opened' in log.split('World pick frame=177 ')[0] or activated('solid') != native:
        raise ValueError('Unexpected activation after blocked press')
    print('Solid marker intercepted initial gesture, subsequent click opened', native)


if args.skipped:
    log = (root / 'skipped' / 'output.log').read_text()
    shown, = re.findall(r'^World page shown frame=163 source=(\d+)', log, re.M)
    if ('World page shown frame=164 ' in log or
            f'World pick frame=165 source={shown} page=0 ' not in log or activated('skipped') != native):
        raise ValueError('Skipped build replaced the displayed pick map')
    log = (root / 'drift' / 'output.log').read_text()
    if ('World blocked release frame=171\n' not in log or
            'Overview pointer opened' in log.split('World pick frame=174 ')[0] or activated('drift') != native):
        raise ValueError('A moving target captured a stationary click')
    print('Skipped build retained the map and a moving target could not steal the click')

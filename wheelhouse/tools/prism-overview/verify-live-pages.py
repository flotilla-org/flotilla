"""Live local Cleat producers in an isolated Wheelhouse globe with seeded layout metadata."""
import argparse
import csv
import hashlib
import json
from itertools import zip_longest
import os
from pathlib import Path
import re
import subprocess
import sys

from preview_age import check_final

here = Path(__file__).parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--binary', type=Path, help='signed client for comparison or digest verification during audit')
parser.add_argument('--world', action='store_true', help='require GPU page delivery through the foreground pass')
parser.add_argument('--screenshots', action='store_true')
parser.add_argument('--transitions', action='store_true')
parser.add_argument('--projects', type=int, choices=(2, 6), default=6)
parser.add_argument('--pool', action='store_true', help='use the leased Metal texture pool')
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
root = args.root.resolve()
binary = args.binary or Path('build/wheelhouse')
if not args.audit:
    root.mkdir(parents=True, exist_ok=True)
    if (root / 'native').exists():
        parser.error('Use a fresh output directory or --audit')
    subprocess.run(['codesign', '--verify', binary], check=True)
    data = json.loads(subprocess.check_output(['node', here / 'fourth.mjs', '--live']))
    book = data['book']
    profile = json.loads((here / 'review.json').read_text())
    profile['levels'] = [{'by': 'project', 'profile': 'Globe'}, {'by': 'convoy', 'profile': 'Review'}]
    book['selected'] = len(book['presentations'])
    book['presentations'].append(profile)
    projects = {}
    for agent in data['facts']:
        if agent['kind'] == 'agent':
            projects.setdefault(agent['project'], []).append(agent)
    groups = list(projects.values())[:args.projects]
    sample = [agent for group in zip_longest(*groups) for agent in group if agent][:16]
    # The first orientation culls back-facing terminals. Regroup under a single
    # visible heading to demand all producers before checking their final state.
    rows = root / 'rows'
    with rows.open('w') as output:
        for at in (0, 3000):
            for i, agent in enumerate(sample):
                row = dict(agent, project='Fleet', convoy='Duty') if at else agent
                print(at, i, json.dumps([False, row]), file=output)
    env = {k: v for k, v in os.environ.items() if not k.startswith(('WH_BENCH_', 'WH_SPATIAL_', 'WH_PEER_', 'WH_GLOBE_', 'WH_PRISM_', 'WHEELHOUSE_PRISM'))}
    env.update(WH_PRESENTATIONS=json.dumps(book), WHEELHOUSE_PRISM='1',
               WH_PRISM_POOL=str(int(args.pool)), WH_PRISM_PREPARE='1', WHEELHOUSE_PRISM_SURFACE='flat', WHEELHOUSE_PRISM_TRACE='1', WH_BENCH_PREVIEWS='1', WH_BENCH_PANEL_AGE='1')
    if args.world:
        env['WH_BENCH_LIVE_PAGES'] = '1'
    cmd = [sys.executable, here.parent / 'benchmark-overview-live.py', '--binary', binary, '--output', root / 'native', '--rows', rows, '--count', '16', '--wake-after-idle']
    if args.screenshots:
        cmd.append('--screenshots')
    if args.transitions:
        cmd.append('--transitions')
    result = subprocess.run(cmd, env=env)
    if result.returncode and not (root / 'native' / 'summary.json').exists():
        raise SystemExit(result.returncode)

folder = root / 'native'
summary = json.loads((folder / 'summary.json').read_text())
if (not args.audit or args.binary) and summary['binary_sha256'] != hashlib.sha256(binary.read_bytes()).hexdigest():
    raise ValueError(f'Replay digest differs from {binary}')
log = (folder / 'output.log').read_text()
with (folder / 'frames.csv').open() as metrics:
    # The native client can flush one last row when Quit wakes it.
    # Measure the exact interval the live driver observed before shutdown.
    frames = list(csv.DictReader(metrics))[:summary['frames']]
last = int(frames[-1]['frame'])
if last + 1 != summary['frames']:
    raise ValueError('Incomplete live measurement')
if 'Prism Metal' not in log or any(t in log for t in ('panicked', 'Prism unavailable', 'trial failed', 'World page saturated')):
    raise ValueError('Invalid renderer')
if 'World page rendered' in log or list(root.rglob('*.rgba')):
    raise ValueError('Live pages must never take the atlas readback path')
demand = {int(f): int(n) for f, n in re.findall(r'^Panel frame=(\d+) eligible=\d+ requested=(\d+)', log, re.M)}
if not any(0 < n < 16 for n in demand.values()) or 16 not in demand.values():
    raise ValueError('Missing culling or regrouping')
wake = summary['wake_frame']
if not wake or last < wake or demand.get(last) != 16 or demand.get(wake - 1) != 16:
    raise ValueError(f'Expected 16 projected terminals before and after idle, got {wake=} {last=}')
# A stale six-group pitch leaves every tile technically visible, with some
# reduced to a handful of pixels. A lone page should face the camera squarely.
poses = {int(f): (int(n), float(pitch), int(manual)) for f, n, pitch, manual in
         re.findall(r'^Globe frame=(\d+) panels=(\d+) pitch=([-0-9.]+) manual=(\d)$', log, re.M)}
if not any(n == args.projects and pitch > 0 and not manual for n, pitch, manual in poses.values()):
    raise ValueError('Expected a grouped globe before the merge')
if any(poses.get(f) != (1, 0., 0) for f in (wake - 1, last)):
    raise ValueError('The automatic camera did not follow regrouping')
if summary['screenshots'] and len(summary['final_pixels']) != 16:
    raise ValueError('Incomplete set of terminal colours')
if not summary['exit_frame'] or int(frames[-1]['live_exited']) != 16:
    raise ValueError(f'Expected producer exit after delivery: {summary["failures"]}')
for frame in (summary['exit_frame'] - 1, last):
    check_final(log, frame, 16)
retired = re.findall(r'^Quit retired reads=(\d+)$', log, re.M)
if len(retired) != 1 or bool(int(retired[0])) != args.pool:
    raise ValueError(f'Expected pooled reads only with --pool at Quit, got {retired}')
shown = {int(f): int(source) for f, source in re.findall(r'^World page shown frame=(\d+) source=(\d+)', log, re.M)}
if args.world:
    dirty = [int(f) for f in re.findall(r'^World dirty frame=(\d+)', log, re.M)]
    for frame in (wake - 1, summary['exit_frame'] - 1, last):
        source = shown.get(frame)
        changed = max((d for d in dirty if d <= frame), default=None)
        if source is None or changed is None or not changed <= source <= frame:
            raise ValueError(f'Foreground delivery missed {frame=} {changed=} {source=}')
        print(f'Foreground {frame=} {source=} {changed=}')
elif shown:
    raise ValueError('Unexpected world pages in native comparison')
if not summary['render_budget'] or summary['final_terminals'] != 16 or summary['failures']:
    raise ValueError(f'Invalid live wake run: {summary["failures"]}')
print(f'Idle at {wake - 1}, final frame {last}, 16 final markers')

"""Stress the native two-window host during replay of a completed observation trial."""
import argparse
import csv
import json
import os
from pathlib import Path
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('binary', type=Path)
parser.add_argument('root', type=Path)
parser.add_argument('--combined', action='store_true',
                    help='add four slow acquisitions to the verify-replacements.py recording')
args = parser.parse_args()
binary, root = args.binary.resolve(), args.root.resolve()
reference = root / 'replay'
out = root / ('combined' if args.combined else 'observer')
trace_path = out.with_suffix('.csv')
if args.combined:
    take = json.loads((root / 'take.json').read_text())
    assert len(take['revisions']) == 7 and len(take['outcomes']) == 1
    assert not (root / 'binding.json').exists()
env = {key: value for key, value in os.environ.items() if not key.startswith('HELM_')}
env.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_PUBLISH='1', HELM_SHARE='1',
           HELM_RECORD=str(root / 'take.json'), HELM_PICK_DEPTH='1', HELM_TRACE='1',
           HELM_SHOW='replay', HELM_FRAMES=str(out), HELM_OBSERVER_TRIAL='combined' if args.combined else '1',
           HELM_RECIPES=str(root / 'absent'))
with trace_path.open('x') as trace:
    subprocess.run([binary, '--cadence'], stdout=trace, env=env, check=True, timeout=35)

faults = {54, 60, 114, 132, 240, 246, 270, 282}
rows = list(csv.reader(trace_path.read_text().splitlines()))
misses = [r for r in rows if r[0] == 'miss']
assert [(int(r[1]), int(r[2])) for r in misses] == [(f, 1) for f in sorted(faults)], misses
draws = {(int(r[1]), int(r[2])): r for r in rows if r[0] == 'draw'}
for frame in range(368):
    assert (frame, 0) in draws, frame
    due = frame < 320 and frame % 6 == 0 and not 150 <= frame < 240
    assert ((frame, 1) in draws) == (due and frame not in faults), frame
    if (frame, 1) in draws:
        assert draws[frame, 1][4:7] == ['0', '0', '0'], draws[frame, 1]
        assert draws[frame, 1][8] == draws[frame, 0][8]
for view in [0, 1]:
    serials = [int(row[3]) for (_, v), row in draws.items() if v == view]
    assert serials == list(range(1, len(serials) + 1))
if args.combined:
    sources = {(int(r[1]), int(r[2])): r for r in rows if r[0] == 'source'}
    for _, frame, _, serial in misses:
        assert int(serial) == sum(v == 1 and f < int(frame) for f, v in draws)
    for frame in (66, 102, 252, 306):
        assert int(draws[frame, 1][7]) >= 1_000_000_000 // 30, frame
        assert sources[frame, 1][6:] == sources[frame, 0][6:], frame
    window, = [r for r in rows if r[0] == 'window']
    start, notice, end = map(int, window[1:4])
    assert int(sources[319, 0][5]) <= start <= notice <= end <= int(sources[320, 0][5]), window
    subprocess.run([sys.executable, '-B', Path(__file__).with_name('window-report.py'), trace_path],
                   check=True)
expected = {p.name for p in reference.glob('*.rgba')} - {f'{f}-1.rgba' for f in faults}
assert len(list(reference.glob('*.rgba'))) == 24
assert {p.name for p in out.glob('*.rgba')} == expected
for name in expected:
    assert (out/name).read_bytes() == (reference/name).read_bytes(), name
print(f'{len(faults)} injected failures, {len(draws)} draws, {len(expected)} matching captures.')

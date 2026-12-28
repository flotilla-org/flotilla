"""Stress the native two-window host during replay of a completed observation trial."""
import csv
import os
from pathlib import Path
import subprocess
import sys

binary, root = map(lambda p: Path(p).resolve(), sys.argv[1:])
reference = root / 'replay'
out = root / 'observer'
env = {key: value for key, value in os.environ.items() if not key.startswith('HELM_')}
env.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_PUBLISH='1', HELM_SHARE='1',
           HELM_RECORD=str(root / 'take.json'), HELM_PICK_DEPTH='1', HELM_TRACE='1',
           HELM_SHOW='replay', HELM_FRAMES=str(out), HELM_OBSERVER_TRIAL='1',
           HELM_RECIPES=str(root / 'absent'))
with (root / 'observer.csv').open('x') as trace:
    subprocess.run([binary, '--cadence'], stdout=trace, env=env, check=True, timeout=35)

faults = {54, 60, 114, 132, 240, 246, 270, 282}
rows = list(csv.reader((root / 'observer.csv').read_text().splitlines()))
assert {int(r[1]) for r in rows if r[0] == 'miss'} == faults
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
expected = {p.name for p in reference.glob('*.rgba')} - {f'{f}-1.rgba' for f in faults}
assert len(list(reference.glob('*.rgba'))) == 24
assert {p.name for p in out.glob('*.rgba')} == expected
for name in expected:
    assert (out/name).read_bytes() == (reference/name).read_bytes(), name
print(f'{len(faults)} injected failures, {len(draws)} draws, {len(expected)} matching captures.')

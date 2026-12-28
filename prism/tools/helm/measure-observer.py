"""Counterbalanced native Helm replay. Omit readbacks from timing."""
import csv
import os
from pathlib import Path
import subprocess
import sys

binary, root = map(lambda p: Path(p).resolve(), sys.argv[1:])
env = {key: value for key, value in os.environ.items() if not key.startswith('HELM_')}
env.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_PUBLISH='1', HELM_SHARE='1',
           HELM_RECORD=str(root / 'take.json'), HELM_PICK_DEPTH='1', HELM_TRACE='1',
           HELM_SHOW='replay', HELM_RECIPES=str(root / 'absent'))
for i, mode in enumerate(['stock', 'delay', 'delay', 'stock']):
    env['HELM_OBSERVER_TRIAL'] = mode
    path = root / f'{i}-{mode}.csv'
    with path.open('x') as trace:
        subprocess.run([binary, '--cadence'], stdout=trace, env=env, check=True, timeout=35)
    rows = list(csv.reader(path.read_text().splitlines()))
    draws = {int(r[1]): r for r in rows if r[0] == 'draw' and r[2] == '0'}
    misses = {int(r[1]) for r in rows if r[0]=='miss' and r[2]=='0'}
    assert set(draws).isdisjoint(misses)
    assert set(draws) | misses == set(range(368))
    stamps = {f:int(r[-1]) for f,r in draws.items() if 0 < int(r[-1]) < 2**63}
    assert len(stamps) > 2
    slips = {int(r[1]):(int(r[5])-int(r[4]))/1e6 for r in rows if r[0]=='source' and r[2]=='0'}
    gaps = [(b-a)/1e6 for a,b in zip(sorted(stamps.values()),sorted(stamps.values())[1:])]
    late = [round(slips[f+1],2) if f+1 in slips else None for f in (66,102,252,306)]
    print(path.name, 'missed',len(misses),'stamped',len(stamps),'foreground next-start lateness ms',late,
          'gaps >25 ms',sum(g>25 for g in gaps),'peak ms',round(max(gaps),2),flush=True)

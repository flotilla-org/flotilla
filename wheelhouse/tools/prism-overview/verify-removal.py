"""Reassign the 111-source fixture during descent and return in signed Wheelhouse."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
folder = Path(__file__).parent
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
facts = json.loads(subprocess.check_output(['node', folder / 'fourth.mjs']))['facts']
convoy = 5925895069793956191
project = 4814543161596953905


def replay(name, ms, up):
    run = root / name
    moves = [[ms, fact['id'], 'replacement'] for fact in facts if fact['convoy']]
    clicks = [(104, 1056, 349), (134, 1052, 636)]
    if up:
        clicks.append((149, 1340, 949))
    events = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in clicks)
    subprocess.run([sys.executable, folder / 'demo.py', run, '--add', folder / 'expedition.json',
                    '--check-reference'], check=True, env=dict(os.environ, WH_SPATIAL_INPUT=events,
                                                               WH_FOURTH_MOVES=json.dumps(moves)))
    log = (run / 'output.log').read_text()
    if 'panicked' in log or f'World branch={convoy} previous=0' not in log:
        raise ValueError(f'{name} never entered expected convoy')
    poses = [dict((key, float(value) if key == 'blend' else int(value))
                  for key, value in re.findall(r'(\w+)=([.0-9]+)', line))
             for line in log.splitlines() if line.startswith('World pose ')]
    flights = [(a, b) for a, b in zip(poses, poses[1:]) if a['revision'] != b['revision']
               and a['target'] == project and 0 < a['blend'] < 1
               and a['branch'] == (0 if up else convoy) and a['previous'] == (convoy if up else 0)]
    if len(flights) != 1:
        raise ValueError(f'{name} did not change membership mid-flight')
    before, after = flights[0]
    if not (after['frame'] == before['frame'] + 1 and after['target'] == project
            and after['branch'] == after['previous'] == 0 and after['blend'] == 1
            and after['branches'] < before['branches']):
        raise ValueError(f'{name} stale transition {before} -> {after}')
    print(name, before, after)


replay('descent', 2400, False)
replay('return', 2600, True)

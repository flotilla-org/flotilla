"""Release a membership batch from another process during a signed host gesture."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

folder = Path(__file__).parent
root = Path(sys.argv[1]).resolve()
root.mkdir(parents=True, exist_ok=False)
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
facts = json.loads(subprocess.check_output(['node', folder / 'fourth.mjs']))['facts']
moves = [[0, fact['id'], 'replacement'] for fact in facts if fact['convoy']]
convoy = 5925895069793956191
replacement = 5040410307663398281


def replay(name, moving, change, delay):
    run = root / name
    gate = root / (name + '.ready')
    events = '104 p 1056 349 0;106 r 1056 349 0;'
    if moving:
        events += '134 p 1052 636 0;136 r 1052 636 0;141 p 1052 636 0;159 r 1052 636 0'
    else:
        events += '134 p 1052 636 0;154 r 1052 636 0'
    if change:
        events += ';163 p 1052 636 0;165 r 1052 636 0'
    env = dict(os.environ, WH_SPATIAL_INPUT=events, WH_FOURTH_MOVES=json.dumps(moves),
               WH_FOURTH_MOVE_GATE=str(gate))
    log = run / 'output.log'
    with subprocess.Popen([sys.executable, folder / 'demo.py', run, '--add',
                           folder / 'expedition.json', '--check-reference'], env=env) as child:
        while change and child.poll() is None:
            if log.exists() and log.read_text().count('Spatial press ') >= 2 + moving:
                time.sleep(delay)
                gate.touch()
                break
            time.sleep(.001)
        if child.wait():
            raise ValueError(f'{name} replay failed')

    lines = log.read_text().splitlines()
    presses = [i for i, line in enumerate(lines) if line.startswith('Spatial press ')]
    releases = [i for i, line in enumerate(lines) if line.startswith('Spatial release ')]
    if len(presses) != len(releases) or len(presses) != 2 + moving + change:
        raise ValueError(f'{name} lost pointer events')
    held = 1 + moving
    press, release = presses[held], releases[held]
    poses = [dict(re.findall(r'(\w+)=([.0-9]+)', line)) for line in lines[press:release]
             if line.startswith('World pose ')]
    branches = [int(line.split()[1].split('=')[1]) for line in lines if line.startswith('World branch=')]
    if not change:
        if branches != [convoy] or lines[press].split()[2:] != lines[release].split()[2:]:
            raise ValueError('unchanged long click failed')
        print(name, branches)
        return
    changes = [(a, b) for a, b in zip(poses, poses[1:]) if a['revision'] != b['revision']]
    if len(changes) != 1:
        raise ValueError(f'{name} update missed held interval')
    a, b = changes[0]
    if moving and not (int(a['branch']) == convoy and 0 < float(a['blend']) < 1):
        raise ValueError(f'{name} update outside flight')
    if b['branch'] != '0' or b['previous'] != '0' or a['target'] != b['target'] or float(b['blend']) != 1:
        raise ValueError(f'{name} stale path after revision')
    if any(line.startswith(('World hit ', 'World branch=')) for line in lines[press:presses[-1]]):
        raise ValueError(f'{name} held press activated')
    if (f'cluster={replacement} ' not in lines[release] or
            lines[release].split()[2:] != lines[presses[-1]].split()[2:] or
            branches != ([convoy] if moving else []) + [replacement]):
        raise ValueError(f'{name} replacement did not accept exactly one fresh click')
    print(name, 'revision at frame', b['frame'], 'prior blend', a['blend'], branches)


replay('control', False, False, 0)
replay('still', False, True, .041)
replay('flight', True, True, .023)
replay('later', True, True, .072)

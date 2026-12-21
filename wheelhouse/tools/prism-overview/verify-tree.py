"""Replay three-level navigation in a 1540 × 980 native Expedition window."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser()
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
folder = Path(__file__).parent


def replay(name, clicks, frames=90, profile='expedition'):
    path = args.root / name
    if not args.audit:
        events = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in clicks)
        subprocess.run([sys.executable, folder / 'demo.py', path, '--add', folder / f'{profile}.json',
                        '--check-reference', '--phase-frames', str(frames)],
                       env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
    log = (path / 'output.log').read_text()
    assert 'panicked' not in log and 'applied=0' not in log
    assert 'World mode=1 placements=111' in log
    assert (path / 'phase-1.ppm').read_bytes().startswith(b'P6\n1540 980\n255\n')
    return log


def route(log):
    return re.findall(r'World branch=(\d+) previous=(\d+)', log)


deep = [(104, 1056, 349), (134, 1052, 636), (158, 1153, 524)]
back = replay('return', deep + [(167, 1340, 949), (174, 1340, 949)])
convoy, kind = '5925895069793956191', '6869332760697316018'
descent = [(convoy, '0'), (kind, convoy)]
assert route(back) == descent + [(convoy, kind), ('0', convoy)]
adjust = replay('adjust', [(110, 1056, 349), (144, 1150, 58), (151, 1052, 636), (161, 1320, 414)])
assert f'cluster={convoy} item=0' in adjust and 'Presentation op=18 row=2 applied=1' in adjust
assert not route(adjust)
# Click the marker during approach and its label once the camera settles.
# The older 170→172 gesture starts on a platform and ends on a marker.
# verify-crossing.py retains that input and requires cancellation.
marker = replay('item', deep + [(172, 1000, 645)])
label = replay('settled', [(t+30, x, y) for t, x, y in deep] + [(226, 1000, 645)], 120)
assert route(marker) == route(label) == descent
target = f'group=4814543161596953905 cluster={kind} item=6175916007546398613'
assert f'World hit {target}' in marker and f'World label {target}' in label
print('Verified descent, two Up steps, local override and pill bar identity')

# Same source, now wall → spherical cap → grid. Enter the tilted deck by
# label, then change the enclosing world without losing the active branch.
wall = [(166, 1056, 375), (209, 1034, 670)]
curve = replay('curve', wall, 120, 'orrery')
assert route(curve) == descent[:1]
switch = replay('curve-islands', [(t+40,x,y) for t,x,y in wall] +
                [(277, 880, 338), (289, 1030, 58), (296, 960, 445)], 160, 'orrery')
assert route(switch) == descent
assert 'World mode=2 placements=111 focus=1.000' in switch.split('Presentation op=17 row=0 applied=1')[-1]
print('Verified nested Wall, Globe and Grid in both placements')

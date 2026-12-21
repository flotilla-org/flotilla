"""A clipped keyboard target cannot receive Return, even after zooming out."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

EVENTS = ('105 k 1 0 0;110 k 1 0 0;115 k 1 0 0;120 k 1 0 0;'
          '128 s 815 450 -550;142 k 0 0 0;150 s 815 450 550;158 k 0 0 0;'
          '161 k 1 0 0;165 k 0 0 0')


def audit(path):
    log = (path / 'output.log').read_text()
    if 'Prism Metal' not in log or 'Prism unavailable' in log or 'panicked' in log:
        raise ValueError(f'Invalid native render in {path}')
    rows = [tuple(map(int, row)) for row in re.findall(
        r'^Placement frame=(\d+) visible=(\d+) selected=(\d+) focused=(\d+)$', log, re.M)]
    if [row[0] for row in rows] != list(range(720)):
        raise ValueError(f'Incomplete placement walk in {path}')
    if not (0 < rows[135][1] < min(rows[121][1], rows[155][1])):
        raise ValueError(f'Zoom did not clip the view in {path}')
    for frame, visible, selected, focused in rows[105:166]:
        if focused != int(frame <= 128 or 161 <= frame < 165) or not visible:
            raise ValueError(f'Unexpected focus at {frame} in {path}')
    if path.name == 'globe' and [rows[i][2] for i in (121, 135, 155)] != [1, 0, 1]:
        raise ValueError('The current workspace should disappear and return independently of focus')
    keys = re.findall(r'^Overview key .*?accept=(\d+) item=(\d+) index=\d+$', log, re.M)
    opened = re.findall(r'^Overview key opened=(\d+) item=(\d+)$', log, re.M)
    if (len(keys) != 6 or [a for a, _ in keys] != ['0'] * 5 + ['1'] or keys[3][1] == keys[4][1]
            or keys[4][1] != keys[5][1] or opened != [('1', keys[5][1])]):
        raise ValueError(f'Wrong workspace in {path}: {keys}, {opened}')
    print(path.name, [rows[i][1] for i in (121, 135, 155)], 'cleared', keys[3][1], 'opened', keys[5][1])


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
for mode in ('wall', 'globe'):
    if not args.audit:
        subprocess.run([sys.executable, Path(__file__).with_name('fleet.py'), args.root, mode],
                       env=dict(os.environ, WH_BENCH_PLACEMENT='1', WH_SPATIAL_INPUT=EVENTS), check=True)
    audit(args.root / mode)

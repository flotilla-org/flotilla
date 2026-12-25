"""Replay camera, layout and identity checks in the signed 1540 × 980 client."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser()
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true', help='check previously captured logs and frames')
args = parser.parse_args()


# demo.py captures at the end of each 90-frame phase. Check the worker
# receipt before interpreting a missing or older picture as a layout change.
def check_checkpoint(name, log, phase):
    frame = (phase + 1) * 90 - 1
    receipt = re.search(rf'^World .* frame={frame} request=(\d+) shown=(\d+) ', log, re.M)
    if not receipt:
        raise AssertionError(f'{name} phase {phase} has no spatial trace at frame {frame}')
    requested, shown = map(int, receipt.groups())
    if not shown or requested != shown:
        raise AssertionError(f'{name} phase {phase} captured before the requested view arrived '
                             f'at frame {frame} (request={requested} shown={shown})')


def run(name, layout, events, extra=()):
    path = args.root / name
    if not args.audit:
        subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), path,
                        '--check-reference', '--world', layout, *extra],
                       env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
    log = (path / 'output.log').read_text()
    assert 'panicked' not in log and 'applied=0' not in log
    for phase in (1, 4):
        check_checkpoint(name, log, phase)
    frame = (path / 'phase-1.ppm').read_bytes()
    assert frame.startswith(b'P6\n1540 980\n255\n')
    assert frame != (path / 'phase-4.ppm').read_bytes()
    return log, frame


def selected(log):
    return re.search(r'World hit group=(\d+) cluster=\d+ item=\d+', log)[1]


wide, baseline = run('wide', '3D Scatter',
                     '380 p 702 240 0;385 m 822 255 0;389 m 930 305 0;395 r 930 305 0;401 s 860 395 -26')
assert 'World mode=1 placements=111' in wide and 'yaw=-' in wide and 'zoom=1.127' in wide

chart, close = run('picked', '3D Scatter',
                   '112 p 1056 349 0;114 r 1056 349 0;380 p 1056 349 0;382 r 1056 349 0;397 p 1340 949 0;399 r 1340 949 0')
assert 'World mode=1 placements=111 focus=1.000' in chart
assert 'focus=0.000' in chart.split('World hit')[-1]
returned = (args.root / 'picked/phase-4.ppm').read_bytes()
# Ignore chrome, pointer hover and the edge navigation strip.
def scene(frame):
    pixels = frame.split(b'\n255\n', 1)[1]
    return b''.join(pixels[(y*1540+405)*3:(y*1540+1530)*3] for y in range(125,905))


assert scene(baseline) != scene(close)
assert scene(baseline) == scene(returned), 'Back changed the settled view'

islands, landed = run('picked-islands', 'Islands',
                      '112 p 1056 472 0;114 r 1056 472 0;380 p 730 220 0;386 m 880 300 0;388 r 880 300 0;396 s 891 320 -26')
assert 'World mode=2 placements=111 focus=1.000' in islands
assert 'yaw=-' in islands and 'zoom=1.127' in islands

swap, switched = run('swap', '3D Scatter',
                     '110 p 1056 349 0;112 r 1056 349 0;147 p 1030 58 0;149 r 1030 58 0;154 p 960 445 0;156 r 960 445 0;382 p 1040 58 0;384 r 1040 58 0;391 p 960 378 0;393 r 960 378 0')
assert selected(chart) == selected(islands) == selected(swap)
assert 'World mode=2 placements=111 focus=1.000' in swap.split('Presentation op=17 row=0 applied=1')[1]
assert scene(landed) == scene(switched), 'Switch and direct entry differ'
live, start = run('changing', '3D Scatter', '', ['--live', '--from-ms', '39000'])
end = (args.root / 'changing/phase-4.ppm').read_bytes()
assert live.count('World mode=1 placements=111 focus=0.000 yaw=0.180 zoom=1.000 result=2') >= 3
changed = sum(abs(a-b) > 32 for a,b in zip(scene(start),scene(end)))
assert 10 < changed < len(scene(start)) // 20, changed
print('Verified chart, terrain, camera, selection, Back and focused placement change', selected(chart))

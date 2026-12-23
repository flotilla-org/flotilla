"""Compare independent native renderer options on an identical curved descent."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
folder = Path(__file__).parent
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
events = '166 p 1056 375 0;168 r 1056 375 0;209 p 1034 670 0;211 r 1034 670 0'


def replay(name, models, lift):
    path = root / name
    if '--audit' not in sys.argv:
        subprocess.run([sys.executable, '-B', folder / 'demo.py', path, '--add', folder / 'orrery.json',
                        '--check-reference', '--phase-frames', '120'],
                       env=dict(os.environ, WH_SPATIAL_INPUT=events, WH_WORLD_MODELS=models, WH_WORLD_LIFT=lift),
                       check=True)
    log = (path / 'output.log').read_text()
    assert re.findall(r'World branch=(\d+) previous=(\d+)', log) == [('5925895069793956191', '0')]
    assert 'World mode=1 placements=111 focus=1.000' in log
    receipt = re.search(r'^World mode=.* frame=239 (.*)$', log, re.M)
    assert receipt, name
    shown = dict(field.split('=', 1) for field in receipt[1].split())
    assert shown['branch'] == shown['image'] == '5925895069793956191', (name, shown)
    assert shown['request'] == shown['shown'] and float(shown['blend']) == 1, (name, shown)
    frames = []
    for i, (w, h) in enumerate([(1540, 980)] * 5 + [(900, 600)] + [(1200, 800)] * 2):
        header, rgb = (path / f'phase-{i}.ppm').read_bytes().split(b'\n255\n', 1)
        assert header == f'P6\n{w} {h}'.encode() and len(rgb) == w * h * 3
        frames.append(rgb)
    return frames


static = replay('static', '0', '0')
models = replay('models', '1', '0')
cpu = replay('cpu', '1', '1')
gpu = replay('resident', '1', 'gpu')
for label, a, b in [('geometry', static, models), ('lift', models, cpu), ('CPU vs resident', cpu, gpu)]:
    changed = [i for i in range(8) if a[i] != b[i]]
    print(label, 'changed frames', changed)
    if label == 'lift':
        assert 1 in changed, 'No lift visible during descent'
    if label in ('geometry', 'CPU vs resident'):
        assert not changed, 'Inspect motion parity before accepting a new reference'

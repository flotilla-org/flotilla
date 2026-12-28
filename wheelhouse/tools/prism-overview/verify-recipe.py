"""Check recipe adoption, rejection and withdrawal in the native Wheelhouse demo."""
from pathlib import Path
import os
import subprocess
import sys
import time

folder = Path(__file__).resolve().parent
root = Path(sys.argv[1]).resolve()
root.mkdir(parents=True, exist_ok=True)
recipe = root / 'current.json'
source = folder.parents[2] / 'prism/examples/activity.json'


def publish(text):
    tmp = recipe.with_suffix('.tmp')
    tmp.write_text(text)
    tmp.replace(recipe)


def capture(mode):
    env = os.environ.copy()
    env.pop('WH_PRISM_RECIPE', None)
    env['WH_SPATIAL_INPUT'] = '380 p 702 240 0;385 m 822 255 0;389 m 930 305 0;395 r 930 305 0;401 s 860 395 -26'
    if mode != 'unchanged':
        publish(source.read_text())
        env['WH_PRISM_RECIPE'] = str(recipe)
    out = root / mode
    args = [sys.executable, '-B', folder / 'demo.py', out, '--check-reference', '--world', '3D Scatter']
    with subprocess.Popen(args, env=env) as child:
        if mode == 'live':
            for frame, text in [(1, '{"bindings":{"typo":{"source":"activity"}}}'), (4, '{"bindings":{}}')]:
                while child.poll() is None and not (out / f'phase-{frame}.ppm').exists():
                    time.sleep(.025)
                publish(text)
        if child.wait():
            raise RuntimeError(f'{mode} capture failed')


def view(mode, phase):
    data = (root / mode / f'phase-{phase}.ppm').read_bytes()
    w, h = (1200, 800) if phase == 7 else (1540, 980)
    header = f'P6\n{w} {h}\n255\n'.encode()
    if not data.startswith(header) or len(data) != len(header) + w*h*3:
        raise ValueError('Unexpected capture size')
    return b''.join(data[len(header)+(w*y+405)*3:len(header)+(w*y+w-10)*3] for y in range(125, h-75))


if '--reuse-controls' not in sys.argv:
    capture('unchanged')
    capture('active')
capture('live')
if 'Prism recipe rejected' not in (root / 'live/output.log').read_text():
    raise RuntimeError('No evidence of rejecting the invalid destination')
for phase, expected in [(1, 'active'), (4, 'active'), (7, 'unchanged')]:
    if view('active', phase) == view('unchanged', phase) or view('live', phase) != view(expected, phase):
        raise RuntimeError(f'Phase {phase} expected distinct controls and exact match to {expected}')
    print(f'phase {phase} matched {expected}')

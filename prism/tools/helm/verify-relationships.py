"""Run two independent Pool authors through both local and child pose delivery."""
from pathlib import Path
import os
import subprocess
import sys

here = Path(__file__).resolve().parent
binary = Path(sys.argv[1]).resolve()
root = Path(sys.argv[2]).resolve()
root.mkdir(parents=True)
width, height = 1280, 720
stride = 4 * width
steps = ('first', 'alternate', 'replaced', 'motion', 'returned', 'replay')


def capture(author, mode):
    out = root / author.name / mode
    out.mkdir(parents=True)
    env = {**os.environ, 'HELM_POOL': '1', 'HELM_RELATIONSHIPS': '1',
           'HELM_POSE': mode, 'HELM_RECIPES': str(author),
           'HELM_TAKE': str(here / 'take.txt')}
    with (out / 'trace.log').open('w') as log:
        subprocess.run([binary, out], env=env, check=True, timeout=60, stdout=log)
    return out


def frame(out, step, eye):
    data = (out / f'{step}-{eye}.rgba').read_bytes()
    if len(data) != stride * height:
        raise RuntimeError(f'Expected a 1280×720 RGBA image in {out}')
    return data


for author in (here / 'recipes', here / 'recipes/crosswind'):
    local = capture(author, 'local')
    child = capture(author, 'process')
    if (local / 'trace.log').read_bytes() != (child / 'trace.log').read_bytes():
        raise RuntimeError(f'{author.name} changed route decisions')
    for eye in (0, 1):
        for step in steps:
            if frame(local, step, eye) != frame(child, step, eye):
                raise RuntimeError(f'{author.name} delivery mismatch at {step}, lens {eye}')
    first = frame(local, 'first', 0)
    for step in ('alternate', 'replaced'):
        image = frame(local, step, 0)
        if image == first or any(
                image[i:i+stride//2] != first[i:i+stride//2]
                for i in range(0, len(first), stride)):
            raise RuntimeError(f'{author.name} failed right-only change at {step}')
    print(f'{author.name}: matched decisions and 12 views, isolated both changes to the right half')

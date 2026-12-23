"""Retain the original moving click and force a longer press across the marker."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys


def run(root, release, audit):
    folder = Path(__file__).parent
    if not audit:
        clicks = [(104, 1056, 349), (134, 1052, 636), (158, 1153, 524)]
        events = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in clicks)
        events += f';170 p 1000 645 0;{release} r 1000 645 0'
        subprocess.run([sys.executable, folder / 'demo.py', root, '--add', folder / 'expedition.json',
                        '--check-reference', '--phase-frames', '90'], env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
    log = (root / 'output.log').read_text()
    edges = re.findall(r'Spatial (press|release) generation=(\d+) group=(\d+) cluster=(\d+) item=(\d+)', log)
    if len(edges) != 8:
        raise ValueError(f'Expected four gestures, observed {edges}')
    down, up = edges[-2:]
    if (down[0], up[0]) != ('press', 'release') or down[1:4] != up[1:4] or down[1] == '0':
        raise ValueError(f'Wrong gesture scope {down} {up}')
    if down[2:] != ('4814543161596953905', '6869332760697316018', '0'):
        raise ValueError(f'Expected press on the platform, observed {down}')
    tail = log.rsplit('Spatial press', 1)[-1]
    actions = re.findall(r'World (?:hit|label) group=(\d+) cluster=(\d+) item=(\d+)', tail)
    if release == 172 and up[-1] == '0':
        # The worker may still be showing the platform at the old release time.
        if actions != [down[2:]]:
            raise ValueError(f'Platform action did not target the original press {actions}')
    # Camera motion can sweep several markers across the point. Any nonzero
    # workspace in this cluster must cancel a press begun on its platform.
    elif up[-1] == '0' or actions or 'World branch=' in tail:
        raise ValueError(f'Expected a cancelled crossing, observed {down} {up} {actions}')
    print(root.name, down, up, actions)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    run(args.root / 'original', 172, args.audit)
    run(args.root / 'held', 176, args.audit)

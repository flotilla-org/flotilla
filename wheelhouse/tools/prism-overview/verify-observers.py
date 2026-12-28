"""Exercise two native cameras, one mutable hierarchy, and two private target pools."""
from collections import defaultdict
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
driver = Path(__file__).with_name('demo.py')
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)


def replay(layout, shared):
    path = root / layout / ('shared' if shared else 'independent')
    primary = '421 p 730 220 0;427 m 880 300 0;429 r 880 300 0;436 s 891 320 -26'
    peer = '421 p 730 220 0;427 m 605 300 0;429 r 605 300 0;436 s 891 320 26'
    if '--audit' not in sys.argv:
        subprocess.run([sys.executable, '-B', driver, path, '--world', layout, '--live',
                        '--phase-frames', '100', '--peer', peer],
                       env=dict(os.environ, WH_WORLD_MODELS='1', WH_WORLD_SCENE=str(int(shared)),
                                WH_PRISM_PREPARE='1', WH_SPATIAL_INPUT=primary), check=True)
    log = (path / 'output.log').read_text()
    if 'panicked' in log or 'Prism unavailable' in log:
        raise ValueError(f'{path}: worker failure')
    views = defaultdict(set)
    poses = defaultdict(set)
    uploads = 0
    for worker, recipe, pose, yaw, upload in re.findall(
            r'^Prism pose worker=(\S+) recipe=(\d+) pose=(\d+) version=\d+ revision=\d+ yaw=(\S+) upload=(\w+)$', log, re.M):
        poses[recipe, pose].add(worker)
        views[worker].add(float(yaw))
        uploads += int(upload == 'true')
    if len(views) != 2 or any(len(angles) < 2 for angles in views.values()) or len(set.union(*views.values())) < 3:
        raise ValueError(f'{path}: both cameras must move independently {views}')
    reused = sum(len(workers) == 2 for workers in poses.values())
    if bool(reused) != shared:
        raise ValueError(f'{path}: unexpected cross-window reuse {reused}')
    print(path, 'poses', len(poses), 'shared', reused, 'uploads', uploads)
    return path, len(poses)


for layout in ('3D Scatter', 'Islands'):
    before, separate = replay(layout, False)
    after, together = replay(layout, True)
    if together >= separate:
        raise ValueError(f'{layout}: no reduction in pose versions')
    for index in range(8):
        frame = f'phase-{index}.ppm'
        if (before / frame).read_bytes() != (after / frame).read_bytes():
            raise ValueError(f'{layout}: review {frame} before accepting')

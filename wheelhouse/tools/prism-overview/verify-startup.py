"""Hold focus across the first Metal image in the signed native overview."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
driver = Path(__file__).with_name('demo.py')
# First opening at 210, second at 840. Select while pipelines are cold,
# keep the same mark through arrival, then exercise descent on reopening.
events = ('240 k 1 0 0;250 k 0 1 0;260 k 1 0 0;'
          '860 k 1 0 0;870 k 0 1 0;880 k 0 0 0;912 k 1 0 0;922 k 0 0 0;'
          '940 k 1 0 0;963 k 0 0 0')


def trial(name, delayed):
    folder = args.root / name / ('delayed' if delayed else 'normal')
    if not args.audit:
        env = dict(os.environ, WH_BENCH_PLACEMENT='1', WH_SPATIAL_INPUT=events, WH_PRISM_POOL='1')
        env.pop('WH_PRISM_DELAY_PIPELINES', None)
        env.pop('WH_PRISM_PREPARE', None)
        if delayed:
            env['WH_PRISM_DELAY_PIPELINES'] = '1'
        subprocess.run([sys.executable, driver, folder, '--check-reference', '--world', name,
                        '--phase-frames', '210'], env=env, check=True)
    log = (folder / 'output.log').read_text()
    if 'Prism lost' in log or 'Prism unavailable' in log:
        raise ValueError(f'Worker failed in {folder}')
    labels = {int(i) for i in re.findall(r'^World labels frame=(\d+) ', log, re.M)}
    image = re.search(r'^World mode=.*\nMark frame=(\d+) ', log, re.M)
    if not image or int(image[1]) >= 419:
        raise ValueError(f'No rendered handoff during first opening in {folder}')
    if not delayed and int(image[1]) >= 240:
        raise ValueError(f'Control could not present before the first key in {folder}')
    if delayed and (not {240, 250, 260} <= labels or int(image[1]) <= 260):
        raise ValueError(f'No evidence of navigation before the image in {folder}')
    marks = {int(i): key for i, key in re.findall(r'^Mark frame=(\d+) visible=\d+ focus=(.*)$', log, re.M)}
    walk = [marks.get(i) for i in (240, 250, 260)]
    if not all(walk) or len(set(walk)) < 2 or any(marks.get(i) != walk[-1] for i in range(260, 420)):
        raise ValueError(f'Lost first selection in {folder}: {walk}')
    opened = re.findall(r'^Overview key opened=1 item=(\d+)$', log, re.M)
    if len(opened) != 1 or not marks.get(962, '').endswith('.' + opened[0]):
        raise ValueError(f'Wrong workspace in {folder}: {opened}')
    print(name, folder.name, 'first mark', min(marks), 'first image', image[1], 'opened', opened[0])
    return folder, walk, opened


for world in ('3D Scatter', 'Islands'):
    normal, *before = trial(world, False)
    delayed, *after = trial(world, True)
    if before != after:
        raise ValueError(f'Changed occurrence or destination for {world}')
    for i in range(8):
        frame = f'phase-{i}.ppm'
        if (normal / frame).read_bytes() != (delayed / frame).read_bytes():
            raise ValueError(f'{world} changed {frame}')
    print(world, '8 identical whole-window captures')

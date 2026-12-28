"""A rearrangement should refit only the undirected Globe camera."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
root = parser.parse_args().root
root.mkdir(parents=True, exist_ok=True)
here = Path(__file__).parent
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
data = json.loads(subprocess.check_output(['node', here / 'fourth.mjs', '--live']))
profile = json.loads((here / 'review.json').read_text())
profile['levels'] = [{'by': 'convoy', 'profile': 'Globe'}]
book, moves = root / 'profile.json', root / 'moves.json'
book.write_text(json.dumps(profile))
# The synthetic clock reaches 2500 ms at frame 150, after the optional drag.
moves.write_text(json.dumps([[2500, item['id'], 'One'] for item in data['facts']]))
drag = '96 p 812 452 0;97 m 810 500 0;98 m 809 562 0;99 r 809 562 0'
for label, events in [('auto', ''), ('manual', drag)]:
    dest = root / label
    subprocess.run([sys.executable, here / 'demo.py', dest, '--check-reference', '--add', book, '--moves', moves],
                   env=dict(os.environ, WH_BENCH_PREVIEWS='1', WH_SPATIAL_INPUT=events), check=True)
    log = (dest / 'output.log').read_text()
    poses = {int(f): (int(n), float(pitch)) for f, n, pitch in
             re.findall(r'^Globe frame=(\d+) panels=(\d+) pitch=([-0-9.]+)', log, re.M)}
    count, pitch = poses[120]
    if count <= 1 or pitch == 0 or (pitch != poses[90][1]) != bool(events):
        raise ValueError(f'Unexpected initial {label} camera {poses[90]}, {poses[120]}')
    for frame in (175, 420):
        if poses[frame] != (1, pitch if events else 0):
            raise ValueError(f'Unexpected {label} camera at frame {frame}: {poses[frame]}')
    print(label, poses[120], 'to', poses[420])

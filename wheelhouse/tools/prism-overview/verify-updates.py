"""Alternate the reference and retained policies inside one signed Wheelhouse build."""
import csv
import math
import os
from pathlib import Path
import re
import subprocess
import sys


def measure(run):
    with (run / 'frames.csv').open() as source:
        rows = [r for r in csv.DictReader(source) if int(r['phase']) > 0]
    if len(rows) != 630:
        raise ValueError(f'Incomplete frame trace in {run}')
    return [sorted(int(r[key]) for r in rows)[math.ceil(len(rows)*.95)-1]
            for key in ('frame_us', 'window_us', 'event_wait_us')]


root = Path(sys.argv[1]).resolve()
driver = Path(__file__).with_name('verify-activity.py')
audit = '--audit' in sys.argv
if not audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
baseline = root / '0-reference'
for index, policy in enumerate(('reference', 'retained', 'retained', 'reference')):
    run = root / f'{index}-{policy}'
    if not audit:
        env = os.environ.copy()
        env.pop('WH_WORLD_REFERENCE', None)
        if policy == 'reference':
            env['WH_WORLD_REFERENCE'] = '1'
        subprocess.run([sys.executable, driver, run], check=True, env=env)
    log = (run / 'output.log').read_text()
    counts = re.findall(r'^World builds=(\d+) terrain=(\d+) beacons=(\d+)', log, re.M)
    patches = re.findall(r'^World upload partial=true vertices=(\d+) total=(\d+)', log, re.M)
    if not counts or counts[-1][1] != '1' or bool(patches) != (policy == 'retained'):
        raise ValueError(f'Unexpected update path in {run}')
    for phase in range(8):
        image = f'phase-{phase}.ppm'
        if (baseline / image).read_bytes() != (run / image).read_bytes():
            raise ValueError(f'Different frame in {run / image}')
    print(run.name, 'full builds', counts[-1][0], 'partial vertices', patches, 'p95 frame/window/wait µs', measure(run))

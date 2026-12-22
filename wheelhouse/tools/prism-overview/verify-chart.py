"""Compare the same signed fleet and input on tangent and wrapped pages."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
parser.add_argument('--timing', action='store_true', help='omit expensive per-tile pointer probes')
args = parser.parse_args()
verify = Path(__file__).with_name('verify-preview-demand.py')
for mode in ('tangent', 'surface'):
    command = [sys.executable, '-B', verify, args.root / mode]
    if args.audit:
        command.append('--audit')
    if not args.timing:
        command.append('--probes')
    subprocess.run(command, env=dict(os.environ, WH_GLOBE_MAPPING=mode), check=True)
    for variant in ('ref', 'filtered'):
        for lens in ('wall', 'globe'):
            run = args.root / mode / variant / lens
            log = (run / 'output.log').read_text()
            wrapped = mode == 'surface' and lens == 'globe'
            meshes = re.findall(r'^Chart vertices=(\d+) indices=(\d+)$', log, re.M)
            if bool(meshes) != wrapped or any(int(v) < 4 or int(i) % 3 for v, i in meshes):
                raise ValueError(f'Unexpected mapping at {run}')
            if mode != 'surface':
                continue
            baseline = args.root / 'tangent' / variant / lens
            changed = [i for i in range(8) if (run / f'phase-{i}.ppm').read_bytes()
                       != (baseline / f'phase-{i}.ppm').read_bytes()]
            if bool(changed) != wrapped:
                raise ValueError(f'{lens} changed phases {changed}')
            print(f'{variant} {lens} changed phases {changed}')

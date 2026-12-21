"""Exercise the ready and pending hit maps in the same signed Expedition client."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
folder = Path(__file__).parent
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
for name in ('ready', 'pending'):
    run = root / name
    # The first press is on the raised platform. The second is on its
    # native caption, which remains available during pipeline setup.
    events = '130 p 1056 349 0;132 r 1056 349 0'
    env = dict(os.environ, WH_BENCH_PLACEMENT='1', WH_FOURTH_MOVES='[]')
    env.pop('WH_PRISM_PREPARE', None)
    env.pop('WH_PRISM_DELAY_PIPELINES', None)
    if name == 'pending':
        env['WH_PRISM_DELAY_PIPELINES'] = '1'
        events += ';142 p 1060 378 0;144 r 1060 378 0'
    env['WH_SPATIAL_INPUT'] = events
    subprocess.run([sys.executable, folder/'demo.py', run, '--add', folder/'expedition.json',
                    '--check-reference', '--phase-frames', '110'], env=env, check=True)
    log = (run / 'output.log').read_text()
    actions = re.findall(r'^World (hit|label) group=(\d+) ', log, re.M)
    edge = 'hit' if name == 'ready' else 'label'
    if actions != [(edge, '4814543161596953905')]:
        raise ValueError(f'{name} unexpected action {actions}')
    if name == 'pending':
        for frame in (130, 132, 142, 144):
            if f'World labels frame={frame} ' not in log:
                raise ValueError(f'Frame {frame} outside the startup window')
        if (not re.search(r'^World pose frame=140 .* target=0 ', log, re.M) or
                not re.search(r'^World pose frame=145 .* target=4814543161596953905 ', log, re.M)):
            raise ValueError('The invisible platform or the visible label changed the wrong target')
        if log.index('World label group=') > log.index('Prism startup_us'):
            raise ValueError('Caption was activated too late')
    print(name, actions)

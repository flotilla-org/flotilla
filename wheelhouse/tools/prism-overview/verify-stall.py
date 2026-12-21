"""Hold an optional renderer past the native fallback deadline, then recover or exit."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
driver = Path(__file__).with_name('demo.py')
events = ('120 k 1 0 0;130 k 0 1 0;150 k 1 0 0;192 k 0 0 0;380 k 1 0 0;390 k 0 1 0;'
          '400 k 0 0 0;432 k 1 0 0;442 k 0 0 0;448 k 1 0 0;452 k 0 0 0')
for policy in ['park', 'accept', 'slow', '1']:
    parked = policy in ('park', 'accept')
    run = root / policy
    if '--audit' not in sys.argv:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
        env = dict(os.environ, WH_BENCH_PLACEMENT='1', WH_PRISM_POOL='1', WH_SPATIAL_INPUT=events + (';645 k 0 0 0' if policy == 'accept' else ''),
                   WH_PRISM_HOLD_RESIZE='park' if parked else policy)
        subprocess.run([sys.executable, driver, run, '--check-reference', '--world', '3D Scatter'],
                       env=env, check=True)
    log = (run / 'output.log').read_text()
    if log.count('Prism holding resize') != 1 or 'Prism lost' in log or 'panicked' in log:
        raise ValueError(f'{policy} missing hold or restarted worker')
    held = log.split('Prism holding resize')[1]
    before, released, after = held.partition('Prism released resize')
    if bool(released) != (not parked) or before.count('Prism stalled, using native overview') != int(policy != '1'):
        raise ValueError(f'{policy} unexpected fallback or release')
    if 'Placement frame=452 ' not in before or 'Overview key opened' in before.split('Prism stalled')[0] or 'Mark frame=' in before:
        raise ValueError(f'{policy} stopped or accepted stale input')
    if policy != '1':
        fallback = before.split('Prism stalled, using native overview')[1]
        frames = re.findall(r'^Placement frame=(\d+) ', fallback, re.M)
        if not frames or 'World mode=' in fallback or 'Prism responsive' in fallback:
            raise ValueError(f'{policy} did not continue in fallback')
        if not re.search(r'^Placement frame=\d+ visible=[1-9]\d* selected=\d+ focused=1$', fallback, re.M):
            raise ValueError(f'{policy} lost visible native occurrence')
        print(policy, 'native placement frames', frames[0], frames[-1])
    if not parked and ('World mode=' not in after or after.count('Prism responsive') != int(policy == 'slow')):
        raise ValueError(f'{policy} failed to recover')
    if policy == 'park' and 'Placement frame=719 ' not in before:
        raise ValueError('parked worker prevented final placement')
    opened = re.findall(r'^Overview key opened=1 item=(\d+)$', log, re.M)
    original = re.search(r'^Mark frame=449 visible=\d+ focus=\d+\.\d+\.(\d+)$', log, re.M)
    if not original or opened != ([original[1]] if policy == 'accept' else []):
        raise ValueError(f'{policy} wrong workspace activation {opened}')
    print(policy, 'ok')

    if not parked:
        focus = dict(re.findall(r'^Mark frame=(\d+) visible=\d+ focus=(.*)$', log, re.M))
        if not focus.get('449') or focus.get('719') != focus['449']:
            raise ValueError(f'{policy} lost the original keyboard occurrence')

if (root / 'slow/phase-7.ppm').read_bytes() != (root / '1/phase-7.ppm').read_bytes():
    raise ValueError('long and short holds produced different final views')

"""Compare flat overview draws with two independent resize stalls on the signed host."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
events = '1010 k 1 0 0;1190 k 0 1 0;1320 k 0 0 0'
for variant in ['reference', 'held']:
    if '--audit' not in sys.argv:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
        env = dict(os.environ, WH_PRISM_POOL='1', WH_WORLD_STATS='1', WH_BENCH_PLACEMENT='1',
                   WH_SPATIAL_INPUT=events)
        for key in ('WH_PRISM_HOLD_RESIZE', 'WH_POOL_REFERENCE'):
            env.pop(key, None)
        if variant == 'held':
            env['WH_PRISM_HOLD_RESIZE'] = 'flat'
        subprocess.run([sys.executable, Path(__file__).with_name('fleet.py'), root / variant,
                        'flat', '--phase-frames', '180'], env=env, check=True)
    path = root / variant / 'flat'
    log = (path / 'output.log').read_text()
    if 'Prism lost' in log or 'panicked' in log or 'Prism unavailable' in log:
        raise ValueError(f'{variant} lost renderer')
    actions = re.findall(r'^Overview key .*$', log, re.M)
    placements = re.findall(r'^Placement frame=.*$', log, re.M)
    if len(actions) != 4 or 'opened=1' not in actions[-1] or len(placements) != 1440:
        raise ValueError(f'{variant} incomplete navigation')
    rows = re.findall(r'Prism targets created=(\d+) reused=(\d+) busy=(\d+) rgba_bytes=(\d+) '
                      r'peak_rgba_bytes=(\d+) size=(\d+)x(\d+)', log)
    if len({row[-2:] for row in rows}) != 3 or not int(rows[-1][1]):
        raise ValueError(f'{variant} missing resize or reuse')
    retired = re.findall(r'Prism retired before acquisition count=(\d+) remaining_bytes=(\d+)', log)
    expected_retirement = [('1', str(4 * int(row[-2]) * int(row[-1]))) for row in rows[-3:-1]]
    if len(retired) != 2 or retired != expected_retirement:
        raise ValueError(f'{variant} previous images still held, found {retired}')
    print(variant, 'retired before next acquisition', retired, 'peak RGBA bytes', rows[-1][4])
    if variant == 'reference':
        expected = actions, placements
    elif expected != (actions, placements):
        raise ValueError('Input actions or placement traces diverged')
    stalls = re.findall(r'Prism holding resize rev=(\d+)\n(.*?)Prism released resize rev=\1 elapsed_us=(\d+)', log, re.S)
    count = 2 if variant == 'held' else 0
    if len(stalls) != count or log.count('Prism responsive result=2') != count:
        raise ValueError(f'{variant} incomplete stall recovery')
    for _, window, elapsed in stalls:
        if int(elapsed) < 1250000 or 'Prism stalled, using native overview' not in window or 'Overview key dx=' not in window.split('Prism stalled, using native overview')[1]:
            raise ValueError('Missing fallback or keyboard action during stall')

for phase in range(8):
    a, b = [(root / v / 'flat' / f'phase-{phase}.ppm').read_bytes() for v in ('reference', 'held')]
    if not a.startswith(b'P6\n') or len(a) < 100000 or a != b:
        raise ValueError(f'Changed phase {phase}')
print('Eight matched frames, 1440 matched placements, two holds, one activation')

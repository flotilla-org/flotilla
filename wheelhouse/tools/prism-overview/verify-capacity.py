"""Drive 511, 512 and 513 distinct host placements of the same 111 subjects."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
root.mkdir(parents=True, exist_ok=True)
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
profile = root / 'boundary.json'
profile.write_text(json.dumps(dict(name='Boundary', levels=[dict(by='host', profile='3D Scatter', many='each')],
                                   members='Grid', kinds=[])))
for count in (511, 512, 513):
    output = root / str(count)
    env = dict(os.environ, WH_SPATIAL_INPUT='230 k 1 0 0;240 k 0 0 0', WH_BENCH_PLACEMENT='1',
               WH_FOURTH_MOVES='[]')
    subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), output, '--check-reference',
                    '--add', profile, '--occurrences', str(count), '--phase-frames', '50'], env=env, check=True)
    log = (output / 'output.log').read_text()
    if 'Prism unavailable' in log or 'Prism lost' in log:
        raise ValueError(f'Unexpected renderer loss at {count}')
    sizes = set(map(int, re.findall(r'^World mode=1 placements=(\d+)', log, re.M)))
    if count <= 512:
        keys = re.findall(r'^Overview mark .*?accept=(\d) group=(\d+) cluster=0 item=0$', log, re.M)
        if (sizes != {count} or len(keys) != 2 or keys != [('0', keys[0][1]), ('1', keys[0][1])]
                or f'target={keys[0][1]} ' not in log):
            raise ValueError(f'Failed to enter a displayed host at {count}: {sizes} {keys}')
        print(count, 'entered group', keys[0][1])
    else:
        key = re.findall(r'^Overview key .*?accept=0 item=(\d+)', log, re.M)
        if (sizes or 'Mark frame=' in log or len(key) != 1
                or re.findall(r'^Overview key opened=1 item=(\d+)$', log, re.M) != key):
            raise ValueError(f'Expected the flat fallback to open a visible workspace: {key}')
        print(count, 'fallback opened workspace', key[0])

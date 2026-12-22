"""Reach a host under a project and open its item in a dense signed overview."""
from pathlib import Path
import json
import os
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
root.mkdir(parents=True, exist_ok=True)
run = root / 'run'
# Delay activation through the phase-5 capture to inspect the label,
# then require the same occurrence after the second resize.
release = 575 if '--hold' in sys.argv else 529
if '--audit' not in sys.argv:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    profile = root / 'profile.json'
    profile.write_text(json.dumps(dict(name='Branches', levels=[
        dict(by='project', profile='3D Scatter'),
        dict(by='host', profile='Grid', many='each')], members='Grid', kinds=[])))
    events = ('380 k 1 0 0;390 k 0 1 0;400 k 0 0 0;432 k 1 0 0;442 k 0 0 0;'
              f'495 k 1 0 0;{release} k 0 0 0')
    env = dict(os.environ, WH_SPATIAL_INPUT=events, WH_BENCH_PLACEMENT='1', WH_FOURTH_MOVES='[]')
    subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), run, '--check-reference',
                    '--add', profile, '--occurrences', '384'], env=env, check=True)

log = (run / 'output.log').read_text()
assert 'World mode=1 placements=384 ' in log
# Seven project roots plus one distinct host occurrence per placement.
assert re.search(r'^World pose .* branches=391$', log, re.M)
assert 'Prism lost' not in log and 'Prism unavailable' not in log
group, branch, item = re.findall(r'^Overview mark .*?accept=1 group=(\d+) cluster=(\d+) item=(\d+)$', log, re.M)
assert group[1:] == ('0', '0')
assert branch[0] == group[0] and branch[1] != '0' and branch[2] == '0'
assert item[:2] == branch[:2] and item[2] != '0'
focus = dict(re.findall(r'^Mark frame=(\d+) visible=\d+ focus=(.*)$', log, re.M))
for frame in range(495, min(540, release)):
    assert focus.get(str(frame)) == '.'.join(item), f'Lost occurrence at {frame}'
assert f'World branch={branch[1]} previous=0' in log
assert re.findall(r'^Overview key opened=1 item=(\d+)$', log, re.M) == [item[2]]
print('Dense host descent and activation passed', *item)

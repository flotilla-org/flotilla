"""Hold one press across a real regroup and a shared recipe change in signed Wheelhouse."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
args = parser.parse_args()
here = Path(__file__).resolve().parent
root = args.root.resolve()
if not args.audit:
    subprocess.run(['codesign', '--verify', '--strict', 'build/wheelhouse'], check=True)
    root.mkdir(parents=True)
    facts = json.loads(subprocess.check_output(['node', here / 'fourth.mjs', '--live']))['facts']
    moves = root / 'moves.json'
    # The synthetic clock hits 2500 ms at frame 150. Keep the parent project.
    moves.write_text(json.dumps([[2500, row['id'], 'One'] for row in facts]))
    env = dict(os.environ, WH_WORLD_SCENE='1', WH_WORLD_MODELS='1', WH_PRISM_PREPARE='1',
               WH_PRISM_RECIPE=str(here.parents[2] / 'prism/examples/activity.json'),
               WH_PRISM_RECIPE_POSE='2',
               WH_SPATIAL_INPUT='130 p 1056 349 0;168 r 1056 349 0;171 p 1056 349 0;173 r 1056 349 0')
    subprocess.run([sys.executable, '-B', here / 'demo.py', root, '--world', '3D Scatter',
                    '--check-reference', '--moves', moves, '--peer', '126 s 891 320 -26'],
                   env=env, check=True)

log = (root / 'output.log').read_text()
edges = list(re.finditer(r'^Spatial (press|release) generation=(\d+) (group=\d+ cluster=\d+ item=\d+)$', log, re.M))
assert [m[1] for m in edges] == ['press', 'release', 'press', 'release']
down, up, retry, finish = edges
assert len({m[2] for m in edges}) == 1 and down[2] != '0'
assert down[3].split()[0] == up[3].split()[0] and down[3] != up[3]
assert up[3] == retry[3] == finish[3]
held = log[down.end():up.start()]
adoptions = re.findall(r'^Prism accent worker=(\S+) recipe=(\d+) pose=2 adopted=2$', held, re.M)
assert len({w for w, _ in adoptions}) == 2 and len({r for _, r in adoptions}) == 1
versions = re.findall(r'^Prism pose worker=\S+ recipe=\d+ pose=2 version=(\d+) ', held, re.M)
assert len(set(versions)) == 1
actions = list(re.finditer(r'^World (?:hit|label) (group=\d+ cluster=\d+ item=\d+)$', log, re.M))
assert len(actions) == 1 and actions[0].start() > finish.end() and actions[0][1] == up[3]
print('Both windows adopted pose 2 during the press. Only the fresh click activated', up[3])

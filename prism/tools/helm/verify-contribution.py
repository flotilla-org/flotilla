"""Publish new spatial revisions after the real windows start. No producer during replay."""
import csv
import json
import os
from pathlib import Path
import subprocess
import sys
import time

unplanned = '--unscheduled' in sys.argv[3:]
binary = Path(sys.argv[1]).resolve()
root = Path(sys.argv[2]).resolve()
root.mkdir(parents=True, exist_ok=False)
source = Path(__file__).resolve().parent / "recipes/independent"
binding = root / "binding.json"
record = root / "live.json"
base = {k:v for k,v in os.environ.items() if not k.startswith('HELM_')}
base.update(HELM_PAIR='1', HELM_DEMAND='shared', HELM_PUBLISH='1', HELM_TRACE='1',
            HELM_SHARE='1', HELM_RECORD=str(record), HELM_PICK_DEPTH='1')


def publish(frame, cue, value):
    end = time.monotonic() + 30
    while not (root / 'live' / f'{frame}-0.rgba').exists():
        if child.poll() is not None or time.monotonic() > end:
            raise RuntimeError(f'Show ended before publication at {frame}')
        time.sleep(.005)
    tmp = binding.with_suffix('.new')
    tmp.write_text(json.dumps(value if unplanned else dict(at=cue, recipe=value)))
    tmp.replace(binding)


def launch(name):
    env = dict(base, HELM_FRAMES=str(root/name), HELM_SHOW=name)
    if name == 'live':
        env.update(HELM_POSE='process', HELM_BINDING=str(binding))
    elif name=='denied':
        env.update(HELM_SHOW='live',HELM_BINDING=str(binding),HELM_PREVIEW_MS='0',HELM_RECORD=str(root/'denied.json'))
    else:
        env['HELM_RECIPES'] = str(root/'absent')
    with (root/f'{name}.csv').open('x') as out:
        return subprocess.Popen([binary,'--cadence'],stdout=out,env=env)


binding.write_text('null')
with launch('live') as child:
    publish(54,108,json.loads((source/'a.json').read_text()))
    if not unplanned:
        publish(114,100,None)
    publish(174,190,{"unknown":True})
    publish(210,246,json.loads((source/'b.json').read_text()))
    publish(318 if unplanned else 282,336,None)
    assert child.wait(timeout=20)==0
binding.unlink()
take=json.loads(record.read_text())
assert len(take['revisions'])==2
if unplanned:
    # Discover the actual frame where each candidate passed rehearsal.
    # The author supplied no timeline. A rejected proposal must retain A.
    changes = [(i, d['route']) for i,d in enumerate(take['frames'])
               if i and d['route'] != take['frames'][i-1]['route']]
    assert [r for _, r in changes] == [{'Revision':0}, {'Revision':1}, 'Original'], changes
    (start, switch, stop) = [i for i, _ in changes]
    assert 54 < start <= 174 < 210 < switch < 278 < 318 < stop < 354, changes
    assert all(at is None for _,at,_ in take['outcomes'])
    print('Unscheduled adoptions', changes)
else:
    start, switch, stop = 108, 246, 336
    assert any(x[2]=='missed cue' for x in take['outcomes'])
assert any('unknown field' in x[2] for x in take['outcomes']),take['outcomes']
for i,d in enumerate(take['frames']):
    expected='Original' if i<start or i>=stop else {'Revision':int(i>=switch)}
    assert d['route']==expected,(i,d,expected)
# The same accepted revision spans the child process exit and replacement.
# Inspect the input as well as the route. The local prediction would also
# produce plausible values when no child is supplying a fresh observation.
lost, restored = json.loads((source.parent/'cues.json').read_text())['lost_observation']
frames = take['frames']
assert all(d['fallback'] and d['input'] == frames[lost-1]['input']
           for d in frames[lost:restored])
assert all(d['route'] == {'Revision':1} for d in frames[lost-1:319])
assert any(not d['fallback'] and d['input'] != frames[lost-1]['input']
           for d in frames[restored:295])
with launch('replay') as child:
    assert child.wait(timeout=30)==0
for name in ('live','replay'):
    rows=list(csv.reader((root/f'{name}.csv').read_text().splitlines()))
    assert ['stale','4'] in rows
    assert sum(row[0]=='draw' for row in rows)==407
    assert all(int(row[4])==1-int(row[2]) for row in rows if row[0]=='draw')
    assert sum(row[0]=='proposal' for row in rows)==(2 if name=='live' else 0)
files=list((root/'live').glob('*.rgba'))
assert len(files)==24
assert {f.name for f in files}=={f.name for f in (root/'replay').glob('*.rgba')}
for f in files:
    assert f.read_bytes()==(root/'replay'/f.name).read_bytes(), f
print(len(files),'views agree. Two revisions, withdrawal, invalid proposal, seek, loss and recovery.')

# Same input timeline, author and geometry, with no time for speculative work.
binding.write_text((source/'a.json').read_text())
with launch('denied') as child:
    assert child.wait(timeout=30)==0
denied=json.loads((root/'denied.json').read_text())
assert not denied['revisions']
assert any('time budget exceeded' in x[2] for x in denied['outcomes'])
assert [d['input'] for d in take['frames']]==[d['input'] for d in denied['frames']]
for f in files:
    changed=f.read_bytes()!=(root/'denied'/f.name).read_bytes()
    assert changed==(start<=int(f.name.split('-')[0])<stop), f
print('Zero budget retained the original. Every active sample differed in both lenses.')

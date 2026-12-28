"""Drive a native viewer after launch. Compare accepted GPU frames against pose replay."""
from contextlib import ExitStack
import argparse
import json
import os
from pathlib import Path
import random
import subprocess
import time

from process_trial import publisher

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("root", type=Path)
parser.add_argument("--bridge", action="store_true", help="use the local pose during source changes")
parser.add_argument("--fault", choices=["disconnect","timeout"], help="require an honest clear despite a local model")
parser.add_argument("--retire", action="store_true", help="hold a reply across a source change")
parser.add_argument("--proof", action="store_true")
parser.add_argument("--mode", choices=["pose","frame","independent","process"], default="process")
parser.add_argument("--repeat", type=Path, help="reuse a previous run's input values")
args = parser.parse_args()
binary, root = args.binary.resolve(), args.root.resolve()
if args.fault and (not args.bridge or args.mode != 'process' or args.proof or args.retire):
    parser.error('--fault requires --bridge with normal process delivery, without --proof or --retire')
proof = args.proof
prior = json.loads((args.repeat/'values.json').read_text()) if args.repeat else {}
root.mkdir()
feed = root / "latest.json"
feed.write_text('{}')
base = {k:v for k,v in os.environ.items() if 'HELM_' not in k}
rng = random.SystemRandom()
diagnostics = root / 'trace.log'
samples = {}
empty = dict(faders=[0]*6, pads=[0]*15)


def send(at, generation, sequence, until):
    while True:
        turns = [line for line in diagnostics.read_text().splitlines() if line.startswith('turn ')]
        if turns and int(turns[-1].split()[1]) >= at:
            break
        if viewer.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f'missed {at}, see {diagnostics}')
        time.sleep(.005)
    sample = dict(faders=[rng.randrange(1,64)/64 for _ in range(6)],
                  pads=[float(rng.randrange(2)) for _ in range(15)])
    sample = prior[f"{generation}/{sequence}"] if prior else sample
    samples[generation, sequence] = sample
    packet = dict(stamp=dict(generation=generation, sequence=sequence, frame=at, until=until),
                  sample=sample)
    tmp = feed.with_suffix('.tmp')
    tmp.write_text(json.dumps(packet))
    tmp.replace(feed)


with ExitStack() as jobs:
    env = dict(base, HELM_DELIVERY=args.mode, HELM_OBSERVATIONS=str(feed),
               HELM_MAX_AGE_MS='200', PRISM_PRESENT_TRACE='1', HELM_OBSERVATION_TRACE='1')
    if args.bridge:
        assert args.mode in ('independent','process')
        env['HELM_LOCAL_BRIDGE'] = '1'
    if args.mode == 'process':
        options = {'HELM_STOP_BEFORE':'120'}
        if args.retire:
            options.update(HELM_STALL_TICK='75', HELM_STALL_MS='300')
            env['HELM_MAX_AGE_MS'] = '1500'
        if args.fault == 'timeout':
            options.update(HELM_STALL_TICK='75', HELM_STALL_MS='600')
        old = jobs.enter_context(publisher(binary, root/'old.log', options))
        env.update(old)
        if args.fault != 'disconnect':
            new = jobs.enter_context(publisher(binary, root/'new.log', {}))
            env.update({'NEXT_'+k:v for k,v in new.items()})
    if proof:
        env['HELM_PROOF'] = str(root/'proof')
    deadline = time.monotonic() + 30
    with diagnostics.open('x') as trace, (root/'viewer.log').open('x') as out, \
         subprocess.Popen([binary, 'window'], env=env, stdout=out, stderr=trace) as viewer:
        send(12, 1, 1, 90)
        send(48, 1, 2, 104)
        send(84, 2, 1, 180)
        send(144, 1, 90, 420)  # retired source, even after the publisher restarts
        send(198, 2, 2, 245)   # recovery after neutral
        send(222, 3, 1, 420)
        assert viewer.wait(timeout=20) == 0

lines = diagnostics.read_text().splitlines()
replacement = [line for line in lines if line.startswith('replaced=')]
(root/'values.json').write_text(json.dumps({f"{g}/{s}":v for (g,s),v in samples.items()}))
if args.mode == 'process' and args.fault != 'disconnect':
    assert len(replacement) == 1 and replacement[0].startswith(
        f"replaced={old['HELM_EXPECT_PID']} successor={new['HELM_EXPECT_PID']} ")
    print(replacement[0])
    if args.retire:
        dropped = [dict(pair.split('=') for pair in line.split()[1:])
                   for line in lines if line.startswith('retired ')]
        assert any(75 <= int(d['issued']) < 84 <= int(d['now']) < 104 and d['late']=='false'
                   for d in dropped), dropped
        print('retired replies', dropped)
else:
    assert not replacement and not args.retire
seen = []
current = None
turns = []
references = []
exposures = []
for line in lines:
    if line.startswith('observation '):
        event = json.loads(line.split(' ',1)[1])
        current = event['stamp']
        key = (current['generation'], current['sequence']) if current else (0,0)
        assert event['input'] == samples.get(key, empty)
        seen.append(key)
    if line.startswith('turn '):
        _, tick, seconds, gen, seq = line.split()
        tick, gen, seq = int(tick), int(gen), int(seq)
        if current:
            assert current['frame'] <= tick < current['until']
        if gen or seq:
            assert (gen,seq) == key or (gen == key[0] and seq < key[1])
        turns.append((tick,gen,seq))
        exposures.append(float(seconds))
    if line.startswith('sample '):
        references.append(json.loads(line.split(' ',1)[1]))
assert seen == [(0,0),(1,1),(1,2),(2,1),(0,0),(2,2),(3,1)], seen
rows = [dict(token.split('=') for token in line.split()[1:])
        for line in (root/'viewer.log').read_text().splitlines() if line.startswith('delivery ')]
stamps = [int(line.split(',')[5]) for line in (root/'viewer.log').read_text().splitlines()
          if line.startswith('present,')]
if args.mode in ('pose','frame'):
    rows = [dict(active='true',closed='false') for _ in stamps]
assert len(stamps) == len(rows) == len(turns)
if args.fault:
    visible = [(tick,row) for (tick,_,_),row,t in zip(turns,rows,stamps) if 0<t<2**64-1]
    assert any(t<75 and row['local']=='true' for t,row in visible)
    assert any(25<t<40 and row['active']=='true' and row['local']=='false' for t,row in visible)
    if args.fault == 'disconnect':
        assert any(row['closed']=='true' for _,row in visible)
        assert all(row['active']==row['local']=='false' for _,row in visible if row['closed']=='true')
        assert all(row['closed']=='true' for t,row in visible if t>180)
    else:
        cleared = [t for t,row in visible if 88<=t<110 and row['active']==row['local']=='false']
        assert cleared and any('late=true' in line for line in lines if line.startswith('retired '))
        assert any(t>230 and row['active']=='true' and row['local']==row['closed']=='false' for t,row in visible)
    print(args.fault, 'verified local coverage before failure and a visible clear on loss')
    raise SystemExit(0)
assert rows[-1]['closed']=='false'
shown = [turn for turn,row,stamp in zip(turns,rows,stamps)
         if row['active']=='true' and 0 < stamp < 2**64-1]
for start,end,want in [(12,48,(1,1)),(48,84,(1,2)),(84,120,(2,1)),(120,180,(2,1)),
                       (180,198,(0,0)),(198,222,(2,2)),(222,360,(3,1))]:
    assert any(start <= t < end and (g,s)==want for t,g,s in shown), (start,end,want)
if args.bridge:
    live = [i for i, t in enumerate(stamps) if 0 < t < 2**64-1]
    first = next(i for i in live if rows[i]['active']=='true')
    visible = [i for i in live if i >= first]
    assert all(rows[i]['active']=='true' for i in visible)
    assert all(exposures[i] <= exposures[j] for i,j in zip(visible,visible[1:]))
    local = [i for i in visible if rows[i]['local']=='true']
    assert local and rows[visible[-1]]['local']=='false'
    # Require fresh remote pictures on each side of the handover.
    for lo,hi in [(20,42),(90,119),(130,170),(200,220),(250,330)]:
        assert any(lo <= turns[i][0] < hi and rows[i]['local']=='false' for i in visible)
    print('local bridge',len(local),'remote',len(visible)-len(local),'cleared after start',0)
print(args.mode, 'draws',len(rows),'shown active',len(shown),'states',seen)
if proof:
    frames = [dict(input=empty) for _ in range(max(r['frame'] for r in references)+1)]
    assert {tuple((r['stamp'][k] for k in ('generation','sequence'))) if r['stamp'] else (0,0)
            for r in references} == set(seen)
    for r in references:
        stamp = r['stamp']
        key = (stamp['generation'], stamp['sequence']) if stamp else (0,0)
        assert r['input'] == samples.get(key,empty)
        frames[r['frame']] = dict(input=r['input'])
    take = root/'take.json'
    take.write_text(json.dumps(dict(frames=frames)))
    times = ','.join(str(r['seconds']) for r in references)
    with (root/'pose.log').open('x') as log:
        subprocess.run([binary, root/'pose', 'size=1280x720', 'at='+times],
                       env=dict(base, HELM_DELIVERY='pose', HELM_TAKE=str(take)),
                       stdout=log, stderr=log, timeout=30, check=True)
    for r in references:
        frame = r['frame']
        assert (root/'proof'/f'{frame}.png').read_bytes() == (
            root/'pose'/f"delivery-{r['seconds']:05.2f}.png").read_bytes(), frame
    print(len(references),'live textures matched independent pose exports')

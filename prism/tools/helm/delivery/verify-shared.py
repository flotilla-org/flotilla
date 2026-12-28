"""Two native hosts, staggered starts, one live source and independent projections."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import time

from process_trial import publisher

helm, viewer, root = map(lambda p: Path(p).resolve(), sys.argv[1:])
root.mkdir()
combined = os.environ.get('HELM_SHARED_COMBINED') == '1'
stops = (112, 100)
proof = os.environ.get('HELM_SHARED_PROOF') == '1'
feed = root/'latest.json'
feed.write_text(json.dumps(dict(stamp=dict(generation=0,sequence=0,frame=0,until=1),
                                sample=dict(faders=[0]*6,pads=[0]*15))))
take = root/'take.json'
rng = random.SystemRandom()
packets = {}
with ExitStack() as jobs:
    options = dict(HELM_STOP_BEFORE=str(stops[0]), HELM_STALL_TICK='80', HELM_FAULT_FROM_FIRST='1',
                   HELM_STALL_MS='300') if combined else {}
    remote = jobs.enter_context(publisher(viewer, root/'publisher.log', options))
    pids = [remote['HELM_EXPECT_PID']]
    if combined:
        for prefix, opts in [('NEXT_', dict(HELM_STOP_BEFORE=str(stops[1]), HELM_FAULT_FROM_FIRST='1')), ('NEXT2_', {})]:
            successor = jobs.enter_context(publisher(viewer, root/(prefix+'publisher.log'), opts))
            pids.append(successor['HELM_EXPECT_PID'])
            remote.update({prefix+k:v for k,v in successor.items()})
        assert len(set(pids)) == 3
    origin = time.monotonic_ns()
    shared = {k:v for k,v in os.environ.items() if not k.startswith('HELM_')}
    shared.update(HELM_OBSERVATIONS=str(feed), HELM_SOURCE_ORIGIN_NS=str(origin),
                  HELM_SOURCE_TRACE='1')

    def launch(name, cmd, **settings):
        out, err = [jobs.enter_context((root/(name+suffix)).open('x'))
                    for suffix in ('.csv', '.log')]
        return jobs.enter_context(subprocess.Popen(cmd, stdout=out, stderr=err,
                                                  env=dict(shared, **settings)))

    captures = {'HELM_FRAMES': str(root/'live')} if proof else {}
    if combined:
        captures['HELM_OBSERVER_TRIAL'] = 'combined'
    a = launch('helm', [helm, '--cadence'], HELM_DEMAND='shared', HELM_PAIR='1',
               HELM_PUBLISH='1', HELM_SHARE='1', HELM_SHOW='live', HELM_TRACE='1', **captures,
               HELM_RECORD=str(take), HELM_BINDING=str(
                   Path(__file__).resolve().parents[1]/'recipes/independent/a.json'))
    while "observed " not in (root/"helm.log").read_text():
        assert a.poll() is None and time.monotonic_ns()-origin < 15_000_000_000
        time.sleep(.01)
    time.sleep(.45)
    b = launch('viewer', [viewer, 'window'], HELM_DELIVERY='process',
               PRISM_PRESENT_TRACE='1', HELM_OBSERVATION_TRACE='1',
               HELM_READER_TRACE='1' if combined else '0',
               HELM_LOCAL_BRIDGE='1', HELM_MAX_AGE_MS='1500' if combined else '200', **remote)

    def now():
        return (time.monotonic_ns()-origin)*60//10**9

    while not all('observed ' in (root/f'{host}.log').read_text()
                  for host in ('helm', 'viewer')):
        assert a.poll() is None and b.poll() is None and now() < 600
        time.sleep(.01)
    start = now()
    for offset, gen, seq, duration in [(0,1,1,105), (42,1,2,80), (88,2,1,56),
                                       (110,1,99,400), (182,2,2,55), (222,3,1,500)]:
        while now() < start+offset:
            time.sleep(.002)
        tick = now()
        packet = dict(stamp=dict(generation=gen, sequence=seq, frame=tick, until=tick+duration),
                      sample=dict(faders=[rng.randrange(1,64)/64 for _ in range(6)],
                                  pads=[float(rng.randrange(2)) for _ in range(15)]))
        packets[gen,seq] = packet
        tmp = feed.with_suffix('.tmp')
        tmp.write_text(json.dumps(packet))
        tmp.replace(feed)
    assert a.wait(timeout=15) == b.wait(timeout=15) == 0
(root/'packets.json').write_text(json.dumps(list(packets.values())))


def rows(file, prefix, sep=' '):
    return [line.split(sep)[1:] for line in (root/file).read_text().splitlines()
            if line.startswith(prefix+sep)]


def identity(tick, stamp, sample):
    if stamp is None:
        assert not any(sample['pads']+sample['faders'])
        return (0,0)
    key = stamp['generation'], stamp['sequence']
    assert packets[key] == dict(stamp=stamp, sample=sample)
    assert stamp['frame'] <= tick < stamp['until'] and key != (1,99)
    return key


def valid(stamp):
    return 0 < int(stamp) < 2**64-1


def check(host, events):
    changed = []
    for tick, key in events:
        if not changed or key != changed[-1][1]:
            changed.append((tick,key))
    while changed and changed[0][1] == (0,0):
        changed.pop(0)
    print(host, len(events), changed)
    assert [key for tick,key in changed] == [(1,1),(1,2),(2,1),(0,0),(2,2),(3,1)]
    assert changed[3][0] >= packets[2,1]['stamp']['until']


frames = json.loads(take.read_text())['frames']
ticks = [int(at) for i,at in rows('helm.log','observed')]
assert len(ticks) == len(frames) == 368
states = [(t, identity(t, d.get('observation'), d['input'])) for t,d in zip(ticks,frames)]
check('Helm decisions', states)
draws = rows('helm.csv','draw',',')
check('Helm primary', [states[int(d[0])] for d in draws if d[1]=='0' and valid(d[-1])])
for line in rows('viewer.log','observation'):
    event = json.loads(' '.join(line))
    identity(event['tick'], event['stamp'], event['input'])
turns = rows('viewer.log','turn')
shown = rows('viewer.csv','present',',')
delivery = [dict(s.split('=') for s in row) for row in rows('viewer.csv','delivery')]
assert len(delivery) == len(turns) == len(shown)
first = next(i for i, (_,_,g,_) in enumerate(turns) if int(g))
assert all(row['active']=='true' for row,r in zip(delivery[first:],shown[first:]) if valid(r[4]))
assert any(row['local']=='false' and valid(r[4]) for row,r in zip(delivery[first:],shown[first:]))
assert int(turns[0][0]) > ticks[0]+10
check('Shot Viewer presented', [(int(t),(int(g),int(s))) for (t,_,g,s),r in zip(turns,shown)
                               if valid(r[4])])


def check_readers():
    # A draw may sample the same remote slot repeatedly. Include even the
    # unpresented draws since the GPU still consumed those textures.
    expected = {i for i,d in enumerate(delivery,1) if d['active']=='true' and d['local']=='false'}
    submitted = {}
    outstanding = {}
    released = set()
    publishers = []
    closing = False
    after_close = 0
    events = rows('viewer.log','reader')
    assert events[-1] == ['drained']
    for action,*fields in events[:-1]:
        if action == 'close':
            assert not closing and not fields
            closing = True
            continue
        pid, cursor, *draw = fields
        key = pid, int(cursor)
        assert key not in released, (action,key)
        if action == 'release':
            readers = outstanding.pop(key)
            assert not draw and not readers, (key, readers)
            released.add(key)
            after_close += closing
            continue
        n, = map(int,draw)
        if action == 'submit':
            assert not closing and n in expected and n not in submitted, n
            if publishers[-1:] != [pid]:
                publishers.append(pid)
            submitted[n] = key
            outstanding.setdefault(key,set()).add(n)
        else:
            assert action == 'done' and submitted[n] == key
            outstanding[key].remove(n)
    assert closing and publishers == pids, publishers
    assert submitted.keys() == expected and not outstanding, outstanding
    assert len(submitted) > len(released) and after_close > 0
    print('remote GPU reads', len(submitted), 'leases released', len(released),
          'at close', after_close)


if combined:
    swaps = [line.split() for line in (root/'viewer.log').read_text().splitlines()
             if line.startswith('replaced=')]
    assert len(swaps) == len(stops), swaps
    boundaries = []
    for tokens, old, new, stop in zip(swaps, pids[:-1], pids[1:], stops, strict=True):
        assert tokens[:2] == [f'replaced={old}', f'successor={new}']
        frame = int(tokens[2].split('=')[1])
        assert frame >= (boundaries[-1] if boundaries else int(turns[0][0])) + stop
        boundaries.append(frame)
    retired = [dict(item.split('=') for item in items) for items in rows('viewer.log','retired')]
    assert any(int(r['now']) - int(r['issued']) >= 15 and r['late']=='false' for r in retired), retired
    remote_frames = [int(t[0]) for t, d, r in zip(turns,delivery,shown)
                     if d['active']=='true' and d['local']=='false' and valid(r[4])]
    for lo,hi in zip([0,*boundaries], [*boundaries,2**64]):
        assert any(lo <= f < hi for f in remote_frames), (lo,hi)
    print('two replacements at', boundaries, 'retired',retired)
    check_readers()
    assert [int(r[0]) for r in rows('helm.csv','miss',',')] == [54,60,114,132,240,246,270,282]
    assert len(rows('helm.csv','window',',')) == 1
    assert [int(d[0]) for d in draws if d[1]=='0'] == list(range(368))
    assert all(int(d[0])<320 for d in draws if d[1]=='1')
    subprocess.run([sys.executable, '-B', Path(__file__).resolve().parents[1]/'window-report.py',
                    root/'helm.csv'],check=True)

# Compare timestamps for the same change on three separate drawables.
# Never infer a presentation from submission order or a missing stamp.
def first_shown(records):
    first = {}
    for stamp, key in sorted(records):
        if key != (0,0) or (2,1) in first:
            first.setdefault(key, stamp)
    return first


views = [first_shown((int(d[-1]), states[int(d[0])][1]) for d in draws
                     if int(d[1]) == view and valid(d[-1])) for view in (0,1)]
remote = first_shown((int(r[4]), (int(g), int(s))) for (_,_,g,s),r in zip(turns,shown)
                     if valid(r[4]))
for key in [(1,1),(1,2),(2,1),(0,0),(2,2),(3,1)]:
    assert key in views[0] and key in remote
    print('first shown', key, 'vs primary ms', [
        round((times[key]-views[0][key])/1e6,2) if key in times else None
        for times in [views[1],remote]])


if proof:
    feed.unlink()
    env = {k:v for k,v in os.environ.items() if not k.startswith('HELM_')}
    env.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_PUBLISH='1',
               HELM_SHARE='1', HELM_SHOW='replay', HELM_TRACE='1',
               HELM_RECORD=str(take), HELM_FRAMES=str(root/'replay'),
               HELM_RECIPES=str(root/'absent'))
    with (root/'replay.csv').open('x') as out:
        subprocess.run([helm,'--cadence'], env=env, stdout=out, check=True, timeout=30)
    files = sorted((root/'live').glob('*.rgba'))
    expected = {p.name for p in (root/'replay').glob('*.rgba')}
    assert len(expected) == 24
    if combined:
        expected -= {f'{row[0]}-1.rgba' for row in rows('helm.csv','miss',',')}
    assert {p.name for p in files} == expected
    for path in files:
        assert path.read_bytes() == (root/'replay'/path.name).read_bytes(), path
    print(f'{len(files)} Helm images reproduced without the publisher, feed or clock')

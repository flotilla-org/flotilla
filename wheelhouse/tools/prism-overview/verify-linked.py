"""Run the same two-window gestures with independent and linked Prism workers."""
import argparse
import hashlib
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
parser.add_argument('--source-hz', type=int, choices=(10,15,20,30,60))
parser.add_argument('--primary-hz', type=int, choices=(20,30,60), default=60)
parser.add_argument('--pressure', action='store_true')
args = parser.parse_args()
if args.pressure and (args.primary_hz, args.source_hz) != (60, 15):
    parser.error('the pressure replay requires --source-hz 15 at the default primary rate')
if args.primary_hz != 60 and (not args.source_hz or args.source_hz >= args.primary_hz):
    parser.error('select a slower --source-hz for the peer')
folder = Path(__file__).parent
clicks = [(134, 1056, 349), (164, 1052, 636), (188, 1153, 524)]
path = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in clicks)
hold = path + ';200 p 1000 645 0;206 r 1000 645 0'
orbit = path + ';193 p 702 240 0;197 m 822 255 0;200 m 930 305 0;204 r 930 305 0'
convoy, kind = '5925895069793956191', '6869332760697316018'


def check_source(log, moving):
    samples = re.findall(r'Prism source tick=(\d+) branch=(\d+) blend=([\d.]+) peer_due=(true|false) first_due=(true|false)', log)
    if len(samples) != 38 or len({tick for tick, *_ in samples}) != len(samples):
        raise ValueError(f'expected two 19-tick transitions, got {len(samples)} steps')
    due = {}
    for branch in (convoy,kind):
        frames = [(int(t), phase, flag, first) for t, b, phase, flag, first in samples if b == branch]
        if len(frames) != 19:
            raise ValueError(f'incomplete source history {branch}')
        for n, (tick, blend, flag, first) in enumerate(frames,1):
            t = n * 1000 / (60 * 320)
            if tick != frames[0][0] + n - 1 or abs(float(blend) - t*t*(3-2*t)) > 1e-6:
                raise ValueError(f'invalid motion at {tick}')
            if (flag == 'true') != (tick % (60 // args.source_hz) == 0):
                raise ValueError(f'unexpected deadline at {tick}')
            if (first == 'true') != (tick % (60 // args.primary_hz) == 0):
                raise ValueError(f'unexpected primary deadline at {tick}')
            due[branch, blend] = (first == 'true', flag == 'true')
    counts = [0,0]
    for key, views in moving:
        if key not in due or any(eye in views and not due[key][i] for i, eye in enumerate(('false','true'))):
            raise ValueError(f'unscheduled view {key}')
        for i, observer in enumerate(('false','true')):
            counts[i] += observer in views
    if not counts[1] or (args.source_hz < 60 and counts[1] >= counts[0]):
        raise ValueError(f'expected distinct observation rates {counts}')
    unseen = sum(not any(pair) for pair in due.values())
    if args.primary_hz != 60 and not unseen:
        raise ValueError('no ticks without observers')
    print('38 source steps, moving draws', counts, 'deadlines', [sum(col) for col in zip(*due.values())],
          'ticks without observers', unseen)


def check_pressure(log):
    full = re.search(r'Prism hold tick=(\d+) leases=6', log)
    release = re.search(r'Prism release tick=178 leases=6', log)
    if not full or not release or int(full[1]) >= 167:
        raise ValueError('could not exhaust the six reader slots before replacement')
    blocked = log[full.end():release.start()]
    retries = re.findall(r'Prism retry peer=(\w+) rev=(\d+) shown=(\d+)', blocked)
    if not retries or any(peer != 'false' for peer, _, _ in retries) or len({shown for _, _, shown in retries}) != 1:
        raise ValueError(f'unstable prior presentation or blocked peer {retries}')
    if 'Prism linked peer=false' in blocked:
        raise ValueError('primary drew into a leased slot')
    peer = re.findall(r'Prism linked peer=true .*?branch=' + convoy + r' blend=([\d.]+)', blocked)
    if len(set(peer)) < 2 or blocked.count('Prism committed Resident') != 1:
        raise ValueError('peer did not adopt the replacement and keep moving')
    resumed = re.search(r'Prism linked peer=false .*?branch=' + convoy + r' blend=([\d.]+)', log[release.end():])
    if not resumed or float(resumed[1]) <= max(map(float,peer)):
        raise ValueError('primary replayed an old pose after release')
    print(len(retries), 'retries while held, peer phases',peer,'resumed at',resumed[1])


def check(linked):
    root = args.root / ('linked' if linked else 'independent')
    if not args.audit:
        env = dict(os.environ, WH_SPATIAL_INPUT=hold, WH_PRISM_LINK=str(int(linked)),
                   WH_PRISM_POOL='1', WH_WORLD_LIFT='swap', WH_PRISM_WORKER_EXIT='')
        env.pop('WH_PRISM_HOLD', None)
        env.pop('WH_PRISM_SOURCE', None)
        if linked and args.pressure:
            env['WH_PRISM_HOLD'] = '158:178'
        if linked and args.source_hz:
            env['WH_PRISM_SOURCE'] = f'{args.primary_hz}:{args.source_hz}'
        subprocess.run([sys.executable, folder/'demo.py', root, '--check-reference',
                        '--add', folder/'expedition.json', '--peer', orbit, '--phase-frames', '120'],
                       env=env, check=True)
    log = (root/'output.log').read_text()
    if 'Prism lost' in log or 'panicked' in log or log.count('Prism startup_us') != (1 if linked else 2):
        raise ValueError(f'{root} worker count or loss')
    # Phase 2 returns to the flat view after both scripted gestures. A
    # worker starting after that boundary never offered a target to press.
    startup = re.search(r'^Prism startup_us ', log, re.M)
    flat = re.search(r'^Prism frame=(\d+) ', log, re.M)
    if startup and flat and flat.start() < startup.start() and 'Spatial press ' not in log:
        costs = re.findall(r'^Prism startup_us .*?pipelines=(\d+)', log, re.M)
        raise ValueError(f'{root} no spatial press before flat frame {flat[1]}, first worker ready too late, pipeline us {costs}')
    commits = re.findall(r'Prism committed (\w+) generation=(\d+)', log)
    if [m for m, _ in commits] != ['Cpu']*2 + ['Resident']*2 + ['Cpu']*2 or len(set(g for _, g in commits)) != 6:
        raise ValueError(f'{root} unexpected replacements {commits}')
    if re.findall(r'World branch=(\d+) previous=(\d+)', log) != [(convoy, '0')]*2 + [(kind, convoy)]*2:
        raise ValueError(f'{root} wrong navigation')
    edges = re.findall(r'Spatial (press|release) generation=(\d+) group=(\d+) cluster=(\d+) item=(\d+)',log)
    if len(edges) != 16 or len(re.findall(r'World (?:hit|label) group=', log)) != 6:
        raise ValueError(f'{root} unexpected input count')
    last = edges[-4:]
    for _, generation in commits[2:4]:
        down, up = [row for row in last if row[1] == generation]
        if down[0] != 'press' or up[0] != 'release' or down[2:] == up[2:]:
            raise ValueError(f'{root} expected a crossing {down} {up}')
    if 'World hit ' in log.rsplit('Spatial press',1)[-1] or 'World label ' in log.rsplit('Spatial press',1)[-1]:
        raise ValueError(f'{root} stale dispatch')
    if linked:
        steps = {}
        rows = re.findall(r'Prism linked peer=(\w+) rev=(\d+) generation=(\d+) step=(\d+) reuse=(\w+) branch=(\d+) blend=([\d.]+) yaw=(-?[\d.]+)', log)
        for peer, rev, gen, step, reused, branch, blend, yaw in rows:
            if (step in steps) != (reused == 'true'):
                raise ValueError(f'{root} missing or duplicate solve {step}')
            pose, observers = steps.setdefault(step, ((branch, blend), {}))
            if pose != (branch, blend):
                raise ValueError(f'{root} mismatched motion {step}')
            observers[peer] = (gen, yaw)
        # Each branch is entered once, monotonically, in this replay.
        moving = [(key, views) for key, views in steps.values() if key[0] != '0' and 0 < float(key[1]) < 1]
        if len(set(key for key, _ in moving)) != len(moving):
            raise ValueError('a moving pose advanced twice')
        print(len(moving), 'moving poses, both observers saw', sum(len(views) == 2 for _, views in moving))
        if args.source_hz:
            check_source(log, moving)
        if args.pressure:
            check_pressure(log)
        shared = [views for (branch, blend), views in steps.values()
                  if branch == kind and 0 < float(blend) < 1 and len(views) == 2
                  and views['false'][0] != views['true'][0] and views['false'][1] != views['true'][1]]
        if not shared:
            raise ValueError(f'{root} no moving pose shared across different lenses')
        waits = [int(t) for t in re.findall(r'Prism received peer=\w+ rev=\d+ wait_us=(\d+)', log)]
        print(len(rows), 'views', len(steps), 'advances', len(shared), 'moving pairs at different yaw',
              'receive us median', median(waits), 'max', max(waits))
    elif 'Prism linked' in log:
        raise ValueError('control unexpectedly linked')
    images = {p.name: hashlib.sha256(p.read_bytes()).digest() for p in root.glob('*phase-*.ppm')}
    if len(images) != 16 or images['phase-1.ppm'] == images['peer-phase-1.ppm']:
        raise ValueError(f'{root} missing or identical nested views')
    return images


def recovery():
    root = args.root / 'loss'
    control = args.root / 'control'
    if not args.audit:
        zoom = '117 s 1056 349 -26;145 s 1056 349 26'
        click = ';402 p 1056 349 0;404 r 1056 349 0'
        press = '112 p 1056 349 0;' + zoom + ';165 r 1056 349 0'
        for out, events, policy in [(control, zoom, ''), (root, press, 'zoom')]:
            env = dict(os.environ, WH_SPATIAL_INPUT=events + click, WH_PRISM_LINK=str(int(bool(policy))),
                       WH_PRISM_POOL='1', WH_WORLD_LIFT='swap', WH_PRISM_WORKER_EXIT=policy)
            subprocess.run([sys.executable, folder/'demo.py', out, '--check-reference',
                            '--peer', '150 p 702 240 0;153 m 822 255 0;156 m 930 305 0;160 r 930 305 0',
                            '--world', '3D Scatter'], env=env, check=True)
    frames = list(control.glob('*phase-*.ppm'))
    if len(frames) != 16 or any(f.read_bytes() != (root/f.name).read_bytes() for f in frames):
        raise ValueError('recovery changed the settled view')
    log = (root/'output.log').read_text()
    lost = re.findall(r'Prism lost frame=(\d+) failures=1 retry=1',log)
    if (len(lost) != 2 or log.count('Prism lost') != 2 or log.count('Prism startup_us') != 2
            or log.count('replay disconnected the worker') != 1 or not all(117 <= int(t) < 145 for t in lost)):
        raise ValueError(f'unexpected shared loss {lost}')
    before, after = log.split('replay disconnected the worker')
    first, = re.findall(r'Spatial press generation=(\d+) (group=.*)',before)
    release = re.findall(r'Spatial release generation=([1-9]\d*) (group=.*)',after)
    if (len(release) != 2 or release[0] != release[1] or release[0][0] == first[0]
            or first[1] != release[0][1] or log.count('World hit ') != 1
            or 'World hit ' in after.split('Spatial press generation='+release[1][0]+' ')[0]):
        raise ValueError(f'failed stale press cancellation {first} {release}')
    # Recovery can swap the two channel slots. Identify the pressing
    # window by the fresh release, then find the other lens on its pose.
    restored = re.findall(r'Prism linked peer=(\w+) rev=\d+ generation=(\d+) step=(\d+) reuse=\w+ branch=\d+ blend=[\d.]+ yaw=(-?[\d.]+)', after)
    held = {(slot, step) for slot, gen, step, yaw in restored if gen == release[0][0] and float(yaw) > 0}
    if not any(gen != release[0][0] and float(yaw) < 0 and ('false' if slot == 'true' else 'true', step) in held
               for slot, gen, step, yaw in restored):
        raise ValueError('peer never resumed with its own camera')
    print('Both observers reported one lost worker at frames',lost,'and reopened one target once')


if not args.audit:
    subprocess.run(['codesign','--verify','build/wheelhouse'],check=True)
control = check(False)
pair = check(True)
changed = [k for k, v in control.items() if pair.get(k) != v]
if changed:
    raise ValueError(f'changed captures {changed}')
print('16 matched captures')
recovery()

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
args = parser.parse_args()
folder = Path(__file__).parent
clicks = [(134, 1056, 349), (164, 1052, 636), (188, 1153, 524)]
path = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in clicks)
hold = path + ';200 p 1000 645 0;206 r 1000 645 0'
orbit = path + ';193 p 702 240 0;197 m 822 255 0;200 m 930 305 0;204 r 930 305 0'
convoy, kind = '5925895069793956191', '6869332760697316018'


def check(linked):
    root = args.root / ('linked' if linked else 'independent')
    if not args.audit:
        env = dict(os.environ, WH_SPATIAL_INPUT=hold, WH_PRISM_LINK=str(int(linked)),
                   WH_PRISM_POOL='1', WH_WORLD_LIFT='swap', WH_PRISM_WORKER_EXIT='')
        subprocess.run([sys.executable, folder/'demo.py', root, '--check-reference',
                        '--add', folder/'expedition.json', '--peer', orbit, '--phase-frames', '120'],
                       env=env, check=True)
    log = (root/'output.log').read_text()
    if 'Prism lost' in log or 'panicked' in log or log.count('Prism startup_us') != (1 if linked else 2):
        raise ValueError(f'{root} worker count or loss')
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

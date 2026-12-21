"""Force real renderer exits in a signed client and compare against uninterrupted views."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('seed', type=Path, help='settings from verify-persistence.py revert/user')
parser.add_argument('--audit', action='store_true')
opts = parser.parse_args()
driver = Path(__file__).with_name('demo.py')
if not opts.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)


def book(settings):
    entry, = [s for s in settings.read_text().splitlines() if s.lstrip().startswith('overview_documents: ')]
    return entry.strip()


def captures(folder, prefix=''):
    return [hashlib.sha256((folder/f'{prefix}phase-{i}.ppm').read_bytes()).digest() for i in range(8)]


def replay(name, policy='', *, early=False, world=False):
    out = opts.root/name
    args = ['--world', '3D Scatter'] if world else ['--restore-user', opts.seed]
    if not opts.audit:
        # Move the camera after entering the overview. A new job must reach the worker.
        events = '380 p 702 240 0;385 m 822 255 0;389 m 930 305 0;395 r 930 305 0;401 s 860 395 -26'
        env = dict(os.environ, WH_SPATIAL_INPUT=events if world else '', WH_PRISM_POOL='1',
                   WH_PRISM_PREPARE=str(int(early)), WH_PRISM_WORKER_EXIT=policy)
        subprocess.run([sys.executable, driver, out, '--check-reference', *args], env=env, check=True)
    log = (out/'output.log').read_text()
    if not world and book(out/'user') != book(opts.seed):
        raise ValueError(f'{name} rewrote the profile')
    losses = re.findall(r'Prism lost frame=(\d+) failures=(\d+) retry=(\d+)', log)
    expected = {'': [], 'once': [('1', '1')], 'always': [('1', '1'), ('2', '1'), ('3', '0')]}[policy]
    if [row[1:] for row in losses] != expected or log.count('replay disconnected the worker') != len(expected):
        raise ValueError(f'{name} unexpected disconnects {losses}')
    starts = re.findall(r'Prism startup_us spawn=\d+ adapter=\d+ device=\d+ pipelines=\d+ demand_wait=\d+ encode=\d+ fence=\d+', log)
    if not world:
        ready = re.search(r'^Prism Metal tiles=\d+ wait_us=(\d+) frame=(\d+)', log, re.M)
        if not ready or int(ready[2]) > 179:
            raise ValueError(f'{name} missing first atlas at phase 1')
        print(name, 'first delivery', ready[1], 'us at frame', ready[2])
    if len(starts) != min(len(expected)+1, 3):
        raise ValueError(f'{name} unexpected starts {starts}')
    last = log.rsplit('Prism lost ', 1)[-1]
    if policy == 'always':
        if 'Prism frame=' in last or 'Prism startup_us' in last:
            raise ValueError('exhausted worker kept running')
    elif world:
        if not re.search(r'World mode=1 placements=111 .*yaw=-.*zoom=1.127 result=2', last):
            raise ValueError(f'{name} camera did not settle')
    elif 'result=2' not in last:
        raise ValueError(f'{name} never published')
    print(name, losses, starts, flush=True)
    return captures(out)


def compare(expected, actual, name):
    changed = [i for i in range(8) if expected[i] != actual[i]]
    print(name, 'changed phases', changed, flush=True)
    if changed:
        raise ValueError(f'{name} failed to recover parity')


def pair(name, disconnect):
    folder = opts.root/name
    if not opts.audit:
        # A held press spans the loss and a new generation at the same address.
        # The control has the same zoom and no press. Only the peer rotates.
        events = '117 s 1056 349 -26;145 s 1056 349 26'
        if disconnect:
            events = '112 p 1056 349 0;' + events + ';165 r 1056 349 0'
        events += ';402 p 1056 349 0;404 r 1056 349 0'
        peer = '120 p 702 240 0;125 m 822 255 0;129 m 930 305 0;135 r 930 305 0'
        env = dict(os.environ, WH_SPATIAL_INPUT=events, WH_PRISM_POOL='1', WH_PRISM_PREPARE='1',
                   WH_PRISM_WORKER_EXIT='zoom' if disconnect else '')
        subprocess.run([sys.executable, driver, folder, '--check-reference', '--peer', peer,
                        '--world', '3D Scatter'], env=env, check=True)
    log = (folder/'output.log').read_text()
    if log.count('Prism startup_us') != 2 + int(disconnect) or log.count('Prism lost frame=') != int(disconnect):
        raise ValueError(f'{name} unexpected number of workers')
    if not re.search(r'World mode=1 .*yaw=-.*zoom=1.000', log):
        raise ValueError('peer did not rotate')
    if 'zoom=1.127 result=2' not in log:
        raise ValueError(f'{name} failed to restore the zoomed pose')
    if log.count('World hit ') != 1:
        raise ValueError(f'{name} expected exactly one action from the fresh click')
    if disconnect:
        presses = re.findall(r'Spatial press generation=([1-9]\d*) group=(\d+) cluster=(\d+) item=(\d+)', log)
        if len(presses) != 2 or presses[0][0] == presses[1][0] or presses[0][1:] != presses[1][1:]:
            raise ValueError(f'{name} expected same target across two generations {presses}')
        releases = re.findall(r'Spatial release generation=([1-9]\d*) group=(\d+) cluster=(\d+) item=(\d+)', log)
        if releases != [presses[1], presses[1]] or 'World hit ' in log.rsplit('Spatial press', 1)[0]:
            raise ValueError(f'{name} failed to cancel the stale press {releases}')
        loss = int(re.search(r'Prism lost frame=(\d+)', log)[1])
        if not 117 <= loss < 165:
            raise ValueError(f'{name} missed the held press at {loss}')
        print(name, 'lost at', loss, 'presses', presses)
    return captures(folder), captures(folder, 'peer-')


normal, peer = pair('pair', False)
replaced, uninterrupted = pair('pair-loss', True)
compare(peer, uninterrupted, 'uninterrupted peer')
compare(normal, replaced, 'held press recovery')

flat = replay('flat')
compare(flat, replay('prepared', early=True), 'early preparation')
compare(flat, replay('resume', 'once'), 'flat recovery')
replay('stop', 'always')
wide = replay('wide', world=True)
compare(wide, replay('replace', 'once', world=True), 'spatial recovery')

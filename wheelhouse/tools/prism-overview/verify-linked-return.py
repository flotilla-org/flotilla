"""Two linked windows interrupt two flights. Audit submissions against source time."""
import argparse
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

HERE = Path(__file__).parent
CONVOY, KIND = '5925895069793956191', '6869332760697316018'
CLICKS = [(134, 1056, 349), (164, 1052, 636), (188, 1153, 524), (197, 1340, 949), (204, 1340, 949)]
MOVES = [(167, 19, CONVOY, '0'), (191, 9, KIND, CONVOY), (200, 7, CONVOY, KIND), (207, 19, '0', CONVOY)]


def replay(path, rates):
    events = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in CLICKS)
    env = dict(os.environ, WH_PRISM_PREPARE='1', WH_PRISM_POOL='1', WH_PRISM_LINK='1',
               WH_WORLD_LIFT='gpu', WH_WORLD_MODELS='1', WH_WORLD_RECEIPTS='1', WH_WORLD_STATS='1',
               WH_SPATIAL_INPUT=events, WH_PRISM_SOURCE=rates)
    for key in ('WH_PRISM_HOLD', 'WH_PRISM_WORKER_EXIT', 'WH_PRISM_HOLD_RETURN'):
        env.pop(key, None)
    subprocess.run([sys.executable, HERE/'demo.py', path, '--check-reference',
                    '--add', HERE/'expedition.json', '--peer', events, '--phase-frames', '120'],
                   env=env, check=True)


def audit(path, rates):
    log = (path/'output.log').read_text()
    if log.count('Prism startup_us') != 1 or 'Prism lost' in log or 'panicked' in log:
        raise ValueError(f'{path} expected one uninterrupted worker')
    rates = dict(zip(('false', 'true'), map(int, rates.split(':'))))
    owners = {}
    for peer, gen in re.findall(r'Prism linked peer=(\w+) rev=\d+ generation=(\d+)', log):
        if owners.setdefault(gen, peer) != peer:
            raise ValueError('generation changed owner')
    if sorted(owners.values()) != sorted(rates):
        raise ValueError(f'unexpected linked views {owners}')
    records, images, sent = {}, {}, set()
    for line in re.findall(r'World receipt (.*)', log):
        row = dict(pair.split('=', 1) for pair in line.split())
        tick = int(row['frame'])
        if not 167 <= tick < 240:
            continue
        peer = owners[row['generation']]
        if (tick, peer) in records:
            raise ValueError(f'duplicate receipt {tick} {peer}')
        records[tick, peer] = row
        if row['request'] == row['sent']:
            sent.add((peer, row['sent']))
        if (peer, row['shown']) in sent:
            images[peer, row['shown']] = row['eye'], row['aim']
    clock = re.findall(r'Prism source tick=(\d+) branch=(\d+) blend=([\d.]+)', log)
    ticks = {int(t): (branch, float(blend)) for t, branch, blend in clock}
    if len(ticks) != len(clock) or len(clock) != sum(m[1] for m in MOVES):
        raise ValueError('unexpected source duration')
    shared = {}
    for start, duration, dest, previous in MOVES:
        counts = dict.fromkeys(rates, 0)
        for i in range(duration):
            tick = start + i
            branch, blend = ticks[tick]
            t = (i + 1) * 1000 / (60 * 320)
            if dest != branch or abs(blend - t*t*(3-2*t)) > 1e-6:
                raise ValueError(f'source step {tick} {branch} {blend}')
            pair = []
            for peer, hz in rates.items():
                row = records[tick, peer]
                if (row['branch'], row['previous'], row['blend']) != (dest, previous, struct.pack('>f', blend).hex()):
                    raise ValueError(f'{path} view {peer} departed from source at {tick}')
                if row['sent'] == row['request']:
                    if tick % (60 // hz):
                        raise ValueError(f'unscheduled submission at {tick} for {peer}')
                    counts[peer] += 1
                    image = images.get((peer, row['request']))
                    if image:
                        pair.append(image)
            if len(pair) == 2:
                if pair[0] != pair[1]:
                    raise ValueError(f'different retained cameras at source tick {tick}')
                shared[tick] = pair[0]
        if not all(counts.values()):
            raise ValueError(f'missing move at {start} {counts}')
        if not any(tick in shared for tick in range(start, start + duration)):
            raise ValueError(f'no common moving camera for the move at {start}')
    for peer in rates:
        row = records[239, peer]
        if row['shown'] != row['request'] or row['image'] != '0' or row['blend'] != '3f800000':
            raise ValueError(f'{peer} did not settle')
    frames = [(path/f'phase-{i}.ppm').read_bytes() for i in range(8)]
    if any(frame != (path/f'peer-phase-{i}.ppm').read_bytes() for i, frame in enumerate(frames)):
        raise ValueError(f'{path} windows disagree')
    print(path.name, len(clock), 'source ticks,', len(shared), 'matched moving camera pairs')
    return frames, shared


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    outputs = []
    for rates in ('60:60', '30:15'):
        path = args.root / rates
        if not args.audit:
            replay(path, rates)
        outputs.append(audit(path, rates))
    (reference, fast), (candidate, slow) = outputs
    if reference != candidate:
        raise ValueError('observation rates changed the settled captures')
    common = fast.keys() & slow.keys()
    if any(fast[tick] != slow[tick] for tick in common):
        raise ValueError('observation rates changed a moving camera')
    for start, duration, _, _ in MOVES:
        if not common.intersection(range(start, start + duration)):
            raise ValueError(f'no cross-rate sample at {start}')
    print(len(common), 'moving cameras and all eight phases matched across four views')

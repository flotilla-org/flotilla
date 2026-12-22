"""Compare requested and retained poses during two rapid Up actions."""
import argparse
import hashlib
import math
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

SCRIPT = Path(__file__).parent
CONVOY = 5925895069793956191
KIND = 6869332760697316018
CLICKS = [(104, 1056, 349), (134, 1052, 636), (158, 1153, 524), (167, 1340, 949), (174, 1340, 949)]


def replay(path, mode, policy, length):
    clicks = [(t + length - 90, x, y) for t, x, y in CLICKS]
    events = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0' for t, x, y in clicks)
    env = dict(os.environ, WH_SPATIAL_INPUT=events, WH_PRISM_POOL='1', WH_WORLD_RECEIPTS='1',
               WH_WORLD_MODELS='1', WH_WORLD_LIFT=mode, WH_WORLD_STATS='1')
    env.pop('WH_PRISM_HOLD_RETURN', None)
    env.pop('WH_PRISM_LINK', None)
    env['WH_PRISM_PREPARE'] = '0' if policy == 'lazy' else '1'
    if policy == 'held':
        env['WH_PRISM_HOLD_RETURN'] = '1'
    subprocess.run([sys.executable, SCRIPT / 'demo.py', path, '--add', SCRIPT / 'expedition.json',
                    '--check-reference', '--phase-frames', str(length)], env=env, check=True)


def receipt(path, policy, length, audit):
    log = (path / 'output.log').read_text()
    route = [(int(a), int(b)) for a, b in re.findall(r'World branch=(\d+) previous=(\d+)', log)]
    if route != [(CONVOY, 0), (KIND, CONVOY), (CONVOY, KIND), (0, CONVOY)]:
        raise ValueError(f'{path} unexpected route {route}')
    if 'panicked' in log or 'Prism unavailable' in log or 'World mode=1 placements=111' not in log:
        raise ValueError(f'{path} incomplete rendering')
    holds = re.findall(r'Prism holding return rev=(\d+)', log)
    if len(holds) != int(policy == 'held'):
        raise ValueError(f'{path} unexpected holds {holds}')
    records = {}
    requests = {}
    cameras = {}
    for line in re.findall(r'World receipt (.*)', log):
        row = dict(part.split('=', 1) for part in line.split())
        frame, gen, rev, sent, shown, result, branch, previous, image = (
            int(row[k]) for k in ('frame', 'generation', 'request', 'sent', 'shown', 'result', 'branch', 'previous', 'image'))
        if frame >= length * 2:
            continue
        if frame in records or sent > rev or shown > sent or result not in range(4):
            raise ValueError(f'{path} inconsistent revisions at frame {frame}')
        key = gen, rev
        pose = branch, previous, row['blend']
        if requests.setdefault(key, pose) != pose:
            raise ValueError(f'{path} changed pose at revision {key}')
        retained = gen, shown
        camera = row['eye'], row['aim']
        if shown:
            if requests.get(retained, (None,))[0] != image or cameras.setdefault(retained, camera) != camera:
                raise ValueError(f'{path} mismatched image at {frame}')
        if result in (2, 3) and (not shown or (result == 2) != (shown == rev)):
            raise ValueError(f'{path} inconsistent delivery at {frame}')
        records[frame] = (key, retained, pose, camera)
    end = 2 * length - 1
    # Archived builds applied the button before rendering its release frame.
    # Current builds finish that sample in both windows before moving.
    edge = length + 86
    legacy = audit and log.index(f'World branch=0 previous={CONVOY}') < log.index(f'World receipt frame={edge} ')
    if not legacy and records[edge][2][:2] != (CONVOY, KIND):
        raise ValueError(f'{path} second Up changed its own release frame')
    window = range(edge if legacy else edge + 1, end + 1)
    if any(i not in records for i in window):
        raise ValueError(f'{path} missing return receipts')
    key, retained, pose, camera = records[end]
    if pose[:2] != (0, CONVOY) or retained not in requests:
        raise ValueError(f'{path} no second Up at capture')
    if length == 115 and not (key == retained and pose[2] == '3f800000'):
        raise ValueError(f'{path} did not recover before the settled capture')
    if holds and ((key[0], int(holds[0])) not in requests or
                  not any(records[i][1][1] < int(holds[0]) <= records[i][0][1] for i in window)):
        raise ValueError(f'{path} did not exercise a delayed return')
    ppm = (path / 'phase-1.ppm').read_bytes()
    header = b'P6\n1540 980\n255\n'
    if not ppm.startswith(header) or len(ppm) != len(header) + 1540 * 980 * 3:
        raise ValueError(f'{path} bad capture')
    digest = hashlib.sha256(ppm).hexdigest()
    if any(records[i][2][:2] != (0, CONVOY) for i in window):
        raise ValueError(f'{path} inconsistent return sequence')
    old_frames = sum(requests[records[i][1]][0] != 0 for i in window)

    def blend(p):
        return round(struct.unpack('>f', bytes.fromhex(p[2]))[0], 5)

    # Pair by the input poses that produced the retained images. Revision
    # numbers change when a move carries extra source state across a reversal.
    def vector(bits):
        return [struct.unpack('>f', bytes.fromhex(v))[0] for v in bits.split(',')]

    for offset, source, dest in [(79, KIND, CONVOY), (86, CONVOY, 0)]:
        for i in range(length + offset, end + 1):
            if i - 1 not in records or i not in records:
                continue
            a, b = (records[j][1] for j in (i - 1, i))
            if a not in requests or b not in requests or (requests[a][0], requests[b][0]) != (source, dest):
                continue
            eye, aim = (math.dist(vector(x), vector(y)) for x, y in zip(cameras[a], cameras[b]))
            print(path.name, 'Up', offset, 'frame', i, 'blends', blend(requests[a]), blend(requests[b]),
                  'eye step', round(eye, 5), 'aim step', round(aim, 5))
            break

    print(path.name, 'old branch frames', old_frames, 'frame', end, 'wanted', key[1], 'retained', retained[1],
          'blend', blend(pose), 'retained blend', blend(requests[retained]), digest[:12])
    return pose, requests[retained], camera, digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    wanted, samples, settled = {}, {}, set()
    for policy, length in [('lazy', 90), ('early', 90), ('held', 90), ('held', 115), ('early', 115)]:
        for mode in ('1', 'gpu'):
            path = args.root / f'{policy}-{length}-{mode}'
            if not args.audit:
                replay(path, mode, policy, length)
            pose, retained, camera, digest = receipt(path, policy, length, args.audit)
            if wanted.setdefault(length, pose) != pose:
                raise ValueError(f'{path} different input at the same replay frame')
            if samples.setdefault((length, retained, camera), digest) != digest:
                raise ValueError(f'{path} different pixels for the same retained pose')
            if length == 115:
                settled.add(digest)
    if len(settled) != 1:
        raise ValueError('Settled CPU, GPU and delayed captures differ')
    print('Verified both modes, two Up actions and recovery')


if __name__ == '__main__':
    main()

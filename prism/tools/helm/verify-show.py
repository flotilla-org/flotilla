"""Audit Helm's native display receipts. Never mix readback and timing runs."""
from pathlib import Path
from statistics import median
import argparse
import csv
import json
import os
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor


def audit(path, mode, fixed=False, shared=False):
    draws, sources, cues, moves, requests, proposals = {}, {}, {}, {}, {}, {}
    stale = None
    for kind, *r in csv.reader(path.read_text().splitlines()):
        if kind == 'draw':
            n, view, serial, prep, size, sim = map(int, r[:6])
            draws[n, view] = (prep, size, sim, float(r[-2]), int(r[-1]))
        elif kind == 'source':
            n, view, serial, deadline, begin, tick, ordinal = map(int, r)
            sources[n, view] = (deadline, begin, tick, ordinal)
        elif kind == 'cue':
            n, epoch, tick, route, lens, fallback, host, metal = r
            cues[int(n)] = (int(epoch), int(tick), route, int(lens), int(fallback), int(host), int(metal))
        elif kind == 'request':
            requests[int(r[0])] = r[1:]
        elif kind == 'proposal':
            proposals[int(r[1])] = tuple(map(int,[r[0], *r[2:]]))
        elif kind == 'drag':
            moves[int(r[0])] = int(r[2]), float(r[3])
        elif kind == 'stale':
            stale = int(r[0])
    active = mode in ('local', 'process', 'replay', 'unplanned')
    if active:
        assert requests == {108:['A','A'],126:['B','A'],246:['B','B'],336:['Original','Original']}, requests
    assert stale == (4 if active else 1)
    if mode == 'denied':
        assert requests == {108:['A','Original'],126:['B','Original'],246:['B','Original'],336:['Original','Original']}
        assert len(proposals) == 3 and all(v[2] == 0 for v in proposals.values())
    elif mode not in ('baseline', 'replay'):
        assert proposals[0][2] and proposals[1][2] and proposals[2][2] == 0
        assert proposals[0][3] == (0 if shared else 7) and proposals[1][3] == 0
        assert 126 < proposals[1][0] < 246
        assert max(r[4] for r in proposals.values()) <= 8192
    peer = set(range(0,150,6)) | set(range(240,320,6))
    assert len(draws) == len(sources) == 368 + len(peer)
    assert len(cues) == 368
    for n in range(368):
        epoch, tick, route, lens, lost, *_ = cues[n]
        assert (epoch, tick) == ((1, 114+n) if n < 200 else (2, n-56))
        assert lens == int(not 156 <= n < 234)
        expected = 'Original' if not active or n < 108 or n >= 336 else ('A' if n < 246 else 'B')
        assert route == expected
        if 278 <= n < 288:
            assert lost
        assert draws[n,0][0] == 1 and sources[n,0][2:] == (tick, n+1)
        if n in peer:
            assert draws[n,1][:3] == (0,0,0) and draws[n,1][3] == draws[n,0][3]
            assert sources[n,1][2:] == sources[n,0][2:]
    for a, b in [(0,150), (240,320)]:
        assert any(0 < draws[n,1][-1] < 2**64-1 for n in peer if a <= n < b)
    if mode not in ('replay','denied') and not fixed:
        assert sorted(moves) == list(range(24,101,4)) + [132,136,140,144,148,270,274]
    shown = {n: draws[n,0][-1] for n in range(360) if 0 < draws[n,0][-1] < 2**64-1}
    stamps = list(shown.values())
    # Measure display gaps in timestamp order. Keep every serial-order
    # reversal as a separate failure of presentation ordering.
    assert len(shown) > 180
    reversed_at = [n for (prev,a),(n,b) in zip(shown.items(),list(shown.items())[1:]) if b<a]
    unique = set(stamps)
    duplicates = len(stamps) - len(unique)
    stamps = sorted(unique)
    intervals = sorted((b-a)/1e6 for a,b in zip(stamps,stamps[1:]))
    latency = []
    for n, (when, value) in moves.items():
        # Don't attribute a later return to the same value to this drag.
        first = next((shown[i] for i in range(n,n+4) if i in shown and draws[i,0][3] == value), None)
        if first:
            latency.append((first-when)/1e6)
    recovery = next((t-sources[288,0][0] for n,t in shown.items() if n >= 288 and not cues[n][4]), None)
    assert recovery is not None
    mem = [round(max(row[i] for row in cues.values())/2**20,2) for i in (5,6)]
    extra = [n for n,c in cues.items() if c[4] and not 278 <= n < 288]
    assert len(extra) < 50, 'producer never recovered'
    peer_shown = sum(0 < draws[n,1][-1] < 2**64-1 for n in peer)
    return dict(mode=mode, reversed_at=reversed_at, peer=peer_shown, shown=len(stamps), duplicates=duplicates,
                withdrawn=round(cues[359][6]/2**20,2), gaps25=sum(x>25 for x in intervals),
                p99=round(intervals[(99*len(intervals)-1)//100],2), worst=round(intervals[-1],2),
                drags=len(latency), latency=round(median(latency),2) if latency else None,
                footprint=mem[0], metal=mem[1], recovery=round(recovery/1e6,2), extra=extra)


def run(root, binary, name, mode, proof=False, record=None, movie=False):
    env = {k:v for k,v in os.environ.items() if not k.startswith('HELM_')}
    env.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_TRACE='1', HELM_PUBLISH='1',
               HELM_SHOW='live' if mode in ('local','process','unplanned','denied') else mode,
               HELM_POSE='process' if mode in ('process','unplanned') else 'local',
               HELM_RECORD=str(record or root / (name+'.json')))
    if os.environ.get('HELM_SHARE') == '1':
        env['HELM_SHARE'] = '1'
    if os.environ.get("HELM_FLOAT_PEER") == "1":
        env["HELM_FLOAT_PEER"] = "1"
    if os.environ.get("HELM_PASSIVE_PEER") == "1":
        env["HELM_PASSIVE_PEER"] = "1"
    if os.environ.get('HELM_DIRECT_CLOSE') == '1':
        env['HELM_DIRECT_CLOSE'] = '1'
    if mode == 'denied':
        score = json.loads((Path(__file__).parent/'recipes/cues.json').read_text())
        score['max_geometry_bytes'] = 0
        limit = root/'deny.json'
        limit.write_text(json.dumps(score))
        env['HELM_CUES'] = str(limit)
    if mode == 'unplanned':
        env['HELM_UNPLANNED'] = '1'
    if proof and mode not in ('process','replay'):
        env['HELM_GESTURES'] = str(root/'process.json')
    if proof:
        env['HELM_FRAMES'] = str(root / name)
    if movie:
        env['HELM_MOVIE'] = '1'
    path = root / (name+'.csv')
    with path.open('x') as out:
        subprocess.run([binary,'--cadence'], env=env, stdout=out, check=True, timeout=90)
    if movie and json.loads(record.read_text()).get('revisions'):
        return
    result = audit(path, mode, 'HELM_GESTURES' in env, 'HELM_SHARE' in env)
    print(name, result if not proof else 'functional checks passed', flush=True)
    return result


def proof(root, binary):
    for mode in ('process','baseline','local','replay','unplanned','denied'):
        run(root,binary,mode,mode,True,root/'process.json' if mode=='replay' else None)
    trace = json.loads((root/'process.json').read_text())['frames']
    for mode in ('baseline','local','unplanned','denied'):
        other = json.loads((root/f'{mode}.json').read_text())['frames']
        assert [f['input'] for f in trace] == [f['input'] for f in other], mode
    assert all(trace[i]['input']==trace[277]['input'] for i in range(278,288))
    assert trace[290]['input']!=trace[277]['input']
    for route in ('A','B'):
        assert len({f['input']['faders'][1] for f in trace if f['route']==route}) > 10
    names = {p.name for p in (root/'local').glob('*.rgba')}
    assert len(names) == 24, names
    for name in names:
        first = (root/'local'/name).read_bytes()
        for mode in ('process','replay','unplanned'):
            assert (root/mode/name).read_bytes() == first, (mode,name)
        n = int(name.split('-')[0])
        stock = (root/'baseline'/name).read_bytes()
        assert (root/'denied'/name).read_bytes() == stock
        equal = first == stock
        assert equal == (n < 108 or n >= 336), name
    print('Both lenses matched across all four routes. Withdrawal restored the reference.')


def movie(root, binary, take):
    with tempfile.TemporaryDirectory(dir=root) as tmp, ThreadPoolExecutor(max_workers=1) as pool:
        render = pool.submit(run,Path(tmp),binary,'movie','replay',True,take,True)
        with subprocess.Popen(['ffmpeg','-loglevel','error','-f','rawvideo','-pixel_format','rgba',
                        '-video_size','1280x720','-framerate','60','-i','pipe:0','-an','-c:v','libx264',
                        '-crf','16','-pix_fmt','yuv420p','-movflags','+faststart',root/'helm.mp4'],
                              stdin=subprocess.PIPE) as encoder:
            with encoder.stdin as stream:
                for i in range(360):
                    frame = Path(tmp)/'movie'/f'{i}-0.rgba'
                    while not frame.exists() or frame.stat().st_size != 1280*720*4:
                        if render.done():
                            render.result()
                            raise ValueError(f'Incomplete capture at {i}')
                        time.sleep(.005)
                    stream.write(frame.read_bytes())
                    frame.unlink()
                render.result()
            if encoder.wait():
                raise RuntimeError('Movie export failed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('binary',type=Path)
    parser.add_argument('out',type=Path)
    parser.add_argument('--timing',type=int)
    parser.add_argument('--movie',type=Path)
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(parents=True, exist_ok=True)
    binary = args.binary.resolve()
    if args.timing:
        modes = ['baseline','rehearse','resident','local','process']
        rows = []
        for i in range(args.timing):
            for mode in modes[::1 if i%2 == 0 else -1]:
                rows.append(run(root,binary,f'{i}-{mode}',mode))
                (root/'results.json').write_text(json.dumps(rows,indent=2))
        failures = [(i,r['mode'],r['reversed_at'],r['duplicates']) for i,r in enumerate(rows) if r['reversed_at'] or r['duplicates']]
        if failures:
            raise RuntimeError(f'Non-increasing display times (run, mode, reversed frames, duplicate count): {failures}')
    elif args.movie:
        movie(root,binary,args.movie.resolve())
    else:
        proof(root,binary)

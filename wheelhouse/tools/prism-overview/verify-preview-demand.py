"""Compare projected preview demand with the signed host's whole-panel reference."""
import argparse
import csv
import json
import os
from pathlib import Path
import re
import subprocess
import sys

EVENTS = ('128 s 815 450 -420;380 p 910 450 0;381 m 820 480 0;382 m 635 510 0;383 r 635 510 0;'
          '465 s 815 450 420;570 k 1 0 0;580 k 0 1 0;600 k 0 0 0')


def audit(path, filtered):
    log = (path / 'output.log').read_text()
    if 'Prism Metal' not in log or 'Prism unavailable' in log or 'panicked' in log:
        raise ValueError(f'Invalid renderer in {path}')
    rows = {}
    for data in re.findall(r'^Panel frame=(\d+) eligible=(\d+) requested=(\d+) built=(\d+) filtered=(\d)$', log, re.M):
        frame, eligible, requested, built, enabled = map(int, data)
        if frame in rows or enabled != filtered or requested > eligible or (not enabled and eligible != requested):
            raise ValueError(f'Wrong demand in {path} at {frame}')
        rows[frame] = eligible, requested, built
    placements = re.findall(r'^Placement frame=\d+ visible=\d+ selected=\d+ focused=\d+$', log, re.M)
    keys = re.findall(r'^Overview key .*$', log, re.M)
    if len(placements) != 720 or len(keys) != 4 or 'opened=1' not in keys[-1] or 'drag=1' not in log:
        raise ValueError(f'Incomplete interactions in {path}')
    for frame in (150, 400, 540):
        if not re.search(rf'^Prism frame={frame} .* live=50 card=0 chip=0 closed=0 ', log, re.M):
            raise ValueError(f'Lost live candidates in {path} at {frame}')
    with (path / 'frames.csv').open() as f:
        frames = list(csv.DictReader(f))
    if args.unbudgeted and any(int(row['surface_deferred']) for row in frames):
        raise ValueError(f'Unexpected preview deferral in {path}')
    timings = {int(row['frame']): int(row['build_us']) for row in frames}
    return rows, placements, keys, timings


def compare_images(before, after, mode):
    for i in range(8):
        name = f'phase-{i}.ppm'
        ref = (before / name).read_bytes()
        if not ref.startswith(b'P6\n') or len(ref) < 100000 or ref != (after / name).read_bytes():
            def backlog(path):
                with (path / 'frames.csv').open() as f:
                    return next(row['surface_deferred'] for row in csv.DictReader(f) if int(row['frame']) == (i+1)*90-1)
            raise ValueError(f'Image mismatch in {mode} at {name}, deferred surfaces {backlog(before)} vs {backlog(after)}')


def retained_run(path, forced):
    from preview_probes import samples
    demand, labels, keys, _ = audit(path, True)
    draws = {}
    uploads = total = 0
    log = (path / 'output.log').read_text()
    previous = None
    for row in re.findall(r'^Chart frame=(\d+) revision=(\d+) upload=(\d) bytes=(\d+)$', log, re.M):
        frame, revision, upload, size = map(int, row)
        if frame in draws or not revision or upload != (forced or revision != previous):
            raise ValueError(f'Invalid resident geometry in {path} at {frame}')
        previous = revision
        draws[frame] = size
        uploads += upload
        total += upload * size
    if len(draws) < 400 or (not forced and not 1 < uploads < len(draws)):
        raise ValueError(f'Expected motion and stable poses in {path}')
    print(path.name, path.parent.name, len(draws), 'draws', uploads, 'uploads', total, 'bytes')
    return draws, labels, keys, samples(path, demand)


def compare(root, mode):
    if args.reuse:
        before, after = (root / variant / mode for variant in ('rebuilt', 'retained'))
        if retained_run(before, True) != retained_run(after, False):
            raise ValueError('Reuse changed geometry, focus, actions or preview probes')
        compare_images(before, after, mode)
        return
    before, after = (root / variant / mode for variant in ('ref', 'filtered'))
    old, labels, steps, old_time = audit(before, False)
    new, current, keys, new_time = audit(after, True)
    if (labels, steps) != (current, keys) or {i: v[0] for i, v in old.items()} != {i: v[0] for i, v in new.items()}:
        raise ValueError(f'Changed visibility, focus or actions in {mode}')
    if args.age:
        from preview_age import compare_age
        compare_age(before, after, old, labels, args.drain)
    compare_images(before, after, mode)
    if args.probes:
        from preview_probes import compare_probes
        compare_probes(before, after, old, new, overlap=args.overlap)
    if args.overlap:
        solo = root / 'solo' / mode
        alone, _, _, _ = audit(solo, True)
        for i in range(395, 450):
            if not (0 < alone[i][0] == alone[i][1] == new[i][1] < new[i][0]):
                raise ValueError(f'Unexpected solo demand at {mode} frame {i}')
        if (solo / 'phase-4.ppm').read_bytes() != (after / 'phase-4.ppm').read_bytes():
            raise ValueError(f'Covered panel affected visible pixels in {mode}')
        print(mode, 'fully covered vs absent panel matches')
    for start, stop in [(135, 175), (395 if args.overlap else 390, 440)]:
        # The active workspace always builds. Previous demand also has a two-frame grace period.
        for i in range(start, stop):
            visible = int(labels[i].split('visible=')[1].split()[0])
            if not (0 < visible <= new[i][1] < old[i][1] and new[i][2] < old[i][2]):
                raise ValueError(f'{mode} frame {i} visible {visible}, demand {old[i]} to {new[i]}')
        def p95(times):
            values = sorted(times[i] for i in range(start, stop))
            return values[(95 * len(values) - 1) // 100]
        if args.probes:
            continue  # The probe adds extra hit tests to the timed path.
        print(mode, start, 'requests/builds', old[start][1:], 'to', new[start][1:],
              'p95 build us', p95(old_time), p95(new_time))


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
parser.add_argument('--probes', action='store_true', help='check per-tile visibility against picking instead of timing')
parser.add_argument('--overlap', action='store_true', help='exercise partial and complete occlusion with synthetic poses')
parser.add_argument('--lens', choices=('wall','globe'), help='restrict the paired comparison to one lens')
parser.add_argument('--age', action='store_true', help='trace visible synthetic terminal generations')
parser.add_argument('--drain', action='store_true', help='hold content for 15 frames before each checkpoint with normal admission')
parser.add_argument('--reuse', action='store_true', help='compare forced and retained curved Globe geometry')
parser.add_argument('--unbudgeted', action='store_true', help='isolate projection from preview render scheduling')
args = parser.parse_args()
if (args.age or args.drain) and (args.reuse or args.overlap or args.unbudgeted):
    parser.error('age tracing needs the ordinary full and filtered queues')
if args.drain:
    args.age = True
if args.reuse:
    if args.lens == 'wall':
        parser.error('reuse requires Globe')
    if args.overlap:
        parser.error('overlap requires planar panels')
    args.probes = True
if args.overlap:
    args.probes = True
if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
for mode in ((args.lens,) if args.lens else ('globe',) if args.reuse else ('wall', 'globe')):
    if not args.audit:
        variants = ('ref', 'filtered', 'solo') if args.overlap else ('ref', 'filtered')
        if args.reuse:
            variants = ('rebuilt', 'retained')
        for variant in variants:
            env = dict(os.environ, WH_BENCH_PREVIEWS='1', WH_BENCH_PLACEMENT='1', WH_SPATIAL_INPUT=EVENTS)
            for key, enabled in [('WH_BENCH_PANEL_AGE', args.age), ('WH_BENCH_PANEL_DRAIN', args.drain)]:
                if enabled:
                    env[key] = '1'
                else:
                    env.pop(key, None)
            env.pop('WH_BENCH_ALL_PREVIEWS', None)
            env.pop('WH_BENCH_PANEL_OVERLAP', None)
            env.pop('WH_BENCH_PANEL_SOLO', None)
            env.pop('WH_BENCH_CHART_REBUILD', None)
            if args.reuse:
                env.update(WH_GLOBE_MAPPING='surface', WH_BENCH_CHART_TRACE='1')
                if variant == 'rebuilt':
                    env['WH_BENCH_CHART_REBUILD'] = '1'
            if variant == 'solo':
                env['WH_BENCH_PANEL_SOLO'] = '1'
            if args.overlap:
                env['WH_BENCH_PANEL_OVERLAP'] = '1'
            if args.probes:
                env['WH_BENCH_PANEL_PROBES'] = '1'
            else:
                env.pop('WH_BENCH_PANEL_PROBES', None)
            if variant == 'ref':
                env['WH_BENCH_ALL_PREVIEWS'] = '1'
            presentation = json.loads(Path(__file__).with_name('review.json').read_text())
            presentation['levels'] = [{'by': 'project', 'profile': mode.title()}, {'by': 'convoy', 'profile': 'Review'}]
            fixture = args.root / variant / (mode + '.json')
            fixture.parent.mkdir(parents=True, exist_ok=True)
            fixture.write_text(json.dumps(presentation))
            subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), args.root / variant / mode,
                            '--check-reference', '--add', fixture, *(['--unbudgeted'] if args.unbudgeted else [])],
                           env=env, check=True)
    compare(args.root, mode)

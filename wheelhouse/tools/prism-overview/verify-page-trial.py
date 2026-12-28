"""Verify signed native atlas handoff, retained geometry and live pixel updates."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from preview_age import ages

here = Path(__file__).parent
events = ('128 s 815 450 -420;380 p 910 450 0;381 m 820 480 0;382 m 635 510 0;383 r 635 510 0;'
          '465 s 815 450 420;570 k 1 0 0;580 k 0 1 0;600 k 0 0 0')


def report_startup_miss(path, log):
    # A later delivery can recover visually. Compare it without letting
    # that hide a missing first frame or claiming a GPU delivery was shown.
    captures = {90 * (i + 1) - 1: f'phase-{i}.ppm' for i in range(8)}
    draws = {int(frame): result for frame, result in
             re.findall(r'^Prism frame=(\d+) .* result=(\d+) ', log, re.M)}
    print('Prism capture results', {frame: draws.get(frame, 'absent') for frame in captures})


def interaction(path):
    log = (path / 'output.log').read_text()
    if 'Prism Metal' not in log or 'panicked' in log or 'World page trial failed' in log or 'Prism unavailable' in log:
        raise ValueError(f'Renderer failure in {path}')
    # A later camera can acquire a texture even if the first capture missed
    # its backing. Two equally incomplete images must not count as parity.
    delivery = re.search(r'^Prism Metal tiles=\d+ frame=(\d+)$', log, re.M)
    startup = re.search(r'^Prism startup .*$', log, re.M)
    if startup:
        print(path.parent.name, startup[0], 'first delivery', delivery[1] if delivery else 'missing')
    if not delivery or int(delivery[1]) > 179 or not re.search(r'^Prism frame=179 .* result=[02] ', log, re.M):
        report_startup_miss(path, log)
        raise ValueError(f'Missing flat underlay at first overview capture in {path}')
    if 'opened=1' not in log or 'drag=1' not in log or log.count('Placement frame=') != 720:
        raise ValueError(f'Incomplete navigation in {path}')
    return re.findall(r'^(?:Placement |Overview key |Probe ).*$', log, re.M)


def audit(root, moving):
    log = (root / 'globe' / 'output.log').read_text()
    tag = r'frame=(\d+) revision=(\d+) count=(\d+)'
    sent = re.findall('World page lent ' + tag, log)
    seen = re.findall('World page rendered ' + tag + r' rebuild=(true|false)', log)
    if sent != [row[:3] for row in seen] or len({row[0] for row in seen}) != len(seen):
        raise ValueError('Skipped, stale or repeated completion')
    if not moving:
        frames = {int(f) for f, _, _ in sent}
        # Measure the entire drain, including frames that could not be lent.
        # This independently checks the host's readiness decision.
        window = {phase*90+i for phase in (1, 4, 5, 7) for i in range(75, 90)}
        history, counts = ages(root / 'globe', True, frames | window)
        if any(not counts[f] for f in window):
            raise ValueError('Missing visible samples during drain')
        for phase in (1, 4, 5, 7):
            stale = [f for (f, _), age in history.items() if f in window and f//90 == phase and age != 0]
            settled = max(stale, default=phase*90+74)+1
            if settled >= (phase+1)*90:
                raise ValueError(f'Preview queue failed to drain in phase {phase}')
            print('phase', phase, 'current from', settled, 'first loan', min(f for f in frames if f//90 == phase))
        samples = {k: v for k, v in history.items() if k[0] in frames}
        late = {k: v for k, v in samples.items() if v != 0}
        if late or any(not counts[f] for f in frames):
            raise ValueError(f'Unsettled native inputs at capture: {late}')
        print(len(samples), 'visible terminal samples at current generation')
    for phase in [1, 4, 5, 7]:
        rows = [r for r in seen if int(r[0]) // 90 == phase]
        if len(rows) < 2 or any(r[-1] != 'false' for r in rows[1:]):
            raise ValueError(f'No retained render in phase {phase}')
        hashes = set()
        for frame, revision, count, _ in rows:
            path, = root.glob(f'{frame}-{revision}-*.rgba')
            w, h = map(int, path.stem.split('-')[-1].split('x'))
            pixels = path.read_bytes()
            if len(pixels) != 4*w*h or int(count) != 6:
                raise ValueError(f'Bad frame {path}')
            hashes.add(hashlib.sha256(pixels).digest())
        # The seeded terminal grid has amber selection outlines in every pose.
        if not any(r > 180 and g > 75 and b < 75 for r, g, b in zip(pixels[::4], pixels[1::4], pixels[2::4])):
            raise ValueError(f'Missing terminal outlines in {path}')
        if moving and phase != 7 and len(hashes) < 2:
            raise ValueError(f'Stale atlas at active pose {phase}')
        if not moving and len(hashes) != 1:
            raise ValueError(f'Unexpected change at settled pose {phase}')
        print(root.name, phase, len(rows), 'renders', len(hashes), 'distinct images')


def audit_handoff(log):
    revisions = dict(re.findall(r'^Chart frame=(\d+) revision=(\d+)', log, re.M))
    loans = dict(re.findall(r'^World page lent frame=(\d+) revision=(\d+)', log, re.M))
    shown = re.findall(r'^World page shown frame=(\d+) source=(\d+) revision=(\d+)', log, re.M)
    picks = re.findall(r'^World pick frame=(\d+) source=(\d+) page=(\d+)', log, re.M)
    if picks or args.require_picks or not args.audit:
        drawn = {int(f): src for f, src, _ in shown}
        prior = {int(f): (src, int(page)) for f, src, page in picks}
        if len(prior) != len(picks) or not prior:
            raise ValueError('Missing or repeated pick trace')
        rejected = set()
        for f, (src, page) in prior.items():
            if drawn.get(f-1) != src:
                raise ValueError(f'Input at {f} used a different image from the preceding draw')
            if revisions[str(f)] != revisions[str(f-1)]:
                if page != (1 << 64) - 1:
                    raise ValueError(f'Camera changed but pointer selected a page at {f}')
                rejected.add(f)
        if not any(381 <= f <= 383 for f in rejected) or 466 not in rejected:
            raise ValueError(f'Expected rejected picks during both orbit and zoom, got {rejected}')
        print(len(picks), 'picks tied to preceding draw, camera changes rejected at', sorted(rejected))
    allocated = re.findall(r'^World page allocated frame=(\d+) extent=(\d+x\d+)$', log, re.M)
    if 'World page saturated' in log:
        raise ValueError('Foreground pool exhausted during replay')
    if allocated or args.require_pool or not args.audit:
        samples = re.findall(r'^World page shown frame=\d+ source=(\d+) revision=\d+ extent=(\d+x\d+)$', log, re.M)
        if len(samples) != len(shown) or len(allocated) != log.count('World page allocated'):
            raise ValueError('Incomplete pool telemetry')
        for extent in sorted({size for _, size in samples}):
            sources = {source for source, size in samples if size == extent}
            targets = sum(size == extent for _, size in allocated)
            if not 0 < targets < len(sources):
                raise ValueError(f'No demonstrated reuse at {extent}: {targets} targets, {len(sources)} sources')
            print(extent, targets, 'targets for', len(sources), 'distinct displayed sources')
    ages = []
    for frame, source, revision in shown:
        age = int(frame) - int(source)
        if not 0 < age <= 6 or revision != revisions[frame] or revision != loans[source]:
            raise ValueError(f'Invalid frame handoff at {frame} from {source}')
        ages.append(age)
    if not re.search(r'World page rejected .*current=(\d+) submitted=(?!\1\b)\d+', log):
        raise ValueError('Missing stale camera rejection')
    return ages, shown


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('--audit', action='store_true')
parser.add_argument('--require-pool', action='store_true', help='require target reuse even when auditing archived evidence')
parser.add_argument('--reference', type=Path, help='require exact captures against a previous four-run replay')
parser.add_argument('--require-picks', action='store_true', help='require prior-draw input traces on archived captures')
args = parser.parse_args()
if args.reference and args.root.resolve() == args.reference.resolve():
    parser.error('Choose a separate reference replay')
if not args.audit:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    args.root.mkdir(parents=True, exist_ok=True)
    fixture = args.root / 'globe.json'
    profile = json.loads((here / 'review.json').read_text())
    profile['levels'] = [{'by': 'project', 'profile': 'Globe'}, {'by': 'convoy', 'profile': 'Review'}]
    fixture.write_text(json.dumps(profile))
    for mode in ['native', 'settled', 'moving', 'foreground']:
        out = args.root / mode
        out.mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith('WH_BENCH_')}
        env.update(WH_BENCH_PANEL_AGE='1', WH_BENCH_PREVIEWS='1', WH_BENCH_PLACEMENT='1', WH_BENCH_PANEL_PROBES='1',
                   WH_GLOBE_MAPPING='surface', WH_SPATIAL_INPUT=events)
        if mode != 'moving':
            env['WH_BENCH_PANEL_DRAIN'] = '1'
        if mode == 'foreground':
            env.update(WH_BENCH_PAGE_PRESENT='1', WH_BENCH_CHART_TRACE='1')
        if mode != 'native':
            env['WH_BENCH_WORLD_PAGES'] = str(out.resolve())
        subprocess.run([sys.executable, here / 'demo.py', out / 'globe', '--check-reference', '--add', fixture],
                       env=env, check=True)

native = args.root / 'native' / 'globe'
baseline = interaction(native)
for mode in ['settled', 'moving']:
    if baseline != interaction(args.root / mode / 'globe'):
        raise ValueError(f'Changed navigation or demand in {mode}')
    audit(args.root / mode, mode == 'moving')
for i in range(8):
    phase = f'phase-{i}.ppm'
    if (native / phase).read_bytes() != (args.root / 'settled' / 'globe' / phase).read_bytes():
        raise ValueError(f'Native draw changed at {phase}')
print('Matched all eight native captures and all placement, probe and keyboard records')


def ppm(path):
    header, size, depth, rgb = path.read_bytes().split(b'\n', 3)
    w, h = map(int, size.split())
    if header != b'P6' or depth != b'255' or len(rgb) != 3*w*h:
        raise ValueError(f'Invalid capture {path}')
    return w, h, rgb


def alignment(reference, candidate, crop):
    # Measure integer registration on terminal content, away from sky,
    # shell lighting, chrome and the native overlay.
    w, h, rgb = ppm(reference)
    cw, ch, other = ppm(candidate)
    if (w, h) != (cw, ch):
        raise ValueError('Viewport changed')
    l, t, r, b = crop
    offsets = range(-2, 3)
    points = [(y*w+x)*3+1 for y in range(t, b, 2) for x in range(l, r, 2)]
    def error(dx, dy):
        stride = (dy*w+dx)*3
        return sum(abs(rgb[i] - other[i+stride]) for i in points) / len(points)
    mae, dx, dy = min((error(x,y), x, y) for y in offsets for x in offsets)
    if (dx, dy) != (0, 0):
        raise ValueError(f'Displaced terminal edges at {candidate}: {dx},{dy}')
    return round(mae, 2)


foreground = args.root / 'foreground' / 'globe'
if baseline != interaction(foreground):
    raise ValueError('Foreground navigation or demand changed')
log = (foreground / 'output.log').read_text()
frame_ages, shown = audit_handoff(log)
crops = {1: (595,425,1230,945), 4: (490,420,1070,942), 5: (516,232,646,397), 7: (656,290,818,497)}
for i in range(8):
    name = f'phase-{i}.ppm'
    changed = (native / name).read_bytes() != (foreground / name).read_bytes()
    displayed = any(int(f) == 90*i+89 for f, _, _ in shown)
    if changed != (i in crops) or displayed != changed:
        raise ValueError(f'Unexpected foreground at phase {i}')
    if changed:
        print('pose', i, 'registered, green channel MAE', alignment(native / name, foreground / name, crops[i]))
print(len(frame_ages), 'foreground draws, age in replay frames', min(frame_ages), 'to', max(frame_ages))


def settled_images(root, phase):
    return {(path.stem.split('-')[-1], hashlib.sha256(path.read_bytes()).digest())
            for path in (root / 'settled').glob('*.rgba') if int(path.name.split('-')[0]) // 90 == phase}


if args.reference:
    if baseline != interaction(args.reference / 'native' / 'globe'):
        raise ValueError('Reference navigation or demand differs')
    for mode in ('native', 'settled', 'moving', 'foreground'):
        for phase in range(8):
            path = Path(mode) / 'globe' / f'phase-{phase}.ppm'
            if (args.root / path).read_bytes() != (args.reference / path).read_bytes():
                raise ValueError(f'Changed screenshot at {path}')
    for phase in crops:
        expected = settled_images(args.reference, phase)
        if len(expected) != 1 or settled_images(args.root, phase) != expected:
            raise ValueError(f'Missing or changed settled GPU image at phase {phase}')
    print('Matched reference navigation, 32 screenshots and four settled GPU images')

"""Exercise the native shell's navigation events on three signed overview lenses."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

CASES = {
    # The fixture switches workspaces at 180. Return after the switch must do nothing.
    'walk': '120 k 1 0 0;135 k 0 1 0;148 k -1 0 0;160 k 0 -1 0;192 k 0 0 0',
    'open': '120 k 1 0 0;133 k 0 1 0;145 k 0 0 0',
}


def audit(run, case, reference, cuts):
    log = (run / 'output.log').read_text()
    if 'panicked' in log or 'Prism unavailable' in log or 'Prism Metal' not in log:
        raise ValueError(f'Invalid native render in {run}')
    rows = [tuple(map(int, row)) for row in re.findall(
        r'^Placement frame=(\d+) visible=(\d+) selected=(\d+) focused=(\d+)$', log, re.M)]
    if [row[0] for row in rows] != list(range(720)):
        raise ValueError(f'Incomplete placement walk in {run}')
    if cuts:
        settled = rows[119][1:3]
        if settled[0] <= 1 or any(row[1:3] != settled for row in rows[90:120]):
            raise ValueError(f'Opening with animations disabled did not settle immediately in {run}')
        # The placement walk counts overview tiles only. A closed overview has none.
        # The benchmark toggles the overview again at 180 after early Return.
        closed = rows[146:180] if case == 'open' else rows[180:360]
        if any(row[1:] != (0, 0, 0) for row in closed):
            raise ValueError(f'Closing with animations disabled did not settle immediately in {run}')
    end = 180 if case == 'walk' else 145
    for frame, visible, selected, focused in rows:
        if focused != int(120 <= frame < end) or focused > visible or selected > min(1, visible):
            raise ValueError(f'Unexpected focus or selection in {run} at {frame}')
    steps = [tuple(map(int, step)) for step in re.findall(
        r'^Overview key dx=(-?\d+) dy=(-?\d+) accept=(\d+) item=(\d+) index=\d+$', log, re.M)]
    expected = [(1, 0, 0), (0, 1, 0)]
    expected += [(-1, 0, 0), (0, -1, 0)] if case == 'walk' else [(0, 0, 1)]
    if [step[:3] for step in steps] != expected or steps[0][3] == steps[1][3]:
        raise ValueError(f'Navigation failed in {run} with {steps}')
    opened = re.findall(r'^Overview key opened=(\d+) item=(\d+)$', log, re.M)
    if case == 'open':
        item = steps[1][3]
        if steps[-1][3] != item or opened != [('1', str(item))] or rows[179][1:] != (0, 0, 0):
            raise ValueError(f'Expected workspace {item} in {run}, got {opened}')
    elif opened:
        raise ValueError(f'Activated stale target in {run}')
    elif reference:
        path = 'phase-1.ppm'
        before = (reference / 'move' / run.name / path).read_bytes()
        after = (run / path).read_bytes()
        header = b'P6\n1540 980\n255\n'
        if not all(buf.startswith(header) and len(buf) == len(header) + 1540 * 980 * 3 for buf in (before, after)):
            raise ValueError(f'Unexpected frame format in {run}')
        # Two strokes plus a pixel of edge coverage. Reject a missing ring,
        # a filled tile, or changes to the surrounding scene.
        pixels = {divmod(i // 3, 1540) for i, (a, b) in enumerate(zip(before[len(header):], after[len(header):])) if a != b}
        if not pixels:
            raise ValueError(f'Cannot see focus in {run}')
        ys, xs = zip(*pixels)
        left, top, right, bottom = min(xs), min(ys), max(xs), max(ys)
        if right - left < 6 or bottom - top < 6 or any(
                min(x - left, right - x, y - top, bottom - y) > 2 for y, x in pixels):
            raise ValueError(f'Changes outside a focus outline in {run}')
        print(run.name, len(pixels), 'changed pixels in outline', left, top, right, bottom)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--reference', type=Path)
    parser.add_argument('--audit', action='store_true')
    parser.add_argument('--cuts', action='store_true', help='Disable workspace animation in the temporary profile')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    for case, events in CASES.items():
        for mode in ('flat', 'wall', 'globe'):
            run = args.root / case / mode
            if not args.audit:
                subprocess.run([sys.executable, Path(__file__).with_name('fleet.py'), run.parent, mode],
                               env=dict(os.environ, WH_SPATIAL_INPUT=events, WH_BENCH_PLACEMENT='1',
                                        WH_BENCH_CUTS=str(int(args.cuts))), check=True)
            audit(run, case, args.reference, args.cuts)
    print('Three directional walks, stale returns and workspace activations checked')


if __name__ == '__main__':
    main()

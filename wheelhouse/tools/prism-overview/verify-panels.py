"""Replay the native fleet's three lenses and compare to a signed build."""
import argparse
from pathlib import Path
import os
import re
import subprocess
import sys

move = '385 p 910 450 0;386 m 825 475 0;387 m 715 500 0;388 r 715 500 0;399 s 815 450 -60;420 z 815 450 0.12'
cases = {
    **{f'move/{mode}': move for mode in ('flat', 'wall', 'globe')},
    'pick/wall': '120 p 724 500 0;122 r 724 500 0',
    'switch/wall': '106 p 1418 52 0;108 r 1418 52 0;120 p 840 380 0;122 r 840 380 0',
    'rotate/globe': '110 p 910 450 0;111 m 825 475 0;112 m 715 500 0;113 r 715 500 0;'
                    '122 s 815 450 -60;130 z 815 450 0.12;151 p 770 545 0;153 r 770 545 0',
}


def trace(folder):
    log = (folder / 'output.log').read_text()
    if 'panicked' in log or 'Prism unavailable' in log or 'Prism Metal' not in log:
        raise ValueError(f'Invalid render in {folder}')
    events = re.findall(r'^Spatial .*$', log, re.M)
    if folder.name != 'flat' and not events:
        raise ValueError(f'No input in {folder}')
    if folder.parent.name != 'move' and not any(re.search(r'drag=0 hit=1 click=1 item=[1-9]', event) for event in events):
        raise ValueError(f'Missing selection in {folder}')
    if folder.name != 'flat' and folder.parent.name in ('move', 'rotate'):
        if not any('drag=1' in event for event in events) or 'Spatial magnify zoom=1.4333' not in events:
            raise ValueError(f'Missing movement in {folder}')
    return events


def placements(run, case):
    log = (run / 'output.log').read_text()
    rows = [tuple(map(int, row)) for row in re.findall(r'^Placement frame=(\d+) visible=(\d+) selected=(\d+)(?: focused=\d+)?$', log, re.M)]
    if [t for t, _, _ in rows] != list(range(720)):
        raise ValueError(f'Incomplete placement walk in {case}')
    if any(selected > min(visible, 1) or visible > 32 for _, visible, selected in rows):
        raise ValueError(f'Invalid visible selection in {case}')
    if not rows[105][1]:
        raise ValueError(f'No workspaces before interaction in {case}')
    if case == 'move/wall' and not rows[380][1] > rows[390][1] > rows[422][1] > 0:
        raise ValueError('Placement did not follow drag and zoom')
    if case == 'switch/wall' and rows[105][1] == rows[119][1]:
        raise ValueError('Lens switch retained the previous targets')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--reference', type=Path)
    parser.add_argument('--audit', action='store_true')
    parser.add_argument('--placement', action='store_true', help='walk the annotated tree and exercise workspace activation')
    args = parser.parse_args()
    env = os.environ.copy()
    env.pop('WH_BENCH_INVOKE', None)
    if args.placement:
        env['WH_BENCH_PLACEMENT'] = '1'
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    changed = []
    for case, events in cases.items():
        run = args.root / case
        if not args.audit:
            subprocess.run([sys.executable, Path(__file__).with_name('fleet.py'), run.parent, run.name],
                           env=dict(env, WH_SPATIAL_INPUT=events), check=True)
        current = trace(run)
        if args.placement:
            placements(run, case)
        if args.reference and trace(args.reference / case) != current:
            raise ValueError(f'Camera or target changed in {case}')
        for phase in range(8):
            path = Path(case) / f'phase-{phase}.ppm'
            pixels = (args.root / path).read_bytes()
            if not pixels.startswith(b'P6\n'):
                raise ValueError(f'Invalid capture in {path}')
            if args.reference and pixels != (args.reference / path).read_bytes():
                changed.append(str(path))
    if changed:
        raise SystemExit('Inspect differing captures\n' + '\n'.join(changed))
    if args.placement:
        for mode in ('flat', 'wall', 'globe'):
            run = args.root / 'invoke' / mode
            if not args.audit:
                subprocess.run([sys.executable, Path(__file__).with_name('fleet.py'), run.parent, mode],
                               env=dict(env, WH_BENCH_INVOKE='1', WH_SPATIAL_INPUT=''), check=True)
            if (run / 'output.log').read_text().count('Placement stale ignored, visible workspace activated') != 1:
                raise ValueError(f'Failed activation in {mode}')
        print('Three stale and three visible workspace actions checked')
    print(len(cases), 'runs checked,', 8 * len(cases), 'captures', 'matched' if args.reference else 'collected')


if __name__ == '__main__':
    main()

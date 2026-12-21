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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--reference', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    changed = []
    for case, events in cases.items():
        run = args.root / case
        if not args.audit:
            subprocess.run([sys.executable, Path(__file__).with_name('fleet.py'), run.parent, run.name],
                           env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
        current = trace(run)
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
    print(len(cases), 'runs checked,', 8 * len(cases), 'captures', 'matched' if args.reference else 'collected')


if __name__ == '__main__':
    main()

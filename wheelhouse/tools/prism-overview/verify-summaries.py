"""Compare three native summaries at rest and after selecting a group."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--reference', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    changed = []
    for name, x, y in [('Bubbles', 1364, 540), ('Index', 680, 180), ('Scatter', 1202, 182)]:
        for case, events in [('idle', ''), ('select', f'382 p {x} {y} 0;384 r {x} {y} 0')]:
            parent = args.root / case
            run = parent / name
            if not args.audit:
                parent.mkdir(parents=True, exist_ok=True)
                doc = dict(name=f'Status {name}', levels=[dict(by='status', profile=name),
                                                          dict(by='host', profile='Grid')], members='Grid')
                path = parent / f'{name}.json'
                path.write_text(json.dumps(doc))
                subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), run,
                                '--check-reference', '--add', path], check=True,
                               env=dict(os.environ, WH_SPATIAL_INPUT=events))
            log = (run / 'output.log').read_text()
            if 'panicked' in log or 'Invalid Wheelhouse' in log or 'applied=0' in log:
                raise ValueError(f'Invalid run in {run}')
            # Only a successful dive should be drawing the member atlas at rest.
            if bool(re.search(r'^Prism frame=719 .*flying=0$', log, re.M)) != bool(events):
                raise ValueError(f'Unexpected final view in {run}')
            for phase in range(8):
                path = Path(case) / name / f'phase-{phase}.ppm'
                pixels = (args.root / path).read_bytes()
                if not pixels.startswith(b'P6\n'):
                    raise ValueError(f'Invalid capture in {path}')
                if args.reference and pixels != (args.reference / path).read_bytes():
                    changed.append(str(path))
    if changed:
        raise SystemExit('Inspect differing captures\n' + '\n'.join(changed))
    print('Six native summary runs checked, 48 captures', 'matched' if args.reference else 'collected')


if __name__ == '__main__':
    main()

"""Compare leased RGBA target retention in signed, matched Wheelhouse windows."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys


def report(path):
    rows = re.findall(r'Prism targets created=(\d+) reused=(\d+) busy=(\d+) rgba_bytes=(\d+) '
                      r'peak_rgba_bytes=(\d+) size=(\d+)x(\d+)', (path / 'output.log').read_text())
    if not rows:
        raise ValueError(f'{path}: missing target traces')
    sizes = set()
    high = 0
    for row in rows:
        created, reused, busy, current, peak, width, height = map(int, row)
        sizes.add((width, height))
        high = max(high, current)
        if not (4*width*height <= current <= peak <= 6*4*2048**2) or peak != high:
            raise ValueError(f'{path}: invalid colour allocation {row}')
    if len(sizes) < 3 or not reused:
        raise ValueError(f'{path}: expected real reuse and multiple resizes')
    print(path.parent.parent.name, path.name, 'created', created, 'reused', reused,
          'busy', busy, 'peak RGBA bytes', peak, 'last', current)
    return sizes, current


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    folder = Path(__file__).parent
    roots = [args.root / name for name in ('pool-old', 'pool-trim')]
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    for i, root in enumerate(roots):
        env = dict(os.environ, WH_PRISM_POOL='1', WH_WORLD_STATS='1')
        env.pop('WH_POOL_REFERENCE', None)
        if i == 0:
            env['WH_POOL_REFERENCE'] = '1'
        cmd = [sys.executable, folder / 'verify-world.py', root / 'world']
        subprocess.run(cmd + (['--audit'] if args.audit else []), env=env, check=True)
    subprocess.run([sys.executable, folder / 'compare-replays.py', '--world', '--atlas', *roots], check=True)
    for name in ('wide', 'picked', 'picked-islands', 'swap', 'changing'):
        old, new = (report(root / 'world' / name) for root in roots)
        if old[0] != new[0]:
            raise ValueError(f'{name}: mismatched requested texture sizes')
        print(name, 'last allocation difference in bytes', new[1] - old[1])


if __name__ == '__main__':
    main()

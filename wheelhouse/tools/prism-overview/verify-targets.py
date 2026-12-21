"""Exercise optional target reuse through signed Wheelhouse and the actual Metal reader."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys


def run(driver, path, reuse):
    env = dict(os.environ, WH_PRISM_POOL=str(int(reuse)), WH_WORLD_STATS='1')
    subprocess.run([sys.executable, Path(__file__).with_name(driver), path], env=env, check=True)


def counts(path):
    log = (path / 'output.log').read_text()
    assert 'panicked' not in log and 'Prism unavailable' not in log
    samples = re.findall(r'Prism targets created=(\d+) reused=(\d+) busy=(\d+)', log)
    assert samples, path
    return tuple(map(int, samples[-1]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
        run('verify-world.py', args.root / 'reference', False)
        run('verify-world.py', args.root / 'pooled', True)
        run('windows.py', args.root / 'windows', True)
    changed = []
    for name in ('wide', 'picked', 'picked-islands', 'swap', 'changing'):
        reference = args.root / 'reference' / name
        pooled = args.root / 'pooled' / name
        created, reused, busy = counts(pooled)
        print(name, 'created', created, 'reused', reused, 'busy', busy)
        assert reused > 0
        for phase in range(8):
            image = f'phase-{phase}.ppm'
            if (reference / image).read_bytes() != (pooled / image).read_bytes():
                changed.append(f'{name}/{image}')
    for name in ('readable', 'fit', 'cards'):
        print(name, counts(args.root / 'windows' / name))
    if changed:
        raise SystemExit('Inspect differing captures ' + ', '.join(changed))


if __name__ == '__main__':
    main()

"""Compare signed continuous CPU posing with in-flight CPU/compute switches."""
import argparse
import csv
import os
from pathlib import Path
import re
import subprocess
import sys


def verify_switches(case):
    log = (case / 'output.log').read_text()
    commits = re.findall(r'Prism committed (\w+) generation=(\d+) frame=(\d+)', log)
    # A flat atlas submission clears the spatial snapshot. Returning to 3D
    # can present the same provider again without replacing its implementation.
    providers = []
    generation = frame = 0
    for provider, token, revision in commits:
        if int(token) < generation or int(revision) <= frame:
            raise ValueError(f'{case}: out-of-order delivery {commits}')
        if int(token) == generation:
            if not providers or provider != providers[-1]:
                raise ValueError(f'{case}: generation reused across providers')
        else:
            if providers and providers[-1] == provider:
                raise ValueError(f'{case}: unnecessary provider reset')
            providers.append(provider)
        generation, frame = int(token), int(revision)
    if not providers or providers[0] != 'Cpu':
        raise ValueError(f'{case}: missing initial CPU frame')
    if case.name == 'adjust':
        if providers != ['Cpu']:
            raise ValueError('Editing without descent changed providers')
    elif providers[:2] != ['Cpu', 'Resident'] or 'World resident=' not in log:
        raise ValueError(f'{case}: no committed compute pose')
    if case.name == 'return' and providers != ['Cpu', 'Resident', 'Cpu']:
        raise ValueError(f'{case}: did not complete the round trip')
    print(case.name, providers)


def report(case):
    with (case / 'frames.csv').open() as stream:
        times = sorted(int(row['frame_us']) for row in csv.DictReader(stream) if int(row['phase']) > 0)
    uploads = [int(n) for n in re.findall(r'World dynamic_bytes=(\d+)', (case / 'output.log').read_text())]
    if not uploads or not times:
        raise ValueError(f'Incomplete counters at {case}')
    print(case.parent.parent.name, case.name, 'post-start max us', times[-1], 'dynamic bytes', sum(uploads))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    folder = Path(__file__).parent
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    for mode in ('swap', '1'):
        command = [sys.executable, folder / 'verify-tree.py', args.root / mode / 'tree']
        if args.audit:
            command.append('--audit')
        env = dict(os.environ, WH_WORLD_LIFT=mode, WH_WORLD_MODELS='1', WH_WORLD_STATS='1', WH_PRISM_POOL='1')
        subprocess.run(command, env=env, check=True)
        for case in sorted((args.root / mode / 'tree').iterdir()):
            if case.is_dir():
                report(case)
                if mode == 'swap':
                    verify_switches(case)
    subprocess.run([sys.executable, folder / 'compare-replays.py', '--tree', args.root / '1', args.root / 'swap'], check=True)


if __name__ == '__main__':
    main()

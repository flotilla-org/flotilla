"""Compare CPU lift and Prism compute in one signed build. See overview-stack.md."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys


def uploads(folder):
    log = (folder / 'output.log').read_text()
    # Worker events can be interleaved with host messages. Only use complete
    # records, including the initial unposed submission and final reset.
    events = re.findall(r'^World (?:resident=(\d+) palette_bytes=(\d+)|motion=(\d+)|dynamic_bytes=(\d+))$', log, re.M)
    frames = []
    model = pose = 0
    motion = None
    for source, palette, step, count in events:
        if source:
            model, pose = int(source), int(palette)
        if step:
            if motion is not None:
                raise ValueError(f'Missing upload in {folder}')
            motion = int(step)
        if count:
            if motion is None:
                raise ValueError(f'Missing pose in {folder}')
            frames.append((motion, model, pose, int(count)))
            model = pose = 0
            motion = None
    if not frames or motion is not None or frames[0][:3] != (0, 0, 0) or not frames[0][3]:
        raise ValueError(f'Initial draw must precede optional compute in {folder}')
    return frames


def steps(folder):
    previous = 0
    result = []
    for step, model, pose, dynamic in uploads(folder):
        if step == previous:
            continue
        if step != previous + 1:
            raise ValueError(f'Missing motion step in {folder}')
        previous = step
        result.append((model, pose, dynamic))
    if folder.name != 'adjust' and not result:
        raise ValueError(f'No motion observed in {folder}')
    return result


def check(reference, candidate):
    cpu = steps(reference)
    gpu = steps(candidate)
    if len(cpu) != len(gpu):
        raise ValueError(f'Different worker step counts in {reference.name}: {len(cpu)} / {len(gpu)}')
    last = count = total = palette = 0
    for (base, size, dynamic), (model, pose, sent) in zip(cpu, gpu):
        if base or size or not dynamic:
            raise ValueError(f'Unexpected CPU upload in {reference}')
        if not model or not pose or sent:
            raise ValueError(f'Unexpected compute upload in {candidate}')
        if model != last:
            last = model
            # A model change includes immutable source buffers. Only compare
            # continuing steps, excluding that step from both arms.
            continue
        count += 1
        total += dynamic
        palette += pose
    if reference.name != 'adjust' and (not count or palette >= total):
        raise ValueError(f'No reduction in continuing motion in {reference.name}')
    print(reference.name, count, 'continuing steps', total, 'dynamic bytes vs', palette, 'palette bytes')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    folder = Path(__file__).parent
    roots = [args.root / f'pair-{mode}' for mode in ('1', 'gpu')]
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    for mode, root in zip(('1', 'gpu'), roots):
        env = dict(os.environ, WH_WORLD_LIFT=mode, WH_WORLD_MODELS='1', WH_WORLD_STATS='1', WH_PRISM_POOL='1')
        command = [sys.executable, folder / 'verify-tree.py', root / 'tree']
        if args.audit:
            command.append('--audit')
        subprocess.run(command, env=env, check=True)
    for case in sorted((roots[0] / 'tree').iterdir()):
        if case.is_dir():
            check(case, roots[1] / 'tree' / case.name)
    subprocess.run([sys.executable, folder / 'compare-replays.py', '--tree', *roots], check=True)


if __name__ == '__main__':
    main()

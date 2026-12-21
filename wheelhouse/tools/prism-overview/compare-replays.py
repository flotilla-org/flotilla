"""Compare two complete verify-tree/world/fourth runs at identical framing."""
import argparse
import csv
import math
from pathlib import Path
import re


def atlas_trace(log):
    # Asynchronous worker result codes can differ with scheduling. The host's
    # choices of detail, revision and motion must agree on every input frame.
    return re.findall(r'^Prism frame=(\d+) version=(\d+) result=\d+ (live=\d+ card=\d+ chip=\d+ closed=\d+ flying=\d+)$', log, re.M)


def read(root):
    cases = {}
    for suite, count in [('tree', 6), ('world', 5), ('fourth', 13)]:
        runs = sorted((root / suite).glob('*/frames.csv'))
        if len(runs) != count:
            raise ValueError(f'{suite} has {len(runs)} runs, expected {count}')
        for csv_file in runs:
            folder = csv_file.parent
            with csv_file.open() as stream:
                frames = list(csv.DictReader(stream))
            log = (folder / 'output.log').read_text()
            if 'panicked' in log or 'applied=0' in log:
                raise ValueError(f'Invalid replay in {folder}')
            events = re.findall(r'^(?:World (?:hit|branch=|label)|Presentation op=).*$', log, re.M)
            cases[folder.relative_to(root)] = (frames, events, atlas_trace(log))
    return cases


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--atlas', action='store_true', help='require per-frame atlas detail parity with Prism tracing enabled')
    args = parser.parse_args()
    before, after = read(args.before), read(args.after)
    if before.keys() != after.keys():
        raise ValueError('Replay cases differ')
    changed = []
    for suite in ('tree', 'world', 'fourth'):
        samples = [[], []]
        matches = total = atlas_frames = 0
        for name in before:
            if name.parts[0] != suite:
                continue
            old, new = before[name], after[name]
            if old[1] != new[1]:
                raise ValueError(f'Different actions in {name}: {old[1]} / {new[1]}')
            if args.atlas:
                if old[2] != new[2]:
                    index = next((i for i, pair in enumerate(zip(old[2], new[2])) if pair[0] != pair[1]),
                                 min(len(old[2]), len(new[2])))
                    raise ValueError(f'Different atlas detail in {name} at {index}: {old[2][index:index+1]} / {new[2][index:index+1]}')
                atlas_frames += len(old[2])
            def framing(rows):
                return [(r['frame'], r['phase'], r['width'], r['height']) for r in rows]
            if not old[0] or framing(old[0]) != framing(new[0]):
                raise ValueError(f'Different framing in {name}')
            for times, (frames, _, _) in zip(samples, (old, new)):
                times.extend(int(r['frame_us']) for r in frames if int(r['phase']) > 0)
            for phase in range(8):
                image = name / f'phase-{phase}.ppm'
                a, b = [(root / image).read_bytes() for root in (args.before, args.after)]
                width, height = ([(1540,980)]*5 + [(900,600)] + [(1200,800)]*2)[phase]
                header = f'P6\n{width} {height}\n255\n'.encode()
                if any(not data.startswith(header) or len(data) != width * height * 3 + len(header) for data in (a,b)):
                    raise ValueError(f'Unexpected capture format in {image}')
                total += 1
                if a == b:
                    matches += 1
                else:
                    changed.append(str(image))
        if args.atlas:
            if not atlas_frames:
                raise ValueError(f'Missing atlas traces for {suite}')
            print(suite, atlas_frames, 'matching atlas submissions')
        print(suite, f'{matches}/{total} byte identical', 'frame_us p95 after phase 0',
              *(sorted(s)[math.ceil(len(s)*.95)-1] for s in samples))
    if changed:
        raise SystemExit('Inspect differing images\n' + '\n'.join(changed))


if __name__ == '__main__':
    main()

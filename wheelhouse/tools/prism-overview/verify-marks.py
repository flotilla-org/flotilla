"""Drive the signed overview from summary groups to projected labels and workspaces."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

WORLDS = ('3D Scatter', 'Islands')
EVENTS = ('120 k 1 0 0;130 k 0 1 0;150 k 1 0 0;192 k 0 0 0;'
          '380 k 1 0 0;390 k 0 1 0;400 k 0 0 0;432 k 1 0 0;442 k 0 0 0')


def audit(run, idle, invoke, hold):
    log = (run / 'output.log').read_text()
    world = run.name in WORLDS
    if 'panicked' in log or 'Invalid Wheelhouse' in log or 'applied=0' in log:
        raise ValueError(f'Bad native replay in {run}')
    # Summary-only frames can precede creation of the Prism renderer and its trace.
    marks = [tuple(map(int, m)) for m in re.findall(
        r'^Overview mark dx=(-?\d+) dy=(-?\d+) accept=(\d+) group=(\d+) cluster=(\d+) item=(\d+)$', log, re.M)]
    accepts = [i for i, row in enumerate(marks) if row[2]]
    # The AccessKit run replaces exactly the first Return in the second
    # opening with a stale call and then the visible occurrence.
    focus = dict(re.findall(r'^Mark frame=(\d+) visible=\d+ focus=(.*)$',log,re.M))
    if any(not focus.get(str(frame)) for frame in range(390,400)):
        raise ValueError(f'Lost focus before activation in {run}')
    if any(focus.get(str(frame)) != focus['390'] for frame in range(391,400)):
        raise ValueError(f'Focus moved after stale request in {run}')
    if hold:
        delay = re.findall(r'^Prism holding resize rev=(\d+)$(.*?)^Prism released resize rev=\1 elapsed_us=(\d+)$',
                           log, re.M | re.S)
        if len(delay) != 1 or int(delay[0][2]) < 300000:
            raise ValueError(f'Missing worker hold in {run}')
        pending = delay[0][1]
        ticks = re.findall(r'^Placement frame=(\d+) ', pending, re.M)
        if '452' not in ticks or 'Mark frame=' in pending or 'Overview key opened' in pending:
            raise ValueError(f'Stale target or no input during hold in {run}')
        print(run.name, 'window steps during worker hold', len(ticks))
    if world:
        # Phase 5 narrows the window, phase 6 grows it. The visible subset
        # may change. Each new selection must be inside the entered branch.
        if len(accepts) < 2:
            raise ValueError(f'Missing branch or workspace in {run}')
        leaf = marks[accepts.pop()]
        parent, child, _ = marks[accepts[-1]][3:]
        if not invoke:
            # No further arrows. An incompatible snapshot has no marks.
            # Every frame with marks must show the original occurrence.
            held = '.'.join(map(str, leaf[3:]))
            if focus.get('449') != held or any(
                    key != held for frame, key in focus.items() if 448 <= int(frame) < 600):
                raise ValueError(f'Changed or lost focus across resize in {run}')
        for frame in ('511', '599'):
            key = focus.get(frame, '')
            if not key.startswith(f'{parent}.{child}.') or key.endswith('.0'):
                raise ValueError(f'No member of the focused branch at {frame} in {run}')
        if (focus['599'] != '.'.join(map(str, leaf[3:])) or
                re.findall(r'^Overview key opened=1 item=(\d+)$', log, re.M) != [str(leaf[5])]):
            raise ValueError(f'Wrong native workspace after resize in {run}')
        print(run.name, 'opened workspace after both resizes', leaf[5])
    if invoke:
        if len(accepts) != int(world):
            raise ValueError(f'Unexpected keyboard activation in {run}')
        group, branch, item = map(int, focus['390'].split('.'))
        if branch or item:
            raise ValueError(f'Expected group focus in {run}')
        if world:
            if not child or parent != group or 'focus=1.000' not in log:
                raise ValueError(f'Accessible descent failed in {run}')
        elif 'Overview key opened=1' not in log:
            raise ValueError(f'Failed to open a workspace after accessible descent in {run}')
        print(run.name, 'expired request ignored, accessible descent', group)
        return
    if len(accepts) != 1 + world or any(not i or marks[i][3:] != marks[i-1][3:] for i in accepts):
        raise ValueError(f'Incorrect or stale activation in {run}: {marks}')
    _, _, _, group, branch, item = marks[accepts[0]]
    if branch or item:
        raise ValueError(f'Expected a group in {run}')
    if world:
        _, _, _, parent, child, _ = marks[accepts[1]]
        if parent != group or not child or 'focus=1.000' not in log:
            raise ValueError(f'Missing descent in {run}')
    elif 'Overview key opened=1' not in log:
        raise ValueError(f'Failed to open the chosen workspace in {run}')

    if hold:
        return

    def pixels(folder):
        data = (folder / 'phase-1.ppm').read_bytes()
        header = b'P6\n1540 980\n255\n'
        if not data.startswith(header) or len(data) != len(header) + 1540*980*3:
            raise ValueError(f'Unexpected frame in {folder}')
        return data[len(header):]

    delta = {divmod(i // 3, 1540) for i, (a, b) in enumerate(zip(pixels(run), pixels(idle))) if a != b}
    if world:
        # World focus also shows the same numeric readout as pointer hover.
        if not any(y >= 932 for y, _ in delta):
            raise ValueError(f'Missing group details in {run}')
        delta = {(y, x) for y, x in delta if y < 932}
    if not delta:
        raise ValueError(f'Missing keyboard ring in {run}')
    ys, xs = zip(*delta)
    l, t, r, b = min(xs), min(ys), max(xs), max(ys)
    if min(r-l, b-t) < 6 or any(min(x-l, r-x, y-t, b-y) > 2 for y, x in delta):
        raise ValueError(f'Pixels outside ring in {run}')
    print(run.name, 'outline', l, t, r, b, 'entered', group)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--reference', type=Path)
    parser.add_argument('--audit', action='store_true')
    trial = parser.add_mutually_exclusive_group()
    trial.add_argument('--invoke', action='store_true')
    trial.add_argument('--hold', action='store_true', help='stall the pooled worker during a branch resize')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    for name in ('Index', 'Bubbles', 'Cost vs revenue', *WORLDS):
        if args.hold and name not in WORLDS:
            continue
        run, idle = args.root / name, (args.reference or args.root / 'idle') / name
        if not args.audit:
            for folder, events in [(idle, ''), (run, EVENTS)]:
                if folder == idle and (args.reference or args.invoke or args.hold):
                    continue
                if name in WORLDS and events:
                    events += ';510 k 1 0 0;575 k 1 0 0' if args.invoke else ';448 k 1 0 0'
                    if args.hold:
                        events += ';452 k 0 0 0'
                    events += ';600 k 0 0 0'
                env = dict(os.environ, WH_BENCH_PLACEMENT='1', WH_SPATIAL_INPUT=events)
                env.pop('WH_BENCH_MARK', None)
                env.pop('WH_PRISM_HOLD_RESIZE', None)
                if args.hold:
                    env.update(WH_PRISM_POOL='1', WH_PRISM_HOLD_RESIZE='1')
                if args.invoke:
                    env.update(WH_BENCH_MARK='1', WH_SPATIAL_INPUT=events.replace('400 k 0 0 0;', ''))
                subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), folder,
                                '--check-reference', '--world', name],
                               env=env, check=True)
        audit(run, idle, args.invoke, args.hold)


if __name__ == '__main__':
    main()

"""Join the single-camera trial's publisher, texture and Metal receipts by version."""
from collections import Counter
import json
import math
from pathlib import Path
import statistics
import sys


def audit(folder):
    report = json.loads((folder / 'result.json').read_text())
    tab = folder / 'tab'
    frames = {}
    for line in (tab / 'sender.log').read_text().splitlines():
        if line.startswith('frame '):
            _, version, generation, _, _, crc, stamp = line.split()
            frames[int(version)] = (int(generation), crc, int(stamp))
    if list(frames) != list(range(1, report['published'] + 1)):
        raise ValueError('Missing or out-of-order source frames')

    textures, submissions, callbacks, draws = {}, set(), set(), set()
    presented, uncertainty = [], []
    unstamped = 0
    for line in (tab / 'receiver.log').read_text().splitlines():
        if not line.startswith('return-'):
            continue
        event, value, *data = line.split()
        v = int(value)
        if event == 'return-rgba':
            crc, admitted = data
            if crc != frames[v][1] or int(admitted) < frames[v][2] or v in textures:
                raise ValueError(f'Invalid texture {v}')
            textures[v] = int(admitted)
        elif event == 'return-draw':
            draws.add(v)
        elif event == 'return-submit':
            key = v, int(data[0])
            if key in submissions or v not in textures:
                raise ValueError(f'Invalid submission {key}')
            submissions.add(key)
        elif event == 'return-shown':
            start, stop, ca, shown = data
            a, b = int(start), int(stop)
            key = v, a
            if key not in submissions or key in callbacks or b < a or a < textures[v]*1000:
                raise ValueError(f'Invalid drawable receipt {key}')
            callbacks.add(key)
            if float(shown) == 0:
                unstamped += 1
                continue
            delta = (float(shown) - float(ca)) * 1e6
            if not math.isfinite(delta) or delta < 0:
                raise ValueError(f'Invalid presentation clock {line}')
            uncertainty.append((b-a)/2000)
            presented.append((float(shown), v, (a+b)/2000 + delta, a/1000))

    # Completion blocks can run out of order. Repeated presents of a retained
    # image count once, at its earliest positive drawable timestamp.
    first, encoded = {}, {}
    last = 0
    for _, v, stamp, submitted in sorted(presented):
        if v < last or v not in draws:
            raise ValueError(f'Undrawn or stale camera version {v}, previous {last}')
        first.setdefault(v, stamp)
        encoded.setdefault(v, submitted)
        last = v
    succession = []
    switches, clears, states = {}, {}, []
    for v, stamp in first.items():
        group, crc, _ = frames[v]
        if not succession or succession[-1] != group:
            if succession:
                prev = succession[-1]
                if group == 0:
                    end = report['ended_us'][str(prev)]
                    clears[str(prev)] = round(stamp - end)
                elif prev:
                    switches[f'{prev}-{group}'] = round(stamp - previous)
            succession.append(group)
        if group == 7 and (not states or states[-1] != crc):
            states.append(crc)
        previous = stamp
    if succession != [1, 3, 4, 5, 0, 6, 0, 7, 0]:
        raise ValueError(f'Incomplete presentation sequence {succession}')
    expected = iter(states)
    if not all(crc in expected for crc in report['terminal_states'].values()):
        raise ValueError(f'Missing terminal changes {states}')
    command = report['terminal_command_us']
    updated = report['terminal_states']['updated']
    updates = [v for v in first if frames[v][:2] == (7, updated)]
    if not updates or frames[updates[0]][2] < command:
        raise ValueError('No causally valid command response')
    response = round(first[updates[0]] - command)
    delay = [t - frames[v][2] for v, t in first.items()]
    if min(delay + list(clears.values()) + [response]) < 0:
        raise ValueError('Clocks do not align')
    worst = max(first, key=lambda v: first[v] - frames[v][2])
    breakdown = dict(version=worst, generation=frames[worst][0],
                     publish_to_texture_us=textures[worst] - frames[worst][2],
                     texture_to_drawable_request_us=round(encoded[worst] - textures[worst]),
                     drawable_request_to_shown_us=round(first[worst] - encoded[worst]))
    result = dict(slowest=breakdown, terminal_command_to_shown_us=response, published=len(frames), admitted=len(draws), shown=len(first),
                  unshown_versions=sorted(frames.keys() - first.keys()),
                  submissions=len(submissions), zero_stamps=unstamped,
                  pending_callbacks=len(submissions - callbacks),
                  max_clock_pair_half_width_us=max(uncertainty),
                  submit_to_shown_us=dict(median=round(statistics.median(delay)),
                                          p95=round(sorted(delay)[math.ceil(.95*len(delay))-1]),
                                          maximum=round(max(delay))),
                  switch_gap_us=switches, loss_or_revoke_to_shown_clear_us=clears)
    (folder / 'presentation.json').write_text(json.dumps(result, indent=2)+'\n')
    print(folder.name, result)


if __name__ == '__main__':
    for order in ('camera-first', 'host-first'):
        audit(Path(sys.argv[1]) / order)

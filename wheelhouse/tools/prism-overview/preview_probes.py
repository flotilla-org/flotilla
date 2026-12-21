"""Cross-check live preview requests against native pointer picks, offline."""
from collections import Counter
import re

PROBE = re.compile(r'^Probe frame=(\d+) panel=(\d+) tile=(\d+) request=(\d) '
                   r'front=(\d+) covered=(\d+) outside=(\d+) miss=(\d+)$', re.M)


def samples(path, demand):
    log = (path / 'output.log').read_text()
    seen, requested = Counter(), Counter()
    rows = {}
    for row in PROBE.findall(log):
        frame, panel, tile, request, front, covered, outside, miss = map(int, row)
        key = frame, panel, tile
        if key in rows or frame not in demand or request > 1 or front+covered+outside+miss != 25:
            raise ValueError(f'Malformed probe in {path} at {key}')
        if front and not request:
            raise ValueError(f'Picker reached a culled preview in {path} at {key}')
        if miss:
            raise ValueError(f'Picker did not recover the projected tile in {path} at {key}')
        seen[frame] += 1
        requested[frame] += request
        rows[key] = front, covered, outside, request
    if not rows or any((seen[i], requested[i]) != counts[:2] for i, counts in demand.items()):
        raise ValueError(f'Incomplete probe trace in {path}')
    return rows


def compare_probes(before, after, old, new, *, overlap=False):
    reference = samples(before, old)
    actual = samples(after, new)
    if reference.keys() != actual.keys() or any(reference[k][:3] != v[:3] for k, v in actual.items()):
        raise ValueError(f'Changed projected hits in {after}')
    partial = sum(bool(front and outside) for front, _, outside, _ in actual.values())
    overlapped = sum(bool(front and covered) for front, covered, _, _ in actual.values())
    occluded = sum(covered == 25 and not request for _, covered, _, request in actual.values())
    if overlap:
        # The near panel is submitted last in phase one and first in phase four.
        partial_frames = set()
        hidden_frames = set()
        for (frame, panel, _), (front, covered, _, request) in actual.items():
            if 90 <= frame < 180 and panel == 0 and front and covered and request:
                partial_frames.add(frame)
            if 390 <= frame < 450 and panel == 1:
                if covered != 25 or request:
                    raise ValueError(f'Rear preview visible or requested in {after} at {frame}')
                hidden_frames.add(frame)
        if partial_frames != set(range(90, 180)) or hidden_frames != set(range(390, 450)):
            raise ValueError(f'Missing partial or complete occlusion in {after}')
    if not partial:
        raise ValueError(f'No partial visibility in {after}')
    print(after.name, len(actual), 'tile frames, clipped but reachable', partial,
          'partly covered', overlapped, 'all probes covered and culled', occluded)

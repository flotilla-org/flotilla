"""Join synthetic terminal buckets to the surface revisions sampled by the native atlas."""
from bisect import bisect_right
from collections import Counter, defaultdict
import re

BUCKET = re.compile(r'^Bucket shell=(\d+) slot=(\d+) generation=(\d+)$', re.M)
SAMPLE = re.compile(r'^Sample frame=(\d+) source=(\d+) slot=(\d+) shell=(\d+) ready=(\d) wrapper=(\d)$', re.M)


def samples(log):
    builds = defaultdict(list)
    for row in BUCKET.findall(log):
        shell, slot, generation = map(int, row)
        builds[slot].append((shell, generation))
    for slot, history in builds.items():
        if history != sorted(history):
            raise ValueError(f'Unordered bucket history for slot {slot}')
    for row in SAMPLE.findall(log):
        frame, source, slot, shell, ready, wrapper = map(int, row)
        history = builds[slot]
        index = bisect_right(history, (shell, float('inf'))) - 1
        generation = history[index][1] if ready and wrapper and index >= 0 else None
        yield frame, source, slot, generation


def check_final(log, frame, count):
    # Full delivery means the atlas sampled the same revisions as the caches
    # containing the final marker, before any exit notifications could wake it.
    markers = {int(slot): int(gen) for f, slot, gen in
               re.findall(r'^Final frame=(\d+) slot=(\d+) generation=(\d+)$', log, re.M) if int(f) == frame}
    sampled = {slot: generation for f, _, slot, generation in samples(log) if f == frame}
    if set(markers) != set(range(count)) or sampled != markers:
        raise ValueError(f'Frame {frame} final revisions {markers} vs sampled {sampled}')


def ages(path, drain, panels):
    log = (path / 'output.log').read_text()
    # The atlas can contain tiles clipped by the host. Join by the actual
    # placement identity before attributing a sample to a visible terminal.
    visible = Counter((int(f), int(slot)) for f, slot in re.findall(r'^Visible frame=(\d+) slot=(\d+)$', log, re.M)
                      if int(f) in panels)
    if not visible or max(visible.values()) != 1:
        raise ValueError(f'Expected one placement per visible agent in {path}')
    observations = {}
    for frame, source, slot, generation in samples(log):
        expected = min(frame, 630)
        if drain:
            expected = min(expected, frame // 90 * 90 + 74)
        if source != expected or (frame, slot) in observations:
            raise ValueError(f'Unexpected sample in {path} at {frame=} {slot=}')
        if generation is None:
            observations[frame, slot] = None
            continue
        # The standard synthetic stream cycles static, cursor, row and scrolling terminals.
        period = (0, 30, 6, 2)[slot % 4]
        latest = 1 + (source // period if period else 0)
        if not 1 <= generation <= latest:
            raise ValueError(f'Impossible generation {generation}/{latest} at {frame=} {slot=}')
        observations[frame, slot] = (latest - generation) * period
    if visible.keys() - observations.keys():
        raise ValueError(f'Missing atlas samples at {path}')
    return {key: observations[key] for key in visible}, Counter(f for f, _ in visible)


def compare_age(before, after, panels, placements, drain):
    visible = {int(f): int(v) for f, v in re.findall(r'Placement frame=(\d+) visible=(\d+)', '\n'.join(placements))}
    checkpoints = [f for f in panels if f % 90 == 89 and visible[f]]
    if not checkpoints:
        raise ValueError('No projected checkpoint')
    runs = []
    for path in (before, after):
        observations, counts = ages(path, drain, panels)
        if any(counts[f] != visible[f] for f in panels) or counts.keys() - panels.keys():
            raise ValueError(f'Incomplete projected sample trace at {path}')
        if not any(value is not None and value > 0 for value in observations.values()):
            raise ValueError(f'No observable moving generations at {path}')
        for frame in sorted(checkpoints):
            lag = {slot: value for (f, slot), value in observations.items() if f == frame and value != 0}
            print(path.parent.name, path.name, frame, 'behind or unknown', lag)
            if drain and lag:
                raise ValueError(f'Unsettled preview at {path} frame {frame}')
        runs.append(observations)
    reference, filtered = runs
    if reference.keys() != filtered.keys():
        raise ValueError('Visible workspace identity changed')
    counts = Counter()
    for key, old in reference.items():
        new = filtered[key]
        if old is None or new is None:
            counts['unknown'] += 1
        else:
            counts['same' if new == old else 'newer' if new < old else 'older'] += 1
    print(after.name, 'filtered vs full', dict(counts))

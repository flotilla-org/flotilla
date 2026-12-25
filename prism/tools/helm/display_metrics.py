"""Associate scripted pointer moves with the first visible control value."""


def latency(path, streams):
    events = [line.split(",")[1:] for line in path.read_text().splitlines()
              if line.startswith("drag,")]
    expected = [i + phase * 120 for phase in range(2) for i in range(24, 104, 4)]
    if [int(e[0]) for e in events] != expected:
        raise ValueError("expected 20 drag events from each camera")
    # A tie only credits the last serial for that timestamp. Follow an
    # override for at most four draws, never into another value.
    shown = [{row[5]: row[0] for row in stream if 0 < row[5] < 2**64 - 1}
             for stream in streams]
    results = [[], []]
    for frame, owner, when, value in events:
        i, view = int(frame), int(owner)
        if view != i // 120 or abs(float(value) - (.25 if i % 8 == 0 else .75)) > 1e-5:
            raise ValueError("wrong drag owner or value")
        for channel, stamps in enumerate(shown):
            stamp = min((t for t, j in stamps.items() if i <= j < i + 4), default=None)
            if stamp is not None:
                if stamp < int(when):
                    raise ValueError("presentation precedes input")
                results[int(channel != view)].append((stamp-int(when))/1e6)
    return results


def summary(name, values, count):
    values.sort()
    print(name, "received", len(values), "of", count, "p50 p95 max ms",
          *[round(values[int((len(values)-1)*q)], 2) for q in (.5, .95, 1)])


def visible_intervals(streams):
    """Integrate two held display states over their common positive timestamp span."""
    # A release can repeat its simulation tick or change just the control state.
    # Identify the prepared snapshot by (tick, preparation number). Keep the
    # latest serial on tied times, matching the native displayed-pose selection.
    lanes = []
    for stream in streams:
        shown = {r[5]: (r[0], r[1], r[3]) for r in stream if 0 < r[5] < 2**64-1}
        if not shown or list(shown) != sorted(shown):
            raise ValueError("need ordered presentations from both windows")
        lanes.append(shown)
    left, right = lanes
    stop = min(max(left), max(right))
    current = [None, None]
    times = sorted(set(left) | set(right))
    total = differing = motion = longest = run = 0
    for t, end in zip(times, times[1:]):
        if t >= stop:
            break
        for i, lane in enumerate(lanes):
            current[i] = lane.get(t, current[i])
        if any(item is None or item[0] < 10 for item in current):
            continue
        a, b = current
        dt = end - t
        total += dt
        motion += dt * (a[1] != b[1])
        if a[1:] != b[1:]:
            differing += dt
            run += dt
            longest = max(longest, run)
        else:
            run = 0
    if not total:
        raise ValueError("no overlapping warm display intervals")
    return total, differing, motion, longest

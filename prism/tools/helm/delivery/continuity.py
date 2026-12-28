"""Count fresh pictures and window refreshes separately."""
from pathlib import Path
from itertools import pairwise
import sys


def summarize(path, stops=()):
    lines = path.read_text().splitlines()
    frames = [dict(t.split("=") for t in line.split()[1:])
              for line in lines if line.startswith("delivery ")]
    stamps = [tuple(map(int, line.split(",")[1:])) for line in lines if line.startswith("present,")]
    assert len(frames) == len(stamps) > 0
    assert all(s[0] == n for n, s in enumerate(stamps, 1))
    assert f"Helm delivery submitted {len(frames)} frames completed=true focused=false" in lines
    visible = sorted((s[4], int(frame["received"]) if frame["active"] == "true" else None)
                     for frame, s in zip(frames, stamps) if 0 < s[4] < 2**64 - 1)
    assert visible
    fresh = []
    for time, seq in visible:
        if seq is not None and (not fresh or fresh[-1][1] != seq):
            fresh.append((time, seq))
    assert len(fresh) >= 2
    assert all(a[1] < b[1] for a, b in pairwise(fresh)), "out-of-order display"
    intervals = [(b[0]-a[0])/1e6 for a,b in pairwise(fresh)]
    print(path.name, "displayed", len(visible), "fresh", len(fresh), "clear",
          sum(n is None for _, n in visible), "largest fresh gap ms", round(max(intervals), 2))
    if path.name == "stall.log":
        assert 25 not in {seq for _, seq in fresh}
        assert fresh[-1][1] > 25
        assert any(n is None for t,n in visible if fresh[0][0] < t < fresh[-1][0])
    if path.name == "loss.log":
        assert fresh[-1][1] <= 24 and visible[-1][1] is None
    if stops:
        assert frames[-1]["active"] == "true"
        assert all(f["closed"] == f["expired"] == "false" for f in frames)
        assert all(n is not None for t, n in visible if t >= fresh[0][0])
    if path.name == "replacement-window.log":
        stops = (24,)
    for index, stop in enumerate(stops):
        before = max(t for t, n in fresh if n <= stop)
        after = min(t for t, n in fresh if n > stop)
        # Require an actual displayed picture from each intermediate owner.
        if index + 1 < len(stops):
            assert any(stop < n <= stops[index + 1] for _, n in fresh)
        assert all(n is not None for t,n in visible if before <= t <= after)
        print("handover gap ms", round((after-before)/1e6, 2))


if __name__ == "__main__":
    for name in sys.argv[1:]:
        summarize(Path(name))

"""Summarise Metal receipts over a fixed wall-clock interval after startup."""
from pathlib import Path
import math
import argparse

NO_STAMP = 2**64 - 1


def p(times, pct):
    return round(sorted(times)[math.ceil(pct * len(times)) - 1] / 1e6, 3)


def report(path, start=2, end=6):
    lines = path.read_text().splitlines()
    rows = [tuple(map(int, s.split(",")[1:])) for s in lines if s.startswith("present,")]
    assert rows and any(f"submitted {len(rows)} frames completed=true" in s for s in lines), path
    assert all(n == i + 1 and 0 < request <= acquired for i, (n, request, acquired, *_) in enumerate(rows)), path
    stamps = [r[4] for r in rows if 0 < r[4] < NO_STAMP]
    assert stamps, path
    first = min(stamps)
    assert max(stamps) - first >= end * 1e9, path
    warm = [r for r in rows if start * 1e9 <= r[1] - first < end * 1e9]
    assert len({r[-2:] for r in warm}) == 1
    valid = [r for r in warm if 0 < r[4] < NO_STAMP]
    assert len(valid) > 1
    shown = sorted(t for t in stamps if start * 1e9 <= t - first < end * 1e9)
    assert len(shown) > 1
    intervals = [b-a for a, b in zip(shown, shown[1:])]
    print(path.name, warm[0][-2:], "startup_ms", round((first-rows[0][1])/1e6, 2),
          "requests", len(warm), "shown", len(shown),
          "pending", sum(r[4]==0 for r in warm), "unstamped", sum(r[4]==NO_STAMP for r in warm),
          "p50/p95/p99/max ms", [p(intervals, q) for q in (.5,.95,.99,1)],
          ">15ms", sum(t>15e6 for t in intervals),
          "acquire p95 ms", p([r[2]-r[1] for r in warm], .95),
          "request-to-shown p50 ms", p([r[4]-r[1] for r in valid], .5))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--start", type=float, default=2.)
    parser.add_argument("--end", type=float, default=6.)
    parser.add_argument("logs", type=Path, nargs="+")
    args = parser.parse_args()
    for path in args.logs:
        report(path, args.start, args.end)

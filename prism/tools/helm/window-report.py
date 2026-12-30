"""Inspect Helm --cadence CSVs without dropping startup or unstamped frames."""
import csv
from pathlib import Path
import sys


def report(path):
    with path.open() as stream:
        rows = list(csv.reader(stream))
    window, = [row for row in rows if row[0] == "window"]
    start, notice, end, primary, peer = map(int, window[1:])
    print(path.name, "window release ms", (end - start) / 1e6,
          "notification offset ms", (notice - start) / 1e6 if notice else "not observed")
    for view, failures in enumerate((primary, peer)):
        seen = {}
        repeated, pending, unstamped = [], [], []
        for row in rows:
            if row[0] != "draw" or int(row[2]) != view:
                continue
            tick, stamp = int(row[1]), int(row[-1])
            if not stamp:
                pending.append(tick)
            elif stamp == 2**64 - 1:
                unstamped.append(tick)
            elif stamp in seen:
                repeated.append((seen[stamp], tick))
            else:
                seen[stamp] = tick
        print(" view", view, "nil drawables", failures, "pending", pending,
              "unstamped", unstamped, "equal display times", repeated)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: python3 window-report.py PATH.csv ...")
    for name in sys.argv[1:]:
        report(Path(name))

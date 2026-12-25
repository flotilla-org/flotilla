"""Rotate independent Fathom school experiments at the same shot and time."""
import argparse
import csv
from pathlib import Path
import re
import statistics
import subprocess
import sys

ARMS = {
    "stock": ["size=1280x720"],
    "cadence": ["size=1280x720", "school=30"],
    "count": ["size=1280x720", "fish=60000"],
    "resolution": ["size=640x360"],
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bench", type=Path)
    args = parser.parse_args()
    output = csv.writer(sys.stdout)
    output.writerow(["run", "arm", "draw_ms", "draw_p95_ms", "advance_mean_ms"])
    summaries = {arm: [] for arm in ARMS}
    order = list(ARMS)
    for i in range(5):
        for arm in order:
            result = subprocess.run(
                [args.bench, "at=21", *ARMS[arm]], text=True, capture_output=True
            )
            if result.returncode:
                sys.exit(result.stderr or f"bench failed with {result.returncode}")
            draw, = [row for row in csv.reader(result.stdout.splitlines())
                     if row and row[0] == "inside the ball"]
            advance, = re.findall(r"advance \+ fence ([\d.]+) ms/redraw", result.stderr)
            sample = tuple(map(float, (draw[1], draw[2], advance)))
            output.writerow([i + 1, arm, *sample])
            sys.stdout.flush()
            summaries[arm].append(sample)
        order = order[1:] + order[:1]
    for arm, rows in summaries.items():
        print(arm, *[f"{statistics.median(col)} [{min(col)}, {max(col)}]"
                     for col in zip(*rows)], file=sys.stderr)


if __name__ == "__main__":
    main()

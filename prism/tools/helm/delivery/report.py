"""Compare identical demand prefixes, with no assumption of display stamps."""
from pathlib import Path
from statistics import median
import csv
import sys
import math

def trial(path):
    with path.open() as f:
        rows = [tuple(map(int, row)) for row in csv.reader(f)]
    for index, (seq, frame, interval, encode) in enumerate(rows):
        assert seq == index + 1 and (index or not interval), path
    return rows

def p99(values):
    return sorted(values)[math.ceil(.99 * len(values)) - 1]

def report(directory):
    arms = {p.name: trial(p) for p in sorted(directory.glob("*.csv"))}
    assert len(arms) == 4
    n = min(map(len, arms.values()))
    assert n > 160
    assert len({tuple(row[1] for row in arm[:n]) for arm in arms.values()}) == 1
    print("arm submitted compared interval_p99_us gt_15ms encode_median_us encode_p99_us")
    for name, arm in arms.items():
        _, _, intervals, costs = zip(*arm[60:n])
        print(name, len(arm), n-60, p99(intervals), sum(t>15000 for t in intervals), median(costs), p99(costs))

if __name__ == "__main__":
    report(Path(sys.argv[1]))

"""Counterbalance camera order and observer resize. Use the macOS display build."""
import argparse
from collections import Counter
import os
from pathlib import Path
from statistics import median
import subprocess

from display_metrics import latency, summary as report_latency


def launch(binary, path, first, resize, swap, balance, publication=False):
    env = {k: v for k, v in os.environ.items() if not k.startswith("HELM_")}
    env.update(HELM_TRACE="1", HELM_PAIR="1", HELM_INPUT="1")
    if publication:
        env["HELM_PUBLISH"] = "1"
    if balance:
        env["HELM_BALANCE"] = "1"
    if swap:
        env["HELM_SWAP"] = "1"
    if first:
        env["HELM_OBSERVER_FIRST"] = "1"
    if resize:
        env["HELM_RESIZE"] = "1"
    with path.open("x") as out:
        subprocess.run([binary.resolve(), "--cadence"], stdout=out, check=True,
                       timeout=25, env=env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--binary", type=Path)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--balance", action="store_true", help="prioritize the view with more outstanding callbacks")
    group.add_argument("--swap", action="store_true", help="reverse issue order at scene step 80")
    parser.add_argument("--published", action="store_true", help="use worker geometry")
    args = parser.parse_args()
    if args.binary:
        args.output.mkdir()
    total = Counter()
    delays = [[], []]
    counts = Counter()
    for i, case in enumerate("0123321023100132"):
        first, resize = divmod(int(case), 2)
        path = args.output / f"{i:02}-first{first}-resize{resize}.csv"
        if args.binary:
            launch(args.binary, path, first, resize, args.swap, args.balance, args.published)
        total.update(audit(path, first, resize, args.swap, args.balance, counts, delays))
    print(counts)
    for name, times in zip(("owner", "peer"), delays):
        report_latency(name, times, 640)
    print("split, slow acquisition, excess callbacks (positive means original second)", total)


def audit(path, first, resize, swap, balance, counts, delays):
    rows = [{}, {}]
    stamps = [{}, {}]
    streams = [[], []]
    for line in path.read_text().splitlines():
        kind, *values = line.split(",")
        if kind == "acquire":
            i, v, n, start, end, ack, w, h = map(int, values)
            rows[v][i] = n, start, end, ack, w, h
        elif kind in ("stamp", "observer"):
            i, tick, n, preps, _, stamp = map(int, values)
            v = int(kind == "observer")
            stamps[v][i] = n, stamp, tick, preps
            streams[v].append(tuple(map(int, values)))
    if any(sorted(r) != list(range(360)) for r in rows + stamps):
        raise ValueError(f"incomplete acquisition sweep {path}")
    for channel, times in enumerate(latency(path, streams)):
        delays[channel].extend(times)
    for stream in streams:
        shown = {r[5]: r[0] for r in stream if 0 < r[5] < 2**64 - 1}
        gaps = [(y-x)/1e6 for x, y in zip(shown, list(shown)[1:]) if shown[x] >= 10]
        counts["gaps over 15 ms"] += sum(g > 15 for g in gaps)
        counts["worst ms"] = max(counts["worst ms"], max(gaps))
    waits = [[], []]
    blocks = Counter()
    summary = Counter()
    flips = 0
    reversed_order = False
    phases = [Counter() for _ in range(4)]
    for i in range(360):
        for v in (0, 1):
            n, start, end, ack, w, h = rows[v][i]
            small = resize and v and 112 <= i < 232
            if (w, h) != ((640, 360) if small else (1280, 720)):
                raise ValueError(f"wrong dimensions {path} {v} {i} {w} {h}")
            if n != stamps[v][i][0] or not start <= end <= ack:
                raise ValueError(f"receipt mismatch {path} {v} {i}")
        if stamps[0][i][2:] != stamps[1][i][2:]:
            raise ValueError("different snapshots")
        x, y = (rows[v][i] for v in (first, 1-first))
        reverse = y[2] <= x[1]
        if reverse != reversed_order:
            flips += 1
            reversed_order = reverse
        if (not balance and reverse != (swap and i >= 80)) or (not reverse and y[1]<x[2]):
            raise ValueError("unexpected acquisition order")
        if i % 120 < 10 or 112 <= i < 120 or 232 <= i < 240:
            continue
        sx, sy = (stamps[v][i][1] for v in (first, 1-first))
        if not 0 < sx < 2**64-1 or not 0 < sy < 2**64-1:
            summary["missing"] += 1
            continue
        delta = (sy-sx)/1e6
        split = 1 if delta > 5 else -1 if delta < -5 else 0
        phases[int(i>=80)+int(i>=120)+int(i>=240)][split] += 1
        summary[split] += 1
        counts["paired"] += 1
        if split:
            counts["split"] += 1
            if i >= 90:
                counts["split after 90"] += 1
        # Count unresolved callbacks at one common instant for both layers.
        # This includes previously presented frames with delayed callbacks.
        pending = [sum(rows[v][j][3] > min(x[1],y[1]) for j in range(i))
                   for v in (first, 1-first)]
        for slot, r in enumerate((x,y)):
            waits[slot].append((r[2]-r[1])/1e6)
        slow = int(waits[1][-1] > 5) - int(waits[0][-1] > 5)
        blocks[split, slow, pending[1]-pending[0]] += 1
    counts["missing"] += summary["missing"]
    counts["order changes"] += flips
    print(path.name, "second late / first late / same / missing", *(summary[k] for k in (1,-1,0,"missing")),
          "wait ms", *(round(median(w), 2) for w in waits),
          "swaps", flips, "second minus first late by phase", *(p[1]-p[-1] for p in phases), flush=True)
    return blocks


if __name__ == "__main__":
    main()

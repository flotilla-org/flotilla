"""Measure a visible Helm window on a 100 Hz display. Retain raw receipts."""
import argparse
import os
from pathlib import Path
import subprocess

from display_metrics import latency, summary


def audit(path, stream="stamp"):
    rows = [tuple(map(int, line.split(",")[1:])) for line in path.read_text().splitlines()
            if line.startswith(stream + ",")]
    if [r[0] for r in rows] != list(range(360)):
        raise ValueError(f"{path} needs 360 submissions from the macOS display build")
    if any(b[2] <= a[2] or b[4] <= a[4] for a, b in zip(rows, rows[1:])):
        raise ValueError("unordered submissions")
    missing = sum(r[5] == 0 for r in rows)
    unstamped = sum(r[5] == 2**64 - 1 for r in rows)
    shown = [r for r in rows if 0 < r[5] < 2**64 - 1]
    # Metal can give several startup drawables the same timestamp.
    # Match the latest-serial picking rule and count the ambiguity.
    unique = {r[5]: r for r in shown}
    ties = len(shown) - len(unique)
    shown = list(unique.values())
    gaps, repeats, skips = [], 0, 0
    for a, b in zip(shown, shown[1:]):
        if b[5] <= a[5]:
            raise ValueError("unordered Metal timestamps")
        if a[0] // 120 == b[0] // 120 and a[0] % 120 >= 10:
            gaps.append((b[5] - a[5]) / 1e6)
            repeats += b[1] == a[1]
            skips += b[1] > a[1] + 1
    if not gaps:
        raise ValueError("no warm presentation pairs")
    gaps.sort()
    quantiles = [round(gaps[int((len(gaps)-1)*q)], 3) for q in (.5, .95, .99, 1)]
    print(path.name, stream, rows[-1][3], missing, unstamped, ties, len(gaps), *quantiles,
          sum(g > 15 for g in gaps), repeats, skips, flush=True)


    return rows


def compare(a, b):
    if any((x[0], x[1], x[3]) != (y[0], y[1], y[3]) for x, y in zip(a, b)):
        raise ValueError("unpaired simulation snapshot")
    skew = [(y[5]-x[5])/1e6 for x, y in zip(a, b)
            if x[0] % 120 >= 10 and 0 < x[5] < 2**64-1 and 0 < y[5] < 2**64-1]
    print("paired", len(skew), "split over 5ms", sum(abs(v)>5 for v in skew),
          "max absolute ms", round(max(map(abs, skew)), 3), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--binary", type=Path, help="run trials in a fresh directory")
    parser.add_argument("--pair", action="store_true", help="two views, vary presentation batching")
    parser.add_argument("--input", action="store_true", help="measure 40 scripted fader changes per pair")
    parser.add_argument("--publication", action="store_true", help="vary panel publication with batching off")
    args = parser.parse_args()
    if args.publication and not args.pair:
        parser.error("--publication requires --pair")
    if args.input and not args.pair:
        parser.error("--input requires --pair")
    totals = {"0": [[], []], "1": [[], []]}
    if args.binary:
        if "HELM_FRAMES" in os.environ:
            parser.error("unset HELM_FRAMES before measuring latency")
        args.directory.mkdir()
    print("run stream preps missing unstamped ties warm p50 p95 p99 max over15 repeats skips")
    policy = "batch" if args.pair else "reuse"
    if args.publication:
        policy = "published"
    for i, mode in enumerate("01101001" if args.pair else "0110"):
        path = args.directory / f"{i}-{policy}{mode}.csv"
        if args.binary:
            with path.open("x") as out:
                env = dict(os.environ, HELM_REUSE=mode, HELM_BATCH=mode,
                           HELM_INPUT=str(int(args.input)), HELM_PAIR=str(int(args.pair)))
                if args.publication:
                    env.update(HELM_BATCH="0", HELM_REUSE="1")
                    env.pop("HELM_PUBLISH", None)
                    if mode == "1":
                        env["HELM_PUBLISH"] = "1"
                subprocess.run([args.binary.resolve(), "--cadence"], stdout=out,
                               env=env, timeout=20, check=True)
        primary = audit(path)
        if args.pair:
            observer = audit(path, "observer")
            compare(primary, observer)
            if args.input:
                for channel, times in enumerate(latency(path, [primary, observer])):
                    totals[mode][channel].extend(times)
                    summary(("owner", "peer")[channel], times, 40)
    if args.input:
        for mode, channels in totals.items():
            for name, times in zip(("owner", "peer"), channels):
                summary(f"{policy}{mode} {name}", times, 160)

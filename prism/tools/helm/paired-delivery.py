"""Matched static and responsive camera order with the same published panel."""
import argparse
from collections import Counter
from pathlib import Path
from runpy import run_path

from display_metrics import summary, visible_intervals

trace = run_path(str(Path(__file__).with_name("trace-windows.py")))


def report(root, binary):
    if binary:
        root.mkdir()
    counts = [Counter(), Counter()]
    blocks = [Counter(), Counter()]
    delays = [[[], []], [[], []]]
    for i, case in enumerate("01233210"):
        first, resize = divmod(int(case), 2)
        for policy in ((0, 1) if i % 2 == 0 else (1, 0)):
            path = root / f"{i}-{policy}.csv"
            if binary:
                trace["launch"](binary, path, first, resize, False, policy, True)
            count = counts[policy]
            blocks[policy].update(trace["audit"](path, first, resize, False, policy,
                                                 count, delays[policy]))
            streams = [[tuple(map(int, row.split(",")[1:]))
                        for row in path.read_text().splitlines() if row.startswith(prefix)]
                       for prefix in ("stamp,", "observer,")]
            total, different, motion, longest = visible_intervals(streams)
            print("time apart %", round(100*different/total, 2), "longest ms", round(longest/1e6, 2))
            count.update(total=total, different=different, motion=motion)
            count["longest"] = max(count["longest"], longest)
    for i, c in enumerate(counts):
        print("responsive" if i else "fixed", c)
        print("visible disagreement %", round(100*c["different"]/c["total"], 2),
              "different tick %", round(100*c["motion"]/c["total"], 2))
        for name, values in zip(("owner", "peer"), delays[i]):
            summary(name, values, 320)
        print("split, slow acquisition, excess callbacks", blocks[i])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--binary", type=Path)
    args = parser.parse_args()
    report(args.output, args.binary)

"""Compare both windows under both presentation policies at fixed simulation ticks."""
import argparse
import os
from pathlib import Path
import subprocess


def render(binary, root, batch, order):
    env = {k: v for k, v in os.environ.items() if not k.startswith("HELM_")}
    if order and batch:
        env.update(HELM_OBSERVER_FIRST="1", HELM_SWAP="1", HELM_TRACE="1")
    output = root / f"batch{batch}"
    with (root / f"batch{batch}.csv").open("x") as log:
        subprocess.run([binary, "--cadence"], stdout=log, check=True, timeout=30,
                       env=dict(env, HELM_PAIR="1", HELM_BATCH=str(int(batch and not order)),
                                HELM_INPUT="1", HELM_FRAMES=str(output)))
    events = [row for row in Path(log.name).read_text().splitlines() if row.startswith("drag,")]
    if len(events) != 40:
        raise RuntimeError("requires the Metal display build with 40 drag receipts")
    if order and batch:
        acquisition = {}
        for line in Path(log.name).read_text().splitlines():
            if line.startswith("acquire,"):
                _, i, v, _, start, *_ = line.split(",")
                acquisition[int(i), int(v)] = int(start)
        for step in range(360):
            if (acquisition[step, 1] < acquisition[step, 0]) != (step < 80):
                raise ValueError(f"wrong order at {step}")
    return output


def verify(direct, batched, reference):
    for phase in range(3):
        for step in (0, 24, 28, 100):
            for view in (0, 1):
                name = f"{120*phase + step}-{view}.rgba"
                pixels = (direct / name).read_bytes()
                if len(pixels) != 1280 * 720 * 4 or pixels != (batched / name).read_bytes():
                    raise ValueError(f"mismatched drawable {name}")
                if step == 0 and phase != 1:
                    shot = "live" if phase == 0 else "removed"
                    if pixels != (reference / f"{shot}-{1-view}.rgba").read_bytes():
                        raise ValueError(f"{name} differs from {shot}")
    print("24 matched drawables and four original reference matches")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("reference", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--order", action="store_true",
                        help="compare direct presentation against reversing camera issue order")
    args = parser.parse_args()
    args.output.mkdir()
    verify(*(render(args.binary.resolve(), args.output, b, args.order) for b in (0, 1)), args.reference)

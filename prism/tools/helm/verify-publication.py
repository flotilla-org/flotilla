"""Drive stock and published Helm through identical scripts. Report all pixel changes."""
import argparse
import os
from pathlib import Path
import subprocess
import sys


def compare(a, b, rename=None):
    rows = []
    for image in sorted(b.glob("*.rgba")):
        name = image.name if rename is None else rename(image.name)
        if not name:
            continue
        old = (a / name).read_bytes()
        new = image.read_bytes()
        assert len(old) == len(new) == 1280 * 720 * 4
        if old == new:
            rows.append((0, 0))
            continue
        changes = [(i // 4, abs(x - y)) for i, (x, y) in enumerate(zip(old, new)) if x != y]
        pixels = len({i for i, _ in changes})
        peak = max(d for _, d in changes)
        print(f"{image.name} vs {name}  {pixels} pixels  peak {peak}")
        rows.append((pixels, peak))
    assert rows
    print(f"{b.name}  {rows.count((0, 0))}/{len(rows)} exact  worst {max(p for p, _ in rows)} pixels  peak {max(d for _, d in rows)}")
    return rows


def audit(root):
    def equivalent(name):
        if name == "bench-end-0.rgba":
            return None  # no previous bench at 138
        return name.replace("ship-next-", "primary-").replace("ship-end-", "end-")

    assert len(compare(root / "ref0", root / "ref1")) == 15
    assert len(compare(root / "take0", root / "take1", equivalent)) == 16
    for pair in (0, 1):
        a, b = [root / f"w{mode}-{pair}" for mode in (0, 1)]
        assert a.with_suffix(".log").read_bytes() == b.with_suffix(".log").read_bytes()
        rows = compare(a, b)
        assert len(rows) == 26
        assert (a / "0.rgba").read_bytes() == (b / "0.rgba").read_bytes()


def capture(binary, root):
    here = Path(__file__).resolve().parent
    root.mkdir()
    env = os.environ.copy()
    for key in list(env):
        if key.startswith("HELM_"):
            del env[key]
    for mode in (0, 1):
        if mode:
            env["HELM_PUBLISH"] = "1"
        ref = root / f"ref{mode}"
        subprocess.run([binary, ref], env=env, check=True)
        subprocess.run([binary, root / f"take{mode}"], check=True,
                       env=dict(env, HELM_TAKE=str(here / "take.txt")))
        for pair in (0, 1):
            folder = root / f"w{mode}-{pair}"
            with folder.with_suffix(".log").open("w") as log:
                subprocess.run([sys.executable, here / "verify-window.py", binary, ref, folder],
                               stdout=log, env=dict(env, HELM_PAIR=str(pair)), check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--binary", type=Path, help="run new captures before comparing")
    args = parser.parse_args()
    if args.binary:
        capture(args.binary.resolve(), args.output.resolve())
    audit(args.output.resolve())

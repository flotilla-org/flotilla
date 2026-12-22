"""Inspect a nested convoy in the signed Expedition replay at 1540 × 980."""
import argparse
import os
from pathlib import Path
import subprocess
import sys

parser = argparse.ArgumentParser()
parser.add_argument("root", type=Path)
parser.add_argument("--audit", action="store_true")
parser.add_argument("--before", type=Path)
args = parser.parse_args()
here = Path(__file__).parent
if not args.audit:
    subprocess.run(["codesign", "--verify", "build/wheelhouse"], check=True)

pick = [(110, 1056, 349), (144, 1150, 58), (151, 1052, 636)]
grid = (161, 1320, 414)
strip = (161, 1320, 450)
inherit = (169, 1320, 336)
header = b"P6\n1540 980\n255\n"


def image(path):
    data = (path / "phase-1.ppm").read_bytes()
    assert data.startswith(header) and len(data) == len(header) + 1540*980*3
    return data[len(header):]


def caption(data):
    return b"".join(data[(1540*y+1262)*3:(1540*y+1514)*3] for y in range(285, 309))


def replay(name, changes, expected):
    path = args.root / name
    if not args.audit:
        events = ";".join(f"{t} p {x} {y} 0;{t+2} r {x} {y} 0" for t, x, y in pick + changes)
        subprocess.run([sys.executable, here / "demo.py", path, "--add", here / "expedition.json",
                        "--check-reference"], env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
    log = (path / "output.log").read_text()
    assert "Picked group=5925895069793956191 active=1" in log
    assert [line for line in log.splitlines() if line.startswith("Presentation op=")] == [
        f"Presentation op={op} row={row} applied=1" for op, row in expected]
    data = image(path)
    if args.before and name in ("default", "local"):
        old = image(args.before / name)
        assert caption(old) != caption(data)
        # Same scene and button positions. Only the source label may change.
        assert all(285 <= i//3//1540 < 309 and 1262 <= i//3%1540 < 1514
                   for i, (a, b) in enumerate(zip(old, data)) if a != b)
    return caption(data)


default = replay("default", [], [])
local = replay("local", [grid], [(18, 2)])
same = replay("same", [strip], [(18, 4)])
reset = replay("reset", [grid, inherit], [(18, 2), (13, 0)])
assert len({default, local, same}) == 3
assert reset == default
print("Verified inherited Strip, local Grid, pinned Strip and reset on one convoy")

"""Confirm live markers change while the signed Islands scene keeps its terrain."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
subprocess.run(
    [sys.executable, Path(__file__).with_name("demo.py"), root, "--world", "Islands",
     "--live", "--from-ms", "39000", "--check-reference"],
    env=dict(os.environ, WH_SPATIAL_INPUT="", WH_WORLD_STATS="1"), check=True,
)
log = (root / "output.log").read_text()
assert "World mode=2 placements=111" in log and "panicked" not in log
counts = [tuple(map(int, row)) for row in re.findall(
    r"World builds=(\d+) terrain=(\d+) beacons=(\d+)", log)]
print(counts)
assert counts and counts[0] == (1, 1, 0)
assert any(builds == 1 and markers > 0 for builds, _, markers in counts)
assert all(terrain == 1 for _, terrain, _ in counts)
# A cold worker can finish after a capture. Counters alone would miss a
# blank canvas. Check the actual island surface, away from overlay controls.
for phase in (1, 4):
    image = (root / f"phase-{phase}.ppm").read_bytes()
    header = b"P6\n1540 980\n255\n"
    assert image.startswith(header)
    rgb = image[len(header):]
    offsets = ((1540 * y + x) * 3 for y in range(200, 850, 8) for x in range(400, 1440, 8))
    blue = sum(rgb[i + 2] > rgb[i] + 20 for i in offsets)
    assert blue > 100, f"Missing island surface during phase {phase}"

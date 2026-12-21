"""Compare two live Grid benchmark directories made with WHEELHOUSE_PRISM_TRACE=1."""
import csv
import json
import math
import re
import sys
from pathlib import Path


def read(folder):
    report = json.loads((folder / "summary.json").read_text())
    with (folder / "frames.csv").open() as stream:
        frames = list(csv.DictReader(stream))
    # Same boundary as the live benchmark. Event wait is time spent asleep.
    times = sorted((int(f["frame_us"]) - int(f["event_wait_us"])) / 1000 for f in frames[1:])
    waits = [int(x) / 1000 for x in re.findall(r"Prism Metal tiles=\d+ wait_us=(\d+)", (folder / "output.log").read_text())]
    if report["failures"] or report["screenshots"] or not times:
        raise SystemExit(f"{folder}: need a passing run without screenshots: {report['failures']}")
    print(folder.name, "active ms p50 / p95 / max",
          *(round(times[math.ceil(p * len(times)) - 1], 3) for p in (0.50, 0.95, 1.0)),
          "first frame ms", report["first_paint_ms"], "texture waits ms", waits)
    return report, waits


def main(off, on):
    a, first = read(off)
    b, second = read(on)
    if first or not second:
        raise SystemExit("Expected an unmarked control and at least one Prism texture in the second run")
    for field in ("binary_sha256", "source_sha256", "count", "render_budget", "images"):
        if a[field] != b[field]:
            raise SystemExit(f"mismatched {field}")
    if set(a["phases"]) != set(b["phases"]) or len(a["phases"]) != 6:
        raise SystemExit("Use --transitions for both runs")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))

"""Exercise rejected spatial camera textures in the signed Wheelhouse benchmark."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser()
parser.add_argument("root", type=Path)
parser.add_argument("--audit", action="store_true")
args = parser.parse_args()
events = "380 p 702 240 0;385 m 822 255 0;389 m 930 305 0;395 r 930 305 0;401 s 860 395 -26"


def run(pool, fault):
    path = args.root / f"{pool}-{fault}"
    if not args.audit:
        subprocess.run(
            [sys.executable, Path(__file__).with_name("demo.py"), path,
             "--check-reference", "--world", "3D Scatter"],
            env=dict(os.environ, WH_SPATIAL_INPUT=events, WH_PRISM_POOL=str(pool),
                     WH_TEST_PRISM_RETAIN=fault), check=True, timeout=60)
    log = (path / "output.log").read_text()
    assert "panicked" not in log and "applied=0" not in log, path
    rejects = re.findall(r"Reject adoption frame=\d+ shown=(\d+)", log)
    assert len(rejects) == {"once": 1, "always": 2}.get(fault, 0), path
    if rejects:
        assert log.count("Prism adoption rejected, retrying") == 1, path
        assert re.search(r"World .*result=0 frame=399 .*shown=[1-9]", log), path
        if fault == "always":
            assert int(rejects[1]) > int(rejects[0]), path
    if fault == "always":
        assert log.count("Prism lost") == 1 and "World mode=" not in log.split("Prism lost")[1], path
    else:
        assert "Prism lost" not in log, path
    if fault in ("clean", "once"):
        end = re.search(r"World .*zoom=1\.127 .*frame=449 request=(\d+) shown=(\d+)", log)
        assert end and int(end[1]) == int(end[2]) > int(rejects[0] if rejects else 0), path
    data = (path / "phase-4.ppm").read_bytes()
    assert data.startswith(b"P6\n1540 980\n255\n"), path
    pixels = data.split(b"\n255\n", 1)[1]
    return b"".join(pixels[(y*1540+405)*3:(y*1540+1530)*3] for y in range(125, 905))


# --without-prism skips presentation loading and opens the workspace grid.
# Compare the native grouped fallback between independent lease modes.
reference = None
for pool in (0, 1):
    clean = run(pool, "clean")
    recovered = run(pool, "once")
    fallback = run(pool, "always")
    assert fallback != clean and recovered == clean, pool
    if reference is None:
        reference = fallback
    assert fallback == reference, pool
    print(f"pool {pool}: camera recovered and grouped fallback checked")

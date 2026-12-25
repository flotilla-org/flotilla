"""Audit the signed worker-delay study. See README.md for the disposable build."""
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


def check(trial, interact=False):
    fault, limit = trial.split("-")
    path = args.root / ("interact" if interact else trial)
    if not args.audit:
        extra = ";435 p 870 58 0;437 r 870 58 0;441 p 960 275 0;443 r 960 275 0" if interact else ""
        subprocess.run(
            [sys.executable, Path(__file__).with_name("demo.py"), path,
             "--check-reference", "--world", "3D Scatter"],
            env=dict(os.environ, WH_SPATIAL_INPUT=events + extra, WH_FAULT_WORKER=fault,
                     WH_PRISM_POOL="1", WH_PRISM_SILENCE_MS=limit, WH_PRISM_PREPARE=str(int(interact))),
            check=True, timeout=130)
    log = (path / "output.log").read_text()
    assert "panicked" not in log and "applied=0" not in log, path
    if fault != "clean":
        assert log.count("Worker gate entered") == log.count("Worker gate released") == 1, path
        if fault == "compile":
            assert "Worker labels" in log.split("Worker gate released")[0], path
        else:
            assert re.search(r"World .*result=2 .*shown=[1-9]", log.split("Worker gate entered")[0]), path
    if fault != "clean" and int(limit):
        start = log.index("Worker gate entered")
        lost = log.index("Prism lost")
        release = log.index("Worker gate released")
        assert start < log.index("Prism silent") < lost < release < log.index("Worker exit"), path
        assert "World mode=" not in log[lost:] and log.count("Prism lost") == 1, path
        if interact:
            assert "Presentation op=14 row=4 applied=1" in log[lost:], path
    else:
        assert "Prism lost" not in log and "Prism silent" not in log, path
        assert re.search(r"World .*zoom=1\.127 .*frame=449 request=([1-9]\d*) shown=\1 ", log), path
    return (path / "phase-4.ppm").read_bytes()


startup = check("compile-120")
warm = check("finish-120")
control = check("clean-120")
assert startup == warm and warm != control
assert check("compile-0") == check("finish-0") == control
check("finish-220", interact=True)
print("Both stalls fell back, late workers exited, input applied, controls matched")

"""Drive the signed native app at the reference 1540 x 980 framing."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1])
driver = Path(__file__).with_name("demo.py")
cases = [
    ("totals", [(105,1080,56),(380,1260,56)], [3,4]),
    ("hosts", [(107,682,55),(383,870,55)], [1,2]),
    ("spend", [(380,1440,55)], [5]),
    ("dive", [(105,1060,55),(132,1203,579),(381,1060,55),(408,1450,222)], [3]),
    ("custom", [], []),
]
for name, clicks, expected in cases:
    events = ';'.join(f'{frame+d} {kind} {x} {y} 0' for frame,x,y in clicks for d,kind in [(0,'p'),(2,'r')])
    args = [sys.executable,driver,root/name,"--check-reference"]
    if name == 'custom':
        args.extend(['--add',driver.with_name('review.json')])
    subprocess.run(args,env=dict(os.environ,WH_SPATIAL_INPUT=events),check=True)
    log = (root/name/'output.log').read_text()
    rows = [int(x) for x in re.findall(r'Presentation op=14 row=(\d+) applied=1',log)]
    assert rows == expected, (name,rows)
    assert 'Invalid Wheelhouse' not in log and 'panicked at' not in log
    assert (root/name/'phase-1.ppm').read_bytes() != (root/name/'phase-0.ppm').read_bytes()
    print(name,'passed, inspect phase-1 and phase-4 captures for appearance',flush=True)

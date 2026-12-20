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

# Bracket the same source event in two host groups at the reference size.
activity = root / 'activity'
subprocess.run([sys.executable,driver,activity,'--live','--from-ms','39000','--check-reference'],
               env=dict(os.environ,WH_SPATIAL_INPUT='107 p 682 55 0;109 r 682 55 0'),check=True)


def alerts(phase, x, y):
    header, pixels = (activity / f'phase-{phase}.ppm').read_bytes().split(b'\n255\n', 1)
    assert header == b'P6\n1540 980'
    # Count amber outline pixels over an entire card. Allow antialiasing.
    count = 0
    for row in range(y, y+104):
        start = (row*1540+x)*3
        line = pixels[start:start+124*3]
        count += sum(r>200 and 115<g<200 and b<80 for r,g,b in zip(line[::3], line[1::3], line[2::3]))
    return count


for host,x,y in [('feta',836,151), ('lab-3',972,572)]:
    before,after = (alerts(phase,x,y) for phase in (1,4))
    assert before > 300 and after < 50, (host,before,after)
    print(host, 'sidebar-summary-835 alert cleared', before, after)
# convoy-resume-4775 at the right of lab-3 stays in attention.
assert min(alerts(phase,1220,572) for phase in (1,4)) > 300

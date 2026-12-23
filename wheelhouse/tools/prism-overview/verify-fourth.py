"""Drive the signed native app at the reference 1540 x 980 framing."""
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1])
driver = Path(__file__).with_name("demo.py")
# Exercise the real chooser. Each row represents a saved presentation.
def choose(frame, row):
    return [(frame,870,58), (frame+8,960,139+34*row)]


cases = [
    ("targets", [(105,1150,58),(135,435,259),(397,666,269)], []),
    ("branch", [(130,666,269),(151,1320,414),(387,1330,113)], []),
    ("defaults", [(130,666,269),(151,1320,414),(387,1360,337)], []),
    ("levels", [(105,1150,58),(120,1468,160)], []),
    ("lens", choose(104,4)+[(123,1030,58),(132,960,173),(390,1432,58)], [4]),
    ("totals", choose(105,3)+choose(380,4), [3,4]),
    ("hosts", choose(107,1)+choose(383,2), [1,2]),
    ("spend", choose(380,5), [5]),
    ("dive", choose(105,3)+[(142,1203,560)]+choose(381,3)+[(414,1450,180)], [3]),
    ("custom", [], []),
    ("adjust", [(381,1150,57)], []),
    ("resume", choose(105,2)+[(125,870,58),(133,890,349),(381,1060,57)], [2]),
]
for name, clicks, expected in cases:
    events = ';'.join(f'{frame+d} {kind} {x} {y} 0' for frame,x,y in clicks for d,kind in [(0,'p'),(2,'r')])
    if name == "lens":
        events += ";155 s 1040 620 -15"
    args = [sys.executable,driver,root/name,"--check-reference"]
    if name == 'custom':
        args.extend(['--add',driver.with_name('review.json')])
    subprocess.run(args,env=dict(os.environ,WH_SPATIAL_INPUT=events),check=True)
    log = (root/name/'output.log').read_text()
    rows = [int(x) for x in re.findall(r'Presentation op=14 row=(\d+) applied=1',log)]
    assert rows == expected, (name,rows)
    if name == 'custom':
        assert re.search(r'^Prism frame=90 .* live=50 card=0 chip=0 ', log, re.M), 'Agent review lost live leaf previews'
    if name == 'targets':
        picked = re.findall(r'Picked group=(\d+) active=1',log)
        assert len(set(picked)) == 2, picked
    if name in ('branch','defaults'):
        assert 'Presentation op=18 row=2 applied=1' in log
        assert ('Presentation op=13 row=0 applied=1' in log) == (name=='defaults')
    if name == 'levels':
        assert 'Presentation op=7 row=0 applied=1' in log
    if name == 'lens':
        assert 'Presentation op=17 row=0 applied=1' in log and 'Spatial mode=2' in log
        assert 'Presentation op=4 row=0 applied=1' in log
    if name == 'adjust':
        # The backdrop excludes the strip, sheet, sidebar and fit button.
        def region(phase, x0, x1):
            pixels = (root/name/f'phase-{phase}.ppm').read_bytes().split(b'\n255\n',1)[1]
            return b''.join(pixels[(y*1540+x0)*3:(y*1540+x1)*3] for y in range(105,905))
        assert region(1,395,1230) == region(4,395,1230)
        assert region(1,1260,1520) != region(4,1260,1520)
    if name == 'resume':
        assert 'Presentation op=15 row=0 applied=1' in log and 'Presentation op=16 row=0 applied=1' in log
    assert 'Invalid Wheelhouse' not in log and 'panicked at' not in log
    assert (root/name/'phase-1.ppm').read_bytes() != (root/name/'phase-0.ppm').read_bytes()
    print(name,'passed, inspect phase-1 and phase-4 captures for appearance',flush=True)

# Bracket the same source event in two host groups at the reference size.
activity = root / 'activity'
subprocess.run([sys.executable,driver,activity,'--live','--from-ms','39000','--check-reference'],
               env=dict(os.environ,WH_SPATIAL_INPUT='107 p 870 58 0;109 r 870 58 0;115 p 960 173 0;117 r 960 173 0'),check=True)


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


for host,x,y in [('feta',835,113), ('lab-3',972,554)]:
    before,after = (alerts(phase,x,y) for phase in (1,4))
    assert before > 300 and after < 50, (host,before,after)
    print(host, 'sidebar-summary-835 alert cleared', before, after)
# convoy-resume-4775 at the right of lab-3 stays in attention.
assert min(alerts(phase,1220,554) for phase in (1,4)) > 300

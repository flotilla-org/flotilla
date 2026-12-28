"""Use the same Helm binary for alternating paired controls, with no readback."""
import csv
import json
import os
from pathlib import Path
import runpy
from statistics import median
import sys

run=runpy.run_path(str(Path(__file__).with_name('verify-show.py')))['run']
binary=Path(sys.argv[1]).resolve()
root=Path(sys.argv[2]).resolve()
root.mkdir(exist_ok=False,parents=True)
rows=[]
for i,arms in enumerate(('abcd','dcba','badc','cdab')):
    for arm in arms:
        share=arm in 'bd'
        direct=arm in 'cd'
        os.environ.update(HELM_SHARE=str(int(share)), HELM_DIRECT_CLOSE=str(int(direct)))
        name=f'{i}-{arm}'
        r=run(root,binary,name,'process')
        data=list(csv.reader((root/(name+'.csv')).read_text().splitlines()))
        close,= (row for row in data if row[0]=='close')
        parts,= (row for row in data if row[0]=='release')
        durations=list(map(int,parts[1:]))
        assert sum(durations)==int(close[2])
        for phase,ns in zip(('window','surface','poses','layer'),durations,strict=True):
            r[phase]=ns/1e6
        proposals=[row for row in data if row[0]=='proposal']
        r.update(name=name, shared=share, direct=direct,retire=int(close[1])/1e6,
                 drop=int(close[2])/1e6, first=int(proposals[0][3])/1e3,
                 second=int(proposals[1][3])/1e3)
        rows.append(r)
        (root/'results.json').write_text(json.dumps(rows,indent=2))
for arm in 'abcd':
    group=[r for r in rows if r['name'].endswith(arm)]
    print(arm,{k:round(median(r[k] for r in group),2) for k in
          ('drop','window','surface','poses','layer','first','second','shown','p99','gaps25','latency','footprint','metal','recovery')})
bad=[r['name'] for r in rows if r['reversed_at'] or r['duplicates']]
if bad:
    raise RuntimeError(f'Non-increasing display timestamps in {bad}')

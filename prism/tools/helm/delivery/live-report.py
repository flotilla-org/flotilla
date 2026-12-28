"""Join input adoption to a displayed picture, excluding proof readbacks."""
from pathlib import Path
import json
import sys


def report(root):
    lines = (root/'viewer.log').read_text().splitlines()
    receipts = [tuple(map(int, s.split(',')[1:])) for s in lines if s.startswith('present,')]
    rows = [dict(pair.split('=') for pair in line.split()[1:])
            for line in lines if line.startswith('delivery ')]
    turns = []
    changes = []
    times = []
    for line in (root/'trace.log').read_text().splitlines():
        assert not line.startswith('sample '), 'synchronous evidence is not a timing run'
        if line.startswith('turn '):
            _, tick, seconds, gen, seq = line.split()
            turns.append((int(tick), int(gen), int(seq)))
            times.append(float(seconds))
        if line.startswith('observation '):
            packet = json.loads(line.split(' ',1)[1])['stamp']
            changes.append((len(turns), (packet['generation'],packet['sequence']) if packet else (0,0)))
    assert len(receipts) == len(turns) and (not rows or len(rows) == len(turns))
    assert all(r[0] == i + 1 for i,r in enumerate(receipts))
    shown = sorted((row[4], t) for row,t in zip(receipts,times) if 0 < row[4] < 2**64-1)
    active = [t for at,t in shown if .5e9 <= at-shown[0][0] < 5.5e9 and t >= 0]
    assert active == sorted(active)
    print(root.name, 'active', len(active), 'distinct camera times', len(set(active)))
    if rows:
        shown_rows = sorted((receipt[4],i) for i,receipt in enumerate(receipts)
                            if 0 < receipt[4] < 2**64-1)
        first = next(i for i,(_,j) in enumerate(shown_rows) if rows[j]['active']=='true')
        after = [rows[j] for _,j in shown_rows[first:]]
        assert all(row.get('local')!='true' or row['active']=='true' for row in after)
        print(root.name, 'after first picture, local', sum(row.get('local')=='true' for row in after),
              'clear', sum(row['active']=='false' for row in after))
    # The request for the first draw to see an update predates sampling by
    # the drawable wait. This is not input-to-photon latency.
    latencies = []
    for i, (begin, wanted) in enumerate(changes[1:], 2):
        end = changes[i][0] if i < len(changes) else len(turns)
        stamp = min(receipts[j][4] for j in range(begin,end)
                    if turns[j][1:] == wanted and 0 < receipts[j][4] < 2**64-1
                    and (not rows or rows[j]['active']=='true'))
        latencies.append(round((stamp-receipts[begin][1])/1e6,2))
    assert len(latencies) == 6 and min(latencies) > 0
    print(root.name, 'first observing draw request to shown ms', latencies)


for path in sys.argv[1:]:
    report(Path(path))

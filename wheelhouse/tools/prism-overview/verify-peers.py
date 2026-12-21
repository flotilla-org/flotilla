"""Exercise shared profile saves from two native windows in one process."""
import json
import os
from pathlib import Path
import subprocess
import sys


def clicks(*steps):
    return ';'.join(f'{frame + delay} {kind} {x} {y} 0'
                    for frame, x, y in steps for delay, kind in [(0, 'p'), (2, 'r')])


def replay(run, left, right):
    subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), run,
                    '--check-reference', '--peer', right], check=True,
                   env=dict(os.environ, WH_SPATIAL_INPUT=left))
    if len(list(run.glob('peer-phase-*.ppm'))) != 8:
        raise ValueError('Missing second window captures')
    log = (run / 'output.log').read_text()
    if 'panicked' in log or log.count('Presentation op=5 row=0 applied=1') != 2:
        raise ValueError('Expected two successful updates')
    saved, = [line.split(': ', 1)[1] for line in (run / 'user').read_text().splitlines()
              if line.startswith('overview_documents: ')]
    book = json.loads(json.loads(saved))
    return book['selected'], book['presentations']


root = Path(sys.argv[1]).resolve()
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
# Both windows open before the first save. The second window saves last.
first = clicks((105, 1150, 58), (120, 1468, 160), (135, 1356, 58))
other = clicks((105, 870, 58), (113, 960, 173), (125, 1150, 58),
               (140, 1468, 160), (155, 1356, 58))
index, docs = replay(root / 'independent', first, other)
if index != 1 or len(docs) != 6 or [len(doc['levels']) for doc in docs[:2]] != [3, 2]:
    raise ValueError('Independent edits did not survive both saves')
conflict = clicks((105, 1150, 58), (120, 1468, 160), (135, 1468, 160), (150, 1356, 58))
index, docs = replay(root / 'conflict', first, conflict)
if index != 6 or len(docs) != 7 or [len(docs[i]['levels']) for i in (0, index)] != [3, 4]:
    raise ValueError('Conflicting edits did not preserve both versions')
print('Verified independent saves and a conflicting update in two native windows')

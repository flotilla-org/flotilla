"""Exercise shared profile saves from two native windows in one process."""
import json
import os
from pathlib import Path
import subprocess
import sys


def clicks(*steps):
    return ';'.join(f'{frame + delay} {kind} {x} {y} 0'
                    for frame, x, y in steps for delay, kind in [(0, 'p'), (2, 'r')])


def replay(run, left, right, saves=2):
    subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), run,
                    '--check-reference', '--peer', right], check=True,
                   env=dict(os.environ, WH_SPATIAL_INPUT=left))
    if len(list(run.glob('peer-phase-*.ppm'))) != 8:
        raise ValueError('Missing second window captures')
    log = (run / 'output.log').read_text()
    if 'panicked' in log or log.count('Presentation op=5 row=0 applied=1') != saves:
        raise ValueError('Unexpected number of successful updates')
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

# The idle peer never adjusts its own layout. Compare its late captures
# with a separate run in which the same document was loaded at startup.
index, docs = replay(root / 'idle', first, '', saves=1)
if index != 0 or len(docs[0]['levels']) != 3:
    raise ValueError('Expected a three-level profile')


def follows(case):
    return [s for s in (root / case / 'output.log').read_text().splitlines()
            if s.startswith('Presentation followed')]


if follows('idle') != ['Presentation followed revision=1 levels=3']:
    raise ValueError(f"Unexpected idle updates {follows('idle')}")
if 'Presentation followed revision=1 levels=3' in follows('conflict'):
    raise ValueError('A peer replaced a dirty draft')
reference = root / 'reference'
subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), reference,
                '--check-reference', '--peer', '', '--restore-user', root / 'idle' / 'user'],
               check=True, env=dict(os.environ, WH_SPATIAL_INPUT=''))
unchanged = root / 'unchanged'
subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), unchanged,
                '--check-reference', '--peer', ''], check=True, env=dict(os.environ, WH_SPATIAL_INPUT=''))


def frame(run, phase):
    return (run / f'peer-phase-{phase}.ppm').read_bytes()


if frame(root / 'idle', 0) != frame(unchanged, 0):
    raise ValueError('Idle window started differently from the unchanged control')
for phase in range(4, 8):
    actual = frame(root / 'idle', phase)
    if actual != frame(reference, phase) or actual == frame(unchanged, phase):
        raise ValueError(f'Expected only the saved profile to match peer phase {phase}')
print('Verified idle peer against saved and unchanged controls in four late frames')

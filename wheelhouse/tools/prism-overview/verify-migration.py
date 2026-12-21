"""Open an old shared-catalogue array in native Wheelhouse and migrate on Update."""
import json
import os
import re
from pathlib import Path
import subprocess
import sys

out, seed = (Path(arg).resolve() for arg in sys.argv[1:])
driver = Path(__file__).with_name('demo.py')
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)


def payload(path):
    entry, = [line.split(': ', 1)[1] for line in path.read_text().splitlines()
              if line.startswith('overview_documents: ')]
    return json.loads(entry)


def replay(name, previous, inputs=''):
    folder = out/name
    subprocess.run([sys.executable, driver, folder, '--restore-user', previous, '--check-reference'],
                   env=dict(os.environ, WH_SPATIAL_INPUT=inputs), check=True)
    log = (folder/'output.log').read_text()
    first = re.search(r'^Prism Metal tiles=\d+ wait_us=(\d+) frame=(\d+)', log, re.M)
    if not first or int(first[2]) > 179:
        raise ValueError(f'{name} has no Prism frame at the overview capture')
    print(name, 'first Metal frame', first[2])
    return folder/'user'


original = payload(seed)
index, docs = json.loads(original)
catalog = docs[0]['catalog']
for doc in docs:
    if doc.pop('catalog') != catalog or doc.pop('profiles'):
        raise ValueError('This fixture requires an old book with one common catalogue')
expected = dict(selected=index, presentations=docs, catalog=catalog)
opened = replay('open', seed)
if payload(opened) != original:
    raise ValueError('Loading rewrote the old profile store')
saved = replay('update', opened, '105 p 1150 58 0;107 r 1150 58 0;120 p 1356 58 0;122 r 1356 58 0')
if json.loads(payload(saved)) != expected:
    raise ValueError('Update changed presentation data or failed to migrate')
reopened = replay('reopen', saved)
if payload(reopened) != payload(saved):
    raise ValueError('New profile store changed on reopen')
for phase in range(8):
    frame = f'phase-{phase}.ppm'
    if (opened.parent/frame).read_bytes() != (reopened.parent/frame).read_bytes():
        raise ValueError(f'Changed placement or appearance in {frame}')
print('Identical presentations and eight full images before and after migration')
print('Encoded UTF-8 bytes', len(original.encode()), len(payload(saved).encode()))

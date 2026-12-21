"""Compare saved presentation recovery with and without an intervening plain launch."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('root', type=Path)
parser.add_argument('seed', type=Path)
parser.add_argument('--inspect', action='store_true', help='Only verify existing captures and logs')
options = parser.parse_args()
root, seed = options.root.resolve(), options.seed.resolve()
driver = Path(__file__).with_name('demo.py')
if not options.inspect:
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)


def document(user):
    entry, = [s.split(': ', 1)[1] for s in user.read_text().splitlines()
              if s.lstrip().startswith('overview_documents: ')]
    return json.loads(entry)


original = document(seed)
book = json.loads(original)
selected, docs = (book['selected'], book['presentations']) if isinstance(book, dict) else book
if selected != 6 or len(docs) != 7 or len(docs[selected]['levels']) != 4:
    raise ValueError('Use the saved seventh profile from verify-persistence.py')


def replay(name, enabled, source):
    folder = root/name
    if not options.inspect:
        args = [sys.executable, driver, folder, '--check-reference']
        if source:
            args.extend(['--restore-user', source])
        if not enabled:
            args.append('--without-prism')
        subprocess.run(args, env=dict(os.environ, WH_SPATIAL_INPUT=''), check=True)
    log = (folder/'output.log').read_text()
    if enabled != ('Prism frame=' in log):
        raise ValueError(f'{name} did not use the intended renderer')
    if source and document(folder/'user') != original:
        raise ValueError(f'{name} changed the stored document')
    if enabled:
        ready = re.search(r'^Prism Metal tiles=\d+ wait_us=(\d+) frame=(\d+)', log, re.M)
        if not ready:
            raise ValueError(f'{name} never received a Metal image')
        print(f'{name} first image at frame {ready[2]} after {ready[1]} us')
        # The first complete overview is captured at the end of phase 1.
        # Comparing two identical fallback frames would give false confidence.
        if int(ready[2]) > 179:
            raise ValueError(f'{name} renderer still pending at the first overview capture')
    if enabled and not re.search(r'^Prism frame=90 .*?live=1 card=74 chip=0 closed=30 ', log, re.M):
        raise ValueError(f'{name} lost the selected presentation')
    return [hashlib.sha256((folder/f'phase-{i}.ppm').read_bytes()).hexdigest() for i in range(8)]


plain = replay('plain', False, None)
before = replay('before', True, seed)
fallback = replay('fallback', False, root/'before/user')
after = replay('after', True, root/'fallback/user')
for expected, actual, name in [(plain, fallback, 'plain'), (before, after, 'restored')]:
    changed = [i for i, pair in enumerate(zip(expected, actual)) if pair[0] != pair[1]]
    if changed:
        raise ValueError(f'{name} changed frames {changed}')
if before == plain:
    raise ValueError('No visible difference between the two paths')
print('Matched eight plain and eight restored frames. Saved presentation unchanged.')

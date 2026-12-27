"""Exercise the native presentation toolbar across isolated signed launches."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
native = ['--without-prism'] if '--without-prism' in sys.argv else []
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
root.mkdir(parents=True, exist_ok=True)
fixture = json.loads(Path('crates/wheelhouse-core/examples/fourth.json').read_text())
future = {'layout': 'unsupported-layout'}
for target in ('groups', 'members'):
    fixture['catalog']['defs'][target]['user']['Future'] = future
(root / 'extended.json').write_text(json.dumps(fixture))
adjust = (1150, 58)
add = (1468, 160)
copy = (1268, 58)
update = (1356, 58)
revert = (1432, 58)


def replay(name, seed, clicks, operations):
    run = root / name
    args = [sys.executable, Path(__file__).with_name('demo.py'), run, '--check-reference']
    if seed:
        args.extend(['--restore-user', root / seed / 'user'])
    else:
        args.extend(['--book', root / 'extended.json'])
    events = ';'.join(f'{105 + i * 15 + delta} {kind} {x} {y} 0'
                      for i, (x, y) in enumerate(clicks)
                      for delta, kind in [(0, 'p'), (2, 'r')])
    subprocess.run(args + native, env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
    log = (run / 'output.log').read_text()
    ops = re.findall(r'^Presentation op=(\d+) row=0 applied=1$', log, re.M)
    if list(map(int, ops)) != operations or 'panicked' in log:
        raise ValueError(f'{name} unexpected actions {ops}')
    saved, = [line.split(': ', 1)[1] for line in (run / 'user').read_text().splitlines()
              if line.startswith('overview_documents: ')]
    book = json.loads(json.loads(saved))
    selected, docs = book['selected'], book['presentations']
    if any('catalog' in doc or 'profiles' in doc for doc in docs):
        raise ValueError('Redundant per-presentation catalogue')
    if selected != 6 or len(docs) != 7 or docs[selected]['name'] != 'Presentation 7':
        raise ValueError(f'{name} unexpected presentation selection {selected}')
    for target in ('groups', 'members'):
        if book['catalog']['defs'][target]['user'].get('Future') != future:
            raise ValueError(f'{name} dropped the unsupported {target} definition')
    return docs


first = replay('copy', None, [adjust, add, copy], [7, 6])
if len(first[0]['levels']) != 2 or len(first[6]['levels']) != 3:
    raise ValueError('Copy did not preserve the original grouping')
second = replay('update', 'copy', [adjust, add, update], [7, 5])
if first[:6] != second[:6] or second[6]['levels'][:-1] != first[6]['levels']:
    raise ValueError('Update did not extend just the selected presentation')
third = replay('revert', 'update', [adjust, add, revert, update], [7, 4, 5])
if third != second:
    raise ValueError('Saving after Revert changed a presentation')
print('Verified Save copy, reload, Update and Revert across three launches')

# A fresh user has neither an injected book nor a saved one. Open Presentations
# inside the overview region, then use the same chooser as a saved book.
fresh = root / 'fresh'
clicks = [(105, 445, 54), (148, 960, 207), (380, 870, 58), (388, 960, 173)]
events = ';'.join(f'{frame + delta} {kind} {x} {y} 0'
                  for frame, x, y in clicks for delta, kind in [(0, 'p'), (2, 'r')])
subprocess.run([sys.executable, Path(__file__).with_name('demo.py'), fresh, '--builtins'] + native,
               env=dict(os.environ, WH_SPATIAL_INPUT=events), check=True)
log = (fresh / 'output.log').read_text()
assert re.findall(r'Presentation op=14 row=(\d+) applied=1', log) == ['2', '1']
triage, roles = log.split('Presentation op=14 row=2 applied=1')[1].split('Presentation op=14 row=1 applied=1')
if native:
    assert 'Prism frame=' not in log
    assert 'Native overview cards=110 closed=0' in triage
    assert 'closed=14 flying=0' in roles
else:
    assert 'card=110 chip=0 closed=0' in triage
    assert 'closed=14 flying=0' in roles
assert 'overview_documents' not in (fresh / 'user').read_text()
print('Fresh chooser loaded the bundled profiles, switched Triage → Roles and left settings unsaved')

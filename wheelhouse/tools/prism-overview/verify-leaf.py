"""Check that only the leaf's item profile changes tile labels in native Wheelhouse."""
import json
import os
from pathlib import Path
import subprocess
import sys

driver = Path(__file__).with_name('demo.py')
fixture = json.loads(Path('crates/wheelhouse-core/examples/fourth.json').read_text())
doc = fixture['presentations'][0]
# All four documents have identical geometry. Even a label-only override
# on an intermediate layout must leave the final tile unchanged.
defs = fixture['catalog']['defs']
defs['members']['user']['Quiet'] = {'layout': 'strip', 'itemProfile': 'Unlabelled'}
for table in defs['item'].values():
    table['user']['Unlabelled'] = {'labels': False}


def replay(name, parent, leaf):
    doc['levels'][1]['profile'] = parent
    doc['members'] = leaf
    source = root / f'{name}.json'
    source.write_text(json.dumps(fixture))
    subprocess.run([sys.executable, driver, root / name, '--check-reference', '--book', source],
                   env=dict(os.environ, WH_SPATIAL_INPUT=''), check=True)


def verify(root):
    changed = []
    for phase in range(8):
        plain, parent, leaf, both = [(root / case / f'phase-{phase}.ppm').read_bytes()
                                     for case in ('plain', 'parent', 'leaf', 'both')]
        if plain != parent or leaf != both:
            raise ValueError(f'Parent changed the displayed items in phase {phase}')
        if plain != leaf:
            changed.append(phase)
    print('Phases with visible leaf changes', changed)
    if 1 not in changed or 0 in changed:
        raise ValueError('Expected a change in Overview and an unchanged open workspace')


if __name__ == '__main__':
    root = Path(sys.argv[1]).resolve()
    root.mkdir(parents=True, exist_ok=True)
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    replay('plain', 'Strip', 'Strip')
    replay('parent', 'Quiet', 'Strip')
    replay('leaf', 'Strip', 'Quiet')
    replay('both', 'Quiet', 'Quiet')
    verify(root)

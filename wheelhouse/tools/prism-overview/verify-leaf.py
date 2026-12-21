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


def replay(root, name, parent, leaf, instances=None):
    doc["instances"] = instances or {}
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
        if phase == 1:
            single = (root / 'single' / 'phase-1.ppm').read_bytes()
            header = b'P6\n1540 980\n255\n'
            if any(len(image) != len(header) + 1540*980*3 or not image.startswith(header)
                   for image in (plain, single, leaf)):
                raise ValueError('Unexpected image dimensions')
            changed_here = 0
            for offset, (base, local, all_leaves) in enumerate(zip(plain, single, leaf)):
                if base == local:
                    continue
                y, x = divmod((offset - len(header)) // 3, 1540)
                if local != all_leaves or not (1090 <= x < 1500 and 335 <= y < 400):
                    raise ValueError(f'Unexpected change outside convoy labels at {x}, {y}')
                changed_here += 1
            if not changed_here or single == leaf:
                raise ValueError('Expected a strict subset of all leaf changes')
            print('Changed RGB components for one convoy', changed_here)
    print('Phases with visible leaf changes', changed)
    if 1 not in changed or 0 in changed:
        raise ValueError('Expected a change in Overview and an unchanged open workspace')


if __name__ == '__main__':
    root = Path(sys.argv[1]).resolve()
    root.mkdir(parents=True, exist_ok=True)
    subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    replay(root, 'plain', 'Strip', 'Strip')
    replay(root, 'parent', 'Quiet', 'Strip')
    replay(root, 'leaf', 'Strip', 'Quiet')
    replay(root, 'both', 'Quiet', 'Quiet')
    # Same convoy occurrence as verify-tree.py, now a leaf in the flat profile.
    replay(root, 'single', 'Strip', 'Strip', {'5925895069793956191': 'Quiet'})
    verify(root)

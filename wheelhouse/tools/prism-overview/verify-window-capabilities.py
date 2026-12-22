"""Exercise mixed renderer availability in two windows sharing saved profiles."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

DRIVER = Path(__file__).with_name('demo.py')
EDIT = ';'.join(f'{t} p {x} {y} 0;{t+2} r {x} {y} 0'
                for t, x, y in [(105, 1150, 58), (120, 1468, 160), (135, 1356, 58)])
ROLES = ('primary', 'peer')


def stored(folder):
    value, = [line.split(': ', 1)[1] for line in (folder/'user').read_text().splitlines()
              if line.startswith('overview_documents: ')]
    return json.loads(json.loads(value))


def images(folder, role):
    prefix = 'peer-' if role == 'peer' else ''
    return [hashlib.sha256((folder/f'{prefix}phase-{i}.ppm').read_bytes()).digest() for i in range(8)]


def check(args, name, plain=None, seed=None, edit=False):
    folder = args.root/name
    enabled = {role: role != plain and plain != 'both' for role in ROLES}
    if not args.audit:
        env = dict(os.environ, WH_PRISM_PREPARE='1', WH_SPATIAL_INPUT=EDIT if edit and enabled['primary'] else '')
        for key in ('WH_PRISM_LINK', 'WH_PRISM_SOURCE', 'WH_PRISM_WORKER_EXIT', 'WH_BENCH_PLAIN_WINDOW'):
            env.pop(key, None)
        cmd = [sys.executable, DRIVER, folder, '--check-reference']
        if seed:
            cmd.extend(['--restore-user', seed/'user', '--peer', EDIT if edit and enabled['peer'] else ''])
        if plain == 'both':
            cmd.append('--without-prism')
        elif plain:
            env['WH_BENCH_PLAIN_WINDOW'] = plain
        subprocess.run(cmd, env=env, check=True)
    log = (folder/'output.log').read_text()
    workers = sum(enabled.values()) if seed else 1
    if log.count('Prism startup_us') != workers or any(x in log for x in ('panicked', 'Prism lost', 'applied=0', 'Invalid Wheelhouse')):
        raise ValueError(f'{name} unexpected worker count or runtime failure')
    if log.count('Presentation op=5 row=0 applied=1') != int(edit):
        raise ValueError(f'{name} unexpected save count')
    if plain in ROLES:
        choices = re.findall(r'Overview renderer window=(\w+) prism=(\d)', log)
        if sorted(choices) != sorted((role, str(int(on))) for role, on in enabled.items()):
            raise ValueError(f'{name} wrong window capabilities {choices}')
    if seed and not edit and stored(folder) != stored(seed):
        raise ValueError(f'{name} changed saved profiles')
    return folder


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--audit', action='store_true')
    args = parser.parse_args()
    if not args.audit:
        subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
    seed = check(args, 'seed', edit=True)
    initial = stored(seed)
    if initial['selected'] != 0 or len(initial['presentations'][0]['levels']) != 3:
        raise ValueError('Expected the edited three-level profile')
    both = check(args, 'both', seed=seed)
    neither = check(args, 'neither', 'both', seed)
    if images(both, 'primary')[1] == images(neither, 'primary')[1]:
        raise ValueError('Indistinguishable reference overviews')
    for plain in ROLES:
        mixed = check(args, 'plain-'+plain, plain, seed)
        for role in ROLES:
            control = neither if role == plain else both
            if images(mixed, role) != images(control, role):
                raise ValueError(f'{mixed} {role} differs from {control}')
    edited = check(args, 'edit-peer', 'primary', seed, edit=True)
    if images(edited, 'primary') != images(neither, 'primary'):
        raise ValueError('Editing the peer affected the plain window')
    book = stored(edited)
    if book['selected'] != 0 or len(book['presentations'][0]['levels']) != 4:
        raise ValueError('The peer did not save its fourth level')
    if book['presentations'][1:] != initial['presentations'][1:] or book['catalog'] != initial['catalog']:
        raise ValueError('Saving changed unrelated profiles or catalogue')
    restored = check(args, 'restore', seed=edited)
    if images(restored, 'primary') != images(restored, 'peer') or images(restored, 'primary')[1] == images(both, 'primary')[1]:
        raise ValueError('Both windows must reopen the changed view')
    print('32 paired captures matched, plain view isolated through save, both reopened the updated profile')


if __name__ == '__main__':
    main()

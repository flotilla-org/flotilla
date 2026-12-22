"""Exercise the original HTML fleet through the native overview and audit its rendered frames."""
import ast
import csv
from collections import Counter
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
docs = Path('docs/design')
grid = (docs / 'overview-grid-prototype.html').read_text()
camera = (docs / 'overview-camera-prototype.html').read_text()
example = ast.literal_eval(grid.split('const EXAMPLE = ', 1)[1].split(';', 1)[0])
groups = camera.split('const GROUPS = ', 1)[1].split(';', 1)[0]
groups = ast.literal_eval(re.sub(r'(\w+):', r"'\1':", groups).replace('true', 'True'))
assert example == [[g['id'], [[c['id'], c['status'], c['vessels']] for c in g['convoys']]] for g in groups]
assert len(groups) == 4 and sum(len(g['convoys']) for g in groups) == 12
ids = {}


def saved_book(path):
    value = next((s for s in path.read_text().splitlines() if s.startswith('overview_documents: ')), None)
    return json.loads(json.loads(value.split(': ', 1)[1])) if value else None


def replay(name, mode, packing, collapsed, *, surface=None, events=None, interactive=False, profiles=False, restore=None):
    rows, expected = [], {}
    for g, (project, convoys) in enumerate(example):
        rows.append(([project], 'home', False))
        expected[g, 0] = (project, project, [(project, 'project', 'home')])
        for c, (convoy, status, vessels) in enumerate(convoys, 1):
            rows.append(([project, convoy], status, convoy in collapsed))
            members = [(convoy, 'convoy', status)]
            for role, state in vessels:
                rows.append(([project, convoy, role], state, False))
                members.append((role, 'vessel', state))
            expected[g, c] = (project, convoy, members)
    assert len(rows) == 32
    run = root / name
    run.mkdir(parents=True)
    (run / 'dashboard').mkdir()
    (run / 'dashboard/id').write_text('benchmark')
    (run / 'presentation').mkdir()
    (run / 'presentation/benchmark.wheelhouse').write_text('window:\n{\n size: 1540 980\n}\n')
    (run / 'project').write_text('')
    (run / 'user').write_text(f'overview_view_mode: {mode}\noverview_grid_packing: {packing}\noverview_readable_tile_width: 0\n')
    if os.environ.get('WH_BENCH_CUTS') == '1':
        with (run / 'user').open('a') as user:
            user.write('workspace_animations: 0\n')
    if restore:
        (run / 'user').write_bytes(restore.read_bytes())
    cmd = ['build/wheelhouse', f'--user:{run}/user', f'--project:{run}/project', f'--dashboard:{run}/dashboard',
           f'--overview_benchmark:{run}', '--overview_benchmark_count:32', '--overview_benchmark_phase_frames:90']
    if '--phase-frames' in sys.argv:
        length = int(sys.argv[sys.argv.index('--phase-frames')+1])
        if not 30 <= length <= 600:
            raise ValueError('Expected 30 to 600 frames per phase')
        cmd[-1] = f'--overview_benchmark_phase_frames:{length}'
    log = run / 'output.log'
    env = dict(os.environ, WHEELHOUSE_PRISM='1', WHEELHOUSE_PRISM_TRACE='1', WH_PROTOTYPE_FLEET=json.dumps(rows))
    env.pop('WH_SPATIAL_INPUT', None)
    env.pop('WHEELHOUSE_PRISM_SURFACE', None)
    if surface:
        env['WHEELHOUSE_PRISM_SURFACE'] = surface
    if profiles:
        env['WH_OVERVIEW_ADJUST'] = '1'
    if events:
        env['WH_SPATIAL_INPUT'] = events
    if interactive:
        cmd += ['--overview_benchmark_interactive', '--overview_benchmark_no_screenshots']
        env.pop('WHEELHOUSE_PRISM_TRACE')
        print('Drag, scroll or pinch. Click the active mode to reset.')
        book_path = Path('local/prism/user-presentations.json') if '--presentations' in sys.argv else None
        if book_path:
            source = book_path if book_path.is_file() else Path('tools/prism-overview/presentations.json')
            env.update(WH_PRESENTATIONS=source.read_text(), WH_OVERVIEW_ADJUST='1')
        subprocess.run(cmd, env=env, check=True)
        if book_path and (book := saved_book(run / 'user')):
            book_path.parent.mkdir(parents=True, exist_ok=True)
            draft = run / 'presentations.json'
            draft.write_text(json.dumps(book, indent=2, ensure_ascii=False) + '\n')
            shutil.copyfile(draft, book_path)
        return
    with log.open('w') as out:
        subprocess.run(cmd, env=env, stdout=out, stderr=subprocess.STDOUT,
                       check=True, timeout=75)
    frames = log.read_text().split('Fleet begin\n')[1:]
    assert frames and len(list(run.glob('phase-*.ppm'))) == 8
    if env.get('WH_PRESENTATIONS'):
        for frame in frames:
            clusters = [line.rsplit(maxsplit=5)[1:] for line in frame.splitlines() if line.startswith('Fleet cluster ')]
            assert sum(int(c[0]) for c in clusters) == 32
            assert sum(int(c[1]) for c in clusters) == 2
            assert sum(int(c[3]) for c in clusters) == 1
            assert len(set(c[4] for c in clusters)) == len(clusters)
            shown = [line.split()[-1] for line in frame.splitlines() if line.startswith('Fleet tile ')]
            assert len(set(shown)) == len(shown) == sum(int(c[0]) for c in clusters if int(c[2]))
        print(name, len(frames), 'nested imports verified', flush=True)
        return
    if profiles:
        audit_profiles(frames, expected, log.read_text(), bool(restore))
        assert 'overview_presentation: 122' in (run / 'user').read_text().splitlines()
        print(name, len(frames), 'native profile imports verified', flush=True)
        return
    matched = False
    for frame in frames:
        clusters, tiles = {}, {}
        for line in frame.split('Prism Metal')[0].splitlines():
            if not line.startswith('Fleet '):
                continue
            _, kind, g, c, *fields = line.split()
            key = int(g), int(c)
            if kind == 'cluster':
                clusters[key] = fields
            else:
                tiles.setdefault(key, []).append(fields)
        assert list(clusters) == list(expected), clusters
        for key, (project, label, members) in expected.items():
            head, title, count, attention, opened, current, cid = clusters[key]
            assert (head, title, int(count)) == (project, label, len(members)), (key, clusters[key])
            assert int(attention) == sum(status == 'fail' for _, _, status in members)
            assert ids.setdefault(key, cid) == cid
            actual = [tuple(t[:3]) for t in tiles.get(key, [])]
            assert actual == (members if int(opened) else []), (key, actual, members)
            assert not int(current) or int(opened)
        assert len(set(ids.values())) == 16
        if {c[1] for c in clusters.values() if c[4] == '0'} == collapsed:
            matched = True
    assert matched
    print(name, len(frames), 'imports verified, closed', sorted(collapsed), flush=True)


def audit_profiles(frames, expected, log, restored):
    all_items = [item for _, _, members in expected.values() for item in members]
    seen = set()
    identities = {}
    for frame in frames:
        groups, tiles = {}, {}
        for line in frame.split('Prism Metal')[0].splitlines():
            if line.startswith('Fleet cluster '):
                _, _, g, c, tail = line.split(maxsplit=4)
                heading, inner, count, attention, opened, current, cid = tail.rsplit(maxsplit=6)
                groups[g, c] = (heading, inner, int(count), int(attention), int(opened), int(current))
            if line.startswith('Fleet tile '):
                _, _, g, c, title, kind, state, alert, item = line.split()
                assert identities.setdefault(item, (title, kind, state)) == (title, kind, state)
                tiles.setdefault((g, c), []).append((title, kind, state, item))
        first = groups['0', '0'][0]
        seen.add(first)
        if first == 'wheelhouse':
            assert not restored
            continue
        assert first in ('project', 'Needs attention')
        by_role = first == 'project'
        wanted = {}
        for title, kind, status in all_items:
            pair = (kind, status) if by_role else ('Needs attention' if status == 'fail' else 'No alert', kind)
            wanted.setdefault(pair, []).append((title, kind, status))
        assert len(groups) == len(wanted)
        assert sum(g[-1] for g in groups.values()) == 1
        assert set(groups) == set(tiles)
        assert len({item for batch in tiles.values() for *_, item in batch}) == 32
        for key, (outer, inner, count, attention, opened, current) in groups.items():
            batch = wanted.pop((outer, inner))
            assert opened and count == len(batch) and attention == sum(t[2] == 'fail' for t in batch)
            assert Counter(t[:3] for t in tiles[key]) == Counter(batch)
    assert len(identities) == 32
    if restored:
        assert seen == {'project'} and 'Adjust group=' not in log
    else:
        assert seen == {'wheelhouse', 'project', 'Needs attention'}
        changes = re.findall(r'Adjust group=(\d+) detail=(\d+)', log)
        assert changes == [(changes[0][0], '0'), (changes[0][0], '3')]


manual = {c['id'] for g in groups for c in g['convoys'] if c.get('collapsed')}
if __name__ == '__main__':
    packed = {c for c in manual if c.startswith('vessel-delivery')}
    if len(sys.argv) == 2:
        replay('rows', 'rows', 'shelves', manual)
        replay('shelves', 'grid', 'shelves', packed)
        replay('treemap', 'grid', 'treemap', set())
    elif sys.argv[2] == 'documents':
        os.environ['WH_PRESENTATIONS'] = Path('tools/prism-overview/presentations.json').read_text()
        os.environ['WH_OVERVIEW_ADJUST'] = '1'
        clicks = [(106, 1350, 323), (120, 1410, 278), (136, 1470, 335), (153, 1308, 135),
                  (380, 1326, 920), (398, 1400, 135), (416, 1508, 96)]
        events = ';'.join(f'{frame+d} {kind} {x} {y} 0' for frame, x, y in clicks for d, kind in [(0, 'p'), (2, 'r')])
        replay('edit', 'grid', 'shelves', packed, surface='flat', events=events)
        ops = re.findall(r'Presentation op=(\d+) row=\d+ applied=1', (root / 'edit/output.log').read_text())
        assert ops == ['7', '11', '9', '6', '12', '5', '2'], ops
        user = root / 'edit/user'
        index, documents = saved_book(user)
        assert index == 3 and len(documents) == 4
        doc = documents[index]
        assert [(l['by'], l['profile']) for l in doc['levels']] == [('project', 'Grid'), ('kind', 'Strip'), ('convoy', 'Rows')]
        assert list(doc['instances'].values()) == ['Grid']
        replay('restored', 'grid', 'shelves', packed, surface='wall', restore=user)
        assert saved_book(root / 'restored/user') == [index, documents]
        log = (root / 'restored/output.log').read_text()
        assert 'Invalid Wheelhouse' not in log and 'Fleet cluster 0 12 wheelhouse ' in log
    elif sys.argv[2] == 'isolation':
        # Load the same document over both extremes of the saved fallback ceiling.
        os.environ.update(WH_PRESENTATIONS=Path('tools/prism-overview/presentations.json').read_text(), WH_BENCH_CUTS='1')
        root.mkdir(parents=True, exist_ok=True)
        for detail in (2, 0):
            user = root / str(detail)
            user.write_text('overview_view_mode: grid\noverview_grid_packing: shelves\noverview_readable_tile_width: 0\n'
                            f'overview_presentation: {detail}\nworkspace_animations: 0\n')
            replay(f'doc{detail}', 'grid', 'shelves', set(), surface='flat', restore=user)
            with (root / f'doc{detail}/frames.csv').open() as log:
                visits = {row['phase'] for row in csv.DictReader(log) if int(row['cells_built']) > 0}
            for phase in ('1', '4'):
                assert phase in visits, (detail, phase, visits)
        for phase in (1, 4):
            name = f'phase-{phase}.ppm'
            assert (root / 'doc2' / name).read_bytes() == (root / 'doc0' / name).read_bytes(), name
        print('Both overview visits retained the same live previews with Chip and Live presets')
    elif sys.argv[2] == 'profiles':
        clicks = [(105, 1380, 94), (125, 1300, 485), (141, 1460, 536), (375, 1500, 485), (395, 1489, 94)]
        events = ';'.join(f'{frame+d} {kind} {x} {y} 0' for frame, x, y in clicks for d, kind in [(0, 'p'), (2, 'r')])
        replay('profiles', 'grid', 'shelves', packed, surface='flat', events=events, profiles=True)
        replay('restore', 'grid', 'shelves', packed, surface='wall', profiles=True, restore=root / 'profiles/user')
    elif sys.argv[2] in ('flat', 'wall', 'globe'):
        mode = sys.argv[2]
        replay(mode, 'grid', 'shelves', packed, surface=mode, interactive='--interactive' in sys.argv,
               events=os.environ.get('WH_SPATIAL_INPUT'))
    else:
        raise SystemExit('expected OUTPUT [documents|profiles|isolation|flat|wall|globe [--interactive]]')

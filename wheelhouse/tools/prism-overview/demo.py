"""Run the fourth-pass source through the actual native Wheelhouse overview."""
from pathlib import Path
import json
import os
import subprocess
import sys

from native_trial import run_client

root = Path(sys.argv[1]).resolve()
root.mkdir(exist_ok=True, parents=True)
(root / 'dashboard').mkdir()
(root / 'dashboard/id').write_text('benchmark')
(root / 'presentation').mkdir()
window = 'window:\n{\n size: 1540 980\n}\n'
if '--peer' in sys.argv:
    window += 'window:\n{\n pos: 105 100\n size: 1540 980\n}\n'
(root / 'presentation/benchmark.wheelhouse').write_text(window)
(root / 'project').write_text('')
(root / 'user').write_text('overview_view_mode: grid\noverview_grid_packing: shelves\noverview_readable_tile_width: 0\n')
if '--restore-user' in sys.argv:
    # Seed a fresh sandbox without changing the previous run's settings.
    (root / 'user').write_bytes(Path(sys.argv[sys.argv.index('--restore-user')+1]).read_bytes())
folder = Path(__file__).parent
data = json.loads(subprocess.check_output(['node',folder / 'fourth.mjs', '--live']))
if '--mirror-hosts' in sys.argv:
    # Every workspace is present under both parents.
    for fact in data['facts']:
        fact['hosts'] = ['port', 'starboard']
elif '--occurrences' in sys.argv:
    # Repeated placements of the same 111 workspaces through Binnacle.
    count = int(sys.argv[sys.argv.index('--occurrences')+1])
    if not len(data['facts']) <= count <= 1024:
        raise ValueError('Expected one or more placements per workspace, up to 1024 total')
    for i, fact in enumerate(data['facts']):
        fact['hosts'] = [f'host-{j}' for j in range(i, count, len(data['facts']))]

spec = json.loads((folder/'../../crates/wheelhouse-core/examples/fourth.json').read_text())
if '--check-reference' in sys.argv and spec != data['book']:
    raise ValueError('The prototype changed. Review the exported profiles before updating fourth.json.')
if '--book' in sys.argv:
    spec = json.loads(Path(sys.argv[sys.argv.index('--book')+1]).read_text())
if '--add' in sys.argv:
    spec['presentations'].append(json.loads(Path(sys.argv[sys.argv.index('--add')+1]).read_text()))
    spec['selected'] = len(spec['presentations']) - 1
book = spec
interactive = '--interactive' in sys.argv
personal = Path('local/prism/fourth-user.json')
custom = '--book' in sys.argv or '--add' in sys.argv
if interactive and not custom and personal.is_file():
    book = json.loads(personal.read_text())
worlds = json.loads((folder / 'world-profiles.json').read_text())
defs = book['catalog']['defs']
defs['members'].setdefault('shared', {}).setdefault('Wall', {'layout': 'wall'})
for name, profile in worlds.items():
    defs['groups'].setdefault('shared', {}).setdefault(name, profile)
if '--world' in sys.argv:
    profile=sys.argv[sys.argv.index('--world')+1]
    book['selected']=0
    book['presentations'][0]['levels'][0]['profile']=profile
# Seek the shared source before resolving any presentation.
offset = int(sys.argv[sys.argv.index('--from-ms')+1]) if '--from-ms' in sys.argv else 0
if not 0 <= offset <= 360000:
    raise ValueError("Expected a position in the six-minute prototype stream")
facts = {f['id']: f for f in data['facts']}
for at, subject, status in data['changes']:
    if at <= offset:
        facts[subject]['status'] = status
env = dict(os.environ,WHEELHOUSE_PRISM='1', WHEELHOUSE_PRISM_SURFACE='flat',
           WH_PRESENTATIONS=json.dumps(book))
if '--builtins' in sys.argv:
    env.pop('WH_PRESENTATIONS', None)
if '--without-prism' in sys.argv:
    env.pop('WHEELHOUSE_PRISM', None)
    env.pop('WHEELHOUSE_PRISM_SURFACE', None)
elif (interactive or '--prepare' in sys.argv) and '--peer' not in sys.argv:
    # This single-window launcher opens the overview by design. Ordinary
    # Wheelhouse windows and multi-window trials keep lazy device creation.
    env.setdefault('WH_PRISM_PREPARE', '1')
if '--peer' in sys.argv:
    env['WH_PEER_INPUT'] = sys.argv[sys.argv.index('--peer') + 1]
else:
    env.pop('WH_PEER_INPUT', None)
env.pop('WH_OVERVIEW_ADJUST',None)
# Only the driver knows how prototype statuses imply attention. A movement
# and a status change at the same instant describe the same workspace.
timeline = []
if '--live' in sys.argv or (interactive and '--freeze' not in sys.argv):
    timeline.extend((at-offset, subject, 'status', value)
                    for at, subject, value in data['changes'] if at > offset)
if '--moves' in sys.argv:
    moves = json.loads(Path(sys.argv[sys.argv.index('--moves')+1]).read_text())
    timeline.extend((at, subject, 'convoy', value) for at, subject, value in moves)

slots = {subject: index for index, subject in enumerate(facts)}
with (root/'rows').open('w') as output:
    def emit(at, subject):
        row = facts[subject]
        value = json.dumps([row['status'] in ('waiting', 'failed'), row], separators=(',', ':'))
        print(at, slots[subject], value, file=output)

    for subject in facts:
        emit(0, subject)
    for at, subject, field, value in sorted(timeline, key=lambda event: event[0]):
        if not isinstance(at, int) or at < 0:
            raise ValueError('Expected elapsed integer milliseconds')
        facts[subject][field] = value
        emit(at, subject)
cmd=['build/wheelhouse',f'--user:{root}/user',f'--project:{root}/project',f'--dashboard:{root}/dashboard',
     f'--overview_benchmark:{root}',f'--overview_benchmark_rows:{root}/rows','--overview_benchmark_count:111','--overview_benchmark_phase_frames:90']
if "--phase-frames" in sys.argv:
    frames = int(sys.argv[sys.argv.index("--phase-frames")+1])
    if not 30 <= frames <= 600:
        raise ValueError("Expected 30 to 600 frames per phase")
    cmd[-1] = f"--overview_benchmark_phase_frames:{frames}"
if '--unbudgeted' in sys.argv:
    cmd.append('--no_preview_render_budget')
if interactive:
    subprocess.run(cmd+['--overview_benchmark_interactive','--overview_benchmark_no_screenshots'],env=env,check=True)
    for line in (root/'user').read_text().splitlines():
        if not custom and line.startswith('overview_documents: '):
            saved=json.loads(json.loads(line.split(': ',1)[1]))
            if not isinstance(saved, dict) or 'catalog' not in saved:
                raise ValueError('Expected a shared profile catalogue')
            personal.parent.mkdir(exist_ok=True,parents=True)
            personal.with_suffix('.tmp').write_text(json.dumps(saved,indent=2,ensure_ascii=False)+'\n')
            personal.with_suffix('.tmp').replace(personal)
else:
    env['WHEELHOUSE_PRISM_TRACE']='1'
    env['WH_SPATIAL_INPUT']=os.environ.get('WH_SPATIAL_INPUT','105 p 870 58 0;107 r 870 58 0;113 p 960 241 0;115 r 960 241 0;380 p 870 58 0;382 r 870 58 0;388 p 960 275 0;390 r 960 275 0')
    run_client(cmd, env, root/'output.log', 120)
    log=(root/'output.log').read_text()
    if '--expect-invalid-book' in sys.argv:
        diagnostic = 'Invalid Wheelhouse presentation document'
        if '--restore-user' not in sys.argv or log.count(diagnostic) != 1:
            raise ValueError('Expected one rejection of the saved book')
        log = log.replace(diagnostic, '')
    if 'Invalid Wheelhouse' in log or 'applied=0' in log or 'panicked' in log or len(list(root.glob('phase-*.ppm'))) != 8:
        raise ValueError(f'Incomplete or failed replay in {root}')
    print([s for s in log.splitlines() if s.startswith('Presentation op')])

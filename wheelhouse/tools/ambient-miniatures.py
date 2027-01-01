"""Synthetic Welcome comparisons on macOS. See docs/design/miniatures.md."""
import argparse
import csv
import importlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

import workspace_seed

repo = Path(__file__).resolve().parents[2]
driver = importlib.import_module('test-ambient-handover')
backgrounds = ['garden', 'eddy', 'spool', 'vesper', 'copper']
frozen = ['still:' + name for name in backgrounds]


def welcome(path):
    # Ignore navigation and the release/date/hash line in the 1120×640 fixture.
    rgb = subprocess.check_output(['ffmpeg', '-v', 'error', '-i', str(path),
                                   '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-'])
    if len(rgb) != 1120 * 640 * 3:
        raise RuntimeError(f'unexpected capture size: {path}')
    return b''.join(rgb[(y*1120+357)*3:(y*1120+1116)*3]
                    for y in range(33, 636) if not 360 <= y < 395)


def compare(out, theme, reference):
    def pixels(name):
        return welcome(out / f'{theme}-{name}.png')

    plain = pixels('plain')
    if pixels('invalid') != plain:
        raise RuntimeError(f'{theme} invalid selection changed plain Welcome')
    if pixels('saved') != pixels('still:eddy'):
        raise RuntimeError(f'{theme} saved setting differs from still:eddy')
    if len({plain, *(pixels(mode) for mode in frozen)}) != len(frozen) + 1:
        raise RuntimeError(f'{theme} two frozen backgrounds look identical')
    for mode in frozen:
        if pixels(mode) != pixels(mode + '-later'):
            raise RuntimeError(f'{theme} {mode} moved while still')
    for mode in backgrounds:
        if pixels(mode) == pixels(mode + '-later'):
            raise RuntimeError(f'{theme} {mode} did not move (check Reduce Motion)')
    if reference:
        for mode, folder in [('plain', 'measured'), ('still:eddy', 'static'), ('still:copper', 'copper4')]:
            path = reference / folder / f'{theme}-{mode}.png'
            if pixels(mode) != welcome(path):
                raise RuntimeError(f'{theme} {mode} differs from {path}')
            print('matched', path, flush=True)
    print('verified', theme, flush=True)


def trial(out, mode, theme, seconds, verify):
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        root = Path(tmp)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(('WH_AMBIENT_', 'WHEELHOUSE_', 'CLEAT_'))}
        env.update(HOME=tmp, XDG_RUNTIME_DIR=tmp, CFFIXED_USER_HOME=tmp)
        dashboard = root / 'dashboard'
        slot = {'content': {'Local': {'Url': {'url': 'wheelhouse:getting_started'}}},
                'presentation': 'getting_started'}
        slots = [slot]
        if mode == 'hidden':
            slots.insert(0, {'content': {'Local': {'Url': {'url': 'wheelhouse:text'}}},
                             'presentation': 'text'})
        workspace_seed.seed(dashboard, root / 'presentation/test.wheelhouse', slots,
                            size=(1120, 640), label='Studio')
        record, = dashboard.glob('workspace-*.record')
        doc = json.loads(record.read_text())
        doc['slots']['mood'] = 'default_' + theme
        record.write_text(json.dumps(doc))
        (dashboard / 'id').write_text('test')
        settings = '// uishell 0.1.0 user file\n\ninactive_panel_dim: 0\n'
        if mode == 'saved':
            settings += 'background: "eddy"\nbackground_moves: 0\n'
        elif mode != 'plain':
            env['WHEELHOUSE_AMBIENT'] = 'eddy' if mode == 'hidden' else mode
        (root / 'user').write_text(settings)
        log = out / f'{theme}-{mode}'
        trace = log.with_suffix('.csv')
        sock = root / 'listen'
        command = [repo / 'wheelhouse/build/wheelhouse', f'--metal_presentation_log:{trace}',
                   f'--automation_socket:{sock}']
        command.extend(f'--{key}:{root / key}' for key in ('user', 'project', 'dashboard'))
        start = time.monotonic()
        with log.with_suffix('.log').open('w') as file, driver.local_process(
                command, env=env, stdout=file, stderr=file) as host:
            while not sock.exists():
                if host.poll() is not None or time.monotonic() - start > 12:
                    raise RuntimeError(f'could not open {log}')
                time.sleep(.02)
            node, = json.loads(driver.observe(sock, 'placement').get_payload(decode=True))['nodes']
            time.sleep(1.2)

            def usage():
                cpu, rss = subprocess.check_output(['ps', '-p', str(host.pid), '-o', 'time=,rss=']).split()
                minutes, seconds = map(float, cpu.split(b':'))
                return minutes*60 + seconds, int(rss)

            before = usage()[0]
            t = time.monotonic()
            time.sleep(seconds)
            after, rss = usage()
            end = time.monotonic()
            with trace.open() as frames:
                rows = list(csv.DictReader(frames))
            shown = [float(row['presented_seconds']) for row in rows if float(row['presented_seconds']) > 0]
            active = [x for x in shown if t <= x < end]

            def capture(path):
                response = driver.observe(sock, 'image?max=1200&id=' + node['id'])
                path.write_bytes(next(response.iter_parts()).get_payload(decode=True))

            capture(log.with_suffix('.png'))
            if verify and mode in backgrounds + frozen:
                time.sleep(.55)
                capture(out / f'{theme}-{mode}-later.png')
        if host.returncode:
            raise RuntimeError(f'{log} exited with {host.returncode}')
        events = [line.split() for line in log.with_suffix('.log').read_text().splitlines()]
        gpu = [float(e[3]) for e in events if e and e[0] == 'gpu' and t <= float(e[2]) < end]
        bake = [int(e[1]) for e in events if e and e[0] == 'bake']
        if mode == 'hidden' and bake:
            raise RuntimeError('unselected Welcome baked an image')
        if mode in frozen + ['saved', 'plain', 'invalid'] and len(active) > 2:
            raise RuntimeError(f'{theme} {mode} had {len(active)} redraws while still')
        if not shown:
            raise RuntimeError('no displayed frame')
        complete = [float(e[2]) for e in events if e and e[0] == 'bake']
        print(theme, mode, round(1000*(min(shown)-start),1), round((after-before)*100/(end-t),2),
              rss, round(len(active)/(end-t),2), round(statistics.median(gpu),1) if gpu else '-',
              sum(bake), len(bake), round(1000*(complete[-1]-start),1) if complete else '-', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('modes', nargs='*')
    parser.add_argument('--verify', action='store_true',
                        help='Check live and still panels with Reduce Motion off. Requires ffmpeg.')
    parser.add_argument('--reference', type=Path,
                        help='Compare to prior measured, static and copper4 folders under this directory.')
    args = parser.parse_args()
    verify = args.verify or args.reference is not None
    names = ['plain', *backgrounds]
    if verify and args.modes:
        parser.error('verification requires the full set of modes')
    if set(args.modes) - set(names + frozen + ['hidden', 'invalid', 'saved']):
        parser.error('unknown mode')
    if verify:
        names += ['invalid', 'saved', *frozen, 'hidden']
    out = args.output.resolve()
    out.mkdir(parents=True)
    print('theme mode first_ms cpu_pct rss_KiB shown_Hz gpu_us bake_us slices ready_ms')
    for theme in ('dark', 'light'):
        for mode in args.modes or names:
            trial(out, mode, theme, 2, verify)
    if verify:
        for theme in ('dark', 'light'):
            compare(out, theme, args.reference)

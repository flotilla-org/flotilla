"""Keep profile edits effective while pipelines compile, including a closed interval."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
driver = Path(__file__).with_name('demo.py')
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
events = ';'.join(f'{frame+offset} {edge} {x} {y} 0'
                  for frame, x, y in [(105, 1150, 58), (120, 1468, 160), (135, 1268, 58)]
                  for offset, edge in [(0, 'p'), (2, 'r')])


def replay(name, hold=False, prepare=False):
    folder = root/name
    env = dict(os.environ, WH_SPATIAL_INPUT=events)
    for key in ('WH_PRISM_PREPARE', 'WH_PRISM_DELAY_PIPELINES'):
        env.pop(key, None)
    if hold:
        env['WH_PRISM_DELAY_PIPELINES'] = '1'
    args = [sys.executable, driver, folder, '--check-reference']
    if prepare:
        args.append('--prepare')
    subprocess.run(args, env=env, check=True)
    log = (folder/'output.log').read_text()
    ops = re.findall(r'^Presentation op=(\d+) row=0 applied=1$', log, re.M)
    if ops != ['7', '6'] or 'Prism lost' in log:
        raise ValueError(f'{name} expected Add then Save copy, saw {ops}')
    saved, = [line.split(': ', 1)[1] for line in (folder/'user').read_text().splitlines()
              if line.startswith('overview_documents: ')]
    book = json.loads(json.loads(saved))
    if book['selected'] != 6 or len(book['presentations'][6]['levels']) != 3:
        raise ValueError(f'{name} did not save the new level')
    startup = re.search(r'^Prism startup_us .* pipelines=(\d+) demand_wait=(\d+)', log, re.M)
    image = re.search(r'^Prism Metal tiles=\d+ wait_us=(\d+) frame=(\d+)', log, re.M)
    if not image or not startup:
        raise ValueError(f'{name} missing renderer receipts')
    frame = int(image[2])
    print(name, 'first Metal frame', frame, 'pending us', image[1],
          'pipelines us', startup[1], 'post-compile wait us', startup[2], flush=True)
    if hold and (int(startup[1]) < 1600000 or log.index('Presentation op=6') > image.start()):
        raise ValueError('Save copy must happen during the delayed startup')
    if hold and not prepare:
        requests = {int(f) for f in re.findall(r'^Prism frame=(\d+)', log, re.M)}
        if frame < 360 or any(230 <= f < 360 for f in requests) or 'Prism stalled' not in log:
            raise ValueError('Expected native fallback and a second opening after a demand gap')
    elif frame > 179:
        raise ValueError(f'{name} missed the first visible overview')
    return book, [(folder/f'phase-{i}.ppm').read_bytes() for i in range(8)]


reference, frames = replay('reference')
for name in ('lazy', 'prepared'):
    book, actual = replay(name, hold=True, prepare=name == 'prepared')
    changed = [i for i, (a, b) in enumerate(zip(frames, actual)) if a != b]
    if book != reference or changed != ([1] if name == 'lazy' else []):
        raise ValueError(f'{name} changed document or unexpected frames {changed}')
    print(name, 'saved document matches, changed frames', changed)

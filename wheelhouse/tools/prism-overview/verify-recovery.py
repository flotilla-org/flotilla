"""Reject a damaged profile store without overwriting it, then reopen a repaired copy."""
import json
import os
import re
from pathlib import Path
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
root.mkdir(parents=True, exist_ok=True)
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)
driver = Path(__file__).with_name('demo.py')
prefix = 'overview_documents: '


def payload(path):
    value, = [line.lstrip()[len(prefix):] for line in path.read_text().splitlines() if line.lstrip().startswith(prefix)]
    return json.loads(value)


def replay(name, seed, invalid):
    run = root / name
    args = [sys.executable, driver, run, '--restore-user', seed, '--check-reference']
    if invalid:
        args.append('--expect-invalid-book')
    subprocess.run(args, env=dict(os.environ, WH_SPATIAL_INPUT=''), check=True)
    log = (run / 'output.log').read_text()
    # The restored seventh presentation and the ordinary fallback have
    # different first-frame memberships in the persistence fixture.
    first = re.search(r'^Prism frame=90 .*?live=(\d+) card=(\d+) chip=(\d+) closed=(\d+)', log, re.M)
    expected = (64, 0, 0, 47) if invalid else (1, 74, 0, 30)
    if not first or tuple(map(int, first.groups())) != expected:
        raise ValueError(f'{name} did not restore the expected membership')
    if payload(run / 'user') != payload(seed):
        raise ValueError(f'{name} silently changed the saved document')
    return run / 'user'


good = Path(sys.argv[2]).resolve()
original = payload(good)
json.loads(original)
bad = root / 'truncated'
# Wheelhouse's outer settings file uses native quoted UTF-8 strings.
bad.write_text('\n'.join(prefix + json.dumps(original[:-7], ensure_ascii=False) if line.lstrip().startswith(prefix) else line
                         for line in good.read_text().splitlines()) + '\n')
damaged = replay('broken', bad, True)
restored = root / 'repaired'
restored.write_text(damaged.read_text().replace(prefix + json.dumps(payload(damaged), ensure_ascii=False), prefix + json.dumps(original, ensure_ascii=False)))
if payload(restored) != original:
    raise ValueError('Could not restore the original contents')
replay('restored', restored, False)
print('Truncated store retained across fallback and repaired copy reopened')

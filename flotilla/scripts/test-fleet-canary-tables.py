#!/usr/bin/env python3
"""The canary's reading of the live fleet, against the CLI and a daemon built from this checkout.

The rows are the real `flotilla --json table` output for real convoys, so a change to a table's
shape or to how it writes a reference fails here. The daemon runs the dummy fleet, whose vessels
need no Docker, forge or model account."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('fleet_canary', Path(__file__).with_name('fleet-canary.py'))
canary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(canary)

HOST = 'canary-tables-test'
# The fingerprint of no Tender instance: a designation lists a home, and nobody reaches this one.
NO_TENDER_HOME = '0' * 64


def local_image(facts):
    """The dummy fleet's images are in no registry, so its crews are told apart by their local IDs."""
    assert 'registry_digest' in facts, facts
    return facts['local_image_id']


def wait(what, probe, seconds=60):
    deadline = time.monotonic() + seconds
    last = 'no evidence'
    while time.monotonic() < deadline:
        try:
            if found := probe():
                return found
        except canary.CanaryFailure as error:
            last = error
        time.sleep(0.5)
    raise AssertionError(f'{what}: timed out; {last}')


def main():
    flotilla, flotillad, table, catalog = (Path(path).resolve() for path in sys.argv[1:])
    # Socket paths must stay short whatever TMPDIR says.
    with tempfile.TemporaryDirectory(prefix='canary-tables.', dir='/tmp') as directory:
        root = Path(directory)
        binaries, home = root / 'bin', root / 'home'
        binaries.mkdir()
        # `flotilla table` runs the flotilla-table beside its own resolved binary, so these are copies.
        for name, binary in (('flotilla', flotilla), ('flotilla-table', table)):
            shutil.copy2(binary, binaries / name)
        config = home / '.config/flotilla'
        config.mkdir(parents=True)
        (config / 'daemon.toml').write_text(
            f'fleet = "lab"\nhost_name = "{HOST}"\nmachine_id = "{HOST}"\n\n[dummy_fleet]\n')
        environment = {'HOME': str(home), 'PATH': f'{binaries}:/usr/local/bin:/usr/bin:/bin',
                       'CLEAT_RUNTIME_DIR': str(root / 'cleat'), 'TENDER_ROOT': str(root / 'tender')}
        with (root / 'daemon.log').open('w') as output, (root / 'commands.log').open('w') as log, \
                patch.dict(os.environ, environment, clear=True), \
                patch.object(canary, 'vessel_image', local_image), patch.object(canary, 'canary_image', lambda image: image):
            commands = canary.Commands(environment, log)

            def cli(*args):
                return commands.run(['flotilla', '--json', *args])

            def start(name, project):
                # Refused until the host has probed the kind just applied.
                wait(f'convoy {name} of {project} is admitted', lambda: cli(
                    'convoy', name, 'create', '--template', 'dummy-long-runner', '--project', project,
                    '--ref', f'dummy/{name}', '--fulfilment', f'{project}-crews'))

            daemon = subprocess.Popen([flotillad, '--timeout', '0'], cwd='/', stdout=output, stderr=output, start_new_session=True)
            try:
                wait('the daemon answers', lambda: cli('host', 'list'))
                paths = subprocess.run([catalog, '--host-ref', HOST, '--out-dir', root / 'catalog', '--home', NO_TENDER_HOME],
                                       check=True, capture_output=True, text=True).stdout.split()
                documents = [json.loads(Path(path).read_text()) for path in paths]
                # Each project's crews run an image of their own, so the one chosen says whose it was.
                kind = next(document for document in documents if document['metadata']['name'] == 'dummy-crews')
                fleet = next(document for document in documents if document['kind'] == 'Project')
                for project in (canary.CREW_PROJECT, 'porthole'):
                    crews = json.loads(json.dumps(kind))
                    crews['metadata']['name'] = f'{project}-crews'
                    crews['spec']['image'] = f'{project}/crew:latest'
                    documents += [{**fleet, 'metadata': {**fleet['metadata'], 'name': project}}, crews]
                for document in documents:
                    if document['kind'] == 'ConvoyEnsure':
                        continue  # The standing governor; it would only add load.
                    path = root / 'document.json'
                    path.write_text(json.dumps(document))
                    cli('manifest', 'apply', '--file', str(path))

                # Another project's crew alone is no evidence.
                start('other', 'porthole')

                def images(project):
                    return [row['local_image_id'] for row in json.loads(cli('table', 'environment_launch_facts'))
                            if row['image_ref'] == f'{project}/crew:latest']
                wait("porthole's crew runs", lambda: images('porthole'))
                try:
                    chosen = canary.live_canary_image(log)
                except canary.CanaryFailure as error:
                    assert 'no flotilla crew image on this host' in str(error), error
                else:
                    raise AssertionError(f'chose {chosen} with no flotilla crew on this host')

                start('ours', canary.CREW_PROJECT)
                expected = wait("flotilla's crew runs", lambda: images(canary.CREW_PROJECT))[0]
                assert expected not in images('porthole'), 'the two images must differ'
                # A newer crew of another project does not displace it.
                before = len(images('porthole'))
                start('newer', 'porthole')
                wait("porthole's newer crew runs", lambda: len(images('porthole')) > before)
                assert canary.live_canary_image(log) == expected
            except BaseException:
                output.flush()
                print((root / 'commands.log').read_text()[-3000:], file=sys.stderr)
                print((root / 'daemon.log').read_text()[-20000:], file=sys.stderr)
                raise
            finally:
                os.killpg(daemon.pid, signal.SIGTERM)
                try:
                    daemon.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(daemon.pid, signal.SIGKILL)
                    daemon.wait()
    print('real-daemon canary image contract passed')


if __name__ == '__main__':
    main()

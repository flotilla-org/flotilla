#!/usr/bin/env python3
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('preroll', Path(__file__).with_name('fleet-preroll-checks.py'))
preroll = importlib.util.module_from_spec(spec)
spec.loader.exec_module(preroll)
ROOT = Path(__file__).resolve().parent.parent


class Refusals(unittest.TestCase):
    def run_check(self, drift=None):
        def run(host, request):
            # Fake only the SSH/guest-exec boundary; use real generation bytes.
            return ['0' * 64 if (host, Path(path).name) == drift else preroll.digest(ROOT / 'ci/fleet-candidates' / Path(path).name)
                    for path in request['paths']]
        return preroll.check(ROOT, 'gen-1', run)

    # Contract: matching copies pass; every installed lab file drift refuses and names both hashes.
    def test_lab_matrix(self):
        self.assertEqual(self.run_check(), [])
        for host, names in [('raclette', ['lab-fleet-promote', 'lab-fleet-promote-follow', 'lab-fleet-finalize-darwin', 'generation_validation.py']),
                            ('comte', ['lab-darwin-sign', 'generation_validation.py'])]:
            for name in names:
                with self.subTest(host=host, name=name):
                    errors = self.run_check((host, name))
                    self.assertTrue(errors)
                    self.assertIn(name, errors[0])
                    self.assertIn('installed sha256=' + '0' * 64, errors[0])
                    self.assertIn('generation sha256=', errors[0])

    # Contract: a generation whose manifest pairs a Cleat older than the
    # declared CLEAT_NEW_REVISION is refused, naming both revisions (#4051).
    def test_older_cleat_pairing_refused(self):
        declared = preroll.cleat_pairing.declared_revision(ROOT)
        older = '1' * 40
        def git(args, **kwargs):
            # Fake the git boundary: the older pin is not a descendant.
            return subprocess.CompletedProcess(args, 1 if args[0] == 'merge-base' else 0, '', '')
        with tempfile.TemporaryDirectory() as directory:
            manifest = Path(directory) / 'generation.json'
            manifest.write_text(json.dumps({'generation': 'gen-1', 'sources': {'cleat': older}}))
            errors = preroll.check(ROOT, 'gen-1', lambda host, request: [], manifest, git)
        self.assertEqual(len(errors), 1)
        self.assertIn(older, errors[0])
        self.assertIn(declared, errors[0])

    # Contract: a manifest for another generation, or without a cleat pin, refuses.
    def test_unusable_manifest_refused(self):
        for name, document in [('other generation', {'generation': 'gen-2', 'sources': {'cleat': '1' * 40}}),
                               ('no cleat pin', {'generation': 'gen-1', 'sources': {}}),
                               ('abbreviated pin', {'generation': 'gen-1', 'sources': {'cleat': '11246d09'}})]:
            with self.subTest(name), tempfile.TemporaryDirectory() as directory:
                manifest = Path(directory) / 'generation.json'
                manifest.write_text(json.dumps(document))
                errors = preroll.check_cleat_pairing(ROOT, 'gen-1', manifest, None)
                self.assertEqual(len(errors), 1)

    # Transport glue: raclette uses guest-exec's envelope; comte uses direct
    # SSH. Invalid/missing responses and remote nonzero exits must refuse.
    def test_transport(self):
        for host, output in [('raclette', json.dumps({'exitcode': 0, 'out-data': '["hash"]'})),
                             ('comte', '["hash"]')]:
            with patch.object(preroll.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, output, '')) as run:
                self.assertEqual(preroll.remote(host, {'paths': ['file']}, None), ['hash'])
                self.assertIn('silo' if host == 'raclette' else 'comte', run.call_args.args[0])
                self.assertIn('import base64', run.call_args.kwargs['input'])
                self.assertNotIn('sys.argv[1]', run.call_args.kwargs['input'])
        for output in ['[]', '{}', 'not-json', '{"exitcode": 1, "err-data": "missing python"}']:
            with patch.object(preroll.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, output, '')):
                with self.assertRaises((RuntimeError, ValueError)):
                    preroll.remote('raclette', {'paths': ['file']}, None)

    # A failed host does not hide errors on other hosts.
    def test_collect_remote_failures(self):
        calls = []
        def run(host, request):
            calls.append(host)
            raise subprocess.CalledProcessError(1, ['ssh', host], stderr='unreachable')
        errors = preroll.check(ROOT, 'gen-1', run)
        self.assertEqual(calls, ['raclette', 'comte'])
        for host in ['raclette', 'comte']:
            self.assertTrue(any(host + ': remote command failed' in error for error in errors))

    # Exercise main/argparse, subprocess injection and real comparisons with a
    # filesystem-mapped host executable instead of SSH.
    def test_cli_host_command(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory)
            files = {
                'raclette': [('usr/local/sbin/' + name, ROOT / 'ci/fleet-candidates' / name) for name in
                             ['lab-fleet-promote', 'lab-fleet-promote-follow', 'lab-fleet-finalize-darwin', 'generation_validation.py']],
                'comte': [('.local/libexec/' + name, ROOT / 'ci/fleet-candidates' / name) for name in
                          ['lab-darwin-sign', 'generation_validation.py']],
            }
            for host, pairs in files.items():
                for name, source in pairs:
                    destination = fixture / host / name
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    destination.write_bytes(source.read_bytes())
                    destination.chmod(0o755)
            wrapper = fixture / 'host-command'
            wrapper.write_text('#!/usr/bin/env python3\nimport sys\n' +
                               'root = ' + repr(str(fixture)) + '\n' +
                               'program = sys.stdin.read()\n' +
                               'mapped = "str(pathlib.Path(" + repr(root) + ") / " + repr(sys.argv[1]) + " / p.lstrip(chr(126) + chr(47)))"\n' +
                               'exec(program.replace("os.path.expanduser(p)", mapped))\n')
            wrapper.chmod(0o755)
            manifest = fixture / 'generation.json'
            manifest.write_text(json.dumps({'generation': 'gen-1', 'sources': {'cleat': preroll.cleat_pairing.declared_revision(ROOT)}}))
            command = [str(ROOT / 'scripts/fleet-preroll-checks.sh'), 'gen-1',
                       '--manifest', str(manifest),
                       '--host-command', str(wrapper)]
            def invoke():
                return subprocess.run(command, text=True, capture_output=True)
            result = invoke()
            self.assertEqual(result.returncode, 0, result.stderr)
            (fixture / 'comte/.local/libexec/lab-darwin-sign').write_bytes(b'old signer')
            result = invoke()
            self.assertEqual(result.returncode, 1)
            self.assertIn('lab-darwin-sign: installed sha256=', result.stderr)


if __name__ == '__main__':
    unittest.main()

"""Release tools refuse a candidate built with other copies of themselves (#4862).

A candidate records the digests of the release tools at its commit
(`release_tools` in its manifest.json). Promote checks every raclette tool and
the signer checks comte's before either publishes anything; an older candidate
without the record is not checked.
"""
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import tarfile
import tempfile
import unittest
from pathlib import Path

import generation_validation as validation

ROOT = Path(__file__).parent
ROOT_TOOLS = {name: hashlib.sha256((ROOT / name).read_bytes()).hexdigest() for name in validation.RELEASE_TOOLS}


def load(name):
    loader = importlib.machinery.SourceFileLoader(name, str(ROOT / name))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


promote = load('lab-fleet-promote')
signer = load('lab-darwin-sign')


def candidate(release_tools):
    fixture = json.loads((ROOT / 'fixtures/valid.json').read_text())
    sources = fixture['manifest']['sources']
    files = {name: b'payload' for name in validation.REQUIRED_PAYLOAD}
    files['share/flotilla/skills/.flotilla-sources.json'] = json.dumps(fixture['skill_bundle']).encode()
    manifest = dict(schema_version=1, kind='unsigned-fleet-candidate', platform='darwin-aarch64',
                    sources=sources, peer_protocol_version=20, signed=False,
                    files=[dict(path=name, size_bytes=len(data), sha256=hashlib.sha256(data).hexdigest())
                           for name, data in files.items()])
    if release_tools is not None:
        manifest['release_tools'] = release_tools
    files['manifest.json'] = json.dumps(manifest).encode()
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode='w:gz') as archive:
        for name, data in files.items():
            member = tarfile.TarInfo(f'fleet-candidate-darwin-aarch64/{name}')
            member.size, member.mode = len(data), 0o755
            archive.addfile(member, io.BytesIO(data))
    return output.getvalue(), sources


def run_door(door, release_tools):
    data, sources = candidate(release_tools)
    if door == 'promote':
        return promote.inspect_inner_archive(data, 'darwin-aarch64', sources)
    with tempfile.TemporaryDirectory() as temporary:
        return signer.extract_verified_candidate(data, Path(temporary) / 'stage', 'unused', sources, 20)


ERRORS = {'promote': promote.PromotionError, 'sign': signer.SigningError}


class ReleaseToolTests(unittest.TestCase):
    def test_tools_matching_the_candidate_process_it(self):
        for door in ERRORS:
            with self.subTest(door=door):
                run_door(door, dict(ROOT_TOOLS))

    def test_a_candidate_without_the_record_is_not_checked(self):
        for door in ERRORS:
            with self.subTest(door=door):
                run_door(door, None)

    # Each door's own tools refuse by path, naming both digests and the commit
    # to reinstall from; promote also checks the raclette tools beside it.
    def test_a_stale_tool_refuses_naming_it_and_the_commit(self):
        checked = {'promote': ('lab-fleet-promote', 'generation_validation.py', 'lab-fleet-promote-follow',
                               'lab-fleet-finalize-darwin', 'lab-release-bootstrap'),
                   'sign': ('lab-darwin-sign', 'generation_validation.py', 'lab-release-bootstrap')}
        for door, names in checked.items():
            for name in names:
                with self.subTest(door=door, tool=name):
                    recorded = dict(ROOT_TOOLS, **{name: '0' * 64})
                    with self.assertRaises(ERRORS[door]) as refused:
                        run_door(door, recorded)
                    message = str(refused.exception)
                    self.assertIn(f'{ROOT / name}: installed sha256={ROOT_TOOLS[name]}, candidate sha256={"0" * 64}',
                                  message)
                    self.assertIn('reinstall them from flotilla/ci/fleet-candidates at flotilla ', message)

    def test_the_signer_ignores_raclette_tools(self):
        run_door('sign', dict(ROOT_TOOLS, **{'lab-fleet-promote': '0' * 64}))

    def test_a_record_missing_a_checked_tool_refuses(self):
        recorded = {name: digest for name, digest in ROOT_TOOLS.items() if name != 'lab-darwin-sign'}
        with self.assertRaisesRegex(signer.SigningError, 'no digest for lab-darwin-sign'):
            run_door('sign', recorded)

    def test_a_missing_tool_is_stale_only_when_required(self):
        with tempfile.TemporaryDirectory() as temporary:
            absent = Path(temporary) / 'absent'
            recorded = {'required': '1' * 64, 'optional': '2' * 64}
            stale = validation.stale_release_tools({'release_tools': recorded},
                                                   {'required': (absent, True), 'optional': (absent, False)})
        self.assertEqual(stale, [f'{absent}: missing, candidate sha256={"1" * 64}'])

    def test_the_record_covers_every_release_tool(self):
        self.assertEqual(validation.release_tool_digests(ROOT), ROOT_TOOLS)
        self.assertEqual(set(ROOT_TOOLS), {'generation_validation.py'} | {
            path.name for path in ROOT.iterdir() if path.name.startswith('lab-') and path.is_file()})


if __name__ == '__main__':
    unittest.main()

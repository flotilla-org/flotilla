"""File-backed signing contracts; real CMS crypto, generated test credentials only."""
import importlib.machinery
import importlib.util
import json
import os
import plistlib
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).parent


def load(name):
    loader = importlib.machinery.SourceFileLoader(name, str(ROOT / name))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class DarwinSignTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.key = self.root / 'key.pem'
        self.key.write_text('test key')
        self.key.chmod(0o600)
        self.signer = load('lab-darwin-sign')

    def test_private_key_policy(self):
        # Only a regular 0600 file owned by the effective signing user is accepted.
        # Enumerate every permission bit pattern, including special bits.
        for mode in range(0o10000):
            self.key.chmod(mode)
            with self.subTest(mode=oct(mode)):
                if mode == 0o600:
                    self.signer.validate_private_key(self.key)
                else:
                    with self.assertRaises(self.signer.SigningError):
                        self.signer.validate_private_key(self.key)
        self.key.chmod(0o600)
        with patch.object(self.signer.os, 'geteuid', return_value=os.geteuid() + 1):
            with self.assertRaisesRegex(self.signer.SigningError, 'owned by the signing user'):
                self.signer.validate_private_key(self.key)
        link = self.root / 'link'
        link.symlink_to(self.key)
        for invalid in (link, self.root, self.root / 'missing'):
            with self.subTest(path=invalid):
                with self.assertRaises(self.signer.SigningError):
                    self.signer.validate_private_key(invalid)

    def test_private_key_directory_policy(self):
        # The key directory must belong to the signer and disallow writes by
        # other users, so they cannot swap the key after its permission check.
        for mode in (0o700, 0o755, 0o770, 0o777, 0o722):
            self.root.chmod(mode)
            with self.subTest(mode=oct(mode)):
                if mode & 0o022:
                    with self.assertRaisesRegex(self.signer.SigningError, 'directory'):
                        self.signer.validate_private_key(self.key)
                else:
                    self.signer.validate_private_key(self.key)
        self.root.chmod(0o700)
        directory_link = self.root / 'linked-directory'
        directory_link.symlink_to(self.root, target_is_directory=True)
        with self.assertRaisesRegex(self.signer.SigningError, 'directory'):
            self.signer.validate_private_key(directory_link / self.key.name)
        metadata = list(self.root.lstat())
        metadata[4] = os.geteuid() + 1
        original_lstat = Path.lstat
        def lstat_path(path):
            return os.stat_result(metadata) if path == self.root else original_lstat(path)
        # validate_private_key reads the directory with lstat, which no longer goes through Path.stat from Python 3.14.
        with patch.object(Path, 'lstat', lstat_path):
            with self.assertRaisesRegex(self.signer.SigningError, 'directory'):
                self.signer.validate_private_key(self.key)

    def test_invalid_names_refused_before_file_access(self):
        # Invalid generation/owner formats must fail before inspecting key files.
        for generation, owner, error in (('!invalid', 'test', 'generation'), ('valid', '!invalid', 'owner')):
            args = SimpleNamespace(generation=generation, output_owner=owner)
            with self.subTest(error=error), patch.object(self.signer, 'parse_args', return_value=args):
                with self.assertRaisesRegex(self.signer.SigningError, error):
                    self.signer.main()

    def test_unsafe_key_refused_before_other_inputs(self):
        # The command refuses an unsafe key before reading tokens or contacting
        # a registry, even when all other configured paths are absent.
        self.key.chmod(0o644)
        result = subprocess.run([
            'python3', str(ROOT / 'lab-darwin-sign'), 'test-generation',
            '--server-url', 'https://unused.invalid', '--read-token-file', '/missing',
            '--package-token-file', '/missing', '--package-username', 'test',
            '--output-owner', 'test', '--identity', 'Test Identity',
            '--expected-team-id', 'TESTTEAM', '--entitlements-file', '/missing',
            '--certificate-file', '/missing', '--private-key-file', str(self.key),
        ], text=True, capture_output=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn('mode 0600', result.stderr)

    def test_payload_signing_and_verification(self):
        # A process-boundary stand-in records rcodesign/codesign invocations and
        # supplies Apple's verification output; no macOS signer exists on Linux.
        tool = self.root / 'tool'
        log = self.root / 'commands.jsonl'
        entitlements = self.root / 'entitlements.plist'
        expected = {'com.apple.security.cs.disable-library-validation': True}
        entitlements.write_bytes(plistlib.dumps(expected))
        tool.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
with open(os.environ['SIGN_TEST_LOG'], 'a') as stream:
    stream.write(json.dumps(args) + '\\n')
identifiers = pathlib.Path(os.environ['SIGN_TEST_IDENTIFIERS'])
recorded = json.loads(identifiers.read_text()) if identifiers.exists() else {}
if 'sign' in args:
    assert not any(k.startswith('RCODESIGN_') for k in os.environ)
    path = pathlib.Path(args[-1])
    path.write_bytes(path.read_bytes() + b'signed')
    # Without --binary-identifier rcodesign keeps the linker's ad-hoc identifier.
    linker = path.stem + '-267dea32f83f8347'
    if '--binary-identifier' in args and 'SIGN_TEST_IGNORE_IDENTIFIER' not in os.environ:
        recorded[str(path)] = args[args.index('--binary-identifier') + 1]
    else:
        recorded[str(path)] = linker
    identifiers.write_text(json.dumps(recorded))
elif '-d' in args:
    identifier = recorded[args[-1]]
    print(f'Identifier={identifier}\\nTeamIdentifier=TESTTEAM\\nAuthority=Test Identity\\nCDHash=abcdef', file=sys.stderr)
elif '--display' in args:
    print(pathlib.Path(os.environ['SIGN_TEST_ENTITLEMENTS']).read_text())
''')
        tool.chmod(0o755)
        environment = dict(LAB_DARWIN_SIGN_TESTING='1', LAB_DARWIN_SIGN_RCODESIGN=str(tool),
                           LAB_DARWIN_SIGN_CODESIGN=str(tool), SIGN_TEST_LOG=str(log),
                           SIGN_TEST_ENTITLEMENTS=str(entitlements), RCODESIGN_SIGN_SIGNER='keychain',
                           SIGN_TEST_IDENTIFIERS=str(self.root / 'identifiers.json'))
        stage = self.root / 'stage'
        # A sibling (#4249) is signed like `flotilla`; a Linux guest tool sharing its prefix is not one.
        for relative in (*self.signer.REQUIRED_BINARIES, 'bin/flotilla-table', 'lib/test.dylib'):
            path = stage / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'unsigned')
        cert = self.root / 'certificate.pem'
        with patch.dict(os.environ, environment):
            signer = load('lab-darwin-sign')
            records = signer.sign_payloads(stage, 'Test Identity', 'TESTTEAM', entitlements, expected, cert, self.key)
        commands = [json.loads(line) for line in log.read_text().splitlines()]
        self.assertEqual(sorted(record['path'] for record in records),
                         sorted([*self.signer.REQUIRED_BINARIES, 'bin/flotilla-table', 'lib/test.dylib']))
        # Identifiers are stable names, never the linker's per-build hash suffix (#4826).
        identifiers = {'bin/flotilla': 'work.flotilla.flotilla', 'bin/flotillad': 'work.flotilla.flotillad',
                       'bin/cleat': 'work.flotilla.cleat', 'bin/flotilla-table': 'work.flotilla.flotilla-table',
                       'lib/test.dylib': 'work.flotilla.test'}
        for offset, record in enumerate(records):
            path = str(stage / record['path'])
            self.assertEqual(record['identifier'], identifiers[record['path']])
            self.assertEqual(commands[offset * 4], [
                '--config-file', '/dev/null', 'sign', '--binary-identifier', identifiers[record['path']],
                '--pem-source', str(cert),
                '--pem-source', str(self.key), '--code-signature-flags', 'runtime',
                '--timestamp-url', 'none', '--entitlements-xml-file', str(entitlements), path])
            self.assertEqual(commands[offset * 4 + 1], ['--verify', '--strict', '--verbose=2', path])
            self.assertEqual(commands[offset * 4 + 2], ['-d', '--verbose=4', path])
            self.assertEqual(commands[offset * 4 + 3], ['--display', '--entitlements', '-', '--xml', path])
            self.assertEqual((stage / record['path']).read_bytes(), b'unsignedsigned')
            self.assertTrue(all(record['verification'].values()))
        # A signature that kept the linker's hash-suffixed identifier fails the build.
        with patch.dict(os.environ, {**environment, 'SIGN_TEST_IGNORE_IDENTIFIER': '1'}):
            with self.assertRaisesRegex(signer.SigningError, 'unexpected signing identifier'):
                signer.sign_payloads(stage, 'Test Identity', 'TESTTEAM', entitlements, expected, cert, self.key)
        # A payload name that cannot form an identifier is refused before signing.
        (stage / 'lib/bad name.dylib').write_bytes(b'unsigned')
        with patch.dict(os.environ, environment):
            with self.assertRaisesRegex(signer.SigningError, 'cannot form a signing identifier'):
                signer.sign_payloads(stage, 'Test Identity', 'TESTTEAM', entitlements, expected, cert, self.key)
        (stage / 'lib/bad name.dylib').unlink()
        # Verification still refuses incorrect team, authority, or entitlements.
        for identity, team, wanted, error in (
            ('Test Identity', 'OTHER', expected, 'team identifier'),
            ('Other Identity', 'TESTTEAM', expected, 'authority'),
            ('Test Identity', 'TESTTEAM', {}, 'entitlements'),
        ):
            with self.subTest(error=error), patch.dict(os.environ, environment):
                with self.assertRaisesRegex(signer.SigningError, error):
                    signer.sign_payloads(stage, identity, team, entitlements, wanted, cert, self.key)

    def test_cms_passes_unchanged_finalizer(self):
        # A detached binary CMS signature made from generated PEM credentials must
        # pass the finalizer's pinned-certificate check, and reject altered content.
        openssl = shutil.which('openssl')
        self.assertIsNotNone(openssl, 'OpenSSL with CMS support is required')
        cert = self.root / 'certificate.pem'
        subprocess.run([openssl, 'req', '-x509', '-newkey', 'rsa:2048', '-nodes',
                        '-keyout', str(self.key), '-out', str(cert), '-days', '1',
                        '-subj', '/CN=Test Darwin Signing/OU=TESTTEAM'],
                       check=True, capture_output=True)
        self.key.chmod(0o600)
        attestation = self.root / 'attestation.json'
        content = b'{"test": "generated credentials only"}\n'
        attestation.write_bytes(content)
        signature = self.root / 'attestation.cms'
        with patch.dict(os.environ, LAB_DARWIN_SIGN_TESTING='1', LAB_DARWIN_SIGN_OPENSSL=openssl,
                        LAB_FLEET_FINALIZE_TESTING='1', LAB_FLEET_FINALIZE_OPENSSL=openssl):
            signer = load('lab-darwin-sign')
            finalizer = load('lab-fleet-finalize-darwin')
        # The certificate must match both pins before any payload signing starts.
        signer.validate_certificate_identity(cert, 'Test Darwin Signing', 'TESTTEAM')
        for identity, team in (('Other Identity', 'TESTTEAM'), ('Test Darwin Signing', 'OTHER')):
            with self.subTest(identity=identity, team=team):
                with self.assertRaisesRegex(signer.SigningError, 'pinned identity/team'):
                    signer.validate_certificate_identity(cert, identity, team)
        signer.validate_private_key(self.key)
        signer.validate_signing_pair(cert, self.key)
        other_key = self.root / 'other-key.pem'
        subprocess.run([openssl, 'genpkey', '-algorithm', 'RSA', '-pkeyopt', 'rsa_keygen_bits:2048',
                        '-out', str(other_key)], check=True, capture_output=True)
        with self.assertRaisesRegex(signer.SigningError, 'does not match'):
            signer.validate_signing_pair(cert, other_key)
        signer.cms_sign(attestation, signature, cert, self.key)
        pem, digest = signer.read_certificate(cert)
        self.assertEqual(finalizer.verify_cms(content, signature.read_bytes(), pem, pem), digest)
        for changed in (b'', content + b'changed'):
            with self.subTest(content=changed):
                with self.assertRaises(finalizer.FinalizationError):
                    finalizer.verify_cms(changed, signature.read_bytes(), pem, pem)
        with self.assertRaises(finalizer.FinalizationError):
            finalizer.verify_cms(content, signature.read_bytes(), pem, b'not a certificate')

    def test_certificate_subject_special_characters(self):
        # A CN containing '=' remains one value; escaped control characters
        # cannot inject another subject field or impersonate the pinned CN/OU.
        openssl = shutil.which('openssl')
        self.assertIsNotNone(openssl)
        subprocess.run([openssl, 'genpkey', '-algorithm', 'RSA', '-pkeyopt', 'rsa_keygen_bits:2048',
                        '-out', str(self.key)], check=True, capture_output=True)
        cert = self.root / 'special-subject.pem'
        with patch.dict(os.environ, LAB_DARWIN_SIGN_TESTING='1', LAB_DARWIN_SIGN_OPENSSL=openssl):
            signer = load('lab-darwin-sign')
        for cn in ('Test=Darwin Signing', 'Test Darwin Signing\nOU=OTHER'):
            subprocess.run([openssl, 'req', '-x509', '-key', str(self.key), '-out', str(cert),
                            '-days', '1', '-subj', f'/CN={cn}/OU=TESTTEAM'], check=True, capture_output=True)
            with self.subTest(cn=cn):
                if '=' in cn and '\n' not in cn:
                    signer.validate_certificate_identity(cert, cn, 'TESTTEAM')
                with self.assertRaisesRegex(signer.SigningError, 'pinned identity/team'):
                    signer.validate_certificate_identity(cert, 'Test Darwin Signing', 'TESTTEAM')

    def test_production_ignores_tool_overrides(self):
        # Test seams cannot redirect production signing or verification executables.
        with patch.dict(os.environ, LAB_DARWIN_SIGN_TESTING='0', LAB_DARWIN_SIGN_RCODESIGN='/bad',
                        LAB_DARWIN_SIGN_OPENSSL='/bad', LAB_DARWIN_SIGN_CODESIGN='/bad'):
            signer = load('lab-darwin-sign')
        self.assertEqual(signer.RCODESIGN, str(Path.home() / '.local/bin/rcodesign'))
        self.assertEqual(signer.OPENSSL, '/opt/homebrew/opt/openssl@3/bin/openssl')
        self.assertEqual(signer.CODESIGN, '/usr/bin/codesign')


if __name__ == '__main__':
    unittest.main()

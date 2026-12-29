#!/usr/bin/env python3
"""Exercise native/build.sh failure propagation with an isolated fake toolchain."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class BuildFailures(unittest.TestCase):
    def run_build(self, platform, fail_stage, ci=False):
        with tempfile.TemporaryDirectory(prefix='wheelhouse-build-test-') as directory:
            root = Path(directory)
            (root / 'native').mkdir()
            shutil.copy2(ROOT / 'native/build.sh', root / 'native/build.sh')
            (root / 'build').mkdir()
            # A prior successful build must not make a failed rebuild look green.
            (root / 'build/wheelhouse').write_text('previous build')
            (root / 'deps/.tools/ghostty-install/lib/libghostty-vt.dylib.dSYM').mkdir(parents=True)
            # The fake checkouts supply the member manifests read by the build preflight.
            for crate in ('cleat', 'jackstay'):
                manifest = root / 'deps/crates' / crate / 'Cargo.toml'
                manifest.parent.mkdir(parents=True)
                manifest.touch()
            bin_dir = root / 'bin'
            bin_dir.mkdir()
            tool = bin_dir / 'tool'
            tool.write_text(f'#!{sys.executable}\n' + '''
import os
from pathlib import Path
import sys
name = Path(sys.argv[0]).name
stage = name
if name == 'rm':
    stage = 'cleanup-symbols' if '-rf' in sys.argv else 'remove-object'
elif name == 'cp':
    stage = 'copy-symbols'
elif name == 'python3' and any('test-docking.py' in arg for arg in sys.argv):
    stage = 'docking-tests'
elif name == 'cc':
    stage = 'compile' if '-c' in sys.argv else 'link'
with open(os.environ['BUILD_TEST_LOG'], 'a') as log:
    log.write(stage + '\\n')
if stage == os.environ['BUILD_TEST_FAIL']:
    print('injected failure: ' + stage, file=sys.stderr)
    sys.exit(23)
if name == 'uname':
    print(os.environ['BUILD_TEST_PLATFORM'])
elif name == 'rustc':
    print('host: test-target')
elif name == 'git':
    print('test-revision')
elif name == 'python3' and sys.argv[1].endswith('cargo_target.py'):
    print(Path(os.environ['BUILD_TEST_LOG']).parent / 'cargo outputs')
elif name == 'cc':
    Path(sys.argv[sys.argv.index('-o') + 1]).write_text('new ' + stage)
''')
            tool.chmod(0o755)
            for name in ('cc', 'cargo', 'rustc', 'python3', 'uname', 'git',
                         'dsymutil', 'codesign', 'mdimport', 'rm', 'cp', 'otool', 'install_name_tool'):
                (bin_dir / name).symlink_to(tool)
            log = root / 'calls'
            env = {key: value for key, value in os.environ.items()
                   if not key.startswith('WHEELHOUSE_')}
            env.update(CI='true' if ci else 'false', PATH=str(bin_dir) + os.pathsep + os.environ['PATH'],
                       CC=str(bin_dir / 'cc'), BUILD_TEST_LOG=str(log),
                       BUILD_TEST_FAIL=fail_stage, BUILD_TEST_PLATFORM=platform,
                       WHEELHOUSE_CLEAT_DIR=str(root / 'deps'),
                       WHEELHOUSE_JACKSTAY_DIR=str(root / 'deps'))
            result = subprocess.run(['bash', str(root / 'native/build.sh'), 'wheelhouse'],
                                    env=env, capture_output=True, text=True, timeout=10)
            calls = log.read_text().splitlines() if log.exists() else []
            artifact = (root / 'build/wheelhouse').read_text()
            return result, calls, artifact

    def test_failures_stop_the_build(self):
        for platform, stages in (
                ('Linux', ('cargo', 'compile', 'link')),
                ('Darwin', ('cargo', 'install_name_tool', 'compile', 'link', 'dsymutil', 'cleanup-symbols', 'copy-symbols',
                            'codesign'))):
            for stage in stages:
                with self.subTest(platform=platform, stage=stage):
                    result, calls, artifact = self.run_build(platform, stage)
                    self.assertEqual(result.returncode, 23, result.stdout + result.stderr)
                    self.assertEqual(calls[-1], stage, calls)
                    if stage in ('cargo', 'install_name_tool', 'compile', 'link'):
                        self.assertEqual(artifact, 'previous build')

    def test_docking_contract_runs_in_ci_and_propagates_failure(self):
        # Native CI must enforce the docking contract, while a normal developer
        # build introduces no dependency on the test compiler or runner.
        result, calls, artifact = self.run_build('Linux', 'docking-tests', ci=True)
        self.assertEqual(result.returncode, 23, result.stdout + result.stderr)
        self.assertEqual(calls[-1], 'docking-tests')
        self.assertEqual(artifact, 'previous build')
        result, calls, artifact = self.run_build('Linux', 'docking-tests', ci=False)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn('docking-tests', calls)
        self.assertEqual(artifact, 'new link')

    def test_success(self):
        for platform in ('Linux', 'Darwin'):
            with self.subTest(platform=platform):
                result, calls, artifact = self.run_build(platform, '')
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(artifact, 'new link')
                self.assertEqual(calls[-1], 'codesign' if platform == 'Darwin' else 'link')


if __name__ == '__main__':
    unittest.main()

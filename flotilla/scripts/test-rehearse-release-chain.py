#!/usr/bin/env python3
"""The release-chain rehearsal runs each leg with the right program and names each failure (#4862)."""
import importlib.machinery
import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
loader = importlib.machinery.SourceFileLoader('rehearse', str(ROOT / 'scripts/rehearse-release-chain.py'))
spec = importlib.util.spec_from_loader('rehearse', loader)
rehearse = importlib.util.module_from_spec(spec)
loader.exec_module(rehearse)
GENERATION = '20261217T120000Z-r1041-f0eae9b4d0aaa-c0eae9b4d0aaa'


class Recorded:
    """Stands in for the process boundary: records each program and fails the ones it is told to."""

    def __init__(self, failing=()):
        self.calls = []
        self.failing = failing

    def run(self, args, *, env=None):
        args = [str(arg) for arg in args]
        self.calls.append(args)
        return 1 if any(marker in ' '.join(args) for marker in self.failing) else 0


class RehearsalTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.fleet = self.home / 'fleet'
        (self.fleet / 'current').mkdir(parents=True)
        (self.fleet / 'current/install.sh').write_text('#!/bin/sh\n')
        release = self.fleet / 'releases' / GENERATION
        (release / 'bin').mkdir(parents=True)
        (release / 'bin/flotillad').write_text('#!/bin/sh\n')
        (release / '.generation.json').write_text('{}\n')

    def rehearse(self, commands):
        environment = {'FLEET_INSTALL_ROOT': str(self.fleet), 'XDG_CONFIG_HOME': str(self.home / 'config')}
        with mock.patch.dict(os.environ, environment):
            return rehearse.main([GENERATION, '--source-root', str(ROOT), '--project-map-url', 'https://forge/pm.git'],
                                 commands)

    def test_each_leg_runs_with_the_live_installer_and_the_generations_own_cli(self):
        commands = Recorded()
        self.assertEqual(self.rehearse(commands), 0)
        release = self.fleet / 'releases' / GENERATION
        programs = [call[0] for call in commands.calls]
        self.assertEqual(commands.calls[0], [str(self.fleet / 'current/install.sh'), '--canary', GENERATION])
        live = next(call for call in commands.calls if '--from-daemon' in call)
        self.assertEqual(live[:3], [str(release / 'bin/flotillad'), '--socket', str(self.home / 'config/flotilla/run/flotilla.sock')])
        fetch = next(call for call in commands.calls if 'fetch' in call)
        self.assertEqual(fetch[-2:], ['https://forge/pm.git', 'main'])
        project_map = next(call for call in commands.calls if call[0] == str(release / 'bin/flotillad') and '--from-daemon' not in call)
        self.assertTrue(project_map[2].endswith('project-map/flotilla-manifests'), project_map)
        gate = commands.calls[-1]
        self.assertEqual(gate[1:], [str(ROOT / 'scripts/fleet-preroll-checks.py'), GENERATION, '--source-root', str(ROOT),
                                    '--manifest', str(release / '.generation.json')])
        self.assertEqual(programs.count('git'), 3)

    def test_every_leg_runs_and_each_failure_is_named(self):
        commands = Recorded(failing=('--canary', 'fleet-preroll-checks'))
        with mock.patch('sys.stderr') as stderr:
            self.assertEqual(self.rehearse(commands), 1)
        written = ''.join(call.args[0] for call in stderr.write.call_args_list)
        self.assertIn(f'{GENERATION} must not roll: old-installer, release-hosts failed', written)
        self.assertTrue(any('--from-daemon' in call for call in commands.calls), 'a failed leg stopped the others')

    def test_an_unstaged_generation_fails_the_legs_that_need_it(self):
        (self.fleet / 'releases' / GENERATION / 'bin/flotillad').unlink()
        (self.fleet / 'releases' / GENERATION / '.generation.json').unlink()
        commands = Recorded()
        with mock.patch('sys.stderr') as stderr:
            self.assertEqual(self.rehearse(commands), 1)
        written = ''.join(call.args[0] for call in stderr.write.call_args_list)
        self.assertIn('live-store, project-map, release-hosts failed', written)
        self.assertEqual(len(commands.calls), 1)


if __name__ == '__main__':
    unittest.main()

"""The trial fleet's own decisions (#4165), without building or starting anything.

Run: python3 -m unittest scripts.tests.test_trial_fleet
"""
import importlib.machinery
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from unittest import mock

SCRIPT = Path(__file__).resolve().parent.parent / 'trial-fleet'
loader = importlib.machinery.SourceFileLoader('trial_fleet', str(SCRIPT))
spec = importlib.util.spec_from_loader('trial_fleet', loader)
trial = importlib.util.module_from_spec(spec)
loader.exec_module(trial)


class ProviderConfigTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def config(self, text):
        path = self.root / 'drydock.toml'
        path.write_text(text)
        return path

    def test_the_default_is_the_local_module_below_the_trial_root(self):
        text, daemon, instance, image, local_root, drydock = trial.provider_config(None, self.root)
        self.assertEqual((instance, image, local_root, drydock), ('local', trial.LOCAL_IMAGE, self.root / 'vessels', trial.TRIAL_DRYDOCK))
        self.assertEqual(tomllib.loads(text)['providers']['local']['module'], 'local')
        self.assertEqual(tomllib.loads(daemon)['drydock']['drydockd'],
                         [{'socket': str(self.root / 'drydock/run/drydock.sock'), 'publication': trial.TRIAL_DRYDOCK}])

    def test_any_one_provider_is_taken_as_written_without_naming_its_module(self):
        text = '[providers.anything]\nmodule = "some-module"\nimage = "base@sha256:' + 'a' * 64 + '"\n'
        written, daemon, instance, image, local_root, drydock = trial.provider_config(self.config(text), self.root)
        self.assertEqual((instance, image, local_root, drydock), ('anything', 'base@sha256:' + 'a' * 64, None, trial.TRIAL_DRYDOCK))
        self.assertEqual(tomllib.loads(written), tomllib.loads(text))
        self.assertEqual(tomllib.loads(daemon)['drydock']['drydockd'][0]['publication'], trial.TRIAL_DRYDOCK)

    def test_flotillas_table_moves_to_daemon_toml_keeping_its_publication(self):
        flotilla = ('[flotilla]\npublication = { scope = "drydock:lab", name = "drydock/feta" }\n'
                    '[flotilla.provider.anything]\ncapture = { purser = "purser:lab" }\n')
        text = '[providers.anything]\nmodule = "m"\nimage = "base@sha256:' + 'a' * 64 + '"\n'
        written, daemon, _, _, _, drydock = trial.provider_config(self.config(flotilla + text), self.root)
        lab = {'scope': 'drydock:lab', 'name': 'drydock/feta'}
        self.assertEqual((tomllib.loads(written), drydock), (tomllib.loads(text), lab))
        self.assertEqual(tomllib.loads(daemon)['drydock'], {
            'drydockd': [{'socket': str(self.root / 'drydock/run/drydock.sock'), 'publication': lab}],
            'provider': {'anything': {'capture': {'purser': 'purser:lab'}}}})

    def test_a_configuration_must_name_one_provider_or_select_one_with_a_pinned_image(self):
        pinned = 'image = "base@sha256:' + 'a' * 64 + '"\n'
        for text in ['', '[providers.a]\nmodule = "m"\n' + pinned + '[providers.b]\nmodule = "m"\n' + pinned,
                     '[providers.a]\nmodule = "m"\nimage = "base:latest"\n', '[providers.a\n']:
            with self.subTest(text=text), self.assertRaises(trial.TrialFailure):
                trial.provider_config(self.config(text), self.root)
        with self.assertRaises(trial.TrialFailure):
            trial.provider_config(self.config('[providers.a]\nmodule = "m"\n' + pinned), self.root, 'b')

    def test_an_operators_config_with_several_providers_runs_the_selected_one_with_the_given_image(self):
        image = 'rust@sha256:' + 'b' * 64
        text = '[providers.daytona]\nmodule = "daytona"\n[providers.namespace]\nmodule = "namespace"\n'
        written, _, instance, chosen, local_root, _ = trial.provider_config(self.config(text), self.root, 'daytona', image)
        self.assertEqual((instance, chosen, local_root), ('daytona', image, None))
        self.assertEqual(tomllib.loads(written), tomllib.loads(text))

    def test_a_local_provider_needs_an_absolute_root_to_be_checked_at_teardown(self):
        pinned = 'image = "base@sha256:' + 'a' * 64 + '"\n'
        with self.assertRaises(trial.TrialFailure):
            trial.provider_config(self.config('[providers.l]\nmodule = "local"\n' + pinned), self.root)
        _, _, _, _, local_root, _ = trial.provider_config(
            self.config(f'[providers.l]\nmodule = "local"\n{pinned}settings = {{ root = "{self.root}/v" }}\n'), self.root)
        self.assertEqual(local_root, self.root / 'v')

    def test_a_composed_image_needs_no_named_image(self):
        text = '[providers.daytona]\nmodule = "daytona"\n'
        _, _, instance, image, _, _ = trial.provider_config(self.config(text), self.root, composed=True)
        self.assertEqual((instance, image), ('daytona', None))


class ImageCacheConfigTest(unittest.TestCase):
    def test_an_image_cache_names_its_repository_and_an_existing_token_file(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        token = Path(directory.name) / 'token'
        token.write_text('secret')
        path = Path(directory.name) / 'cache.toml'
        complete = f'repository = "registry.example/flotilla/crew-images"\nusername = "builder"\ntoken = "{token}"\n'
        path.write_text(complete)
        self.assertEqual(trial.image_cache_config(path)['token'], str(token))
        for broken in [complete.replace(str(token), str(token) + '-missing'), complete.replace('username = "builder"\n', '')]:
            path.write_text(broken)
            with self.subTest(text=broken), self.assertRaises(trial.TrialFailure):
                trial.image_cache_config(path)


class DesignationTest(unittest.TestCase):
    # `manifest apply` refuses a designation with no fleet or no homes (#5372).
    def test_it_names_the_fleet_and_one_home_with_or_without_tender(self):
        with tempfile.TemporaryDirectory() as directory:
            tender = Path(directory, 'tender')
            tender.write_text('#!/bin/sh\nprintf \'{"key":"%064d","fingerprint":"%064d"}\' 1 2\n')
            tender.chmod(0o755)
            for path, home in ((directory, f'{2:064d}'), ('', trial.NO_TENDER_HOME)):
                with self.subTest(path), mock.patch.dict(os.environ, {'PATH': f'{path}:/bin' if path else '/nonexistent'}):
                    spec = trial.designation_spec({'repository': 'registry.test/crew'}, trial.trial_home())
                    self.assertEqual((spec['fleet'], spec['homes']), ('trial', [home]))


class ForgeConfigTest(unittest.TestCase):
    def test_a_real_forge_names_its_repository_and_absolute_identity_tokens(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = Path(directory.name) / 'forge.toml'
        complete = ('service_url = "https://forge.example"\nforge_id = "lab"\nrepository = "lab/trial"\n'
                    'push_url = "git@forge.example:lab/trial"\nissue_token = "/t/issue"\n'
                    'daemon = { login = "d", token = "/t/daemon" }\ncrew = { login = "c", token = "/t/crew" }\n')
        path.write_text(complete)
        self.assertEqual(trial.forge_config(path)['crew'], {'login': 'c', 'token': '/t/crew'})
        for broken in [complete.replace('/t/crew', 't/crew'), complete.replace('https://', 'http://'),
                       complete.replace('lab/trial"\n', 'trial"\n'), complete.replace('issue_token = "/t/issue"\n', '')]:
            path.write_text(broken)
            with self.subTest(text=broken), self.assertRaises(trial.TrialFailure):
                trial.forge_config(path)


class EndPointTest(unittest.TestCase):
    def test_a_failure_is_reported_at_the_end_point_after_the_last_reached(self):
        self.assertEqual([trial.next_end_point(reached) for reached in (None, 'provisioned', 'attached', 'landed')],
                         ['provisioned', 'attached', 'landed', 'landed'])


class WorkflowTest(unittest.TestCase):
    # #4278: a workflow without `exit` is a standing convoy, which nothing
    # settles, so the trial convoy stalled as it entered Landing. The trial's
    # workflow lands on its pull request's world terminal, as the stock one does.
    def test_the_trial_workflow_lands_on_its_pull_requests_world_terminal(self):
        for until in trial.END_POINTS:
            spec = trial.workflow_spec(until)
            self.assertEqual(spec.get('exit'), {'merged': '$cr.state == merged', 'closed-unmerged': '$cr.state == closed'}, until)
            self.assertEqual(spec['vessels'][0]['crew'][0].get('deliverer', False), until == 'landed', until)


class TeardownTest(unittest.TestCase):
    def test_vessel_state_is_named_by_the_trials_own_convoys_and_environments(self):
        import hashlib
        digest = hashlib.sha256(b'env-convoy-x-work').hexdigest()[:16]
        base = trial.CONTAINED_BASE
        self.assertEqual(trial.vessel_state({'convoy-x'}, {'env-convoy-x-work'}), [
            base / 'crew-sockets' / digest, base / 'vessel-layers' / digest,
            base / 'agent-homes/requesters/convoy-x', base / 'agent-material/requesters/convoy-x'])
        self.assertEqual(trial.vessel_state(set(), set()), [])

    def test_a_shared_local_root_gives_up_only_what_this_trial_made(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(trial.remove_tree, root)
        for name, label in [('local-ours', 'env-convoy-a-work'), ('local-theirs', 'env-convoy-b-work')]:
            (root / name).mkdir()
            (root / name / 'environment.json').write_text(f'{{"label": "{label}"}}')
        (root / 'convoy-a-work').mkdir()
        (root / 'unrelated').mkdir()
        self.assertEqual(trial.local_leftovers(root, {'env-convoy-a-work'}, own=False), [root / 'convoy-a-work', root / 'local-ours'])
        self.assertEqual(len(trial.local_leftovers(root, set(), own=True)), 4)

    def test_a_tree_with_read_only_directories_is_removed(self):
        root = Path(tempfile.mkdtemp())
        (root / 'store/tree').mkdir(parents=True)
        (root / 'store/tree/file').write_text('frozen')
        for directory in (root / 'store/tree', root / 'store'):
            directory.chmod(0o555)
        self.assertTrue(trial.remove_tree(root))
        self.assertFalse(root.exists())

    def test_every_process_carrying_the_trial_marker_is_stopped_and_no_other(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(trial.remove_tree, root)
        # Not a system binary: macOS hides a platform binary's environment from ps.
        sleeper = [sys.executable, '-c', 'import time; time.sleep(60)']
        marked = subprocess.Popen(sleeper, env={**os.environ, trial.MARKER: str(root)}, start_new_session=True)
        other = subprocess.Popen(sleeper, env={**os.environ, trial.MARKER: str(root) + '-other'})
        self.addCleanup(other.kill)
        deadline = time.monotonic() + 5
        while marked.pid not in trial.marked_processes(root) and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertEqual(trial.sweep(root), [])
        self.assertIsNotNone(marked.wait(timeout=5))
        self.assertIsNone(other.poll())


if __name__ == '__main__':
    sys.exit(unittest.main())

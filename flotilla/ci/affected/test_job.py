"""Exercise shared CI selection through real Git/Cargo (Python >=3.11; CI pins 3.12)."""
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest


def repository_pin(script):
    """The compiler pin: the nearest rust-toolchain.toml above this repository's ci/ (the
    repository root here, the tree root in the monorepo tree, #4791)."""
    pin = next(directory / 'rust-toolchain.toml' for directory in script.parents[2:]
               if (directory / 'rust-toolchain.toml').is_file())
    return tomllib.loads(pin.read_text())['toolchain']['channel']


class JobSelection(unittest.TestCase):
    def test_selection_keeps_full_coverage_unless_pr_inputs_are_unaffected(self):
        # Generate event, stack, label/error and changed-input boundaries. Only
        # ordinary PRs with no Rust inputs skip; main and stack tops stay full.
        script = Path(__file__).with_name('select-job.sh').resolve()
        selector = Path(__file__).with_name('selection.py').resolve()
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as runner_temp:
            root = Path(directory)
            (root / 'ci/affected').mkdir(parents=True)
            (root / 'ci/affected/selection.py').write_text(selector.read_text())
            (root / 'Cargo.toml').write_text('[package]\nname="fixture"\nversion="0.1.0"\nedition="2024"\n')
            # Cargo must resolve the repository compiler pin, as it does in CI;
            # optional components/targets are installed by the setup action.
            pin = repository_pin(script)
            (root / 'rust-toolchain.toml').write_text(f'[toolchain]\nchannel="{pin}"\nprofile="minimal"\n')
            (root / 'src').mkdir()
            (root / 'src/lib.rs').write_text('')
            (root / 'bin').mkdir()
            gh = root / 'bin/gh'
            # Substitute only the external GitHub CLI boundary (labels/errors).
            gh.write_text('#!/bin/sh\nprintf "%s\\n" "$TEST_LABEL"\nexit "$TEST_GH_EXIT"\n')
            gh.chmod(0o755)

            def git(*args):
                subprocess.run(['git', *args], cwd=root, check=True, capture_output=True)

            subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=root, check=True, capture_output=True)
            git('init', '-q')
            git('config', 'user.name', 'CI fixture')
            git('config', 'user.email', 'ci@example.invalid')
            git('add', '.')
            git('commit', '-qm', 'base')
            for path in ('README.md', 'src/lib.rs'):
                (root / path).write_text('// changed\n')
                git('add', path)
                git('commit', '-qm', path)
                for event, stack, label, error, expected in (
                    ('pull_request', 'null', '', '0', 'none' if path == 'README.md' else '-p fixture'),
                    ('push', 'null', '', '0', 'all'),
                    ('merge_group', 'null', '', '0', 'all'),
                    ('pull_request', 'null', 'ci:full', '0', 'all'),
                    ('pull_request', 'null', '', '1', 'all'),
                    ('pull_request', '{}', '', '0', 'all'),
                    ('pull_request', '{"position":2,"size":2}', '', '0', 'all'),
                    ('pull_request', '{"position":1,"size":2}', '', '0', 'none' if path == 'README.md' else '-p fixture'),
                ):
                    with self.subTest(path=path, event=event, stack=stack, label=label, error=error):
                        output = Path(runner_temp) / 'output'
                        output.write_text('')
                        env = dict(os.environ, EVENT=event, STACK=stack, PR='1', GITHUB_REPOSITORY='fixture/repo',
                                   TEST_LABEL=label, TEST_GH_EXIT=error, RUNNER_TEMP=runner_temp,
                                   GITHUB_OUTPUT=str(output), PATH=str(root / 'bin') + os.pathsep + os.environ['PATH'])
                        subprocess.run(['bash', str(script)], cwd=root, env=env, check=True, capture_output=True)
                        self.assertEqual(output.read_text(), f'selection={expected}\n')

    def test_in_the_monorepo_tree_selection_covers_only_its_project(self):
        # #4791: run from a project directory of the tree, every selection is narrowed to that
        # project's packages: `all` names them, and another project's change selects none.
        script = Path(__file__).with_name('select-job.sh').resolve()
        selector = Path(__file__).with_name('selection.py').resolve()
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as runner_temp:
            root = Path(directory)
            (root / 'Cargo.toml').write_text('[workspace]\nresolver = "3"\nmembers = ["flotilla", "cleat/crates/cleat"]\n')
            (root / 'rust-toolchain.toml').write_text(f'[toolchain]\nchannel="{repository_pin(script)}"\nprofile="minimal"\n')
            for directory_name, name in (('flotilla', 'flotilla'), ('cleat/crates/cleat', 'cleat')):
                package = root / directory_name
                (package / 'src').mkdir(parents=True)
                (package / 'src/lib.rs').write_text('')
                (package / 'Cargo.toml').write_text(f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2024"\n')
            (root / 'flotilla/ci/affected').mkdir(parents=True)
            (root / 'flotilla/ci/affected/selection.py').write_text(selector.read_text())
            # The external GitHub CLI boundary: no labels.
            (root / 'bin').mkdir()
            (root / 'bin/gh').write_text('#!/bin/sh\nexit 0\n')
            (root / 'bin/gh').chmod(0o755)

            def git(*args):
                subprocess.run(['git', *args], cwd=root, check=True, capture_output=True)

            subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=root, check=True, capture_output=True)
            git('init', '-q')
            git('config', 'user.name', 'CI fixture')
            git('config', 'user.email', 'ci@example.invalid')
            git('add', '.')
            git('commit', '-qm', 'base')
            for path, event, expected in (('cleat/crates/cleat/src/lib.rs', 'push', '-p flotilla'),
                                          ('cleat/crates/cleat/src/lib.rs', 'pull_request', 'none'),
                                          ('flotilla/src/lib.rs', 'pull_request', '-p flotilla')):
                with self.subTest(path=path, event=event):
                    (root / path).write_text(f'// changed for {event}\n')
                    git('commit', '-qam', f'{path} for {event}')
                    output = Path(runner_temp) / 'output'
                    output.write_text('')
                    env = dict(os.environ, EVENT=event, STACK='null', PR='1', GITHUB_REPOSITORY='fixture/repo',
                               RUNNER_TEMP=runner_temp, GITHUB_OUTPUT=str(output),
                               PATH=str(root / 'bin') + os.pathsep + os.environ['PATH'])
                    subprocess.run(['bash', str(script)], cwd=root / 'flotilla', env=env, check=True, capture_output=True,
                                   timeout=300)
                    self.assertEqual(output.read_text(), f'selection={expected}\n')

    def test_a_project_gate_against_a_base_runs_only_for_its_changes(self):
        # #4859: the lab Forgejo mirror gates its workflows on a push's previous head (BASE). A
        # project runs when the commits since BASE changed its inputs or its own workflow, and
        # every project runs without a BASE outside pull requests, for an all-zero BASE (a new
        # branch) and for a BASE that cannot be fetched.
        script = Path(__file__).with_name('select-project.sh').resolve()
        selector = Path(__file__).with_name('selection.py').resolve()
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as runner_temp:
            root = Path(directory)
            (root / 'Cargo.toml').write_text('[workspace]\nresolver = "3"\nmembers = ["flotilla", "cleat/crates/cleat"]\n')
            (root / 'rust-toolchain.toml').write_text(f'[toolchain]\nchannel="{repository_pin(script)}"\nprofile="minimal"\n')
            for directory_name, name in (('flotilla', 'flotilla'), ('cleat/crates/cleat', 'cleat')):
                package = root / directory_name
                (package / 'src').mkdir(parents=True)
                (package / 'src/lib.rs').write_text('')
                (package / 'Cargo.toml').write_text(f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2024"\n')
            (root / 'flotilla/ci/affected').mkdir(parents=True)
            (root / 'flotilla/ci/affected/selection.py').write_text(selector.read_text())
            (root / 'flotilla/ci/affected/select-project.sh').write_text(script.read_text())

            def git(*args):
                return subprocess.run(['git', *args], cwd=root, check=True, capture_output=True, text=True).stdout.strip()

            subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=root, check=True, capture_output=True)
            git('init', '-q')
            git('config', 'user.name', 'CI fixture')
            git('config', 'user.email', 'ci@example.invalid')
            git('add', '.')
            git('commit', '-qm', 'base')

            def change(path):
                before = git('rev-parse', 'HEAD')
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(f'# changed {path}\n')
                git('add', path)
                git('commit', '-qm', path)
                return before

            flotilla_only = change('flotilla/src/lib.rs')
            cleat_source = change('cleat/crates/cleat/src/lib.rs')
            cleat_workflow = change('.forgejo/workflows/cleat-ci.yml')
            for event, base, expected in (
                ('push', None, 'true'),
                ('push', '', 'true'),
                ('push', flotilla_only, 'true'),  # the range holds the cleat changes too
                ('push', git('rev-parse', 'HEAD~1'), 'true'),  # cleat's own workflow
                ('push', git('rev-parse', 'HEAD~2'), 'true'),  # cleat's source
                ('push', '0' * 40, 'true'),
                ('push', 'f' * 40, 'true'),  # not in the clone, no origin to fetch it from
                ('push', 'not-a-commit', 'true'),
                ('pull_request', git('rev-parse', 'HEAD~2'), 'true'),
            ):
                with self.subTest(event=event, base=base):
                    self.assertEqual(self.gate(root, runner_temp, event, base), expected)
            # A range that holds only flotilla's change leaves cleat unselected.
            git('checkout', '-q', '--detach', cleat_source)
            self.assertEqual(self.gate(root, runner_temp, 'push', flotilla_only), 'false')
            self.assertEqual(self.gate(root, runner_temp, 'pull_request', flotilla_only), 'false')
            git('checkout', '-q', '--detach', cleat_workflow)
            self.assertEqual(self.gate(root, runner_temp, 'push', cleat_source), 'true')

    @staticmethod
    def gate(root, runner_temp, event, base):
        output = Path(runner_temp) / 'output'
        output.write_text('')
        env = dict(os.environ, EVENT=event, GITHUB_OUTPUT=str(output))
        env.pop('BASE', None)
        if base is not None:
            env['BASE'] = base
        subprocess.run(['bash', 'flotilla/ci/affected/select-project.sh', 'cleat'], cwd=root, env=env, check=True,
                       capture_output=True, timeout=300)
        return dict(line.split('=', 1) for line in output.read_text().splitlines())['selected']

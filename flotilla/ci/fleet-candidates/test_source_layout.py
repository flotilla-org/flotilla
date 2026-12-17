"""Which layout a checkout has decides how candidates are built and gated (#4791)."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import source_layout

TOOL = Path(__file__).with_name('source_layout.py')


def touch(root, *names):
    for name in names:
        path = Path(root) / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('')


def tree(root):
    touch(root, 'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'flotilla/Cargo.toml', 'cleat/crates/cleat/Cargo.toml')
    return Path(root)


class SourceLayout(unittest.TestCase):
    def test_a_tree_holds_flotilla_beside_cleat_under_one_workspace(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            self.assertTrue(source_layout.is_tree(root))
            self.assertEqual(source_layout.tree_of(root / 'flotilla'), root.resolve())
            # The tree root is not itself a flotilla project directory.
            self.assertIsNone(source_layout.tree_of(root))

    def test_flotillas_own_repository_is_not_a_tree(self):
        with tempfile.TemporaryDirectory() as directory:
            repository = Path(directory) / 'flotilla'
            touch(repository, 'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'crates/flotilla-core/Cargo.toml')
            (repository / '.git').mkdir()
            self.assertFalse(source_layout.is_tree(repository))
            self.assertIsNone(source_layout.tree_of(repository))

    def test_side_by_side_clones_are_not_a_tree(self):
        # A flotilla clone beside a cleat clone, under a directory that happens
        # to hold a Cargo.toml, is still flotilla's own repository.
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            (root / 'flotilla/.git').mkdir()
            self.assertIsNone(source_layout.tree_of(root / 'flotilla'))

    def test_each_tree_marker_is_required(self):
        for missing in ('Cargo.toml', 'flotilla/Cargo.toml', 'cleat'):
            with self.subTest(missing=missing), tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                path = root / missing
                if path.is_dir():
                    for child in sorted(path.rglob('*'), reverse=True):
                        child.unlink() if child.is_file() else child.rmdir()
                    path.rmdir()
                else:
                    path.unlink()
                self.assertFalse(source_layout.is_tree(root))
                self.assertIsNone(source_layout.tree_of(root / 'flotilla'))

    def test_command_line(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            run = lambda *args: subprocess.run([sys.executable, str(TOOL), *map(str, args)], capture_output=True, text=True)
            self.assertEqual(run('is-tree', root).returncode, 0)
            self.assertEqual(run('is-tree', root / 'flotilla').returncode, 1)
            found = run('tree-of', root / 'flotilla')
            self.assertEqual((found.returncode, found.stdout), (0, f'{root.resolve()}\n'))
            (root / 'flotilla/.git').mkdir()
            self.assertEqual(run('tree-of', root / 'flotilla').returncode, 1)


if __name__ == '__main__':
    unittest.main()

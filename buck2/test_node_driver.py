"""toolchains/node/node.py's install keeps every loop out of buck-out (#5156).

    python3 -m unittest discover -s buck2 -p test_node_driver.py
"""
import argparse
import os
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "toolchains" / "node"))
import node  # noqa: E402


def loops(root):
    """The links under `root` that lead back to a directory above them, as a
    walk that follows links, as Buck's file watcher's does, meets them."""
    found = []

    def walk(directory, above):
        for entry in os.scandir(directory):
            if entry.is_dir():
                real = os.path.realpath(entry.path)
                if real in above:
                    found.append(entry.path)
                else:
                    walk(entry.path, above | {real})

    walk(root, {os.path.realpath(root)})
    return found


class Install(unittest.TestCase):
    def test_no_loop_is_reachable_from_buck_out_while_pnpm_installs(self):
        with tempfile.TemporaryDirectory() as temp:
            buck_out = pathlib.Path(temp, "buck-out")
            scratch, store, lockfile = buck_out / "tmp", buck_out / "store", pathlib.Path(temp, "lockfile")
            for directory in (scratch, store / "v10" / "files", lockfile / "consumer"):
                directory.mkdir(parents=True)
            (store / "v10" / "files" / "blob").write_text("a package's file")
            for manifest in (lockfile / "package.json", lockfile / "consumer" / "package.json"):
                manifest.write_text("{}")
            seen = []

            def pnpm(_env, project, *argv):
                # As pnpm leaves them: a workspace package linked from its
                # consumer inside it, and the project linked from the store.
                writable = pathlib.Path(argv[argv.index("--store-dir") + 1])
                self.assertEqual((writable / "v10" / "files" / "blob").read_text(), "a package's file")
                scope = pathlib.Path(project, "consumer", "node_modules", "@scope")
                scope.mkdir(parents=True)
                (scope / "package").symlink_to("../../..")
                (writable / "v10" / "projects").mkdir()
                (writable / "v10" / "projects" / "hash").symlink_to(project)
                self.assertTrue(loops(project), "the project holds a loop")
                seen.extend(loops(buck_out))

            args = argparse.Namespace(node="node", pnpm="pnpm", lockfile=str(lockfile), store=str(store), out=str(buck_out / "modules"))
            # Buck points an action's TMPDIR into buck-out.
            with mock.patch.object(tempfile, "tempdir", str(scratch)), mock.patch.object(node, "pnpm", pnpm):
                node.install(args)

            self.assertEqual(seen, [])
            self.assertEqual(loops(buck_out), [])
            self.assertFalse((store / "v10" / "projects").exists(), "Buck's store is untouched")
            links = (buck_out / "modules" / node.WORKSPACE_LINKS).read_text()
            self.assertIn("consumer/node_modules/@scope/package", links)


if __name__ == "__main__":
    unittest.main()

"""Tests for root_files.py: the tree root's toolchain, Cargo configuration, nextest and .gitignore (#4791).

Run: cd ci/monorepo/stage1 && python -m unittest discover -p 'test_*.py'
"""

from __future__ import annotations

import tempfile
import textwrap
import unittest
from pathlib import Path

import tomlkit

import root_files

PROJECTS = ["alpha", "beta", "gamma"]


class RootFilesCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.tree = Path(directory.name)
        for project in PROJECTS:
            (self.tree / project).mkdir()

    def write(self, relative: str, text: str) -> None:
        path = self.tree / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text).lstrip())

    def read(self, relative: str) -> dict:
        return tomlkit.parse((self.tree / relative).read_text()).unwrap()

    def leftovers(self, relative: str) -> list[str]:
        return [p for p in PROJECTS if (self.tree / p / relative).exists()]


class ToolchainTest(RootFilesCase):
    def test_union(self):
        # Behaviour: one root toolchain pins the shared channel with a minimal
        # profile and the union of components and targets, in first-seen order
        # without duplicates; projects without a file are fine; project copies go
        # (rustup reads the nearest file, so a leftover would override the root).
        self.write("alpha/rust-toolchain.toml", """
            [toolchain]
            channel = "1.99.0"
            components = ["rustfmt", "clippy"]
            """)
        self.write("beta/rust-toolchain.toml", """
            [toolchain]
            channel = "1.99.0"
            profile = "default"
            components = ["clippy", "llvm-tools"]
            targets = ["wasm32-unknown-unknown"]
            """)
        root_files.toolchain(self.tree, PROJECTS)
        self.assertEqual(self.read("rust-toolchain.toml")["toolchain"], {
            "channel": "1.99.0", "profile": "minimal",
            "components": ["rustfmt", "clippy", "llvm-tools"], "targets": ["wasm32-unknown-unknown"]})
        self.assertEqual(self.leftovers("rust-toolchain.toml"), [])

    def test_no_targets_key_without_targets(self):
        # Behaviour: targets are written only when some project names one.
        self.write("alpha/rust-toolchain.toml", '[toolchain]\nchannel = "1.99.0"\n')
        root_files.toolchain(self.tree, PROJECTS)
        self.assertNotIn("targets", self.read("rust-toolchain.toml")["toolchain"])

    def test_refusals(self):
        # Behaviour: differing channels, keys the fold does not understand, and no
        # pin at all stop the run; nothing is removed when refused.
        cases = [
            {"alpha": '[toolchain]\nchannel = "1.99.0"\n', "beta": '[toolchain]\nchannel = "1.98.0"\n'},
            {"alpha": '[toolchain]\nchannel = "1.99.0"\npath = "/opt"\n'},
            {},
        ]
        for files in cases:
            with self.subTest(files=files):
                self.setUp()
                for project, text in files.items():
                    self.write(f"{project}/rust-toolchain.toml", text)
                with self.assertRaises(SystemExit):
                    root_files.toolchain(self.tree, PROJECTS)
                self.assertEqual(self.leftovers("rust-toolchain.toml"), sorted(files))
                self.assertFalse((self.tree / "rust-toolchain.toml").exists())


class CargoConfigTest(RootFilesCase):
    def test_union(self):
        # Behaviour: the root .cargo/config.toml is the union of the projects'
        # sections and keys; a key two projects set to the same value is fine;
        # the project copies (and their emptied .cargo) are removed.
        self.write("alpha/.cargo/config.toml", """
            [alias]
            xtask = "run -p xtask --"
            [env]
            A = "1"
            """)
        self.write("beta/.cargo/config.toml", """
            [env]
            A = "1"
            B = "2"
            [net]
            git-fetch-with-cli = true
            """)
        self.write("beta/.cargo/other.toml", "")
        root_files.cargo_config(self.tree, PROJECTS)
        self.assertEqual(self.read(".cargo/config.toml"), {
            "alias": {"xtask": "run -p xtask --"}, "env": {"A": "1", "B": "2"}, "net": {"git-fetch-with-cli": True}})
        self.assertEqual(self.leftovers(".cargo/config.toml"), [])
        self.assertFalse((self.tree / "alpha/.cargo").exists())
        self.assertTrue((self.tree / "beta/.cargo/other.toml").exists())

    def test_conflict_is_refused(self):
        # Behaviour: a key two projects set differently stops the run.
        self.write("alpha/.cargo/config.toml", '[env]\nA = "1"\n')
        self.write("beta/.cargo/config.toml", '[env]\nA = "2"\n')
        with self.assertRaises(SystemExit):
            root_files.cargo_config(self.tree, PROJECTS)

    def test_none(self):
        # Behaviour: no project configuration, no root configuration.
        root_files.cargo_config(self.tree, PROJECTS)
        self.assertFalse((self.tree / ".cargo").exists())


class NextestAndWriteTest(RootFilesCase):
    def test_nextest(self):
        # Behaviour: nextest reads only the root's configuration: one project's
        # moves there; two are refused.
        self.write("alpha/.config/nextest.toml", "[profile.ci]\n")
        root_files.nextest(self.tree, PROJECTS)
        self.assertEqual((self.tree / ".config/nextest.toml").read_text(), "[profile.ci]\n")
        self.assertFalse((self.tree / "alpha/.config").exists())
        self.setUp()
        self.write("alpha/.config/nextest.toml", "")
        self.write("beta/.config/nextest.toml", "")
        with self.assertRaises(SystemExit):
            root_files.nextest(self.tree, PROJECTS)

    def test_gitignore(self):
        # Behaviour: the root .gitignore ignores the tree's one target directory.
        self.write("alpha/rust-toolchain.toml", '[toolchain]\nchannel = "1.99.0"\n')
        root_files.write(self.tree, PROJECTS)
        lines = (self.tree / ".gitignore").read_text().splitlines()
        self.assertIn("/target/", lines)


if __name__ == "__main__":
    unittest.main()

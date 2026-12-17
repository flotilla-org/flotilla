"""Tests for stage1.py's clone, rewrite and merge steps (#4791).

Run: cd ci/monorepo/stage1 && python -m unittest discover -p 'test_*.py'
They build small local repositories and run real git and git-filter-repo.
"""

from __future__ import annotations

import contextlib
import io
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import stage1

IDENTITY = {"GIT_AUTHOR_NAME": "Stage One", "GIT_AUTHOR_EMAIL": "stage1@example.invalid",
            "GIT_COMMITTER_NAME": "Stage One", "GIT_COMMITTER_EMAIL": "stage1@example.invalid",
            "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}


def git(repository: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repository), *args], check=True, text=True,
                          stdout=subprocess.PIPE).stdout.strip()


def commit(repository: Path, files: dict[str, str], message: str) -> str:
    for name, text in files.items():
        path = repository / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    git(repository, "add", "-A")
    git(repository, "commit", "-q", "-m", message)
    return git(repository, "rev-parse", "HEAD")


class CombineTest(unittest.TestCase):
    # Behaviour: flotilla's history is kept as it is (#4791, 2026-12-15). The tree's
    # first-parent line runs through flotilla's head unchanged, then one commit
    # that only renames every path beneath flotilla/, so blame and --follow reach
    # flotilla's earlier commits. Every other repository is rewritten beneath its
    # own directory and merged with --no-ff, so it shares no commit with its source.
    # Cases: a file changed in two commits (blame and --follow across the move),
    # an executable file (mode kept), a nested path, a second repository.

    def setUp(self):
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(mock.patch.dict(os.environ, IDENTITY))
        stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
        self.work = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        sources = self.work / "sources"

        self.flotilla = sources / "flotilla"
        self.flotilla.mkdir(parents=True)
        git(self.flotilla, "init", "-q", "-b", "main")
        self.first = commit(self.flotilla, {"README.md": "one\n", "crates/core/src/lib.rs": "fn a() {}\n"}, "first")
        (self.flotilla / "run.sh").write_text("#!/bin/sh\n")
        (self.flotilla / "run.sh").chmod(0o755)
        self.second = commit(self.flotilla, {"README.md": "one\ntwo\n"}, "second")

        self.cleat = sources / "cleat"
        self.cleat.mkdir()
        git(self.cleat, "init", "-q", "-b", "main")
        self.cleat_head = commit(self.cleat, {"src/main.rs": "fn main() {}\n"}, "cleat")

        repositories = [{"name": "flotilla", "url": "https://example.invalid/flotilla", "ref": "main"},
                        {"name": "cleat", "url": "https://example.invalid/cleat", "ref": "main"}]
        for repository in repositories:
            repository["source"] = str(sources / repository["name"])
        src, self.tree = self.work / "src", self.work / "tree"
        with contextlib.redirect_stdout(io.StringIO()):
            self.heads = stage1.clone(repositories, src)
            stage1.rewrite(repositories, src)
            stage1.merge(repositories, src, self.tree, self.heads)

    def test_flotilla_history_is_kept_beneath_one_move_commit(self):
        self.assertEqual(self.heads, {"flotilla": self.second, "cleat": self.cleat_head})
        first_parents = git(self.tree, "rev-list", "--first-parent", "monorepo-stage1").splitlines()
        merge, move, *flotilla = first_parents
        self.assertEqual(flotilla, [self.second, self.first])
        self.assertEqual(git(self.tree, "log", "-1", "--format=%s", move), "monorepo: move flotilla beneath flotilla/")

        # The move only renames: every path keeps its blob and mode.
        before = git(self.tree, "ls-tree", "-r", self.second).splitlines()
        after = git(self.tree, "ls-tree", "-r", move).splitlines()
        self.assertEqual(after, [line.replace("\t", "\tflotilla/") for line in before])
        self.assertIn("100755 blob", next(line for line in after if line.endswith("flotilla/run.sh")))
        status = git(self.tree, "diff", "--name-status", "-M100%", self.second, move).splitlines()
        self.assertEqual(sorted(status), sorted(f"R100\t{path}\tflotilla/{path}"
                                                for path in ("README.md", "crates/core/src/lib.rs", "run.sh")))

        # blame and log --follow reach flotilla's commits from before the move.
        blame = git(self.tree, "blame", "--porcelain", "monorepo-stage1", "--", "flotilla/README.md")
        self.assertEqual({line.split()[0] for line in blame.splitlines() if line.split()[0] in (self.first, self.second)},
                         {self.first, self.second})
        followed = git(self.tree, "log", "--follow", "--format=%H", "monorepo-stage1", "--", "flotilla/README.md")
        self.assertEqual(followed.splitlines(), [move, self.second, self.first])

    def test_other_repositories_are_rewritten_and_merged(self):
        merge = git(self.tree, "rev-parse", "monorepo-stage1")
        parents = git(self.tree, "log", "-1", "--format=%P", merge).split()
        self.assertEqual(len(parents), 2)
        self.assertEqual(git(self.tree, "log", "-1", "--format=%B", merge),
                         f"Merge cleat into cleat/\n\nhttps://example.invalid/cleat at {self.cleat_head}")
        self.assertEqual(git(self.tree, "ls-tree", "-r", "--name-only", parents[1]), "cleat/src/main.rs")
        self.assertNotEqual(parents[1], self.cleat_head)
        self.assertEqual(sorted(git(self.tree, "ls-files").splitlines()),
                         ["cleat/src/main.rs", "flotilla/README.md", "flotilla/crates/core/src/lib.rs", "flotilla/run.sh"])
        self.assertEqual(git(self.tree, "status", "--porcelain"), "")


if __name__ == "__main__":
    unittest.main()

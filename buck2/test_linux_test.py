"""buck2/linux_test.py's decisions and its reading of Buck's output (#5207). The staging lane's
rehearsal (flotilla/scripts/tests/staging_rehearsal.py) runs the rest against a real Buck.

    python3 -m unittest discover -s buck2 -p test_linux_test.py
"""
import json
from pathlib import Path
import re
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import linux_test


class Decide(unittest.TestCase):
    def decide(self, event, ref, git=None, gh=None, contents=None):
        def answer_gh(*_args):
            if gh is None:
                raise subprocess.CalledProcessError(1, "gh")
            return gh
        with patch.object(linux_test, "git", lambda *args: (git or {}).get(args[0], "commit")), \
                patch.object(linux_test, "gh", answer_gh), patch.object(linux_test, "trailer", lambda _commit: contents), \
                patch.object(linux_test, "last_run", lambda *_args: "base"), patch.object(linux_test, "moved_on", lambda _seconds: False), \
                patch.object(linux_test.subprocess, "run", lambda *_args, **_kwargs: subprocess.CompletedProcess([], 0)):
            return linux_test.decide(event, ref, "o/r", "5")

    # A pull request leaves the tests to its batch, unless it asks for them or its labels cannot be read.
    def test_a_pull_request_runs_them_only_when_labelled(self):
        for labels, runs in (("", False), ("ci:macos\nui\n", False), ("ui\nci:full\n", True), (None, True)):
            with self.subTest(labels=labels):
                self.assertEqual(self.decide("pull_request", "refs/pull/5/merge", gh=labels)[1] is None, runs)

    # A batch is compared with the main commit it names. One of no pull request has nothing to
    # test, unless it names targets to ask main about.
    def test_a_batch_is_measured_from_the_main_it_names(self):
        pull = {"number": 1, "head": "h"}
        for contents, runs in (({"base": "main-then", "pulls": [pull]}, True), ({"base": "main-then", "pulls": []}, False),
                               ({"base": "main-then", "pulls": [], "targets": ["root//a:b"]}, True)):
            with self.subTest(contents=contents):
                base, skipped, others = self.decide("push", linux_test.STAGING, contents=contents)
                self.assertEqual((base, skipped is None, others), ("main-then", runs, False))

    # Main is measured from its newest commit whose jobs ran. One that left them to a later push, one
    # whose select job failed or has not answered, and one with no run (inside a stack's push) are
    # covered by this run too; so is everything recent when GitHub does not answer.
    def test_main_is_measured_from_the_last_commit_that_ran(self):
        ran, left, failed, running, none = ("success", []), ("success", ["Main moved on"]), ("failure", []), (None, []), None
        for history, base in (([ran, ran], 0), ([left, ran, ran], 1), ([none, none, ran], 2), ([failed, running, left, ran], 3),
                              ([left, left], 1), (["down", ran, ran], 2)):
            def gh(*args):
                kind, found = ("commits", re.search(r"/commits/c(\d)/", args[1])) if "/commits/" in args[1] else ("notices", re.search(r"/check-runs/(\d)/", args[1]))
                state = history[int(found[1])]
                if state == "down":
                    raise subprocess.CalledProcessError(1, "gh")
                if kind == "notices":
                    return "\n".join(state[1])
                return json.dumps({"check_runs": [{"id": int(found[1]), "name": "Buck2: select", "conclusion": state[0]}] if state else []})
            with self.subTest(history=history), patch.object(linux_test, "gh", gh), \
                    patch.object(linux_test, "git", lambda *_args: "\n".join(f"c{n}" for n in range(len(history)))):
                self.assertEqual(linux_test.last_run("o/r"), f"c{base}")

    # A push main has moved on from leaves everything to the newest. A step of a batch waits for the
    # next push; anything else does not. The newest runs, whatever it is, and so does one that cannot tell.
    def test_only_mains_newest_commit_runs(self):
        for batch, step, moves_after, runs in ((None, None, None, (True, True)), (None, None, 0, (False, False)), (None, None, 100, (True, True)),
                                               (None, "b", 100, (False, False)), (None, "b", 900, (True, True)), (None, "b", None, (True, True)),
                                               ("b", None, None, (False, True)), ("b", "b", 0, (False, False)), ("b", "b", 100, (False, True)),
                                               (None, None, "error", (True, True))):
            clock = [0.0]
            def git(*args):
                if args[0] == "fetch" and moves_after == "error":
                    raise subprocess.CalledProcessError(1, "git")
                return "newer" if args[-1] == "FETCH_HEAD" and moves_after is not None and clock[0] >= moves_after else "this"
            with self.subTest(batch=batch, step=step, moves_after=moves_after), patch.object(linux_test, "git", git), \
                    patch.object(linux_test, "last_run", lambda *_args: "base"), patch.object(linux_test, "passed_batch", lambda *_args: batch), \
                    patch.object(linux_test, "step_of_batch", lambda *_args: step), patch.object(linux_test, "time", SimpleNamespace(
                        monotonic=lambda: clock[0], sleep=lambda seconds: clock.__setitem__(0, clock[0] + seconds))):
                base, skipped, others = linux_test.decide("push", linux_test.MAIN, "o/r", wait=300)
                self.assertEqual((base, (skipped is None, others)), ("base", runs))

    # Main skips them only for the tree of a batch whose newest Test passed, never for main tested
    # alone (some targets or none), and runs them when it cannot tell.
    def test_main_skips_only_a_tree_that_passed(self):
        batch = {"base": "b", "pulls": [{"number": 1, "head": "h"}]}
        def runs(*conclusions):
            return json.dumps({"check_runs": [{"id": n, "name": "Test", "conclusion": c} for n, c in enumerate(conclusions)]})
        same, other = {"rev-parse": "tree", "log": "staged tree"}, {"rev-parse": "tree", "log": "staged another"}
        for name, git, gh, contents, skips in (
            ("passed", same, runs("success"), batch, True),
            ("passed on its rerun", same, runs("failure", "success"), batch, True),
            ("failed", same, runs("failure"), batch, False),
            ("no Test", same, runs(), batch, False),
            ("unreadable", same, None, batch, False),
            ("another tree", other, runs("success"), batch, False),
            ("main alone", same, runs("success"), {**batch, "pulls": []}, False),
            ("main asked", same, runs("success"), {**batch, "targets": ["root//a:b"]}, False),
            ("pushed by hand", same, runs("success"), None, False),
        ):
            with self.subTest(name):
                self.assertEqual(self.decide("push", linux_test.MAIN, git, gh, contents)[1] is not None, skips)


class Again(unittest.TestCase):
    # A rerun takes the tests that failed last. It takes the whole job when nothing was named, when
    # the build failed and so no test ran, and when the tests were split anew since: that report is
    # of another job, and what it does not name may never have run.
    def test_a_rerun_takes_only_what_failed_in_this_job(self):
        def report(attempt, stage, *failed):
            return {"attempt": attempt, "stage": stage, "failed": [{"target": target} for target in failed]}
        for reports, since, failed in (
            ([report(1, "tests", "a", "b")], 1, ["a", "b"]),
            ([report(1, "tests", "a", "b"), report(2, "tests", "b")], 1, ["b"]),
            ([report(1, "tests", "a"), report(2, "tests")], 1, ["a"]),
            ([report(1, "build", "a")], 1, []),
            ([report(1, "tests")], 1, []),
            ([], 1, []),
            ([report(1, "tests", "a")], 2, []),
            ([report(1, "tests", "a"), report(2, "tests", "b")], 2, ["b"]),
        ):
            with self.subTest(reports=reports, since=since), tempfile.TemporaryDirectory() as directory:
                for n, each in enumerate(reports):
                    Path(directory, f"{n}.json").write_text(json.dumps(each))
                self.assertEqual(linux_test.failed_before(directory, since), failed)


class ReadsBuck(unittest.TestCase):
    # What Buck2 2026-12-01 printed for these results in a CI console: a target that failed, timed
    # out or could not start is named, with the cases its output says failed; one that passed is not.
    def test_failed_targets_and_their_cases(self):
        reading = linux_test.Reading()
        for line in """
[2026-12-22T21:06:07.796+00:00] ✗ Fail: root//a:bad (0.0s)
[2026-12-22T21:06:07.796+00:00] ---- STDOUT ----
[2026-12-22T21:06:07.796+00:00] test foo::bar ... FAILED
[2026-12-22T21:06:07.796+00:00] test foo::ok ... ok
[2026-12-22T21:06:07.796+00:00] ✗ Fail: root//a:python (0.0s)
[2026-12-22T21:06:07.796+00:00] FAIL: test_it (tests.Case.test_it)
[2026-12-22T21:06:07.796+00:00] ✓ Pass: root//a:ok (0.0s)
[2026-12-22T21:06:09.796+00:00] ✉ Timeout: root//a:slow (2.0s)
Tests finished: Pass 1. Fail 1. Timeout 1. Fatal 0. Skip 0. Omit 0. Infra Failure 0. Build failure 0
1 TESTS FAILED
  ✗ root//a:bad (root//platforms:host#31c1e7d6c79464e4)
  ✗ root//a:listed (root//platforms:host#31c1e7d6c79464e4)
1 TESTS TIMED OUT
  ⏱ root//a:slow (root//platforms:host#31c1e7d6c79464e4)
""".splitlines():
            reading.line(line)
        self.assertEqual(reading.failed, {"root//a:bad", "root//a:python", "root//a:slow", "root//a:listed"})
        self.assertEqual(reading.cases, {"root//a:bad": ["foo::bar"], "root//a:python": ["test_it (tests.Case.test_it)"]})


if __name__ == "__main__":
    unittest.main()

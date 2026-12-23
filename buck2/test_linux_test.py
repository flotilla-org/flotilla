"""buck2/linux_test.py's decisions and its reading of Buck's output (#5207). The staging lane's
rehearsal (flotilla/scripts/tests/staging_rehearsal.py) runs the rest against a real Buck.

    python3 -m unittest discover -s buck2 -p test_linux_test.py
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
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
                patch.object(linux_test, "last_run", lambda _repository: "base"), \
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
                base, skipped = self.decide("push", linux_test.STAGING, contents=contents)
                self.assertEqual((base, skipped is None), ("main-then", runs))

    # Main is measured from its newest commit whose select job finished. One whose job was cancelled,
    # failed or has not finished, and one with no run (inside a stack's push), are covered by this run
    # too; so is everything recent when GitHub does not answer.
    def test_main_is_measured_from_the_last_commit_that_ran(self):
        for history, base in ((["success", "success"], 0), (["cancelled", "success", "success"], 1), (["no run", "no run", "success"], 2),
                              (["failure", None, "cancelled", "success"], 3), (["cancelled", "cancelled"], 1), (["down", "success", "success"], 2)):
            def gh(_api, path):
                conclusion = history[int(re.search(r"/commits/c(\d)/", path)[1])]
                if conclusion == "down":
                    raise subprocess.CalledProcessError(1, "gh")
                return json.dumps({"check_runs": [{"id": 1, "name": "Buck2: select", "conclusion": conclusion}] if conclusion != "no run" else []})
            with self.subTest(history=history), patch.object(linux_test, "gh", gh), \
                    patch.object(linux_test, "git", lambda *_args: "\n".join(f"c{n}" for n in range(len(history)))):
                self.assertEqual(linux_test.last_run("o/r"), f"c{base}")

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



# A stand-in for Buck2 whose first run fails a test because the cache could not give an output, and
# whose second fails another test by itself.
BUCK2 = """#!{python}
import pathlib, sys
if sys.argv[1] == "test":
    logs = pathlib.Path("buck-out/v2/log")
    logs.mkdir(parents=True, exist_ok=True)
    first = not list(logs.iterdir())
    message = "Remote Execution Error on materialize_files" if first else "error[E0463]"
    (logs / f"{{int(not first)}}_test_x_events.pb.zst").write_text('{{"ActionError":{{"message":"' + message + '"}}}}\\n')
    print("✗ Fail: " + ("root//a:unfetched" if first else "root//b:broken") + " (0.1s)")
    sys.exit(3)
if sys.argv[1] == "log":
    print(open(sys.argv[3]).read(), end="")
if sys.argv[1] == "status":
    print("{{}}")
"""


class UnderTheCacheGuard(unittest.TestCase):
    # The guard (cache_guard.py) starts its command over when the shared cache fails it. The report
    # then holds only what failed without the cache, so nobody is blamed for the cache's failure.
    def test_tests_started_over_reports_only_its_own_failures(self):
        with tempfile.TemporaryDirectory() as directory:
            here = Path(directory)
            (here / "buck2").write_text(BUCK2.format(python=sys.executable))
            (here / "buck2").chmod(0o755)
            config = here / ".buckconfig.d" / "flotilla-action-cache"
            config.parent.mkdir()
            config.write_text("# Written by buck2/cache.sh remote\n")
            scripts = Path(linux_test.__file__).resolve().parent
            environment = {**os.environ, "HOME": directory, "PATH": f"{directory}{os.pathsep}{os.environ['PATH']}", "SHARD": "1", "REF": "refs/heads/other"}
            environment.pop("GITHUB_STEP_SUMMARY", None)
            done = subprocess.run([sys.executable, scripts / "cache_guard.py", sys.executable, scripts / "linux_test.py", "run", "tests",
                                   "--report", here / "report.json", "--", "//..."], cwd=directory, env=environment, capture_output=True, text=True)
            report = json.loads((here / "report.json").read_text())
        self.assertEqual((done.returncode, [entry["target"] for entry in report["failed"]]), (3, ["root//b:broken"]), done.stdout + done.stderr)
        self.assertIn("without a cache", done.stdout)


if __name__ == "__main__":
    unittest.main()

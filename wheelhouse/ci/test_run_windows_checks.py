#!/usr/bin/env python3
"""Tests for ci/run-windows-checks.py, ci/windows-checks.toml and the Buck
target that runs them.

Standard library only; runs on any OS. The runner is pointed at lists of
`python -c` checks, so nothing is built.
    python ci/test_run_windows_checks.py
"""

import importlib.util
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

CI = pathlib.Path(__file__).resolve().parent
ROOT = CI.parent
RUNNER = CI / "run-windows-checks.py"
CHECKED_IN = CI / "windows-checks.toml"
# The Buck targets that run a group on Windows (checks.bzl's windows-unit).
# No workflow runs the list: wheelhouse-build.yml's Windows jobs became Buck
# targets (#5004).
BUCK_FILES = sorted(ROOT.glob("*.bzl"))


def load_runner():
    spec = importlib.util.spec_from_file_location("run_windows_checks", RUNNER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def check(name, code="pass", group="unit", **extra):
    """A [[check]] entry that runs `python -c <code>`."""
    lines = [
        "[[check]]",
        f'name = "{name}"',
        f'group = "{group}"',
        f"run = ['python', '-c', {code!r}]",
    ]
    lines += [f"{key} = {value}" for key, value in extra.items()]
    return "\n".join(lines) + "\n"


FAIL = "import sys; sys.exit(4)"


class Runner(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = pathlib.Path(self.dir.name)
        self.list = self.root / "checks.toml"
        self.log = self.root / "log"

    def logs(self, name):
        """Code that appends `name` to the log, then passes."""
        return f"open({str(self.log)!r}, 'a').write({name + chr(10)!r})"

    def ran(self):
        return self.log.read_text().split() if self.log.exists() else []

    def run_list(self, *entries, args=(), env=None):
        self.list.write_text("format = 1\n" + "".join(entries))
        environment = dict(os.environ)
        environment.pop("GITHUB_ACTIONS", None)
        environment.update(env or {})
        return subprocess.run(
            [sys.executable, str(RUNNER), "--checks", str(self.list), *args],
            capture_output=True, text=True, env=environment,
        )

    def summary(self, result):
        lines = result.stdout.split("\nWindows checks:\n", 1)[1].splitlines()
        return [line.split()[:2] for line in lines[:-1]], lines[-1]

    def test_keeps_going_after_a_failure_and_exits_non_zero(self):
        result = self.run_list(
            check("one", self.logs("one")),
            check("two", FAIL),
            check("three", self.logs("three")),
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(self.ran(), ["one", "three"])
        rows, totals = self.summary(result)
        self.assertEqual(rows, [["PASS", "one"], ["FAIL", "two"], ["PASS", "three"]])
        self.assertEqual(totals, "2 passed, 1 failed, 0 skipped")
        self.assertIn("exit 4", result.stdout)

    def test_all_passing_exits_zero(self):
        result = self.run_list(check("one"), check("two"))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.summary(result)[1], "2 passed, 0 failed, 0 skipped")

    def test_a_check_whose_needs_failed_is_skipped(self):
        result = self.run_list(
            check("build", FAIL),
            check("uses-build", self.logs("uses-build"), needs='["build"]'),
            check("independent", self.logs("independent")),
            check("uses-uses-build", self.logs("uses-uses-build"), needs='["uses-build"]'),
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.ran(), ["independent"])
        rows, _ = self.summary(result)
        self.assertEqual(rows, [["FAIL", "build"], ["SKIP", "uses-build"], ["PASS", "independent"], ["SKIP", "uses-uses-build"]])
        self.assertIn("build did not pass", result.stdout)

    def test_skipped_needs_count_as_passed(self):
        entries = (check("build", FAIL), check("uses-build", self.logs("uses-build"), needs='["build"]'))
        result = self.run_list(*entries, args=["--skip", "build"])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.ran(), ["uses-build"])
        self.log.unlink()
        result = self.run_list(*entries, args=["--only", "uses-build"])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.ran(), ["uses-build"])

    def test_env_applies_to_its_check_only(self):
        probe = f"import os; open({str(self.log)!r}, 'a').write(os.environ.get('WINDOWS_CHECK_PROBE', '-') + chr(10))"
        result = self.run_list(
            check("one", probe, env='{ WINDOWS_CHECK_PROBE = "set" }'),
            check("two", probe),
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.ran(), ["set", "-"])

    def test_list_prints_without_running(self):
        result = self.run_list(check("one", self.logs("one")), args=["--list"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout.startswith("one [unit]: python -c "))
        self.assertEqual(self.ran(), [])

    def test_github_actions_groups_output_and_annotates_failures(self):
        result = self.run_list(check("one"), check("two", FAIL), env={"GITHUB_ACTIONS": "true"})
        self.assertEqual(result.stdout.count("::group::"), 2)
        self.assertEqual(result.stdout.count("::endgroup::"), 2)
        self.assertIn("::error title=Windows check two failed::exit 4", result.stdout)

    def test_unknown_check_name_is_rejected(self):
        result = self.run_list(check("one"), args=["--skip", "bulid"])
        self.assertEqual(result.returncode, 1)
        self.assertIn("no check named 'bulid'", result.stderr)

    def assert_rejected(self, message, *entries):
        result = self.run_list(*entries)
        self.assertEqual(result.returncode, 1)
        self.assertIn(message, result.stderr)

    def test_bad_lists_are_rejected(self):
        self.assert_rejected("another check has this name", check("one"), check("one"))
        self.assert_rejected("not an earlier check", check("one", needs='["two"]'), check("two"))
        self.assert_rejected("group must be one of", check("one", group="lint"))
        self.assert_rejected("unknown key", check("one", timeout="5"))
        self.assert_rejected("no [[check]] entries")


class CheckedInList(unittest.TestCase):
    def setUp(self):
        self.checks = load_runner().load(CHECKED_IN)

    def test_every_script_it_names_exists(self):
        for entry in self.checks:
            for word in entry["run"]:
                if re.search(r"\.(py|ps1|bat)$", word):
                    with self.subTest(check=entry["name"]):
                        self.assertTrue((ROOT / word).is_file(), f"{entry['name']}: {word} not found")

    def test_it_lists_this_test(self):
        self.assertIn(["python", "ci/test_run_windows_checks.py"], [entry["run"] for entry in self.checks])

    def test_ci_runs_each_group_on_windows_once(self):
        # CI runs the list itself, so the list and the jobs cannot drift apart:
        # one Windows-only Buck target per group.
        groups = load_runner().GROUPS
        targets = [target for path in BUCK_FILES
                   for target in re.split(r"\n    \w[\w.]*\(\n", path.read_text(encoding="utf-8"))]
        self.assertEqual(sorted({entry["group"] for entry in self.checks}), sorted(groups))
        for group in groups:
            with self.subTest(group=group):
                buck = [target for target in targets if f'"--group", "{group}"' in target]
                for target in buck:
                    self.assertIn('target_compatible_with = ["prelude//os:windows"]', target)
                self.assertEqual(len(buck), 1, f"no single Buck target runs the {group} group")


if __name__ == "__main__":
    unittest.main()

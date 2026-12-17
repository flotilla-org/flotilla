"""lab-release-bootstrap runs a release tool from the exact commit it is given (#4862)."""
import hashlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent
TOOL = '''import hashlib, pathlib, sys
import generation_validation
beside = pathlib.Path(__file__).with_name("lab-release-bootstrap")
print(hashlib.sha256(beside.read_bytes()).hexdigest(), file=sys.stderr)
print("ran", generation_validation.MARK, *sys.argv[1:])
sys.exit(int(sys.argv[1]) if sys.argv[1:] and sys.argv[1].isdigit() else 0)
'''


def git(directory, *arguments):
    return subprocess.run(["git", "-C", str(directory), *arguments], check=True, capture_output=True,
                          text=True).stdout.strip()


class ReleaseBootstrapTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.source = self.root / "source"
        self.source.mkdir()
        git(self.source, "init", "--quiet", "-b", "main")
        git(self.source, "config", "user.name", "Bootstrap Test")
        git(self.source, "config", "user.email", "bootstrap-test@example.com")

    def commit(self, layout, mark):
        directory = self.source / layout
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "lab-fleet-promote").write_text(TOOL)
        (directory / "generation_validation.py").write_text(f"MARK = {mark!r}\n")
        git(self.source, "add", "-A")
        git(self.source, "commit", "--quiet", "-m", mark)
        return git(self.source, "rev-parse", "HEAD")

    def bootstrap(self, commit, *arguments, tool="lab-fleet-promote"):
        return subprocess.run(
            [sys.executable, ROOT / "lab-release-bootstrap", "--repository", self.source, "--cache", self.root / "cache",
             "--commit", commit, tool, "--", *arguments], capture_output=True, text=True)

    # The tool and its validator come from the given commit, not the branch head, and the
    # tool's arguments and exit status pass through.
    def test_runs_the_tool_and_its_validator_from_the_given_commit(self):
        first = self.commit("flotilla/ci/fleet-candidates", "first")
        self.commit("flotilla/ci/fleet-candidates", "second")
        result = self.bootstrap(first, "--flag", "value")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "ran first --flag value\n")
        self.assertIn(f"running lab-fleet-promote from {first}", result.stderr)
        # The installed bootstrap sits beside the tool, for the tool's record check.
        self.assertIn(hashlib.sha256((ROOT / "lab-release-bootstrap").read_bytes()).hexdigest(), result.stderr)
        self.assertEqual(self.bootstrap(first, "7").returncode, 7)

    def test_reads_the_layout_before_the_tree(self):
        commit = self.commit("ci/fleet-candidates", "flotilla repository")
        result = self.bootstrap(commit)
        self.assertEqual(result.stdout, "ran flotilla repository\n", result.stderr)

    def test_refuses_a_commit_the_repository_does_not_have(self):
        self.commit("flotilla/ci/fleet-candidates", "only")
        result = self.bootstrap("0" * 40)
        self.assertEqual(result.returncode, 1)
        self.assertIn("lab-release-bootstrap: git fetch", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_refuses_a_commit_without_the_tool(self):
        self.commit("flotilla/ci/fleet-candidates", "promote only")
        commit = git(self.source, "rev-parse", "HEAD")
        result = self.bootstrap(commit, tool="lab-darwin-sign")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"commit {commit} has no lab-darwin-sign", result.stderr)

    def test_refuses_anything_but_a_full_commit_and_a_release_tool(self):
        commit = self.commit("flotilla/ci/fleet-candidates", "named")
        for refused, arguments in (("main", ("main",)), ("abbreviated", (commit[:12],))):
            with self.subTest(refused):
                result = self.bootstrap(*arguments)
                self.assertEqual(result.returncode, 2)
                self.assertIn("--commit must be a full 40-digit commit", result.stderr)
        result = self.bootstrap(commit, tool="lab-fleet-promote-follow")
        self.assertEqual(result.returncode, 2)
        self.assertIn("invalid choice", result.stderr)


if __name__ == "__main__":
    unittest.main()

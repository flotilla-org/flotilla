"""buck2/affected_tests.py over small trees, with the pinned Buck2 (#5291).

    python3 -m unittest discover -s buck2 -p test_affected_tests.py

Each case commits a tree, changes it, and names the tests the change selects.
The tree has a prelude and toolchains of its own, so nothing is fetched.
"""
import contextlib
import os
import subprocess
import tempfile
import unittest

import affected_tests

TOOLS = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".tools", "bin")

TREE = {
    ".buckroot": "",
    ".buckversion": "1\n",
    ".gitignore": "/buck-out\n",
    ".buckconfig": """
[cells]
  root = .
  prelude = prelude
  toolchains = toolchains
[parser]
  target_platform_detector_spec = target:root//...->prelude//:default
[build]
  execution_platforms = root//platforms:host
[own]
  value = 1
""",
    "prelude/BUCK": "load(':rules.bzl', 'configuration')\nconfiguration(name = 'default')\n",
    "prelude/prelude.bzl": "",
    # The kinds affected_tests.py selects, each with sources and dependencies,
    # and one for configurations. Nothing is built, so none does anything.
    "prelude/rules.bzl": """
def _impl(ctx):
    return [DefaultInfo()]

_ATTRS = {
    "srcs": attrs.list(attrs.source(), default = []),
    "deps": attrs.list(attrs.dep(), default = []),
    "flags": attrs.list(attrs.string(), default = []),
}
rust_library = rule(impl = _impl, attrs = _ATTRS | {"doctests": attrs.bool(default = False)})
rust_test = rule(impl = _impl, attrs = _ATTRS | {"_toolchain": attrs.dep(default = "toolchains//:rust")})
configuration = rule(impl = _impl, attrs = {}, is_configuration_rule = True)
""",
    "toolchains/BUCK": """
load("@prelude//:rules.bzl", "rust_library")
load("@root//:pin.toml", pin = "value")
rust_library(name = "rust", metadata = {"own.pin": pin["channel"]}, visibility = ["PUBLIC"])
""",
    "pin.toml": 'channel = "1"\n',
    "platforms/BUCK": """
load("@prelude//:rules.bzl", "configuration")
load(":host.bzl", "host")
host(name = "host")
configuration(name = "value", visibility = ["PUBLIC"])
""",
    "platforms/host.bzl": "host = rule(impl = lambda ctx: [DefaultInfo()], attrs = {})\n",
    "docs/README.md": "",
    # own/: a rule of the tree's own, whose code is in two files, and a macro.
    "own/helper.bzl": "def helper():\n    return [DefaultInfo()]\n",
    "own/rule.bzl": """
load(":helper.bzl", "helper")
script_test = rule(impl = lambda ctx: helper(), attrs = {"srcs": attrs.list(attrs.source(), default = []), "labels": attrs.list(attrs.string(), default = [])})
""",
    "own/macro.bzl": """
load("@prelude//:rules.bzl", "rust_test")
def macro_test(name, **kwargs):
    rust_test(name = name, flags = ["macro"] if name == "one" else [], **kwargs)
""",
    "own/BUCK": """
load(":macro.bzl", "macro_test")
load(":rule.bzl", "script_test")
script_test(name = "script", srcs = ["script.sh"])
script_test(name = "apart", srcs = ["script.sh"], labels = ["own-job"])
macro_test(name = "one")
macro_test(name = "two")
""",
    "own/script.sh": "",
    # a/: a library with two parts, and a test above each.
    "a/BUCK": """
load("@prelude//:rules.bzl", "rust_library", "rust_test")
rust_library(name = "left", srcs = glob(["left/**"]), doctests = True, visibility = ["PUBLIC"])
rust_library(name = "right", srcs = glob(["right/**"]), visibility = ["PUBLIC"])
rust_test(name = "left-test", deps = [":left"])
rust_test(name = "right-test", deps = [":right"])
""",
    "a/left/lib.rs": "left",
    "a/left/extra.rs": "extra",
    "a/right/lib.rs": "right",
    # b/: above a's left part, and a test for one configuration.
    "b/BUCK": """
load("@prelude//:rules.bzl", "rust_test")
rust_test(name = "above", deps = ["//a:left"])
rust_test(name = "configured", flags = select({"//platforms:value": ["x"], "DEFAULT": []}))
""",
}

RUST_TESTS = {"//own:one", "//own:two", "//a:left-test", "//a:right-test", "//b:above", "//b:configured"}
EVERY = RUST_TESTS | {"//own:script", "//a:left"}
LEFT = {"//a:left", "//a:left-test", "//b:above"}


class AffectedTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.enterClassContext(contextlib.chdir(cls.enterClassContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))))
        path, os.environ["PATH"] = os.environ["PATH"], TOOLS + os.pathsep + os.environ["PATH"]
        cls.addClassCleanup(os.environ.__setitem__, "PATH", path)
        cls.addClassCleanup(subprocess.run, ["buck2", "kill"], capture_output=True)
        affected_tests.git("init", "--quiet")
        cls.write(TREE)
        cls.commit()

    @staticmethod
    def write(files):
        """Each path's new text, or None to delete it."""
        for path, text in files.items():
            if text is None:
                os.remove(path)
                continue
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            with open(path, "w", encoding="utf-8", newline="") as file:
                file.write(text)

    @staticmethod
    def commit():
        affected_tests.git("add", "--all")
        affected_tests.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "--message", "x")

    def selected(self, files=None, change=None, drivers=()):
        """The tests that a commit of these files (and of what `change` does)
        selects against the tree."""
        base = affected_tests.git("rev-parse", "HEAD").strip()
        self.write(files or {})
        if change:
            change()
        self.commit()
        try:
            return {label.removeprefix("root") for label in affected_tests.affected(base, "HEAD", affected_tests.TESTS, drivers)}
        finally:
            affected_tests.git("reset", "--quiet", "--hard", base)

    def edited(self, path, old, new):
        self.assertIn(old, TREE[path])
        return {path: TREE[path].replace(old, new)}

    def test_a_file_selects_the_tests_above_the_targets_that_hold_it(self):
        self.assertEqual(self.selected({"a/left/lib.rs": "new"}), LEFT)
        self.assertEqual(self.selected({"docs/README.md": "new", "own/unheld.py": "new"}), set())

    def test_a_file_added_to_or_deleted_from_a_glob_selects_as_an_edit_does(self):
        self.assertEqual(self.selected({"a/left/new.rs": ""}), LEFT)
        self.assertEqual(self.selected({"a/left/extra.rs": None}), LEFT)
        # A move leaves one part and joins the other.
        self.assertEqual(self.selected({"a/left/extra.rs": None, "a/right/extra.rs": "extra"}), LEFT | {"//a:right-test"})

    def test_a_build_file_selects_only_what_its_altered_targets_reach(self):
        self.assertEqual(self.selected({"a/BUCK": TREE["a/BUCK"] + "# a comment\n"}), set())
        self.assertEqual(self.selected(self.edited("a/BUCK", 'deps = [":right"]', 'deps = [":right", ":left"]')), {"//a:right-test"})
        self.assertEqual(self.selected({"a/BUCK": TREE["a/BUCK"] + 'rust_test(name = "new")\n'}), {"//a:new"})

    @unittest.skipIf(os.name == "nt", "no executable bit")
    def test_a_source_whose_mode_alone_changed_selects(self):
        self.assertEqual(self.selected(change=lambda: os.chmod("own/script.sh", 0o755)), {"//own:script"})

    def test_a_script_test_labelled_own_job_is_never_a_test_here(self):
        # //own:apart holds script.sh too, but runs in a job of its own.
        self.assertEqual(self.selected({"own/script.sh": "new"}), {"//own:script"})
        self.assertNotIn("//own:apart", self.selected({".buckversion": "2\n"}))

    def test_rule_code_selects_every_target_of_the_rule(self):
        # helper.bzl is only loaded by rule.bzl, and no attribute shows it.
        self.assertEqual(self.selected({"own/helper.bzl": TREE["own/helper.bzl"] + "# new\n"}), {"//own:script"})

    def test_a_macro_selects_only_the_targets_it_makes_differently(self):
        self.assertEqual(self.selected(self.edited("own/macro.bzl", '["macro"]', '["changed"]')), {"//own:one"})

    def test_a_changed_constraint_selects_what_selects_on_it(self):
        change = self.edited("platforms/BUCK", 'name = "value", ', 'name = "value", metadata = {"own.x": "y"}, ')
        self.assertEqual(self.selected(change), {"//b:configured"})

    def test_a_package_file_selects_its_directory(self):
        self.assertEqual(self.selected({"b/PACKAGE": "# new\n"}), {"//b:above", "//b:configured"})

    def test_the_compiler_pin_selects_what_it_compiles(self):
        self.assertEqual(self.selected({"pin.toml": 'channel = "2"\n'}), RUST_TESTS)

    def test_what_buck_itself_runs_on_selects_everything(self):
        self.assertEqual(self.selected({".buckversion": "2\n"}), EVERY)
        self.assertEqual(self.selected(self.edited(".buckconfig", "value = 1", "value = 2")), EVERY)
        self.assertEqual(self.selected({"platforms/host.bzl": TREE["platforms/host.bzl"] + "# new\n"}), EVERY)
        # A comment changes no value.
        self.assertEqual(self.selected({".buckconfig": TREE[".buckconfig"] + "# new\n"}), set())

    def test_the_script_that_runs_the_targets_selects_them_for_its_caller(self):
        self.assertEqual(self.selected({"run.py": "new"}, drivers=("run.py",)), EVERY)
        self.assertEqual(self.selected({"run.py": "new"}), set())

    def test_a_base_buck_cannot_load_selects_everything(self):
        self.addCleanup(affected_tests.git, "reset", "--quiet", "--hard", affected_tests.git("rev-parse", "HEAD").strip())
        self.write({"a/BUCK": "broken("})
        self.commit()
        self.assertEqual(self.selected({"a/BUCK": TREE["a/BUCK"]}), EVERY)

    def test_each_of_several_changes_selects_what_it_alters_itself(self):
        base = affected_tests.git("rev-parse", "HEAD").strip()
        self.addCleanup(affected_tests.git, "reset", "--quiet", "--hard", base)
        commits = [base]
        rule = {"own/helper.bzl": TREE["own/helper.bzl"] + "# new\n"}  # its files, not its hash, show it
        for files in (rule, {"a/left/lib.rs": "new"}, {"docs/README.md": "new"}, {"a/right/lib.rs": "new"}, {"a/left/lib.rs": "newer"}, {".buckversion": "2\n"}):
            self.write(files)
            self.commit()
            commits.append(affected_tests.git("rev-parse", "HEAD").strip())
        found = affected_tests.affected_by_each(list(zip(commits, commits[1:])))
        self.assertEqual([{label.removeprefix("root") for label in each} & EVERY for each in found], [{"//own:script"}, LEFT, set(), {"//a:right-test"}, LEFT, EVERY])


if __name__ == "__main__":
    unittest.main()

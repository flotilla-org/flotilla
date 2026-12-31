"""The staging lane's driver and `gh stack` stacks (#5214): the lane's own `drive`, run pass by pass
against a real Git repository and a stand-in for GitHub (github_stand_in.py). The build host and the
lane hosts are stood in for too: a batch passes unless its commit holds a file named `breaks`."""
import importlib.machinery
import importlib.util
import itertools
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from scripts.tests.github_stand_in import GitHub

SCRIPTS = Path(__file__).resolve().parents[1]
DRIVE = SCRIPTS / "staging-lane" / "drive"
REPOSITORY = "flotilla-org/flotilla"

BUILD_GENERATION = '''#!/usr/bin/env python3
import os, subprocess, sys
commit = sys.argv[sys.argv.index("--commit") + 1]
broken = subprocess.run(["git", "-C", os.environ["REHEARSAL_ROOT"] + "/origin.git", "cat-file", "-e", f"{commit}:breaks"], capture_output=True).returncode == 0
print(f"generation-{'breaks' if broken else 'works'}-{commit[:12]}")
'''
SSH = '''#!/usr/bin/env python3
import json, shlex, sys
generation = shlex.split(sys.argv[-1])[4]
print(f"/results/{generation}.json")
print(json.dumps({"generation": generation, "passed": "breaks" not in generation, "steps": []}))
'''
PUBLISH = '''import os, subprocess
hook = os.environ["REHEARSAL_ROOT"] + "/during-trial"
if os.path.exists(hook):
    subprocess.run(["bash", "-e", hook], check=True)
    os.unlink(hook)
'''


class Lane(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="stacks-")
        self.addCleanup(temporary.cleanup)
        self.root, self.work = Path(temporary.name), Path(temporary.name) / "work"
        bin_path, lane, state = self.root / "bin", self.root / "lane", self.root / "state"
        for directory in (bin_path, lane, state):
            directory.mkdir()
        gh = f'#!/bin/sh\nexec "{sys.executable}" "{Path(__file__).with_name("github_stand_in.py")}" "$@"\n'
        for path, text in ((bin_path / "gh", gh), (bin_path / "ssh", SSH), (lane / "build-generation", BUILD_GENERATION), (lane / "publish", PUBLISH)):
            path.write_text(text)
            path.chmod(0o755)
        shutil.copy(DRIVE, lane)
        gitconfig = self.root / "gitconfig"
        gitconfig.write_text("[user]\n name = rehearsal\n email = rehearsal@example.invalid\n[init]\n defaultBranch = main\n"
                             f'[url "{self.root}/origin.git"]\n insteadOf = https://github.com/{REPOSITORY}.git\n')
        self.environment = {**{k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "GH_", "GITHUB_"))},
                            "PATH": f"{bin_path}:{os.environ['PATH']}", "HOME": str(self.root), "GIT_CONFIG_GLOBAL": str(gitconfig),
                            "GIT_CONFIG_NOSYSTEM": "1", "PYTHONDONTWRITEBYTECODE": "1", "REHEARSAL_ROOT": str(self.root)}
        subprocess.run(["git", "init", "-q", "--bare", self.root / "origin.git"], check=True, env=self.environment)
        subprocess.run(["git", "clone", "-q", self.root / "origin.git", self.work], check=True, env=self.environment, capture_output=True)
        self.commit("main", {"shared": "one\n"})
        self.git("push", "-q", "origin", "main", "main:staging")
        self.config = {"repository": REPOSITORY, "branch": "staging", "base": "main", "promote": True, "work": str(self.root),
                       "publish": str(self.root / "publish.json"), "state_dir": str(state), "decisions": str(self.root / "decisions.md")}
        (self.root / "publish.json").write_text(json.dumps({"channel": {"mode": "rehearsal"}, "hosts": ["b3", "b5"]}))
        (self.root / "config.json").write_text(json.dumps(self.config))
        (state / "tested").write_text(self.git("rev-parse", "main") + "\n")
        self.github = GitHub(self.root)
        self.github.git("config", "user.name", "GitHub")
        self.github.git("config", "user.email", "github@example.invalid")

    def git(self, *arguments):
        done = subprocess.run(["git", "-C", self.work, *arguments], env=self.environment, capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip()

    def commit(self, message, files):
        for name, text in files.items():
            (self.work / name).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def push(self, branch):
        self.git("push", "-q", "--force", "origin", branch)
        self.github.pushed(branch)

    def stack(self, *layers, draft=()):
        """Opens and links one pull request per layer, each on the one before, with green checks."""
        base, numbers = "main", []
        self.git("checkout", "-q", "main")
        for index, files in enumerate(layers, 1):
            branch = f"layer-{index}"
            self.git("checkout", "-q", "-b", branch)
            self.commit(branch, files)
            self.push(branch)
            numbers.append(self.github.open(branch, base, draft=index in draft))
            self.github.check(numbers[-1])
            base = branch
        self.github.link(*numbers)
        return numbers

    def drive(self):
        self.github.save()
        done = subprocess.run([sys.executable, self.root / "lane" / "drive", "--config", self.root / "config.json"], env=self.environment,
                              capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.github = GitHub(self.root)
        return done.stdout

    def entries(self, kind):
        lines = (self.root / "state" / "batches.jsonl").read_text().splitlines()
        return [entry for entry in map(json.loads, lines) if entry["kind"] == kind]

    def batches(self):
        return [[p["number"] for p in entry["pulls"]] for entry in self.entries("batch")]

    def main_log(self):
        return self.github.git("log", "--reverse", "--format=%s", "main").splitlines()[1:]

    def states(self, *numbers):
        return [self.github.pull(n)["state"] for n in numbers]

    # Layers two and three change a file that layer one adds.
    THREE = ({"new": "1\n2\n3\n"}, {"new": "1\ntwo\n3\n"}, {"new": "1\ntwo\nthree\n"})


class StacksTest(Lane):
    def test_a_ready_stack_lands_from_one_batch_as_a_commit_per_layer(self):
        """#5214: all three layers land from one batch, without a rebase, as three commits. A pull
        request outside the stack in the same batch merges as before, although main then moves
        under the stack; one based on another branch without a stack is named in the log."""
        self.git("checkout", "-q", "-b", "alone")
        self.commit("alone", {"alone": "x\n"})
        self.push("alone")
        alone = self.github.open("alone")
        self.github.check(alone)
        layers = self.stack(*self.THREE)
        self.git("checkout", "-q", "-b", "stray")
        self.commit("stray", {"stray": "x\n"})
        self.push("stray")
        stray = self.github.open("stray", base="layer-3")
        self.github.check(stray)
        heads = [self.github.pull(n)["head"] for n in layers]

        output = self.drive()

        self.assertEqual(self.batches(), [[alone, *layers]])
        self.assertEqual(self.main_log(), ["change alone (#1)", "change layer-1 (#2)", "change layer-2 (#3)", "change layer-3 (#4)"])
        self.assertEqual([self.github.pull(n)["head"] for n in layers], heads)
        self.assertEqual(self.github.git("show", "main:new"), "1\ntwo\nthree")
        recorded = [p["merge_commit"] for p in self.entries("promotion")[0]["pulls"]]
        self.assertEqual(recorded, self.github.git("log", "--reverse", "--format=%H", "main").splitlines()[1:])
        self.assertRegex(output, rf"#{stray} is based on layer-3 and is not linked")

    def test_the_layers_below_a_draft_land(self):
        """#5214: a stack whose third layer is a draft lands its first two; the third stays open and
        targets main. It lands in its turn, although it is the only layer left."""
        one, two, three = self.stack(*self.THREE, draft=(3,))
        self.drive()
        self.assertEqual(self.batches(), [[one, two]])
        self.assertEqual(self.main_log(), ["change layer-1 (#1)", "change layer-2 (#2)"])
        self.assertEqual((self.github.pull(three)["state"], self.github.pull(three)["base"]), ("open", "main"))
        self.github.pull(three)["draft"] = False
        self.github.check(three)
        self.drive()
        self.assertEqual(self.states(three), ["merged"])

    def test_a_failing_layer_holds_itself_and_those_above_it(self):
        """#5214: a stack whose second layer fails still lands its first; the others are left out with a
        reason that names the second. No batch holds a layer without the open ones below it."""
        one, two, three = self.stack({"new": "1\n"}, {"breaks": "x\n"}, {"more": "x\n"})
        for _ in range(4):
            output = self.drive()
            for number in (two, three):
                self.github.check(number)  # CI passes on the heads GitHub rebased
        self.assertEqual(self.batches(), [[one, two, three], [one], [two, three], [two]])
        self.assertIn(f"#{two} is the suspect", output)
        self.assertEqual(self.states(one, two, three), ["merged", "open", "open"])
        output = self.drive()
        self.assertIn(f"left out #{two} (suspected of failing", output)
        self.assertIn(f"left out #{three} (above #{two} in its stack", output)

    def test_a_failing_stack_narrows_only_to_layers_that_may_land(self):
        """#5214, points 3 and 6: a batch is never narrowed to a layer CI skipped a required check on, which
        could not land and would be tried for ever. Layers that land only together are held as one, by
        their top layer, and the lane goes on with the rest."""
        self.git("checkout", "-q", "-b", "alone")
        self.commit("alone", {"alone": "x\n"})
        self.push("alone")
        alone = self.github.open("alone")
        self.github.check(alone)
        one, two, three = self.stack({"new": "1\n"}, {"breaks": "x\n"}, {"more": "x\n"})
        for number in (one, two):
            self.github.check(number, test="skipped")
        for _ in range(4):
            self.drive()
        self.assertEqual(self.batches(), [[alone, one, two, three], [alone], [one, two, three], []])
        self.assertEqual(self.states(alone, one, two, three), ["merged", "open", "open", "open"])
        self.assertEqual([c["number"] for c in self.github.state["comments"]], [three])

        # With a full run on layer two, a failure of layer three narrows past layer one.
        self.git("checkout", "-q", "layer-3")
        self.git("rm", "-q", "breaks")
        self.commit("mended", {"fine": "x\n"})
        self.git("checkout", "-q", "-B", "layer-2")
        self.commit("full", {"full": "x\n"})
        self.git("checkout", "-q", "-B", "layer-3")
        self.commit("breaks", {"breaks": "x\n"})
        self.git("push", "-q", "--force", "origin", "layer-2", "layer-3")
        self.github.pushed("layer-2")
        self.github.pushed("layer-3")
        self.github.check(two)
        self.github.check(three)
        self.drive()
        self.drive()
        self.assertEqual(self.batches()[-2:], [[one, two, three], [one, two]])
        self.assertEqual(self.states(one, two, three), ["merged", "merged", "open"])

    def test_a_refused_stack_is_reported_with_the_fix_and_the_rest_lands(self):
        """GitHub refuses a layer that resolved a conflict with main in a merge commit, and merges
        nothing. The lane says how to mend it on that layer, not on the sound one above it, and once; it
        lands the layer below. Once rebased, the layer lands."""
        one, two, three = self.stack({"new": "1\n"}, {"shared": "by layer two\n"}, {"more": "x\n"})
        self.git("checkout", "-q", "main")
        self.commit("main moves", {"shared": "by main\n"})
        self.git("push", "-q", "origin", "main")
        self.git("checkout", "-q", "layer-2")
        self.git("merge", "-q", "-X", "ours", "main", "-m", "Merge main")
        self.push("layer-2")
        self.github.check(two)
        self.git("checkout", "-q", "layer-3")
        self.git("rebase", "-q", "layer-2")
        self.push("layer-3")
        self.github.check(three)

        self.drive()
        self.assertEqual(self.batches(), [[one, two, three]])
        self.assertEqual(self.states(one, two, three), ["open", "open", "open"])
        self.drive()
        self.assertEqual(self.states(one, two, three), ["merged", "open", "open"])
        self.drive()
        self.assertEqual([c["number"] for c in self.github.state["comments"]], [two])
        self.assertIn("`gh stack rebase`, then `gh stack push`", self.github.state["comments"][0]["body"])

        self.git("checkout", "-q", "layer-2")
        self.git("fetch", "-q", "origin")
        self.git("reset", "-q", "--hard", "origin/main")
        self.commit("layer-2", {"shared": "by layer two, rebased\n"})
        self.push("layer-2")
        self.github.check(two)
        self.drive()
        self.assertEqual(self.states(two), ["merged"])

    def test_a_layer_that_moves_during_the_test_does_not_land(self):
        """The lane merges the heads it tested: a layer pushed to meanwhile, and those above it, stay
        open; those below it land."""
        one, two, three = self.stack(*self.THREE)
        self.git("checkout", "-q", "layer-2")
        self.commit("later", {"later": "x\n"})
        (self.root / "during-trial").write_text(f"git -C {self.work} push -q origin layer-2\ngh pushed layer-2\n")
        self.drive()
        self.assertEqual(self.batches(), [[one, two, three]])
        self.assertEqual(self.states(one, two, three), ["merged", "open", "open"])
        self.assertIn(f"above #{two} in its stack", self.entries("promotion")[0]["pulls"][2]["reason"])


class UnreliableTest(Lane):
    def test_a_test_with_an_issue_already_is_noted_on_it_once(self):
        """The first time a test is unreliable opens its issue, and the next is a comment on it, which
        no later pass repeats."""
        case = {"target": "root//gamma:check", "cases": [], "attempt": 1, "pulls": [], "run": "the run", "time": "then"}
        for batch in ("batch-one", "batch-two"):
            (self.root / "state" / "unreliable.json").write_text(json.dumps({"noted": [], "pending": [{**case, "batch": batch}]}))
            self.drive()
            self.drive()
        [issue] = self.github.state["issues"].values()
        self.assertIn("batch-one", issue["body"])
        [comment] = self.github.state["comments"]
        self.assertEqual(comment["number"], issue["number"])
        self.assertIn("batch-two", comment["body"])


class UnfetchableHeadTest(Lane):
    """#6024: GitHub may list a pull request as open and serve no `refs/pull/<number>/head`."""

    def alone(self, name):
        self.git("checkout", "-q", "-b", name, "main")
        self.commit(name, {name: "x\n"})
        self.push(name)
        number = self.github.open(name)
        self.github.check(number)
        return number

    def lose_head(self, number):
        self.github.git("update-ref", "-d", f"refs/pull/{number}/head")

    def fetches_of_heads(self):
        trace = self.root / "trace"
        lines = trace.read_text().splitlines()
        trace.unlink()
        return [line for line in lines if "built-in: git fetch" in line and "refs/lane/pull/" in line]

    def test_a_head_that_cannot_be_fetched_is_left_out_and_the_rest_land(self):
        self.environment["GIT_TRACE"] = str(self.root / "trace")
        one, lost, three = (self.alone(name) for name in ("one", "lost", "three"))
        self.lose_head(lost)
        output = self.drive()
        self.assertEqual(self.batches(), [[one, three]])
        self.assertEqual(self.states(one, lost, three), ["merged", "open", "merged"])
        reason = f"its head could not be fetched (fatal: couldn't find remote ref refs/pull/{lost}/head)"
        self.assertIn(f"left out #{lost} ({reason})", output)
        self.assertEqual(self.entries("batch")[0]["left_out"], [{"number": lost, "reason": reason}])
        # GitHub shows a commit on each pull request its message names: that is how one left out is told.
        message = self.github.git("log", "-1", "--format=%B", "staging")
        self.assertRegex(message, rf"(?m)^Left out: #{lost} \([0-9a-f]{{12}}\): its head could not be fetched")
        self.assertEqual(len(self.fetches_of_heads()), 4)

        # Once GitHub serves the head, it lands, and a pass takes one fetch again.
        self.github.pushed("lost")
        four = self.alone("four")
        self.drive()
        self.assertEqual(self.states(lost, four), ["merged", "merged"])
        self.assertEqual(len(self.fetches_of_heads()), 1)

    def test_a_layer_that_cannot_be_fetched_leaves_out_those_above_it(self):
        one, two, three = self.stack(*self.THREE)
        self.lose_head(two)
        output = self.drive()
        self.assertEqual(self.batches(), [[one]])
        self.assertIn(f"left out #{two} (its head could not be fetched", output)
        self.assertIn(f"left out #{three} (above #{two} in its stack", output)

    def test_a_pass_that_can_fetch_no_head_ends(self):
        for number in [self.alone("one"), self.alone("two")]:
            self.lose_head(number)
        self.github.save()
        done = subprocess.run([sys.executable, self.root / "lane" / "drive", "--config", self.root / "config.json"], env=self.environment,
                              capture_output=True, text=True, timeout=60)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no pull request's head could be fetched: fatal: couldn't find remote ref", done.stdout)
        self.assertFalse((self.root / "state" / "batches.jsonl").exists())
        self.assertEqual(self.github.tip("staging"), self.github.tip("main"))


class ReadyLayersTest(Lane):
    def test_a_batch_takes_the_ready_layers_from_the_bottom_up(self):
        """#5214: a stack enters a batch as far as its layers are ready, and a layer CI skipped a
        required check on, not on purpose, is never the highest to land. Covers
        every combination of a ready, skipped, red and draft layer over three layers, and a branch that
        lost the head below it."""
        loader = importlib.machinery.SourceFileLoader("staging_drive", str(DRIVE))
        sys.dont_write_bytecode, keep = True, sys.dont_write_bytecode
        self.addCleanup(setattr, sys, "dont_write_bytecode", keep)
        drive = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(drive)
        drive.log = lambda message: None
        numbers = self.stack(*self.THREE)
        shown = [self.github.shown(self.github.pull(n)) for n in numbers]
        self.git("fetch", "-q", "origin")

        class Forge:  # the driver's forge, answered from `states`; Git is real
            kind = "github"

            def __init__(self, states):
                self.states = {p["head"]["sha"]: s for p, s in zip(shown, states)}

            def open_pulls(self):
                return [{**drive.github_pull(p), "draft": self.states[p["head"]["sha"]] == "draft"} for p in shown]

            def green(self, sha, covered=False):
                return self.states[sha] != "red" and (covered or self.states[sha] != "skipped"), "checks not green: Test"

        def taken(states):
            _, included, left_out = drive.make_batch(self.work, self.config, Forge(states), {"suspects": {}})
            self.assertEqual(sorted(p["number"] for p in included + left_out), numbers, states)
            reasons.update({p["number"]: p["reason"] for p in left_out})
            return [p["number"] for p in included]

        reasons = {}
        for states in itertools.product(("ready", "skipped", "red", "draft"), repeat=3):
            with self.subTest(states=states):
                ready = list(itertools.takewhile(lambda s: s in ("ready", "skipped"), states))
                while ready and ready[-1] == "skipped":
                    ready.pop()
                self.assertEqual(taken(states), numbers[:len(ready)])

        # At the top of its stack nothing makes up for the check: the reason is the check's own.
        taken(["ready", "ready", "skipped"])
        self.assertEqual(reasons[numbers[2]], "checks not green: Test")

        # Layer one gets a commit that layer two lacks: GitHub would refuse the stack.
        self.git("checkout", "-q", "layer-1")
        self.commit("later", {"later": "x\n"})
        self.push("layer-1")
        self.git("fetch", "-q", "origin")
        shown = [self.github.shown(self.github.pull(n)) for n in numbers]
        self.assertEqual(taken(["ready"] * 3), numbers[:1])


if __name__ == "__main__":
    unittest.main()

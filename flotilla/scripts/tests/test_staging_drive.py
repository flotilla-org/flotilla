#!/usr/bin/env python3
"""The staging lane's driver and the Linux Test job it waits for (#5207), rehearsed together
(staging_rehearsal.py), and the driver's two judgements that a rehearsal cannot reach whole."""
import importlib.machinery
import importlib.util
from pathlib import Path
import random
import tempfile
import unittest
from unittest.mock import Mock, patch

from scripts.tests import staging_rehearsal
from scripts.tests.staging_rehearsal import MAIN, STAGING, Rehearsal

loader = importlib.machinery.SourceFileLoader("staging_drive", str(Path(__file__).resolve().parents[1] / "staging-lane" / "drive"))
spec = importlib.util.spec_from_loader(loader.name, loader)
drive = importlib.util.module_from_spec(spec)
loader.exec_module(drive)


class Rehearsed(unittest.TestCase):
    def setUp(self):
        self.lane = Rehearsal()
        self.addCleanup(self.lane.__exit__)

    def pull(self, project, value="good two\n", number=None):
        return self.lane.open_pull(f"{project} {value.strip()}", {f"{project}/value": value}, number)

    def ran(self, ref):
        return [run.get("tested", {}) for run in self.lane.actions.all_runs(ref)]

    def comments(self, number):
        return [comment["body"] for comment in self.lane.items()[number]["comments"]]


class FourBatches(Rehearsed):
    # A batch that passes merges whole. Its trial and its Linux tests run at the same time. On main,
    # no merge starts a Test: the last has the batch's tree, and the one before it leaves everything
    # to the last, whose other jobs run and are measured from before the batch.
    def test_a_batch_that_passes(self):
        before = self.lane.origin("rev-parse", MAIN)
        staging_rehearsal.passes(self.lane)
        self.assertEqual(self.lane.merged, {1, 2})
        self.assertTrue(self.lane.overlapped(self.lane.records()[0]["commit"]))
        self.assertEqual([(run["conclusion"], run["selected"]) for run in self.lane.actions.all_runs(MAIN)], [("skipped", "cancelled"), ("skipped", "success")])
        self.assertIn(f"the other jobs run, against {before[:12]}", self.lane.transcript[-1])

    # One of its pull requests got a new head, so the batch lands in part. Main's newest commit then
    # has a tree nobody tested, and it runs everything.
    def test_a_batch_that_lands_in_part(self):
        staging_rehearsal.lands_in_part(self.lane)
        self.assertEqual(self.lane.merged, {1})
        [run] = self.lane.actions.all_runs(MAIN)
        self.assertEqual((run["conclusion"], run["tested"]), ("success", {"1": ["root//alpha:check"]}))

    # A pull request whose review has blocking findings stays out of the batch, and out of main when the
    # review came during the trial. Only taking the label off lets it in, not a new head.
    def test_a_review_with_blocking_findings(self):
        merged, lane = [], self.lane.lane

        def passed(meanwhile=None):
            record = lane(meanwhile)
            merged.append(set(self.lane.merged))
            return record

        with patch.object(self.lane, "lane", passed):
            staging_rehearsal.review_blocks(self.lane)
        self.assertEqual(merged, [{3}, {3}, {1, 2, 3}])
        self.assertIn("its review has blocking findings", self.comments(2)[0])

    # A real failure fails twice, holds the one pull request that can cause it, and the rest merge in
    # the next batch, whose Test still covers what the failed batch carried.
    def test_a_batch_with_a_real_failure(self):
        staging_rehearsal.real_failure(self.lane)
        self.assertEqual(self.lane.merged, {1, 3})
        self.assertEqual(self.ran(STAGING), [
            {"1": ["root//alpha:check", "root//beta:check", "root//gamma:check"], "2": ["root//beta:check"]},
            {"1": ["root//alpha:check", "root//gamma:check"]},
        ])
        self.assertIn("root//beta:check", self.comments(2)[0])

    # A test that fails once is rerun alone, while the trial still runs; the batch merges, and an issue names the test, the
    # batch and the run. The next time adds to that issue instead of opening another.
    def test_a_batch_with_a_test_that_fails_once(self):
        staging_rehearsal.fails_once(self.lane)
        self.assertEqual(self.lane.merged, {1})
        self.assertEqual(self.ran(STAGING), [{"1": ["root//gamma:check"], "2": ["root//gamma:check"]}])
        issue = self.lane.items()[2]
        batch = self.lane.records()[0]
        self.assertTrue(self.lane.overlapped(batch["commit"]))
        self.assertIn("root//gamma:check", issue["title"])
        for named in ("gamma::sometimes", batch["commit"], batch["tests"]["url"]):
            self.assertIn(named, issue["body"])

        self.lane.flaky.touch()
        self.pull("gamma", "good three\n")
        again = self.lane.lane()
        self.assertEqual(len(self.comments(2)), 1)
        self.assertIn(again["commit"], self.comments(2)[0])

    # A failure below what the batch changes, which nothing in it can affect, is asked of main alone. Main fails too: nobody is
    # held, the same batch is not tried again, and the pull request that mends main gets through.
    def test_a_batch_on_a_broken_main(self):
        staging_rehearsal.main_broken(self.lane)
        self.assertEqual(self.lane.merged, {1, 2})
        self.assertEqual([(r["kind"], [p["number"] for p in r["pulls"]], r["passed"]) for r in self.lane.records() if r["kind"] == "batch"],
                         [("batch", [1], False), ("batch", [], False), ("batch", [1, 2], True)])
        self.assertEqual([r["held"] for r in self.lane.records() if r["kind"] == "hold"], [[], []])
        self.assertEqual(self.comments(1), [])


class SplitIntoJobs(Rehearsed):
    # The tests run in several jobs (#5292), and two fail, each for another pull request. The rerun
    # repeats those two jobs alone, each only its own failure; the lane reads both their reports, so
    # it holds both pull requests in the end, and the one neither names merges.
    def test_failures_in_two_jobs_are_both_seen(self):
        staging_rehearsal.two_jobs_fail(self.lane)
        first = self.lane.actions.all_runs(STAGING)[0]
        self.assertEqual(first["tested"], {"1": ["root//alpha:check", "root//beta:check", "root//gamma:check"], "2": ["root//beta:check", "root//gamma:check"]})
        self.assertEqual([len(jobs) for jobs in first["jobs"].values()], [3, 2])
        self.assertEqual([(e["target"], e["pulls"]) for e in self.lane.records()[0]["tests"]["failed"]], [("root//beta:check", [2]), ("root//gamma:check", [3])])
        self.assertEqual((self.lane.merged, set(self.lane.holds()["suspects"])), ({1}, {"2", "3"}))


class WithAStack(unittest.TestCase):
    # A stack in a batch (#5214): Buck puts a failure down to the one layer whose own change can cause
    # it, not to the stack. The layers below land as one push of two commits, which leaves main's run
    # to the next push; that has the batch's tree, so it starts no Test.
    def test_only_the_layer_to_blame_is_held(self):
        lane = Rehearsal(stacks=True)
        self.addCleanup(lane.__exit__)
        staging_rehearsal.stack(lane)
        self.assertEqual([[p["number"] for p in r["pulls"]] for r in lane.records() if r["kind"] == "batch"], [[1, 2, 3, 4], [1, 2, 4]])
        self.assertEqual([lane.github.pull(n)["state"] for n in (1, 2, 3, 4)], ["merged", "merged", "open", "merged"])
        self.assertEqual([c["number"] for c in lane.github.state["comments"]], [3])
        self.assertEqual([(r["conclusion"], r["selected"]) for r in lane.actions.all_runs(MAIN)], [("skipped", "cancelled"), ("skipped", "success")])


class HoldingAndResuming(Rehearsed):
    # Several pull requests that can affect a failure are split; those that cannot stay in the next batch.
    def test_several_to_blame_are_split(self):
        self.lane.open_pull("alpha words", {"alpha/value": "good\nmore\n"})
        self.lane.open_pull("alpha check breaks", {"alpha/check.sh": "exit 1\n"})
        self.pull("beta")
        self.lane.lane()
        self.assertEqual(self.lane.holds()["narrow"]["pulls"], [1, 3])
        self.lane.lane()
        self.assertEqual(self.lane.merged, {1, 3})
        self.lane.lane()
        self.assertEqual(set(self.lane.holds()["suspects"]), {"2"})

    # A pull request held for a test that main fails as well is let go, once nothing else is waiting.
    def test_a_suspect_is_let_go_when_main_fails_too(self):
        self.lane.push_main("alpha's check breaks", {"alpha/check.sh": "echo broken; exit 1\n"})
        self.pull("alpha")
        self.lane.lane()
        self.assertEqual(set(self.lane.holds()["suspects"]), {"1"})
        self.lane.lane()
        self.assertEqual(self.lane.holds()["suspects"], {})
        # The release is said where the hold was: in the decisions log and on the pull request.
        self.assertIn("let go #1", (self.lane.root / "decisions.md").read_text())
        held, released = self.comments(1)
        self.assertIn("out of its batches until its head changes", held)
        self.assertIn("no longer holds", released)
        # Its batch now fails for main alone: it is not held again, nor tried forever.
        self.lane.lane()
        self.assertEqual(self.lane.holds()["suspects"], {})
        self.assertIsNone(self.lane.lane())

    # One that main passes stays held, main is asked only once, and a new head comes back in.
    def test_a_suspect_main_clears_stays_held_until_its_head_changes(self):
        self.pull("alpha", "bad\n")
        self.lane.lane()
        self.assertTrue(self.lane.lane()["passed"])
        self.assertIsNone(self.lane.lane())
        self.assertEqual(set(self.lane.holds()["suspects"]), {"1"})
        self.pull("alpha", "good again\n", number=1)
        self.lane.lane()
        self.assertEqual(self.lane.merged, {1})

    # A trial names no pull request, so its failure splits the batch as before, though its tests pass.
    def test_a_failed_trial_merges_nothing(self):
        self.pull("alpha")
        self.lane.open_pull("breaks the trial", {"trial-breaks": "\n"})
        batch = self.lane.lane()
        self.assertEqual((batch["tests"]["state"], self.lane.merged, self.lane.holds()["narrow"]["pulls"]), ("passed", set(), [1]))

    # The one pull request a failure was narrowed to is no longer ready (#5412). Though main moved, so
    # that even a batch of nothing would be new, the same pass tests everything that is ready instead.
    def test_a_narrowed_batch_left_empty_is_made_again_from_everything_ready(self):
        self.pull("alpha")
        self.lane.open_pull("breaks the trial", {"trial-breaks": "\n"})
        self.lane.lane()
        self.assertEqual(self.lane.holds()["narrow"]["pulls"], [1])
        self.pull("beta")
        self.lane.on_forge("PUT", "/pulls/1/checks", {"state": "failure"})
        self.lane.push_main("main moves", {"words": "more\n"})
        self.assertEqual([p["number"] for p in self.lane.lane()["pulls"]], [2, 3])
        self.assertEqual([[p["number"] for p in r["pulls"]] for r in self.lane.records() if r["kind"] == "batch"], [[1, 2], [2, 3]])

    # A runner that is lost says nothing about a test: the whole job runs once more. No test is
    # called unreliable for it. Lost twice, the failure is the batch's.
    def test_a_lost_runner_is_worth_one_more_run(self):
        self.pull("alpha")
        self.lane.actions.lose_runners = 1
        batch = self.lane.lane()
        self.assertEqual((batch["passed"], batch["tests"]["attempts"], batch["tests"]["unreliable"]), (True, 2, []))
        self.pull("beta")
        self.lane.actions.lose_runners = 2
        self.assertFalse(self.lane.lane()["passed"])
        self.assertEqual(set(self.lane.holds()["suspects"]), {"2"})

    # Tests that outlast a pass leave the commit untested and nobody held; the next pass waits on
    # without repeating the trial, and the batch merges.
    def test_tests_that_outlast_a_pass_are_picked_up_by_the_next(self):
        self.pull("alpha")
        whole, self.lane.config["tests"] = self.lane.config["tests"], {"minutes": 0, "poll_seconds": 0.1}
        self.assertTrue(self.lane.lane()["infrastructure"])
        self.assertEqual((self.lane.merged, len(self.lane.records())), (set(), 1))
        (self.lane.root / "lane" / "build-generation").write_text("#!/bin/sh\nexit 1\n")  # a second trial would fail
        self.lane.config["tests"] = whole
        self.lane.lane()
        self.assertEqual(self.lane.merged, {1})

    # An issue that cannot be written is not forgotten: a later pass writes it, once.
    def test_an_unreliable_test_is_recorded_later_if_the_forge_refuses(self):
        self.pull("gamma")
        self.lane.flaky.touch()
        create = "def create_issue(self, title, body):\n"
        script = self.lane.root / "lane" / "drive"
        whole = script.read_text()
        script.write_text(whole.replace(create, create + '        raise RuntimeError("refused")\n'))
        self.lane.lane()
        self.assertEqual(set(self.lane.items()), {1})
        script.write_text(whole)
        self.lane.lane()
        self.lane.lane()
        self.assertEqual((set(self.lane.items()), self.comments(2)), ({1, 2}, []))


class Narrowed(unittest.TestCase):
    # Whatever stacks a failed batch holds and whoever is to blame, the lane gets on: it holds one of
    # those to blame, or the next batch is smaller and still holds one. What it says the next batch
    # keeps can land: no layer above one that goes, none that lands only with one that goes; and
    # nobody goes who could stay. Draws stacks of one to four layers, some landing only with the next.
    def test_every_split_leaves_a_smaller_batch_that_can_land(self):
        draw, forge = random.Random(5214), Mock()
        for _ in range(3000):
            pulls = []
            for stack in range(draw.randint(1, 3)):
                size = draw.randint(1, 4)
                for position in range(size):
                    alone = {} if size == 1 else {"stack": stack}
                    needs = {"needs_above": True} if position < size - 1 and draw.random() < 0.4 else {}
                    pulls.append({"number": len(pulls) + 1, "head": "h", **alone, **needs})
            numbers = [p["number"] for p in pulls]
            blamed = sorted(draw.sample(numbers, draw.randint(1, len(numbers))))
            holds, entry = {}, {}
            drive.put_on({"base": "main"}, forge, {"commit": "c", "pulls": pulls}, holds, entry, blamed, [], "")
            if "suspect" in entry:
                self.assertIn(entry["suspect"], blamed)
                self.assertEqual(list(holds["suspects"]), [str(entry["suspect"])])
                if len(blamed) > 1:
                    self.assertTrue(all(p.get("needs_above") for p in pulls if blamed[0] <= p["number"] < blamed[-1]), (pulls, blamed))
                continue
            kept = holds["narrow"]["pulls"]
            self.assertTrue(set(kept) & set(blamed) and set(kept) < set(numbers), (pulls, blamed, kept))
            for below, above in zip(pulls, pulls[1:]):
                if "stack" in below and below["stack"] == above.get("stack"):
                    self.assertFalse(above["number"] in kept and below["number"] not in kept, (pulls, blamed, kept))
                    self.assertFalse(below.get("needs_above") and below["number"] in kept and above["number"] not in kept, (pulls, blamed, kept))


class MainAsked(unittest.TestCase):
    # A failure Buck puts down to nobody, which main alone does not share, is the batch's after all:
    # it is split. One main shares holds nobody, and its batch is known not to be worth trying again.
    def test_a_failure_nobody_can_affect_is_the_batchs_unless_main_shares_it(self):
        for fails in (False, True):
            holds = {"ask_base": {"batch": "b" * 40, "tree": "its-tree", "targets": ["root//gamma:check"],
                                  "pulls": [{"number": 7, "head": "h7"}, {"number": 8, "head": "h8"}]}}
            failed = [{"target": "root//gamma:check"}] if fails else []
            record = {"commit": "c" * 40, "base": "m" * 40, "passed": not fails, "targets": ["root//gamma:check"], "pulls": [],
                      "tests": {"state": "failed" if fails else "passed", "failed": failed, "url": "the run"}}
            with self.subTest(fails=fails), tempfile.TemporaryDirectory() as state:
                drive.answer_base({"base": "main"}, Path(state), None, record, holds)
                self.assertNotIn("ask_base", holds)
                self.assertEqual(holds.get("narrow", {}).get("pulls"), None if fails else [7])
                self.assertEqual(holds.get("base_fails", {}).get("trees"), ["its-tree"] if fails else None)


class Judged(unittest.TestCase):
    # Over any history of a commit's attempts, its targets split into one to three jobs of which a
    # rerun repeats those that failed: judging ends within three; a target that fails every time
    # never passes, and is named; one that fails and later passes is always reported, whatever the
    # other jobs do; a pass leaves nothing failing. Draws, per job, a lost runner, a build that fails
    # (before any test runs), or tests, over targets that fail always, once or never.
    def test_every_history_ends_and_hides_nothing(self):
        draw = random.Random(5207)
        for _ in range(3000):
            always = set(draw.sample("abcd", draw.randint(0, 2)))
            once = {t: draw.randint(1, 3) for t in "abcd" if t not in always and draw.random() < 0.4}
            count = draw.randint(1, 3)
            jobs = {str(n): set("abcd"[n::count]) for n in range(count)}  # those still to pass, and what each is to run
            reports, failed_once, mended = [], set(), set()
            for attempt in range(1, 10):
                latest = set()
                for job, scope in list(jobs.items()):
                    failing = {t for t in scope if t in always or once.get(t) == attempt}
                    kind = draw.choices(["lost", "build", "tests"], [1, 1, 4])[0]
                    if kind == "lost":
                        continue
                    reports.append({"shard": job, "attempt": attempt, "stage": kind if failing else "tests", "passed": not failing,
                                    "failed": [{"target": t} for t in sorted(failing)]})
                    if kind == "tests" or not failing:
                        mended |= failed_once & (scope - failing)
                    if not failing:
                        del jobs[job]
                    elif kind == "tests":
                        jobs[job] = failing
                    latest |= failing
                failed_once |= latest
                draw.shuffle(reports)
                verdict = drive.judge(attempt, "failure" if jobs else "success", reports)
                if verdict["state"] != "rerun":
                    break
            self.assertLessEqual(attempt, 3)
            self.assertEqual(verdict["state"], "failed" if jobs else "passed")
            failed = {entry["target"] for entry in verdict["failed"]}
            self.assertEqual({entry["target"] for entry in verdict["unreliable"]}, mended)
            self.assertTrue(failed <= latest and bool(failed) == bool(latest), (failed, latest))


class Green(unittest.TestCase):
    # A required check counts when it passed, or was skipped with the select job of its own run
    # saying so. Skipped because that job failed, or with no such word, is not the same thing.
    def test_only_a_check_skipped_on_purpose_counts_as_green(self):
        notice = [{"title": "Test skipped on purpose"}]
        # The select job's check runs in Test's workflow run, oldest first, as (start, conclusion, notices).
        cases = {
            "passed": ("success", [("1", "success", [])], True),
            "skipped on purpose": ("skipped", [("1", "success", notice)], True),
            "skipped with no word": ("skipped", [("1", "success", [])], False),
            "skipped by a failed select job": ("skipped", [("1", "failure", notice)], False),
            "copied by another job's rerun": ("skipped", [("1", "success", notice), ("1", "success", [])], True),
            "a later select job ran and gave no word": ("skipped", [("1", "success", notice), ("2", "success", [])], False),
            "a later select job failed": ("skipped", [("1", "success", notice), ("2", "failure", [])], False),
            "failed": ("failure", [("1", "success", [])], False),
            "not started": (None, [("1", "success", notice)], False),
        }
        for name, (test, attempts, expected) in cases.items():
            selects = [{"id": at, "name": "Buck2: select", "status": "completed", "conclusion": conclusion, "started_at": start,
                        "check_suite": {"id": 9}} for at, (start, conclusion, _) in enumerate(attempts, 1)]
            # Another workflow run's select job says nothing about this one's Test.
            other = {"id": 7, "name": "Buck2: select", "status": "completed", "conclusion": "success", "started_at": "1",
                     "check_suite": {"id": 8}}
            # GitHub lists only each check's latest run for a commit.
            runs = [selects[-1], other]
            if test:
                runs.append({"id": 6, "name": "Test", "status": "completed", "conclusion": test, "check_suite": {"id": 9}})
            answers = {"repos/r/commits/sha/check-runs?per_page=100": runs,
                       "repos/r/check-suites/9/check-runs?check_name=Buck2%3A%20select&filter=all&per_page=100": selects,
                       "repos/r/check-runs/7/annotations?per_page=100": notice,
                       **{f"repos/r/check-runs/{at}/annotations?per_page=100": notices for at, (_, _, notices) in enumerate(attempts, 1)}}
            with self.subTest(name), patch.object(drive, "gh_json", answers.__getitem__):
                self.assertEqual(drive.green("r", "sha", ["Test"])[0], expected)


if __name__ == "__main__":
    unittest.main()

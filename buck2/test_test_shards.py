"""buck2/test_shards.py's split of the Linux tests into jobs (#5292).

    python3 -m unittest discover -s buck2 -p test_test_shards.py
"""
import json
import random
import unittest

import test_shards
from test_shards import GOAL, CORES, MAX_SHARDS

MINUTE = 60.0


def tree(rng):
    """A random graph of libraries, tests above them, and targets no test
    needs, with times for most of them."""
    deps, builds, tests, others = {}, {}, {}, []
    libraries = [f"root//{rng.choice('abc')}:lib{i}" for i in range(rng.randint(1, 25))]
    for i, library in enumerate(libraries):
        deps[library] = set(rng.sample(libraries[:i], min(i, rng.randint(0, 3))))
        builds[library] = rng.choice([0.1, 5.0, 60.0, 300.0])
    for i in range(rng.randint(0, 60)):
        name = f"root//{rng.choice('abc')}:test{i}"
        deps[name] = set(rng.sample(libraries, min(len(libraries), rng.randint(0, 4))))
        tests[name] = rng.choice([None, 0.1, 10.0, 400.0])
    for i in range(rng.randint(0, 10)):
        name = f"root//d:other{i}"
        deps[name] = set(rng.sample(libraries, min(len(libraries), 2)))
        others.append(name)
    times = {"tests": {t: s for t, s in tests.items() if s is not None}, "builds": builds}
    return deps, sorted(tests), sorted(others) + libraries, times


class Split(unittest.TestCase):
    def test_each_test_runs_once_and_every_target_is_built(self):
        for seed in range(150):
            with self.subTest(seed=seed):
                deps, tests, targets, times = tree(random.Random(seed))
                shards, left_out = test_shards.plan(tests + ["root//mac:only"], targets, deps, times)
                self.assertEqual(sorted(t for s in shards for t in s["tests"]), tests)
                self.assertEqual(left_out, ["root//mac:only"])
                self.assertLessEqual(len(shards), MAX_SHARDS)
                built = set()
                for shard in shards:
                    self.assertLessEqual(set(shard["tests"]), set(shard["targets"]))
                    built |= set().union(*test_shards.closures(deps, shard["targets"]).values())
                self.assertLessEqual(set(tests) | set(targets), built)

    def test_targets_that_need_each_other_are_still_built(self):
        deps = {"root//a:x": {"root//a:y"}, "root//a:y": {"root//a:x"}}
        [shard], _ = test_shards.plan([], list(deps), deps, {"tests": {}, "builds": {}})
        self.assertTrue(shard["targets"])

    def test_a_small_change_runs_in_one_job(self):
        tests = [f"root//a:t{i}" for i in range(50)]
        times = {"tests": {t: 10.0 for t in tests}, "builds": {}}
        shards, _ = test_shards.plan(tests, [], {t: set() for t in tests}, times)
        self.assertEqual(len(shards), 1)

    def test_nothing_selected_is_no_job(self):
        self.assertEqual(test_shards.plan([], [], {}, {"tests": {}, "builds": {}}), ([], []))

    def test_tests_that_share_an_expensive_build_stay_together(self):
        # Two projects of 40 core-minutes of tests, each over a 10-minute build.
        deps, times = {}, {"tests": {}, "builds": {}}
        for project in "ab":
            deps[f"root//{project}:lib"] = set()
            times["builds"][f"root//{project}:lib"] = 10 * MINUTE
            for i in range(20):
                deps[f"root//{project}:t{i}"] = {f"root//{project}:lib"}
                times["tests"][f"root//{project}:t{i}"] = 2 * MINUTE
        shards, _ = test_shards.plan([t for t in deps if ":t" in t], [], deps, times)
        self.assertEqual(sorted(s["name"] for s in shards), ["a", "b"])

    def test_a_slow_new_test_gets_room_once_it_has_been_timed(self):
        tests = [f"root//a:t{i}" for i in range(40)]
        deps = {t: set() for t in [*tests, "root//a:new"]}
        times = {"tests": {t: MINUTE for t in tests}, "builds": {}}
        room = GOAL * CORES * MINUTE
        before, _ = test_shards.plan(list(deps), [], deps, times)
        self.assertEqual(len(before), 1)
        after, _ = test_shards.plan(list(deps), [], deps, test_shards.record(
            times | {"cases": {}}, [{"tests": {"root//a:new": room - 1}, "builds": {}, "cases": {}}]))
        [holder] = [s for s in after if "root//a:new" in s["tests"]]
        self.assertEqual(holder["tests"], ["root//a:new"])

    def test_many_cheap_builds_count_towards_a_jobs_time(self):
        # 200 tests of a second, each over 60 targets of a second: 51 minutes on four cores.
        deps = {f"root//a:t{i}": {f"root//a:l{i}-{j}" for j in range(60)} for i in range(200)}
        times = {"tests": {t: 1.0 for t in deps}, "builds": {library: 1.0 for needs in deps.values() for library in needs}}
        shards, _ = test_shards.plan(list(deps), [], deps, times)
        self.assertGreater(len(shards), 1)

    def test_a_job_installs_only_what_its_tests_need(self):
        browser = "toolchains//node:playwright-1.64-chromium"
        deps = {"root//a:web": {browser}, "root//b:app": {"root//wheelhouse:system-libs"}, browser: set(),
                "root//wheelhouse:system-libs": set()}
        times = {"tests": {"root//a:web": 50 * MINUTE, "root//b:app": 50 * MINUTE}, "builds": {}}
        shards, _ = test_shards.plan(["root//a:web", "root//b:app"], [], deps, times)
        installs = {s["name"]: (s["packages"], s["browsers"]) for s in shards}
        self.assertEqual(installs["a"], ("", True))
        self.assertIn("libx11-dev", installs["b"][0])
        self.assertFalse(installs["b"][1])

    def test_a_package_the_crew_image_lacks_is_named(self):
        fragment = "RUN apt-get install -y \\\n        libx11-dev \\\n        xvfb; \\\n    rm x\n"
        self.assertEqual(test_shards.missing_from(fragment, ["xvfb", "libx11-dev", "libx11", "browsers"]), ["libx11"])


class Times(unittest.TestCase):
    def test_a_measurement_moves_the_earlier_time_half_way(self):
        old = {"tests": {"t": 10.0, "unrun": 7.0}, "builds": {"b": 4.0}, "cases": {"t x": 2.0}}
        measured = [{"tests": {"t": 20.0, "new": 3.0}, "builds": {"b": 6.0}, "cases": {"t x": 4.0}},
                    {"tests": {}, "builds": {"b": 10.0}, "cases": {"t y": 1.0}}]
        self.assertEqual(test_shards.record(old, measured),
                         {"tests": {"t": 15.0, "unrun": 7.0, "new": 3.0}, "builds": {"b": 6.0}, "cases": {"t x": 3.0, "t y": 1.0}})

    def test_only_a_passed_test_is_timed(self):
        def end(name, code):
            return json.dumps({"Event": {"data": {"SpanEnd": {"data": {"TestRun": {
                "suite": {"suite_name": name},
                "command_report": {"details": {"signed_exit_code": code, "metadata": {"execution_time_us": 2_500_000}}}}}}}}})
        lines = [end("root//a:passed", 0), end("root//a:failed", 101), end("root//a:killed", None),
                 '{"Event":{"data":{"SpanStart":{"data":{"TestRun":{}}}}}}'.replace(" ", ""), "Showing"]
        self.assertEqual(test_shards.test_seconds([line.replace('": ', '":') for line in lines]), {"root//a:passed": 2.5})


if __name__ == "__main__":
    unittest.main()

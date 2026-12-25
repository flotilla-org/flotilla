"""buck2/timing.py's reading of Buck2's log output (#5028).

    python3 -m unittest discover -s buck2 -p test_timing.py
"""
import json
import unittest
from unittest import mock

import timing


class Seconds(unittest.TestCase):
    # `buck2 log what-ran` writes minutes and hours before colons (#5494).
    def test_what_ran_durations_read_as_seconds(self):
        cases = {"0.0s": 0.0, "3.1s": 3.1, "59.9s": 59.9, "1:00.0s": 60.0, "2:44.8s": 164.8, "10:42.3s": 642.3,
                 "1:02:03.4s": 3723.4, "": 0.0, None: 0.0}
        for text, expected in cases.items():
            with self.subTest(text=text):
                self.assertAlmostEqual(timing.seconds(text), expected)

    def test_a_duration_in_another_form_is_refused_rather_than_misread(self):
        for text in ("1m2.5s", "850ms", "2:44.8", "x2:44.8s"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                timing.seconds(text)


def node(kind, start, total, **fields):
    return {"kind": kind, "start_offset": start, "total_duration": total, **fields}


class CriticalPath(unittest.TestCase):
    def test_long_actions_are_listed_in_order_and_the_rest_is_summed_by_kind(self):
        nodes = [
            node("load", 0, 500_000),
            node("action", 1_000_000, 3_000_000, name="root//third-party:syn-2", category="rustc", identifier="rlib",
                 execution_kind="ACTION_EXECUTION_KIND_LOCAL"),
            node("action", 4_000_000, 50_000, name="root//x:tiny", category="write", identifier="",
                 execution_kind="ACTION_EXECUTION_KIND_SIMPLE"),
            node("action", 4_050_000, 2_000_000, name="root//flotilla:flotilla", category="rustc", identifier="link",
                 execution_kind="ACTION_EXECUTION_KIND_ACTION_CACHE", reused=True),
        ]
        lines = timing.render_critical_path(nodes)
        # The path ends where its last node does: 4.05 s + 2 s.
        self.assertEqual(lines[0], "critical path 6.0s; start, duration, execution, action:")
        self.assertEqual(len(lines), 4)
        self.assertIn("3.0s  local", lines[1])
        self.assertIn("root//third-party:syn-2", lines[1])
        self.assertIn("action_cache", lines[2])
        self.assertTrue(lines[2].endswith("(reused)"))
        # 6.05 s of path, 5.55 s in nodes: 0.5 s waiting; 0.5 s loading; 0.05 s of short actions.
        self.assertEqual(lines[3], "off the actions above: load 0.5s, waiting 0.5s, short actions 0.1s")

    def test_an_empty_path_says_so(self):
        self.assertEqual(timing.render_critical_path([]), ["(empty)"])


class CacheRow(unittest.TestCase):
    def test_a_command_is_one_row(self):
        summary = ("Build Summary\n- Duration: 26:46.1s\n\nActions\n- Local actions: 794\n- Remote actions: 0\n"
                   "- Cached actions: 11429\n\nFile & Data\n- Total downloaded: 15GiB\n  - RE downloaded: 14GiB\n\n"
                   "Network\n- Download Speed\n  - Average:  27MiB/s\n  - Peak: 360MiB/s\n")
        self.assertEqual(timing.cache_row("build", summary), "| build | 12223 | 11429 (93%) | 14GiB | 27MiB/s / 360MiB/s | 26:46.1s |")

    def test_what_buck_leaves_out_is_none(self):
        self.assertEqual(timing.cache_row("test", "- Duration: 3.0s\n"), "| test | 0 | 0 | 0 |  | 3.0s |")


def ran(category, result, *, allows=True, kind=1, failed=False):
    action = {"name": {"category": category}, "execution_kind": kind, "failed": failed, "allows_cache_upload": allows,
              "cache_upload_result": result}
    return json.dumps({"Event": {"data": {"SpanEnd": {"data": {"ActionExecution": action}}}}}, separators=(",", ":"))


class Stored(unittest.TestCase):
    def test_what_the_cache_takes_and_what_it_was_given(self):
        lines = [
            '{"Event":{"data":{"Instant":{}}}}',
            ran("rustc", 1), ran("genrule", 1), ran("deps", 14),
            ran("rustc", 6, allows=False),  # after cache_guard.py left the cache
            ran("clippy", 6, allows=False),  # never stored
            ran("rustc", 2, kind=3),  # not run here
            ran("rustc", 4, failed=True),
        ]
        self.assertEqual(timing.stored(lines), (4, 2))

    def test_only_a_job_that_could_store_and_did_not_is_warned_of(self):
        cases = {
            "nothing stored": ([ran("rustc", 6, allows=False)], True),
            "something stored": ([ran("rustc", 6, allows=False), ran("deps", 1)], False),
            "only what is never stored": ([ran("clippy", 6, allows=False)], False),
            "all from the cache": ([], False),
        }
        for name, (lines, warned) in cases.items():
            with self.subTest(name), mock.patch.object(timing, "run", return_value="\n".join(lines)):
                self.assertEqual(timing.stored_line(["log"])[1], warned)


if __name__ == "__main__":
    unittest.main()

"""buck2/cache_guard.py's judgement of the shared action cache, and what it does then (#5290).

    python3 -m unittest discover -s buck2 -p test_cache_guard.py
"""
import contextlib
import io
import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import cache_guard


def calls(started, answered, moved=0):
    return {"re_downloads_started": started, "re_downloads_finished_successfully": answered, "re_download_bytes": moved}


def verdicts(samples, window=60, interval=5):
    """Each sample's verdict, a sample every `interval` seconds."""
    watch = cache_guard.Watch(window)
    return [watch.add(i * interval, sample) for i, sample in enumerate(samples)]


class TooSlow(unittest.TestCase):
    def test_a_cache_that_stops_answering_is_left_after_the_window_and_not_before(self):
        found = verdicts([calls(40, 10, 1000)] * 13)
        self.assertEqual(found[:12], [None] * 12)
        self.assertIn("30 calls to it waiting, 0 answered", found[12])

    def test_one_that_trickles_is_left(self):
        # 2000 calls waiting, one answered and 100 kB a second: each waits half an hour.
        self.assertIsNotNone(verdicts([calls(2000 + 5 * i, 5 * i, 500_000 * i) for i in range(13)])[-1])

    def test_one_that_works_is_kept(self):
        cases = {
            "large outputs at 10 MB/s": [calls(8, 0, 50_000_000 * i) for i in range(40)],
            "many small calls": [calls(4 + 500 * i, 500 * i, 1000 * i) for i in range(40)],
            "nothing asked of it, a test running": [calls(300, 300, 9000)] * 40,
            "waits with an idle moment between them": [calls(9, 9 if i % 10 == 9 else 8) for i in range(40)],
            "commands one after the other": [calls(50 if i % 10 < 5 else 9, 40 if i % 10 < 5 else 1) for i in range(40)],
        }
        for name, samples in cases.items():
            with self.subTest(name):
                self.assertEqual(verdicts(samples), [None] * 40)


class Stuck(unittest.TestCase):
    def verdicts(self, samples):
        stuck = cache_guard.Stuck(60)
        return [stuck.add(5 * i, *sample) for i, sample in enumerate(samples)]

    def test_a_command_that_does_nothing_is_left_after_the_window_and_not_before(self):
        # A keepalive ping is traffic, and no sign of work.
        found = self.verdicts([(7, 1000 + 39 * (i // 6), False) for i in range(13)])
        self.assertEqual(found[:12], [None] * 12)
        self.assertIn("nothing in the last 60 s", found[12])

    def test_one_that_works_is_kept(self):
        cases = {
            "a long local action or test": [(7, 0, True)] * 40,
            "one large fetch": [(7, 1_000_000 * i, False) for i in range(40)],
            "analysis": [(i, 0, False) for i in range(40)],
            "a pause shorter than the window": [(7, 0, i % 10 == 0) for i in range(40)],
        }
        for name, samples in cases.items():
            with self.subTest(name):
                self.assertEqual(self.verdicts(samples), [None] * 40)


# A stand-in for Buck2: `build` follows a script of outcomes, one a run, and the
# rest answers from the files it leaves.
BUCK2 = """#!{python}
import json, os, pathlib, sys, time
here = pathlib.Path({here!r})
with open(here / "calls", "a") as calls:
    calls.write(sys.argv[1] + "\\n")
if sys.argv[1] == "build":
    outcome = json.loads((here / "script").read_text())
    (here / "script").write_text(json.dumps(outcome[1:]))
    code = outcome[0]["code"]
    message = "Remote Execution Error on materialize_files" if outcome[0]["fetch"] else "error[E0463]"
    log = pathlib.Path("buck-out/v2/log")
    log.mkdir(parents=True, exist_ok=True)
    (log / f"{{time.time_ns()}}_build_x_events.pb.zst").write_text(json.dumps(
        {{"Event": {{"data": {{"Instant": {{"data": {{"ActionError": {{"message": message}}}}}}}}}}}}, separators=(",", ":")) + "\\n")
    time.sleep(outcome[0].get("sleep", 0))
    sys.exit(code)
if sys.argv[1] == "log":
    print(open(sys.argv[3]).read(), end="")
if sys.argv[1] == "status":
    print(json.dumps({{"snapshot": {{"re_downloads_started": 3}}, "process_info": None}}))
"""


class Guard(unittest.TestCase):
    def run_guard(self, script):
        """The exit status, Buck2's subcommands in order, the job summary, and whether the config is still there."""
        with tempfile.TemporaryDirectory() as directory:
            here = Path(directory)
            (here / "script").write_text(json.dumps(script))
            fake = here / "buck2"
            fake.write_text(BUCK2.format(python=sys.executable, here=directory))
            fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
            config = here / "config"
            config.write_text(cache_guard.REMOTE + "\n")
            environment = {"PATH": f"{directory}{os.pathsep}{os.environ['PATH']}", "GITHUB_STEP_SUMMARY": str(here / "summary")}
            before = os.getcwd()
            os.chdir(directory)
            try:
                with mock.patch.dict(os.environ, environment), mock.patch.object(cache_guard, "CONFIG", config), \
                        mock.patch.object(cache_guard, "INTERVAL", 0.1), contextlib.redirect_stdout(io.StringIO()), \
                        mock.patch.object(cache_guard.Watch.__init__, "__defaults__", (0.5,)):
                    code = cache_guard.guard([str(fake), "build"])
            finally:
                os.chdir(before)
            ran = [line for line in (here / "calls").read_text().split() if line in ("build", "kill")]
            summary = (here / "summary").read_text() if (here / "summary").exists() else ""
            return code, ran, summary, config.exists()

    def test_what_follows_each_end_of_the_command(self):
        passed, broke = {"fetch": False, "code": 0}, {"fetch": True, "code": 3}
        own, stuck = {"fetch": False, "code": 7}, {"fetch": False, "code": 0, "sleep": 60}
        cases = {
            "it passes": ([passed], 0, ["build"], "", True),
            "it fails by itself": ([own], 7, ["build"], "", True),
            "a fetch fails": ([broke, passed], 0, ["build", "kill", "build"], "without a cache", False),
            "a fetch fails, then the command by itself": ([broke, own], 7, ["build", "kill", "build"], "without a cache", False),
            "the cache stops answering": ([stuck, passed], 0, ["build", "kill", "build"], "without a cache", False),
            "without the cache it is quiet for longer than the window": (
                [stuck, {**passed, "sleep": 2}], 0, ["build", "kill", "build"], "without a cache", False),
            "without the cache it fails by itself": ([stuck, own], 7, ["build", "kill", "build"], "without a cache", False),
        }
        for name, (script, code, ran, said, kept) in cases.items():
            with self.subTest(name):
                found = self.run_guard(script)
                self.assertEqual((found[0], found[1], found[3]), (code, ran, kept))
                self.assertIn(said, found[2])
                self.assertEqual(bool(said), bool(found[2]))


if __name__ == "__main__":
    unittest.main()

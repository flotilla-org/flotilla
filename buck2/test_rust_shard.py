"""buck2/rust_shard.py's dealing of tests to shards (#5156, #5541).

    python3 -m unittest discover -s buck2 -p test_rust_shard.py
"""
import contextlib
import io
import os
import random
import sys
import tempfile
import unittest

import rust_shard


def libtest(tests, times, threads):
    """When each test ends as libtest runs them: in order, `threads` at once, the next as one ends."""
    running, ended, waiting = [], [], list(tests)
    now = 0.0
    while running or waiting:
        while waiting and len(running) < threads:
            running.append((now + times[waiting[0]], waiting.pop(0)))
        running.sort()
        now, test = running.pop(0)
        ended.append((now, test, True))
    return ended


class Shards(unittest.TestCase):
    # Whatever was recorded, of these tests or of others since removed, each listed test is in one shard.
    def test_the_shards_hold_every_listed_test_once(self):
        listing = "".join(f"module::case_{number}: test\n" for number in range(290)) + "speed: benchmark\n"
        tests = rust_shard.listed(listing)
        self.assertEqual(len(tests), 290)
        for seed in range(20):
            rng = random.Random(seed)
            timed = rng.sample(tests, rng.choice([0, 1, 200, 290])) + ["module::removed"]
            times = {test: rng.choice([0.0, 0.1, 3.0, 200.0]) for test in timed}
            for count in (1, 7, 8, 290):
                with self.subTest(seed=seed, count=count):
                    shards = rust_shard.deal(tests, times, count)
                    self.assertEqual(sorted(test for shard in shards for test in shard), tests)
                    self.assertEqual(len(shards), count)
                    self.assertTrue(all(shards))

    # Each test went to the shard with the least, so without its last test, its shortest, no shard
    # holds more than the least of them ends with.
    def test_the_recorded_times_even_the_shards_out(self):
        for seed in range(50):
            rng = random.Random(seed)
            times = {f"case_{number}": rng.choice([0.1, 1.0, 5.0, 60.0]) for number in range(rng.randint(8, 300))}
            shards = [[times[test] for test in shard] for shard in rust_shard.deal(sorted(times), times, 8)]
            with self.subTest(seed=seed):
                least = min(map(sum, shards))
                self.assertTrue(all(sum(shard) - min(shard) <= least + 1e-6 for shard in shards))

    # Without times no test is known to be longer, so the shards hold as many each.
    def test_untimed_tests_are_dealt_out_evenly(self):
        sizes = {len(shard) for shard in rust_shard.deal([f"case_{number:03}" for number in range(290)], {}, 8)}
        self.assertEqual(sizes, {36, 37})


class Durations(unittest.TestCase):
    # libtest's stable output times nothing; when each test ended says when the next began.
    def test_what_each_test_took_is_read_from_when_each_ended(self):
        for seed in range(50):
            rng = random.Random(seed)
            times = {f"case_{number:03}": rng.randint(1, 5000) / 10 for number in range(rng.randint(1, 40))}
            for threads in (1, 2, 8):
                with self.subTest(seed=seed, threads=threads):
                    took = rust_shard.durations(sorted(times), libtest(sorted(times), times, threads), threads)
                    self.assertEqual(set(took), set(times))
                    for test, seconds in took.items():
                        self.assertAlmostEqual(seconds, times[test], delta=0.11)

    def test_a_failed_test_is_not_timed_and_a_missing_line_times_none(self):
        ended = [(1.0, "a", False), (3.0, "b", True)]
        self.assertEqual(rust_shard.durations(["a", "b"], ended, 1), {"b": 2.0})
        self.assertEqual(rust_shard.durations(["a", "b", "c"], ended, 1), {})

    # A real process, printing the lines libtest does among a test's own.
    def test_the_binarys_output_and_status_are_passed_on(self):
        script = "print('running 3 tests\\ntest a ... ok\\nnoise\\ntest b - should panic ... ok\\ntest c ... ignored, slow'); raise SystemExit(101)"
        output = io.TextIOWrapper(io.BytesIO())
        with contextlib.redirect_stdout(output):
            status, took = rust_shard.run([sys.executable, "-c", script], ["a", "b", "c"], 2)
        self.assertEqual((status, set(took)), (101, {"a", "b"}))
        self.assertIn(b"noise", output.buffer.getvalue())

    # A process a test left behind holds the output open until the test here lets it go.
    def test_a_process_left_behind_does_not_keep_the_run_waiting(self):
        with tempfile.TemporaryDirectory() as directory:
            hold = f"{directory}/hold"
            os.mkfifo(hold)
            script = f"import subprocess; subprocess.Popen(['cat', {hold!r}]); print('test a ... ok\\nlast words', end='')"
            output = io.TextIOWrapper(io.BytesIO())
            with contextlib.redirect_stdout(output):
                status, took = rust_shard.run([sys.executable, "-c", script], ["a"], 1)
            with open(hold, "wb"):
                pass
        self.assertEqual((status, set(took), output.buffer.getvalue()), (0, {"a"}, b"test a ... ok\nlast words"))


if __name__ == "__main__":
    unittest.main()

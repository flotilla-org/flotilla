"""buck2/rust_shard.py's dealing of tests to shards (#5156).

    python3 -m unittest discover -s buck2 -p test_rust_shard.py
"""
import unittest

import rust_shard


class Shards(unittest.TestCase):
    def test_the_shards_hold_every_listed_test_once(self):
        listing = "".join(f"module::case_{number}: test\n" for number in range(290)) + "speed: benchmark\n"
        tests = rust_shard.listed(listing)
        self.assertEqual(len(tests), 290)
        for count in (1, 7, 8, 290):
            with self.subTest(count=count):
                shards = [rust_shard.shard(tests, index, count) for index in range(1, count + 1)]
                self.assertEqual(sorted(test for shard in shards for test in shard), tests)
                sizes = {len(shard) for shard in shards}
                self.assertLessEqual(max(sizes) - min(sizes), 1)

    def test_a_shard_outside_the_count_is_refused(self):
        for index in (0, 9):
            with self.assertRaises(ValueError):
                rust_shard.shard(["a"], index, 8)


if __name__ == "__main__":
    unittest.main()

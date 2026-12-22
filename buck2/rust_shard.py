#!/usr/bin/env python3
"""Run one shard of a Rust test binary (`sharded_rust_test` in buck2/defs.bzl).

    buck2/rust_shard.py 2/8 TEST_BINARY

The binary's own `--list` is dealt out in name order, every eighth test to a shard, so each test is
in exactly one shard, a new one without being listed anywhere, and a module's tests, which tend to
take alike, are spread over them all.
"""
import subprocess
import sys


def listed(output):
    """The tests of libtest's terse listing: `name: test` lines among any `name: benchmark`."""
    return sorted(line.removesuffix(": test") for line in output.splitlines() if line.endswith(": test"))


def shard(tests, index, count):
    """Shard `index` of 1 to `count`."""
    if not 1 <= index <= count:
        raise ValueError(f"no shard {index} of {count}")
    return tests[index - 1::count]


def main(which, binary):
    index, count = map(int, which.split("/"))
    listing = subprocess.run([binary, "--list", "--format", "terse"], check=True, stdout=subprocess.PIPE, text=True).stdout
    every = listed(listing)
    tests = shard(every, index, count)
    if not tests:
        # Without a name libtest would run every test.
        sys.exit(f"rust_shard.py: shard {which} of {len(every)} tests is empty")
    print(f"shard {which}: {len(tests)} of {len(every)} tests", flush=True)
    return subprocess.call([binary, "--exact", *tests])


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))

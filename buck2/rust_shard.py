#!/usr/bin/env python3
"""Run one shard of a Rust test binary (`sharded_rust_test` in buck2/defs.bzl).

    buck2/rust_shard.py TARGET 2/8 TEST_BINARY

The binary's own `--list` is dealt out by what each test took in earlier runs, the longest first,
each to the shard with the least so far. So each test is in exactly one shard, and a new one needs
no listing: until a run has timed it, it counts as the middle one of those timed. The times are
RUST_SHARD_TIMES, the file of buck2/test_shards.py that splits the CI jobs too: every shard of a run
must deal from the same one. Without it all tests count alike, and are dealt out in name order.

With RUST_SHARD_RECORD, a directory, the shard writes there what its tests took, for the next runs.
"""
import json
import os
import re
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

# libtest's line as a test ends: `test a::b ... ok`, `test a::b - should panic ... FAILED`, `test a::b ... ignored, why`.
RESULT = re.compile(r"test (\S+)(?: - .*)? \.\.\. (ok|FAILED|ignored)\b")

# Written after the binary's output, to end its reading: no line of libtest's holds a NUL.
END = b"\0end\n"


def listed(output):
    """The tests of libtest's terse listing: `name: test` lines among any `name: benchmark`."""
    return sorted(line.removesuffix(": test") for line in output.splitlines() if line.endswith(": test"))


def case(target, test):
    """A test's name in the times file."""
    return f"{target} {test}"


def deal(tests, times, count):
    """The tests in `count` shards, each in name order: the longest first, to the shard with the least."""
    known = [times[test] for test in tests if test in times]
    new = statistics.median(known) if known else 1.0
    shards, costs = [[] for _ in range(count)], [0.0] * count
    for test in sorted(tests, key=lambda test: (-times.get(test, new), test)):
        # The fewest tests decide between equal costs, so tests that take no time spread out too.
        least = min(range(count), key=lambda i: (costs[i], len(shards[i])))
        shards[least].append(test)
        costs[least] += times.get(test, new)
    return [sorted(shard) for shard in shards]


def durations(tests, ended, threads):
    """What each passed test took, from when each ended ([(seconds, test, passed)], in that order).
    libtest starts its tests in order, `threads` at once, the next as one ends. Nothing when an
    ending is missing: the starts would be wrong."""
    if sorted(test for _, test, _ in ended) != sorted(tests):
        return {}
    starts = dict(zip(tests, [0.0] * threads + [at for at, _, _ in ended]))
    return {test: round(at - starts[test], 1) for at, test, passed in ended if passed}


def run(command, tests, threads):
    """The binary's exit status, its output passed on, and what its tests took."""
    begun, ended = time.monotonic(), []

    def read(output):
        for line in output:
            at = time.monotonic() - begun
            sys.stdout.buffer.write(line.removesuffix(END))
            sys.stdout.buffer.flush()
            if line.endswith(END):
                return
            if found := RESULT.match(line.decode(errors="replace")):
                ended.append((at, found[1], found[2] == "ok"))

    outlet, inlet = os.pipe()
    with open(outlet, "rb") as output:
        reader = threading.Thread(target=read, args=(output,), daemon=True)
        reader.start()
        status = subprocess.Popen(command, stdout=inlet).wait()
        # The pipe may stay open after the binary: a process a test left behind can hold it.
        os.write(inlet, END)
        os.close(inlet)
        reader.join()
    return status, durations(tests, ended, threads)


def main(target, which, binary):
    index, count = map(int, which.split("/"))
    listing = subprocess.run([binary, "--list", "--format", "terse"], check=True, stdout=subprocess.PIPE, text=True).stdout
    every = listed(listing)
    times = {}
    if os.environ.get("RUST_SHARD_TIMES"):
        cases = json.loads(Path(os.environ["RUST_SHARD_TIMES"]).read_text(encoding="utf-8")).get("cases", {})
        times = {test: cases[case(target, test)] for test in every if case(target, test) in cases}
    tests = deal(every, times, count)[index - 1]
    if not tests:
        # Without a name libtest would run every test.
        sys.exit(f"rust_shard.py: shard {which} of {len(every)} tests is empty")
    print(f"shard {which}: {len(tests)} of {len(every)} tests, {len(times)} of them timed before", flush=True)
    threads = int(os.environ.get("RUST_TEST_THREADS") or os.cpu_count() or 1)
    status, took = run([binary, "--exact", *tests], tests, threads)
    if took and os.environ.get("RUST_SHARD_RECORD"):
        directory = Path(os.environ["RUST_SHARD_RECORD"])
        directory.mkdir(parents=True, exist_ok=True)
        name = f"{target}-{index}".replace("/", "_").replace(":", "_")
        (directory / f"{name}.json").write_text(json.dumps({case(target, test): s for test, s in took.items()}), encoding="utf-8")
    return status


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))

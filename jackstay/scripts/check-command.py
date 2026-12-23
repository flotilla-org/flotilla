#!/usr/bin/env python3
"""Run one command as a check: the viewer tests and ABI checks in targets.bzl.

  check-command.py [--env NAME=VALUE]... [--timeout SECONDS] [--fail]
                   [--expect REGEX] [--quiet] [--zig-cache DIR] -- CMD...

The check passes when CMD exits 0 (non-zero with --fail) within the timeout
and, with --expect, its output matches REGEX; CTest's ENVIRONMENT, TIMEOUT,
WILL_FAIL and PASS_REGULAR_EXPRESSION, which these checks used before.
--quiet keeps a passing command's stdout out of the log (zig translate-c).
{tmp} in CMD is a fresh directory, removed afterwards, for outputs nobody
reads (`zig cc -o {tmp}/x.obj`: zig writes Windows objects beside the
source even when told /dev/null).
--zig-cache gives CMD its own copy of a Zig global cache built beforehand: Zig
writes to the cache it uses, and DIR is a build output.
"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile


def main(argv):
    parser = argparse.ArgumentParser(usage=__doc__)
    parser.add_argument("--env", action="append", default=[])
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--fail", action="store_true")
    parser.add_argument("--expect")
    parser.add_argument("--quiet", action="store_true")
    parser.add_argument("--zig-cache")
    parser.add_argument("cmd", nargs="+")
    args = parser.parse_args(argv)
    env = dict(os.environ)
    for setting in args.env:
        name, _, value = setting.partition("=")
        env[name] = value
    with tempfile.TemporaryDirectory(prefix="jackstay-check-") as tmp:
        cmd = [arg.replace("{tmp}", tmp) for arg in args.cmd]
        if args.zig_cache:
            env["ZIG_GLOBAL_CACHE_DIR"] = shutil.copytree(args.zig_cache, os.path.join(tmp, "zig-global"))
            env["ZIG_LOCAL_CACHE_DIR"] = os.path.join(tmp, "zig-local")
        try:
            result = subprocess.run(cmd, env=env, capture_output=True, text=True, errors="replace", timeout=args.timeout)
        except subprocess.TimeoutExpired as timeout:
            # run() leaves a timed-out child's partial output as bytes.
            for stream, data in ((sys.stdout, timeout.stdout), (sys.stderr, timeout.stderr)):
                stream.write(data.decode(errors="replace") if isinstance(data, bytes) else data or "")
            sys.exit(f"timed out after {args.timeout:g}s: {args.cmd}")
    failed = result.returncode != 0
    problems = []
    if failed != args.fail:
        problems.append(f"exit code {result.returncode}, expected {'non-zero' if args.fail else '0'}")
    if args.expect and not re.search(args.expect, result.stdout + result.stderr):
        problems.append(f"no output matches {args.expect!r}")
    if problems or not args.quiet:
        sys.stdout.write(result.stdout)
    sys.stderr.write(result.stderr)
    if problems:
        sys.exit(f"{args.cmd}: " + "; ".join(problems))


if __name__ == "__main__":
    main(sys.argv[1:])

#!/usr/bin/env python3
"""Print the Buck test targets a change between two commits can affect (#4884).

    buck/affected_tests.py <base> <head>      # one target per line

Every test target that depends, directly or transitively, on a file the diff
touches is printed: Buck's `owner()` maps each changed file to the targets
whose sources hold it, and `rdeps()` over the whole tree finds the tests above
them. A change Buck cannot attribute to a source (its own configuration, the
toolchains, the shared .bzl files, the generated third-party rules) selects
every test; a changed project BUCK file selects every test that depends on
any target of that project. Deleted files have no owner left and select
nothing on their own; whatever referenced them changed too.

Run it from the tree's root with buck2 on PATH; <base> and <head> are any Git
revisions (for a pull request, `git merge-base origin/main HEAD` and HEAD).
"""
import subprocess
import sys

# Paths whose change can alter every target.
GLOBAL = (".buckconfig", ".buckroot", ".buckversion", "reindeer.toml", "rust-toolchain.toml", "toolchains/", "buck/", "third-party/", "BUCK")
TESTS = 'kind("rust_test", {})'


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def uquery(expr, files=()):
    # `%Ss` in `expr` expands to the set of `files`.
    args = ["buck2", "uquery", expr, *files]
    out = subprocess.run(args, check=True, capture_output=True, text=True).stdout
    return {line.strip() for line in out.splitlines() if line.strip()}


def main(base, head):
    changed = [line for line in git("diff", "--name-only", "--diff-filter=d", f"{base}...{head}").splitlines() if line]
    if not changed:
        return set()
    if any(path == g or (g.endswith("/") and path.startswith(g)) for path in changed for g in GLOBAL):
        return uquery(TESTS.format("//..."))
    tests = set()
    projects = sorted({path.split("/")[0] for path in changed if path.endswith("/BUCK") and path.count("/") == 1})
    if projects:
        targets = " + ".join(f"//{project}:" for project in projects)
        tests |= uquery(TESTS.format(f"rdeps(//..., {targets})"))
    sources = [path for path in changed if not path.endswith("/BUCK")]
    if sources:
        # owner() fails on a path outside every package; those (top-level
        # docs, workflows) cannot affect a Buck target.
        tests |= uquery(TESTS.format("rdeps(//..., owner(%Ss))"), sources)
    return tests


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    for target in sorted(main(sys.argv[1], sys.argv[2])):
        print(target)

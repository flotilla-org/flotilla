#!/usr/bin/env python3
"""Print the Buck test targets a change between two commits can affect (#4884).

    buck2/affected_tests.py <base> <head>      # one target per line

Every test target that depends, directly or transitively, on a file the diff
touches is printed: Buck's `owner()` maps each changed file to the targets
whose sources hold it, and `rdeps()` over the whole tree finds the tests above
them. A change Buck cannot attribute to a source (its own configuration, the
toolchains, the shared .bzl files, the generated third-party rules) selects
every test; a changed project BUCK file selects every test that depends on
any target of that project. A deleted file has no owner left, and a glob may
have held it without any source naming it (an embedded stdlib file, a test
fixture), so it selects every test above its project, as a changed BUCK does.
Renames are read as a deletion and an addition, so a file moved out of a glob
counts as deleted from its old project.

Targets listed in buck2/not-under-buck.txt (tests that run Cargo themselves
or rely on Cargo's target/ layout) are left out; `--all` prints every test
target but those.

Run it from the tree's root with buck2 on PATH; <base> and <head> are any Git
revisions (for a pull request, `git merge-base origin/main HEAD` and HEAD).
"""
import json
import os
import subprocess
import sys

# Paths whose change can alter every target.
GLOBAL = (".buckconfig", ".cargo/", ".buckroot", ".buckversion", "reindeer.toml", "rust-toolchain.toml", "toolchains/", "buck2/", "third-party/", "BUCK")
TESTS = 'kind("rust_test", {})'
NOT_UNDER_BUCK = os.path.join(os.path.dirname(os.path.abspath(__file__)), "not-under-buck.txt")


def not_under_buck():
    lines = (line.split("#")[0].split() for line in open(NOT_UNDER_BUCK))
    return {"root" + words[0] for words in lines if words}


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def uquery(expr):
    out = subprocess.run(["buck2", "uquery", expr], check=True, capture_output=True, text=True).stdout
    return {line.strip() for line in out.splitlines() if line.strip()}


def main(base, head):
    every = [line for line in git("diff", "--name-only", "--no-renames", f"{base}...{head}").splitlines() if line]
    if not every:
        return set()
    if any(path == g or (g.endswith("/") and path.startswith(g)) for path in every for g in GLOBAL):
        return uquery(TESTS.format("//..."))
    deleted = set(git("diff", "--name-only", "--no-renames", "--diff-filter=D", f"{base}...{head}").splitlines())
    changed = [path for path in every if path not in deleted]
    tests = set()
    # A project is a top-level directory with a BUCK package; a deleted file
    # outside one (top-level docs, workflows) affects no target.
    projects = sorted({path.split("/")[0] for path in every
                       if "/" in path and (path in deleted or path.count("/") == 1 and path.endswith("/BUCK"))
                       and os.path.isfile(os.path.join(path.split("/")[0], "BUCK"))})
    if projects:
        targets = " + ".join(f"//{project}:" for project in projects)
        tests |= uquery(TESTS.format(f"rdeps(//..., {targets})"))
    sources = [path for path in changed if not path.endswith("/BUCK")]
    if sources:
        # A path no target holds (top-level docs, workflows) owns nothing.
        for start in range(0, len(sources), 200):
            owners = " + ".join("owner(%s)" % json.dumps(path) for path in sources[start:start + 200])
            tests |= uquery(TESTS.format(f"rdeps(//..., {owners})"))
    return tests


if __name__ == "__main__":
    if sys.argv[1:] == ["--all"]:
        selected = uquery(TESTS.format("//..."))
    elif len(sys.argv) == 3:
        selected = main(sys.argv[1], sys.argv[2])
    else:
        sys.exit(__doc__)
    for target in sorted(selected - not_under_buck()):
        print(target)

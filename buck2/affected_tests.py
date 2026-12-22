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

`--all` prints every test target. `--rust` before either form prints the
first-party Rust targets (libraries, binaries, tests) instead, which
buck2.yml's Clippy job checks (buck2/lint.py). `--build` prints every target
instead (libraries, binaries, tests, generated files), which buck2.yml
builds: on a pull request only what the change can affect, by the same rules.

Run it from the tree's root with buck2 on PATH; <base> and <head> are any Git
revisions (for a pull request, `git merge-base origin/main HEAD` and HEAD).
"""
import json
import os
import subprocess
import sys

# Paths whose change can alter every target.
GLOBAL = (".buckconfig", ".cargo/", ".buckroot", ".buckversion", "reindeer.toml", "rust-toolchain.toml", "toolchains/", "buck2/", "third-party/", "BUCK")
# The Rust tests, and the libraries whose doctests `buck2 test` runs
# (`doctests = True`): what buck2/platform_tests.py runs on macOS and Windows.
RUST_TESTS = 'kind("rust_test", {0}) + attrfilter(doctests, "True", kind("rust_library", {0}))'
# Every test target: those, and the script_tests the non-Rust checks run under
# (buck2/script_test/defs.bzl), whose macOS- and Windows-only ones buck2.yml's
# macOS and Windows jobs run.
TESTS = RUST_TESTS + ' + kind("script_test", {0})'


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def uquery(expr):
    out = subprocess.run(["buck2", "uquery", expr], check=True, capture_output=True, text=True).stdout
    return {line.strip() for line in out.splitlines() if line.strip()}


def main(base, head):
    return affected(base, head, TESTS)


def affected(base, head, template):
    """The targets of `template` (a query with `{}` for the universe) that a
    change between two commits can affect."""
    every = [line for line in git("diff", "--name-only", "--no-renames", f"{base}...{head}").splitlines() if line]
    if not every:
        return set()
    if any(path == g or (g.endswith("/") and path.startswith(g)) for path in every for g in GLOBAL):
        return uquery(template.format("//..."))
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
        tests |= uquery(template.format(f"rdeps(//..., {targets})"))
    sources = [path for path in changed if not path.endswith("/BUCK")]
    if sources:
        # A path no target holds (top-level docs, workflows) owns nothing.
        for start in range(0, len(sources), 200):
            owners = " + ".join("owner(%s)" % json.dumps(path) for path in sources[start:start + 200])
            tests |= uquery(template.format(f"rdeps(//..., {owners})"))
    return tests


# Every first-party Rust target, for Clippy (buck2/lint.py).
RUST = 'kind("rust_library|rust_binary|rust_test", {}) - //third-party/...'

# Every target, for the build (#5028).
BUILD = "{}"


if __name__ == "__main__":
    args = sys.argv[1:]
    template = TESTS
    if args[:1] == ["--rust"]:
        template, args = RUST, args[1:]
    elif args[:1] == ["--build"]:
        template, args = BUILD, args[1:]
    if args == ["--all"]:
        selected = uquery(template.format("//..."))
    elif len(args) == 2:
        selected = affected(args[0], args[1], template)
    else:
        sys.exit(__doc__)
    for target in sorted(selected):
        print(target)

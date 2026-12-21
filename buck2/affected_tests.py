#!/usr/bin/env python3
"""Print the Buck test targets a change between two commits can affect (#4884).

    buck2/affected_tests.py [--platform linux|macos|windows] <base> <head>   # one target per line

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

`--all` prints every test target.

`--platform macos` (or `windows`) keeps only the tests labelled `ci-macos`
(`ci-windows`), which are compatible with that OS alone and which buck2.yml's
macOS (Windows) job runs; `--platform linux`, the default, leaves them out.

Run it from the tree's root with buck2 on PATH; <base> and <head> are any Git
revisions (for a pull request, `git merge-base origin/main HEAD` and HEAD).
"""
import json
import os
import subprocess
import sys

# Paths whose change can alter every target.
GLOBAL = (".buckconfig", ".cargo/", ".buckroot", ".buckversion", "reindeer.toml", "rust-toolchain.toml", "toolchains/", "buck2/", "third-party/", "BUCK")
# Every test rule: rust_test, and the sh_test, python_test and other test rules
# the projects' targets.bzl declare.
TESTS = 'kind("_test$", {})'


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def uquery(expr):
    out = subprocess.run(["buck2", "uquery", expr], check=True, capture_output=True, text=True).stdout
    return {line.strip() for line in out.splitlines() if line.strip()}


# The label each OS-only test carries, and the OS whose job runs it.
PLATFORM_LABELS = {"macos": "ci-macos", "windows": "ci-windows"}


def for_platform(tests, platform):
    """`tests` narrowed to those `platform`'s job runs."""
    if not tests:
        return tests
    labelled = {}
    for os_name, label in PLATFORM_LABELS.items():
        labelled[os_name] = uquery('attrfilter(labels, "%s", set(%s))' % (label, " ".join(sorted(tests))))
    if platform == "linux":
        return tests - set().union(*labelled.values())
    return labelled[platform]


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
    argv = sys.argv[1:]
    platform = "linux"
    if len(argv) >= 2 and argv[0] == "--platform":
        platform = argv[1]
        argv = argv[2:]
        if platform not in ("linux", *PLATFORM_LABELS):
            sys.exit(__doc__)
    if argv == ["--all"]:
        selected = uquery(TESTS.format("//..."))
    elif len(argv) == 2:
        selected = main(argv[0], argv[1])
    else:
        sys.exit(__doc__)
    selected = for_platform(selected, platform)
    for target in sorted(selected):
        print(target)

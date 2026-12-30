#!/usr/bin/env python3
"""Print the Buck test targets a change between two commits can affect (#4884).

    buck2/affected_tests.py <base> <head>      # one target per line

Buck hashes every target of both commits (`buck2 targets
--show-unconfigured-target-hash`): the hash covers the target's attributes,
for every platform, and the contents of its source files. The targets whose
hash differs are the changed ones, and every test above them in Buck's graph
is printed. So a regenerated BUCK file, a bumped dependency or
a deleted file selects what it alters, and a file no target holds (docs, the
scripts CI runs directly) selects nothing (#5291).

What the hash leaves out is added to the changed targets:

- a rule's own code: a changed file that a rule's .bzl loads, directly or
  not, changes every target of that rule. A macro's change shows in the
  attributes of the targets it makes;
- a file's mode: a source whose executable bit changed, or a symbolic link;
- a PACKAGE file: every target at or below its directory.

The host's compiler is in the hash: toolchains//:rust carries
rust-toolchain.toml's channel. Four things still select everything:

- Buck itself changed (BUCK_ITSELF): it runs every action and test, and one
  version's hashes say nothing of another's;
- Buck's configuration (`buck2 audit config`) differs, the prelude's pin
  included: rule code may read any value, which no hash shows;
- the execution platform changed: every action runs on it;
- Buck cannot load the base commit, so there is nothing to compare with.

The base commit is written to a temporary directory and hashed by a Buck
daemon of its own, which takes about ten seconds, most of them fetching the
prelude and loading the tree.

`--all` prints every test target. `--rust` before either form prints the
first-party Rust targets (libraries, binaries, tests) instead, which
buck2.yml's Clippy job checks (buck2/lint.py). `--build` prints every target
instead (libraries, binaries, tests, generated files), which buck2.yml
builds: on a pull request only what the change can affect, by the same rules.
`--touches //<project>: BASE` prints true or false: whether what changed from
BASE to the checkout can affect a target of that project, and true when BASE is
not a commit this checkout has (a new branch, or one pushed over).
What was changed is said on stderr.

Run it from the tree's root with buck2 on PATH. <head> must be the commit
checked out, since Buck reads the files there; <base> is any Git revision (for
a pull request, `git merge-base origin/main HEAD`).
"""
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile

# The files that pin the Buck2 binary.
BUCK_ITSELF = (".buckversion", "buck2/fetch-tools.sh")
PATTERNS = ("//...", "toolchains//...")
# The Rust tests, and the libraries whose doctests `buck2 test` runs
# (`doctests = True`): what buck2/platform_tests.py runs on macOS and Windows.
RUST_TESTS = 'kind("rust_test", {0}) + attrfilter(doctests, "True", kind("rust_library", {0}))'
# Every test target: those, and the script_tests the non-Rust checks run under
# (buck2/script_test/defs.bzl), whose macOS- and Windows-only ones buck2.yml's
# macOS and Windows jobs run. A script_test labelled `own-job` runs in a job of
# its own (buck2/platform_tests.py's tables), which Test does not wait for, so
# it is left out here.
TESTS = RUST_TESTS + ' + (kind("script_test", {0}) - attrfilter(labels, "own-job", {0}))'


def run(*command, **kwargs):
    done = subprocess.run(command, capture_output=True, encoding="utf-8", **kwargs)
    if done.returncode:
        sys.stderr.write(done.stderr)
        done.check_returncode()
    return done.stdout


def git(*args, **kwargs):
    return run("git", *args, **kwargs)


def uquery(expr):
    return {line.strip() for line in run("buck2", "uquery", expr).splitlines() if line.strip()}


def tree_path(cell_path):
    """`root//a/b` as `a/b`, `toolchains//a` as `toolchains/a`; None in the
    prelude, which .buckconfig pins."""
    cell, _, path = cell_path.partition("//")
    return {"root": path, "toolchains": f"toolchains/{path}"}.get(cell)


def load_tree(tree):
    """A tree's Buck configuration, and every target: label -> its rule
    (`type`), `hash` and source files (`inputs`)."""
    config = json.loads(run("buck2", "audit", "config", "--all-cells", "--json", cwd=tree))
    # Not --streaming, whose hashes leave out the files' contents.
    out = run("buck2", "targets", *PATTERNS, "--json-lines", "--show-unconfigured-target-hash", "--target-hash-function", "strong",
              "-a", r"^buck\.(type|package|target_hash|inputs)$|^name$", cwd=tree)
    return config, {f"{node['buck.package']}:{node['name']}": {
        "type": node["buck.type"],
        "hash": node["buck.target_hash"],
        "inputs": {tree_path(path) for path in node["buck.inputs"]},
    } for node in map(json.loads, out.splitlines())}


def load_commit(commit):
    """load_tree of a commit, or None if Buck cannot load it."""
    root = git("rev-parse", "--show-toplevel").strip()
    # The lab's Mac runner has Python 3.9, which lacks this option.
    lenient = {"ignore_cleanup_errors": True} if sys.version_info >= (3, 10) else {}
    with tempfile.TemporaryDirectory(prefix="affected-", **lenient) as tmp:
        tmp = os.path.realpath(tmp)
        tree = os.path.join(tmp, "tree")
        os.mkdir(tree)
        # With an index of its own, as a contained checkout cannot add a worktree.
        env = os.environ | {"GIT_INDEX_FILE": os.path.join(tmp, "index")}
        git("read-tree", commit, cwd=root, env=env)
        # Forced, as CI's own checkout is: older commits hold katzensteg/BUCK and
        # katzensteg/buck/, one name on a disk that ignores case.
        git("checkout-index", "--all", "--force", "--quiet", f"--prefix={tree.replace(os.sep, '/')}/", cwd=root, env=env)
        # This checkout's own settings are not in Git, and change attributes.
        local = os.path.join(root, ".buckconfig.local")
        if os.path.exists(local):
            shutil.copy(local, tree)
        try:
            return load_tree(tree)
        except subprocess.CalledProcessError:
            return None
        finally:
            # Stops its daemon too.
            subprocess.run(["buck2", "clean"], cwd=tree, capture_output=True)


def rule_files():
    """Each file the tree loads (a .bzl, a BUCK) -> the files it loads itself."""
    out = run("buck2", "targets", *PATTERNS, "--streaming", "--imports", "--json-lines", "-a", "^name$")
    return {node["buck.file"]: node["buck.imports"] for node in map(json.loads, out.splitlines()) if "buck.imports" in node}


def users():
    """Each target of this checkout -> those that refer to it directly, in a
    select() or a compatibility as well as in a dependency."""
    graph = json.loads(run("buck2", "uquery", "deps(//...)", "--json", "-a", r"^buck\.(deps|configuration_deps)$"))
    found = {}
    for label, node in graph.items():
        for used in node["buck.deps"] + node["buck.configuration_deps"]:
            found.setdefault(used, set()).add(label)
    return found


def reached(start, edges):
    """`start` and all that `edges` (each -> the next ones) leads to from it."""
    seen, todo = set(start), list(start)
    while todo:
        new = set(edges.get(todo.pop(), ())) - seen
        seen |= new
        todo += new
    return seen


def changed_targets(before, after, paths, modes, imports):
    """The targets a change alters themselves, before any that depend on them:
    `before` and `after` are the targets of the two commits, `paths` every
    file changed, `modes` those whose change the hash may not show, `imports`
    is rule_files()."""
    # A target the change removed has nothing above it now.
    changed = {label for label in after if before.get(label) != after[label]}
    changed |= {label for label, target in after.items() if target["inputs"] & modes}
    rule_file = {label: target["type"].rpartition(":")[0] for label, target in after.items()}
    rewritten = {file for file in set(rule_file.values()) if {tree_path(each) for each in reached([file], imports)} & paths}
    changed |= {label for label, file in rule_file.items() if file in rewritten}
    for path in paths:
        directory, _, name = f"/{path}".rpartition("/")
        if name == "PACKAGE":
            changed |= {label for label in after if f"/{tree_path(label).split(':')[0]}/".startswith(f"{directory}/")}
    return changed


def files_changed(base, head):
    """Each file changed -> [old mode, new mode, old, new, status]."""
    # Entries are `:<old mode> <new mode> <old> <new> <status>`, then the path.
    fields = git("diff", "--raw", "-z", "--no-renames", f"{base}...{head}").split("\0")
    return {path: entry[1:].split() for entry, path in zip(fields[::2], fields[1::2])}


def above(entries, base_tree, head_tree, imports, used):
    """The targets a change alters with all above them, and None; or None and
    why that is every target. The trees are load_commit's or load_tree's."""
    if base_tree is None or head_tree is None:
        return None, "Buck cannot load both commits"
    (base_config, before), (config, after) = base_tree, head_tree
    if base_config != config:
        return None, "Buck's configuration changed"
    modes = {path for path, (old, new, *_) in entries.items() if old != new or new == "120000"}
    changed = changed_targets(before, after, set(entries), modes, imports)
    selected = reached(changed, used)
    platform = config["root//build.execution_platforms"]
    if platform in selected:
        return None, f"{platform} is the execution platform"
    print(f"affected_tests.py: {len(changed)} targets changed", file=sys.stderr)
    return selected, None


def main(base, head):
    return affected(base, head, TESTS)


def affected(base, head, template, drivers=()):
    """The targets of `template` (a query with `{}` for the universe) that a
    change between two commits can affect. `drivers` are the scripts the
    caller runs those targets with: a change to one selects them all."""
    if git("rev-parse", f"{head}^{{commit}}") != git("rev-parse", "HEAD"):
        sys.exit(f"affected_tests.py: {head} is not checked out")
    entries = files_changed(base, head)
    if not entries:
        return set()

    def everything(reason):
        print(f"affected_tests.py: everything: {reason}", file=sys.stderr)
        return uquery(template.format("//..."))

    for path in BUCK_ITSELF:
        if path in entries:
            return everything(f"{path} pins Buck itself")
    for path in drivers:
        if path in entries:
            return everything(f"{path} runs these targets")
    with concurrent.futures.ThreadPoolExecutor() as pool:
        base_tree = pool.submit(load_commit, git("merge-base", base, head).strip())
        head_tree = load_tree(".")
        imports = rule_files()
        base_tree = base_tree.result()
    selected, whole = above(entries, base_tree, head_tree, imports, users())
    return everything(whole) if whole else selected & uquery(template.format("//..."))


def touches(pattern, base):
    """Whether a change from `base` to the checkout can affect a target of `pattern`."""
    if subprocess.run(["git", "cat-file", "-e", f"{base}^{{commit}}"], capture_output=True).returncode:
        return True
    return bool(affected(base, "HEAD", "{}") & uquery(pattern))


def affected_by_each(changes):
    """For each (base, head) of `changes`, the targets of the checkout it can
    affect. The checkout holds all of them, one on top of another: a staging
    batch, whose failures linux_test.py puts down to its pull requests."""
    imports, used, every = rule_files(), users(), uquery("//...")
    commits = sorted({commit for change in changes for commit in change})
    # Each has a daemon of its own while it loads.
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        trees = dict(zip(commits, pool.map(load_commit, commits)))
    found = []
    for base, head in changes:
        entries = files_changed(base, head)
        whole = next((path for path in BUCK_ITSELF if path in entries), None)
        selected = set()
        if entries and not whole:
            selected, whole = above(entries, trees[base], trees[head], imports, used)
        found.append(every if whole else selected & every)
    return found


# Every first-party Rust target, for Clippy (buck2/lint.py).
RUST = 'kind("rust_library|rust_binary|rust_test", {}) - //third-party/...'

# Every target, for the build (#5028).
BUILD = "{}"


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["--touches"] and len(args) == 3:
        print("true" if touches(*args[1:]) else "false")
        sys.exit()
    template, drivers = TESTS, ()
    if args[:1] == ["--rust"]:
        template, drivers, args = RUST, ("buck2/lint.py",), args[1:]
    elif args[:1] == ["--build"]:
        template, args = BUILD, args[1:]
    if args == ["--all"]:
        selected = uquery(template.format("//..."))
    elif len(args) == 2:
        selected = affected(args[0], args[1], template, drivers)
    else:
        sys.exit(__doc__)
    for target in sorted(selected):
        print(target)

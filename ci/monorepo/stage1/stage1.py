#!/usr/bin/env python3
"""Build the monorepo stage-1 tree (#4791) from the twelve repositories' heads.

    python3 ci/monorepo/stage1/stage1.py --work /tmp/mono [--ref cleat=<rev>] [--source cleat=<path or url>]

Steps, each a commit (or merge) in <work>/tree:
  1. clone each repository at its ref (repos.toml, overridable) into <work>/src;
  2. move flotilla beneath flotilla/ with one rename commit on top of its head,
     so its history and commit ids stay as they are; rewrite every other
     history into its top-level directory (git filter-repo
     --to-subdirectory-filter);
  3. merge each other repository into flotilla's line with --no-ff
     --allow-unrelated-histories;
  4. fold the per-project workspaces into the root workspace (workspace.py);
  5. root toolchain, Cargo configuration, nextest configuration and .gitignore;
  6. move the workflows to the root, gated on selection (workflows.py);
  7. resolve the one lock with `cargo update` (decision 5).

Every step is mechanical, and nothing here names a commit: steps 4 to 6 read
the cloned heads. Fixes that need judgement are not the tool's: a fix that
works standalone lands in its own repository, and a tree-only fix is a commit
on the trial branch, rebased onto each rebuilt tree (README.md).
Requires git, git-filter-repo, cargo and the packages in requirements.txt.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import root_files  # noqa: E402
import workflows  # noqa: E402
import workspace  # noqa: E402


def run(*args, cwd=None, capture=False, env=None):
    print("+", " ".join(str(a) for a in args), file=sys.stderr)
    result = subprocess.run([str(a) for a in args], cwd=cwd, check=True, text=True,
                            stdout=subprocess.PIPE if capture else None, env=env)
    return result.stdout.strip() if capture else None


def git(tree, *args, capture=False):
    return run("git", "-C", tree, *args, capture=capture)


def commit(tree: Path, message: str) -> bool:
    git(tree, "add", "-A")
    if subprocess.run(["git", "-C", str(tree), "diff", "--cached", "--quiet"]).returncode == 0:
        print(f"(nothing to commit for: {message.splitlines()[0]})", file=sys.stderr)
        return False
    git(tree, "commit", "-q", "--no-verify", "-m", message)
    return True


def load_repositories(overrides_ref, overrides_source):
    config = tomllib.loads((HERE / "repos.toml").read_text())["repository"]
    for repository in config:
        repository["ref"] = overrides_ref.get(repository["name"], repository["ref"])
        repository["source"] = overrides_source.get(repository["name"], repository["url"])
    return config


def clone(repositories, src: Path) -> dict[str, str]:
    heads = {}
    src.mkdir(parents=True, exist_ok=True)
    for repository in repositories:
        destination = src / repository["name"]
        if destination.exists():
            shutil.rmtree(destination)
        run("git", "clone", "--quiet", "--no-tags", "--no-local", repository["source"], destination)
        # A ref names a commit, a tag or a branch of the source (cloned as origin/<branch>).
        revision = next((candidate for candidate in (repository["ref"], f"origin/{repository['ref']}")
                         if subprocess.run(["git", "-C", str(destination), "rev-parse", "--verify", "--quiet",
                                            f"{candidate}^{{commit}}"], stdout=subprocess.DEVNULL).returncode == 0), None)
        if revision is None:
            raise SystemExit(f"{repository['name']}: no commit or branch {repository['ref']} in {repository['source']}")
        git(destination, "checkout", "--quiet", "--detach", revision)
        heads[repository["name"]] = git(destination, "rev-parse", "HEAD", capture=True)
        # filter-repo rewrites only what is reachable; keep exactly the head.
        git(destination, "checkout", "--quiet", "-B", "stage1-head")
        for branch in git(destination, "for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes",
                          capture=True).splitlines():
            if branch != "refs/heads/stage1-head":
                git(destination, "update-ref", "-d", branch)
    return heads


MOVE_MESSAGE = """monorepo: move flotilla beneath flotilla/

Only renames: every file keeps its content and mode. flotilla's history is
not rewritten (#4791), so `git blame` and `git log --follow` reach past this
commit and main's commit ids stay valid.
"""


def move_beneath(destination: Path, directory: str) -> None:
    """Add one commit on top of the head that renames every path to <directory>/<path>.

    The commit's tree holds the head's tree as its only entry, so nothing but
    the paths changes.
    """
    head_tree = git(destination, "rev-parse", "HEAD^{tree}", capture=True)
    tree = subprocess.run(["git", "-C", str(destination), "mktree"], input=f"040000 tree {head_tree}\t{directory}\n",
                          check=True, text=True, stdout=subprocess.PIPE).stdout.strip()
    moved = subprocess.run(["git", "-C", str(destination), "commit-tree", tree, "-p", "HEAD", "-F", "-"],
                           input=MOVE_MESSAGE, check=True, text=True, stdout=subprocess.PIPE).stdout.strip()
    git(destination, "reset", "--quiet", "--hard", moved)


def rewrite(repositories, src: Path) -> None:
    """flotilla (the first) gains a move commit; every other history is rewritten beneath its directory."""
    first, *rest = repositories
    move_beneath(src / first["name"], first["name"])
    for repository in rest:
        run("git", "filter-repo", "--quiet", "--force", "--to-subdirectory-filter", repository["name"],
            cwd=src / repository["name"])


def merge(repositories, src: Path, tree: Path, heads: dict[str, str]) -> None:
    if tree.exists():
        shutil.rmtree(tree)
    first, *rest = repositories
    run("git", "clone", "--quiet", "--no-local", "--branch", "stage1-head", src / first["name"], tree)
    git(tree, "remote", "remove", "origin")
    git(tree, "checkout", "--quiet", "-B", "monorepo-stage1")
    git(tree, "branch", "-D", "stage1-head")
    for repository in rest:
        name = repository["name"]
        git(tree, "fetch", "--quiet", "--no-tags", src / name, f"stage1-head:refs/stage1/{name}")
        git(tree, "merge", "--quiet", "--no-ff", "--allow-unrelated-histories", "-m",
            f"Merge {name} into {name}/\n\n{repository['url']} at {heads[name]}", f"refs/stage1/{name}")
        git(tree, "update-ref", "-d", f"refs/stage1/{name}")


def fold(tree: Path, repositories) -> list[str]:
    names = [r["name"] for r in repositories]
    mapping = {}
    for repository in repositories:
        for url in [repository["url"]] + [f"https://github.com/{a}" for a in repository.get("aliases", [])]:
            mapping[workspace.git_repository(url)] = repository["name"]
    projects = workspace.load_projects(tree, names)
    workspace.TREE_REPOSITORIES.update(mapping)
    before = {}
    for project in projects:
        metadata = json.loads(run("cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path",
                                  project.directory / "Cargo.toml", capture=True))
        before.update(workspace.declarations(metadata, tree))
    result = workspace.Folder(tree, projects, mapping).fold()
    (tree / "Cargo.toml").write_text(workspace.root_manifest(result))
    # Every package keeps its dependency declarations: same sources, features,
    # default features, optionality and semver-compatible requirements.
    metadata = json.loads(run("cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path",
                              tree / "Cargo.toml", capture=True))
    after = workspace.declarations(metadata, tree)
    changed = [name for name in before if before[name] != after.get(name)]
    if changed:
        for name in changed:
            print(f"declarations of {name} changed:", file=sys.stderr)
            for row in sorted(set(before[name]) ^ set(after.get(name, [])), key=repr):
                print(f"  {'-' if row in before[name] else '+'} {row}", file=sys.stderr)
        raise SystemExit(f"{len(changed)} packages changed their dependency declarations")
    missing = set(after) - set(before)
    if missing:
        raise SystemExit(f"packages appeared that no project declared: {sorted(missing)}")
    return result.inline


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--work", type=Path, required=True, help="scratch directory; <work>/tree is the result")
    parser.add_argument("--ref", action="append", default=[], metavar="NAME=REV", help="clone this revision")
    parser.add_argument("--source", action="append", default=[], metavar="NAME=URL",
                        help="clone from here instead (a URL or a local path)")
    parser.add_argument("--no-lock", action="store_true", help="skip `cargo update`")
    args = parser.parse_args(argv)

    def pairs(values):
        return dict(value.split("=", 1) for value in values)

    repositories = load_repositories(pairs(args.ref), pairs(args.source))
    work = args.work.resolve()
    src, tree = work / "src", work / "tree"
    heads = clone(repositories, src)
    rewrite(repositories, src)
    merge(repositories, src, tree, heads)

    inline = fold(tree, repositories)
    note = "\n".join(f"- {line}" for line in inline) or "- none"
    commit(tree, "monorepo: one root Cargo workspace\n\n"
                 "Root [workspace.dependencies] holds versions only; each crate keeps its features.\n"
                 "Git dependencies on tree projects are in-tree paths. Inherited package fields and lints\n"
                 f"are literal per crate.\n\nRequirements left inline:\n{note}\n")

    root_files.write(tree, [r["name"] for r in repositories])
    commit(tree, "monorepo: root toolchain, Cargo config, nextest config and .gitignore")

    workflows.move(tree, [r["name"] for r in repositories])
    commit(tree, "monorepo: move every workflow to the root, gated on the project's selection")

    if not args.no_lock:
        run("cargo", "update", "--manifest-path", tree / "Cargo.toml")
        commit(tree, "monorepo: one Cargo.lock at the newest compatible versions\n\n"
                     "`cargo update` (decision 5 of #4791): no repository moves backwards.\n")

    (work / "heads.json").write_text(json.dumps(heads, indent=2) + "\n")
    print(json.dumps(heads, indent=2))
    print(f"tree: {tree}", file=sys.stderr)


if __name__ == "__main__":
    main()

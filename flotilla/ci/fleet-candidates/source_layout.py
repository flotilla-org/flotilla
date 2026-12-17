#!/usr/bin/env python3
"""Which source layout a flotilla-org/flotilla checkout has (#4791).

repository: flotilla's own repository, its code at the root. Cleat is
    flotilla-org/cleat, paired by `ci/cleat-environment/revisions.sh`
    (`cleat_pairing.py`), and drydock and rigging are git dependencies.
tree: the monorepo tree. flotilla's code is under `flotilla/`, beside `cleat/`,
    `drydock/`, `rigging/` and the other projects, in one Cargo workspace whose
    `Cargo.toml`, `Cargo.lock` and `rust-toolchain.toml` sit at the tree root.
    One tree commit builds every program, Cleat included.

    source_layout.py is-tree <checkout>   exit 0 when <checkout> is a tree's root
    source_layout.py tree-of <project>    print the tree root holding the flotilla
                                          project directory <project>; exit 1 when
                                          <project> is flotilla's own repository
"""
import argparse
from pathlib import Path
import sys


def is_tree(root):
    """A checkout root is a tree when flotilla's code sits under flotilla/ beside cleat/."""
    root = Path(root)
    return ((root / 'Cargo.toml').is_file()
            and (root / 'flotilla/Cargo.toml').is_file()
            and (root / 'cleat').is_dir())


def tree_of(project):
    """The tree root holding the flotilla project directory `project`, or None.

    A project with its own `.git` is a repository checkout, even when a sibling
    `cleat` clone and a parent Cargo.toml happen to sit beside it.
    """
    project = Path(project).resolve()
    parent = project.parent
    if project.name != 'flotilla' or (project / '.git').exists() or not is_tree(parent):
        return None
    return parent


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('operation', choices=('is-tree', 'tree-of'))
    parser.add_argument('path', type=Path)
    args = parser.parse_args()
    if args.operation == 'is-tree':
        return 0 if is_tree(args.path) else 1
    tree = tree_of(args.path)
    if tree is None:
        return 1
    print(tree)
    return 0


if __name__ == '__main__':
    sys.exit(main())

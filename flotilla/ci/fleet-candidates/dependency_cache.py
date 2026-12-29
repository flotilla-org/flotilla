#!/usr/bin/env python3
"""Dependency cache identity and Cargo-owned pruning for fleet candidates."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

from source_layout import is_tree


# Relative to the directory holding the separate flotilla/ and cleat/ checkouts
# (flotilla's own repository, with its paired Cleat).
INPUTS = (
    'flotilla/Cargo.lock',
    'flotilla/rust-toolchain.toml',
    'cleat/Cargo.lock',
    'cleat/rust-toolchain.toml',
    'cleat/tools/ghostty-toolchain.toml',
)
# Relative to a fetched tree (#4791): its one lock and compiler pin, plus
# Cleat's Zig and Ghostty pins.
TREE_INPUTS = (
    'Cargo.lock',
    'rust-toolchain.toml',
    'cleat/tools/ghostty-toolchain.toml',
)


def cache_key(sources):
    """`sources` holds flotilla/ and cleat/ checkouts, or is itself a tree checkout.

    The tree's key has its own prefix (v4): its one target directory is cached
    at other paths than the per-repository v3 caches.
    """
    inputs, prefix = (TREE_INPUTS, 'fleet-linux-v4-') if is_tree(sources) else (INPUTS, 'fleet-linux-v3-')
    digest = hashlib.sha256()
    for name in inputs:
        data = (sources / name).read_bytes()
        digest.update(name.encode() + b'\0' + str(len(data)).encode() + b'\0' + data)
    return prefix + digest.hexdigest()


def prune_workspace(root):
    # Cargo knows artifact names, build scripts and fingerprints, including
    # hyphen/underscore normalization. Never guess which deps/ files are local.
    metadata = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--no-deps', '--format-version=1', '--locked'], cwd=root))
    members = set(metadata['workspace_members'])
    command = ['cargo', 'clean']
    for package in metadata['packages']:
        if package['id'] in members:
            command.extend(['--package', package['name']])
    for profile in ([], ['--release']):
        subprocess.run(command + profile, cwd=root, check=True)
    target = Path(metadata['target_directory'])
    for incremental in target.rglob('incremental'):
        if incremental.is_dir() and not incremental.is_symlink():
            shutil.rmtree(incremental)


def workspaces(sources):
    """The Cargo workspaces to prune: the tree's one, or each repository checkout's."""
    return [sources] if is_tree(sources) else [sources / name for name in ('flotilla', 'cleat')]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=('key', 'prune'))
    parser.add_argument('sources', type=Path, help='the directory holding flotilla/ and cleat/ checkouts, or a tree checkout')
    args = parser.parse_args()
    if args.operation == 'key':
        print(cache_key(args.sources))
    else:
        for workspace in workspaces(args.sources):
            prune_workspace(workspace)


if __name__ == '__main__':
    main()

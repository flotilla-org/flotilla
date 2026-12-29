#!/usr/bin/env python3
"""Print a Cargo member's target directory or resolve the Cleat diagnostic binary
(WHEELHOUSE_CLEAT_BIN when set)."""
import json
import os
import subprocess
import sys
from pathlib import Path


def target_directory(manifest, *, cwd=None):
    manifest = Path(manifest).resolve()
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version=1",
         "--manifest-path", str(manifest)],
        cwd=cwd or manifest.parent, text=True,
    )
    return Path(json.loads(metadata)["target_directory"])


def cleat_target_directory():
    root = Path(__file__).resolve().parents[1]
    cleat = (root / (os.environ.get("WHEELHOUSE_CLEAT_DIR") or "../cleat")).resolve()
    # The native build interprets relative output overrides from the Wheelhouse root.
    override = os.environ.get("WHEELHOUSE_CLEAT_TARGET_DIR") or os.environ.get("CARGO_TARGET_DIR")
    if override:
        return (root / override).resolve()
    return target_directory(cleat / "crates/cleat/Cargo.toml", cwd=cleat)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: cargo_target.py MANIFEST | --cleat-target | --cleat-bin")
    mode = sys.argv[1]
    if mode == "--cleat-target":
        print(cleat_target_directory())
    elif mode == "--cleat-bin":
        if os.environ.get("WHEELHOUSE_CLEAT_BIN"):
            # A Cleat built elsewhere: Buck's, for its tests (targets.bzl).
            print(Path(os.environ["WHEELHOUSE_CLEAT_BIN"]).resolve())
        else:
            # Match native/build.sh, which selects release when the variable is present.
            profile = "release" if "release" in os.environ else "debug"
            print(cleat_target_directory() / profile / "cleat")
    else:
        # Keep Cargo configuration and relative paths scoped to the caller.
        print(target_directory(mode, cwd=Path.cwd()))

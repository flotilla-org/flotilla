#!/usr/bin/env python3
"""Make a Katzensteg tree with a built zig-out/ in it, for the Python tests.

  image.py TREE ZIG_OUT OUT

The tests find the tree from their own path (Path(__file__).resolve()) and the
build at its zig-out/, and the launcher finds {repo} from its executable's
path (src/katzensteg/launcher/context.zig), so both must be real files in one
directory rather than symlinks into the checkout and buck-out. TREE (the
genrule's $SRCDIR, the checkout's files) is copied; ZIG_OUT is hard-linked,
since it is large and buck-out is one file system.
"""
import os
from pathlib import Path
import shutil
import sys


def main(tree, zig_out, out):
    out = Path(out)
    shutil.copytree(tree, out, symlinks=False, dirs_exist_ok=True)
    shutil.copytree(Path(zig_out).resolve(), out / "zig-out", symlinks=True, copy_function=os.link)


if __name__ == "__main__":
    main(*sys.argv[1:])

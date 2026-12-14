#!/usr/bin/env python3
"""Prepare the optional Cleat header/shared library for a native build
from the tree's sibling cleat/ directory."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]


def prepare(source, prefix, expected):
    # The tree's sibling cleat/ at the tree's own commit; there is no pinned
    # standalone checkout.
    if not source.is_dir():
        raise SystemExit(f"Missing in-tree Cleat source: {source}")
    git_root = ["git", "rev-parse", "--show-toplevel"]
    source_root = subprocess.check_output(git_root, cwd=source, text=True).strip()
    katzensteg_root = subprocess.check_output(git_root, cwd=ROOT, text=True).strip()
    if not Path(source_root).samefile(katzensteg_root):
        raise SystemExit("Cleat source must share Katzensteg's Git work tree")
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip()
    status = ["git", "status", "--porcelain", "--untracked-files=no", "--", "."]
    if subprocess.check_output(status, cwd=source):
        raise SystemExit("Cleat source has tracked modifications")
    subprocess.run(["bash", "tools/prepare-ghostty-vt.sh"], cwd=source, check=True)
    # Use only the pinned static VT engine. The prepared library/binary must
    # not depend on a scratch checkout or an ambient CLEAT_GHOSTTY_PREFIX.
    vt_prefix = source / ".tools/ghostty-static"
    shutil.copytree(source / ".tools/ghostty-install/include", vt_prefix / "include", dirs_exist_ok=True)
    (vt_prefix / "lib").mkdir(parents=True, exist_ok=True)
    shutil.copy2(source / ".tools/ghostty-install/lib/libghostty-vt.a", vt_prefix / "lib/libghostty-vt.a")
    env = dict(os.environ, CLEAT_GHOSTTY_PREFIX=str(vt_prefix))
    command = ["cargo", "rustc", "--locked", "--release", "--target-dir", str(source / "target"), "-p", "cleat", "--features", "ghostty-vt", "--lib"]
    if sys.platform == "linux":
        # Without a SONAME Zig records the prepared prefix's absolute library
        # path in DT_NEEDED, bypassing the installed package's relative rpath.
        command += ["--", "-C", "link-arg=-Wl,-soname,libcleat.so"]
    subprocess.run(command, cwd=source, env=env, check=True)
    subprocess.run(["cargo", "build", "--locked", "--release", "--target-dir", str(source / "target"), "-p", "cleat", "--features", "ghostty-vt", "--bin", "cleat"], cwd=source, env=env, check=True)
    (prefix / "bin").mkdir(parents=True, exist_ok=True)
    shutil.copy2(source / "target/release/cleat", prefix / "bin/cleat")
    (prefix / "include").mkdir(parents=True, exist_ok=True)
    (prefix / "lib").mkdir(exist_ok=True)
    for name in ("cleat_provider.h",):
        shutil.copy2(source / "crates/cleat/include" / name, prefix / "include" / name)
    library = "libcleat.dylib" if sys.platform == "darwin" else "libcleat.so"
    shutil.copy2(source / "target/release" / library, prefix / "lib" / library)
    if sys.platform == "darwin":
        subprocess.run(["install_name_tool", "-id", "@rpath/libcleat.dylib", str(prefix / "lib" / library)], check=True)
    metadata = dict(expected, source="in-tree", revision=revision)
    (prefix / "cleat.json").write_text(json.dumps(metadata, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prefix", required=True, type=Path)
    args = parser.parse_args()
    if sys.platform not in ("darwin", "linux"):
        parser.error("Cleat currently supports macOS and Linux")
    # ABI/protocol Katzensteg's provider expects (build.zig embeds the same file).
    expected = json.loads((ROOT / "profiles/cleat-dependency.json").read_text())
    prepare(ROOT.parent / "cleat", args.prefix.resolve(), expected)


if __name__ == "__main__":
    main()

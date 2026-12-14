#!/usr/bin/env python3
"""Prepare the optional Jackstay header/shared library for a native build
from the tree's sibling jackstay/ directory."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]


def prepare(source, prefix):
    # The tree's sibling jackstay/ at the tree's own commit; there is no pinned
    # standalone checkout.
    if not source.is_dir():
        raise SystemExit(f"Missing in-tree Jackstay source: {source}")
    git_root = ["git", "rev-parse", "--show-toplevel"]
    source_root = subprocess.check_output(git_root, cwd=source, text=True).strip()
    katzensteg_root = subprocess.check_output(git_root, cwd=ROOT, text=True).strip()
    if not Path(source_root).samefile(katzensteg_root):
        raise SystemExit("Jackstay source must share Katzensteg's Git work tree")
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip()
    status = ["git", "status", "--porcelain", "--untracked-files=no", "--", "."]
    if subprocess.check_output(status, cwd=source):
        raise SystemExit("Jackstay source has tracked modifications")
    command = ["cargo", "rustc", "--locked", "--release", "--target-dir", str(source / "target"), "-p", "jackstay", "--lib"]
    if sys.platform == "linux":
        # Without a SONAME Zig records the prepared prefix's absolute library
        # path in DT_NEEDED, bypassing the installed package's relative rpath.
        command += ["--", "-C", "link-arg=-Wl,-soname,libjackstay.so"]
    subprocess.run(command, cwd=source, check=True)
    (prefix / "include").mkdir(parents=True, exist_ok=True)
    (prefix / "lib").mkdir(exist_ok=True)
    for name in ("capture_transfer.h", "jackstay_input.h", "jackstay_affordances.h", "jackstay_audio.h", "jackstay_handshake.h"):
        shutil.copy2(source / "crates/jackstay/include" / name, prefix / "include" / name)
    library = "libjackstay.dylib" if sys.platform == "darwin" else "libjackstay.so"
    shutil.copy2(source / "target/release" / library, prefix / "lib" / library)
    if sys.platform == "darwin":
        subprocess.run(["install_name_tool", "-id", "@rpath/libjackstay.dylib", str(prefix / "lib" / library)], check=True)
    metadata = {"source": "in-tree", "revision": revision}
    (prefix / "jackstay.json").write_text(json.dumps(metadata, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prefix", required=True, type=Path)
    args = parser.parse_args()
    if sys.platform not in ("darwin", "linux"):
        parser.error("CPU connectors currently support macOS and Linux")
    prepare(ROOT.parent / "jackstay", args.prefix.resolve())


if __name__ == "__main__":
    main()

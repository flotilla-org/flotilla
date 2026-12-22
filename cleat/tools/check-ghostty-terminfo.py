#!/usr/bin/env python3
"""Cleat's xterm-ghostty terminfo from the pinned Ghostty source: it compiles, advertises 256
colours, and emitting it again gives the same compiled entry (`buck2 test //cleat:terminfo`).

    check-ghostty-terminfo.py ZIG GHOSTTY_SRC

As tools/prepare-ghostty-vt.sh makes it: tools/emit-ghostty-terminfo.zig, beside its relative
import in Ghostty's src/, emits the definition and the host's `tic -x` compiles it.
"""
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

EMITTER = Path(__file__).resolve().with_name("emit-ghostty-terminfo.zig")


def compile_entry(zig, ghostty, work):
    """Emit and compile the definition in `work`; the compiled entry's bytes."""
    src = work / "src"
    shutil.copytree(ghostty / "src" / "terminfo", src / "terminfo")
    shutil.copy(EMITTER, src / "emit-cleat-terminfo.zig")
    env = {"ZIG_GLOBAL_CACHE_DIR": str(work.parent / "zig-global"), "ZIG_LOCAL_CACHE_DIR": str(work / "zig-local"),
           "PATH": "/usr/bin:/bin", "HOME": str(work)}
    definition = subprocess.run([zig, "run", "src/emit-cleat-terminfo.zig"], cwd=work, env=env,
                                check=True, capture_output=True).stdout
    (work / "ghostty.terminfo").write_bytes(definition)
    subprocess.run(["tic", "-x", "-o", str(work / "terminfo"), str(work / "ghostty.terminfo")], check=True)
    # Some ncurses builds use hex directories.
    for entry in (work / "terminfo/x/xterm-ghostty", work / "terminfo/78/xterm-ghostty"):
        if entry.is_file():
            return entry
    sys.exit("tic wrote no xterm-ghostty entry")


def main(zig, ghostty):
    ghostty = Path(ghostty)
    with tempfile.TemporaryDirectory(prefix="cleat-terminfo-") as directory:
        first = compile_entry(zig, ghostty, Path(directory) / "first")
        if first.stat().st_size == 0:
            sys.exit("the compiled xterm-ghostty entry is empty")
        described = subprocess.run(["infocmp", "-A", str(first.parent.parent), "xterm-ghostty"],
                                   check=True, capture_output=True, text=True).stdout
        if "colors#256," not in described and "colors#0x100," not in described:
            sys.exit("xterm-ghostty does not advertise 256 colours:\n" + described)
        second = compile_entry(zig, ghostty, Path(directory) / "second")
        if first.read_bytes() != second.read_bytes():
            sys.exit("emitting xterm-ghostty twice from the same pin gave different entries")
    print("xterm-ghostty compiles from the pinned Ghostty, with 256 colours, deterministically.")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])

"""Compile Cleat's xterm-ghostty terminfo from the pinned Ghostty source (a genrule's command).

As cleat/tools/prepare-ghostty-vt.sh does: tools/emit-ghostty-terminfo.zig beside its relative
import emits the definition, the host's `tic -x` compiles it, the canonical `x/` path is kept
beside ncurses' hex one, and Ghostty's licence goes with it. Candidates package the result
(flotilla/ci/fleet-candidates/build-candidate.sh, #5004).
"""
import os
import shutil
import subprocess
from pathlib import Path

srcdir, out, tmp = (Path(os.environ[name]).resolve() for name in ("SRCDIR", "OUT", "TMP"))
src = tmp / "ghostty"
shutil.copytree(srcdir / "src", src, symlinks=False, dirs_exist_ok=True)
for path in src.rglob("*"):
    if not path.is_symlink():
        path.chmod(path.stat().st_mode | 0o200)
shutil.copy(srcdir / "emitter" / "tools" / "emit-ghostty-terminfo.zig", src / "src" / "emit-cleat-terminfo.zig")
env = dict(os.environ, ZIG_GLOBAL_CACHE_DIR=str(tmp / "zig-global"), ZIG_LOCAL_CACHE_DIR=str(tmp / "zig-local"))
definition = tmp / "ghostty.terminfo"
with open(definition, "wb") as f:
    subprocess.run([str(srcdir / "zig" / "zig"), "run", "src/emit-cleat-terminfo.zig"], cwd=src, env=env, check=True, stdout=f)
out.mkdir(parents=True, exist_ok=True)
subprocess.run(["tic", "-x", "-o", str(out), str(definition)], check=True)
canonical = out / "x" / "xterm-ghostty"
if not canonical.is_file():
    canonical.parent.mkdir(exist_ok=True)
    shutil.copy(out / "78" / "xterm-ghostty", canonical)
shutil.copy(src / "LICENSE", out / "LICENSE")

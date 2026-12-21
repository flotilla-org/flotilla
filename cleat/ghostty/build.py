#!/usr/bin/env python3
"""Build libghostty-vt with the pinned Zig, offline, inside a Buck genrule.

  build.py [--windows]     (in a genrule: $SRCDIR, $OUT and $TMP from Buck)

$SRCDIR holds `src` (the Ghostty source), `zig` (the Zig distribution) and
`pkg/` (the package archives `zig build` asks for). Every package goes into a
private cache with `zig fetch`, and the build runs against an unreachable
proxy, so a package missing from the list fails instead of downloading.

Linux and macOS keep the static library; Windows builds the gnu ABI's DLL and
import library, as tools/prepare-ghostty-vt.ps1 does (Zig's msvc ABI compiles
the vendored C++ against the host's MSVC STL, which its Clang rejects).
"""
import os
import shutil
import subprocess
import sys
from pathlib import Path

srcdir, out, tmp = (Path(os.environ[name]).resolve() for name in ("SRCDIR", "OUT", "TMP"))
windows = "--windows" in sys.argv[1:]
zig = srcdir / "zig" / ("zig.exe" if windows else "zig")
src = tmp / "ghostty"
shutil.copytree(srcdir / "src", src, symlinks=False, dirs_exist_ok=True)
for path in src.rglob("*"):
    if not path.is_symlink():
        path.chmod(path.stat().st_mode | 0o200)
env = dict(os.environ, ZIG_GLOBAL_CACHE_DIR=str(tmp / "zig-global"), ZIG_LOCAL_CACHE_DIR=str(tmp / "zig-local"))
for archive in sorted((srcdir / "pkg").iterdir()):
    subprocess.run([str(zig), "fetch", str(archive)], cwd=src, env=env, check=True, stdout=subprocess.DEVNULL)
offline = {name: "http://127.0.0.1:9" for name in ("https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY")}
args = [
    str(zig), "build", "-Demit-lib-vt=true", "-Dsimd=true", "-Doptimize=ReleaseSafe", "-Dcpu=baseline",
    "-Dversion-string=1.3.2-dev+0c3337d", "--prefix", str(out),
]
if windows:
    args.append("-Dtarget=x86_64-windows-gnu")
elif "--target" in sys.argv[1:]:
    # A fixed target rather than this host's (`-c flotilla.ghostty_zig_target`): Zig's native
    # Linux target takes the running kernel as both minimum and maximum, so two builders of one
    # commit differ. Candidates build x86_64-linux-gnu.2.36, as prepare-ghostty-vt.sh does.
    args.append("-Dtarget=" + sys.argv[sys.argv.index("--target") + 1])
subprocess.run(args, cwd=src, env=dict(env, **offline), check=True)
if not windows:
    for lib in (out / "lib").glob("libghostty-vt.*"):
        if lib.suffix != ".a":
            lib.unlink()
else:
    # The DLL lands in bin/ or lib/ depending on Ghostty's revision.
    dll = out / "bin" / "ghostty-vt.dll"
    if not dll.exists() and (out / "lib" / "ghostty-vt.dll").exists():
        dll.parent.mkdir(exist_ok=True)
        shutil.move(out / "lib" / "ghostty-vt.dll", dll)

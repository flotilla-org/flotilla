#!/usr/bin/env python3
"""Run Katzensteg's `zig build` with the pinned Zig, offline, for Buck.

  zig_build.py --zig DIR --packages DIR --sdl3 DIR [--sysroot DIR]
               [--source DIR] [--prefix DIR] [--] ZIG_BUILD_ARGS...

`--zig` is the Zig distribution (toolchains//:zig-dist), `--packages` a
directory of the archives build.zig.zon names, `--sdl3` the SDL 3 prefix
(//katzensteg:sdl3-prefix), given to Zig as a search prefix. Every package
goes into a private cache with `zig fetch`, and the build runs against an
unreachable proxy, so a package missing from the list fails instead of
downloading (cleat/ghostty/build.py does the same for Ghostty).

`--source` is the Katzensteg tree to build, the current directory by default;
it is copied, and the caches are temporary ($TMP in a genrule), so the tree
gets no .zig-cache or zig-out. `--prefix` is where `zig build` installs, the
copy's own zig-out/ by default. `--jackstay` and `--cleat` name the prefixes
of //katzensteg:jackstay-prefix and //katzensteg:cleat-prefix, which turn on
the optional connectors.

A host whose system libraries are unpacked under a directory rather than
installed (wheelhouse.linux_sysroot; buck2/README.md) names it with
`--sysroot`; Zig's native path detection reads that host's include and library
directories from NIX_CFLAGS_COMPILE and NIX_LDFLAGS, which replace its usual
/usr ones (lib/std/zig/system/NativePaths.zig), so both are listed.
"""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--zig", required=True, type=Path)
    parser.add_argument("--packages", required=True, type=Path)
    parser.add_argument("--sdl3", required=True, type=Path)
    parser.add_argument("--sysroot", default="")
    parser.add_argument("--source", default=".", type=Path)
    parser.add_argument("--prefix", type=Path)
    parser.add_argument("--jackstay", type=Path, help="Jackstay prefix (//katzensteg:jackstay-prefix): -Djackstay=true")
    parser.add_argument("--cleat", type=Path, help="Cleat prefix (//katzensteg:cleat-prefix): -Dcleat=true")
    parser.add_argument("args", nargs=argparse.REMAINDER)
    options = parser.parse_args(argv)
    args = options.args[1:] if options.args[:1] == ["--"] else options.args
    if options.jackstay:
        args += ["-Djackstay=true", f"-Djackstay-prefix={options.jackstay.resolve()}"]
    if options.cleat:
        args += ["-Dcleat=true", f"-Dcleat-prefix={options.cleat.resolve()}"]

    with tempfile.TemporaryDirectory(prefix="katzensteg-zig-", dir=os.environ.get("TMP")) as tmp:
        tmp = Path(tmp)
        zig = str(options.zig.resolve() / "zig")
        env = dict(os.environ, ZIG_GLOBAL_CACHE_DIR=str(tmp / "global"), ZIG_LOCAL_CACHE_DIR=str(tmp / "local"))
        if options.sysroot:
            dirs = ("usr/include", "usr/include/x86_64-linux-gnu")
            libs = ("usr/lib/x86_64-linux-gnu", "lib/x86_64-linux-gnu")
            env["NIX_CFLAGS_COMPILE"] = " ".join(f"-isystem {root}/{d}" for root in (options.sysroot, "") for d in dirs)
            env["NIX_LDFLAGS"] = " ".join(f"-L{root}/{d}" for root in (options.sysroot, "") for d in libs)
            # Zig reads those only for modules that link system libraries; a
            # C file of a module that links libc alone (the Vulkan layer)
            # sees the libc's include directory, /usr/include, so Clang's
            # CPATH names the sysroot's.
            env["CPATH"] = f"{options.sysroot}/usr/include"
        # A copy, so that the build reads real files at one path and writes
        # nothing into the checkout.
        source = tmp / "katzensteg"
        shutil.copytree(options.source.resolve(), source, symlinks=False, ignore=shutil.ignore_patterns("zig-out", ".zig-cache"))
        for path in source.rglob("*"):
            path.chmod(path.stat().st_mode | 0o200)
        for archive in sorted(options.packages.iterdir()):
            subprocess.run([zig, "fetch", str(archive.resolve())], cwd=source, env=env, check=True, stdout=subprocess.DEVNULL)
        offline = {name: "http://127.0.0.1:9" for name in ("https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY")}
        # By default zig-out/ inside the copy, as in a checkout: the probe
        # profiles name their programs as {repo}/zig-out/bin/... and the
        # real-producer session tests launch them from there.
        prefix = options.prefix.resolve() if options.prefix else source / "zig-out"
        command = [
            zig, "build", *args,
            "--prefix", str(prefix),
            "--cache-dir", str(tmp / "local"),
            "--global-cache-dir", str(tmp / "global"),
            "--search-prefix", str(options.sdl3.resolve()),
        ]
        return subprocess.run(command, cwd=source, env=dict(env, **offline)).returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

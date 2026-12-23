#!/usr/bin/env python3
"""Run a Katzensteg test with the tools and libraries katzensteg-ci.yml installed.

  test_env.py --zig DIR --sdl3 DIR [--sysroot DIR] -- CMD...

Buck runs tests with only the environment they declare. The CI job had Zig on
PATH (test_runtime_log.py compiles with it), SDL 3 installed in /usr/local
(the C fixtures compile against `pkg-config sdl3` and run against it) and the
host's cc, pkg-config and python3. This puts the pinned Zig
(toolchains//:zig-dist) and //katzensteg:sdl3-prefix in their place, then runs
CMD.

A host whose system libraries are unpacked under a directory rather than
installed (wheelhouse.linux_sysroot; buck2/README.md) names it with
`--sysroot`; its tools, headers and libraries are added too. Its .pc files
are copied with their prefix rewritten into the sysroot, rather than set with
PKG_CONFIG_SYSROOT_DIR, which would also prefix sdl3.pc's paths.
"""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--zig", required=True, type=Path)
    parser.add_argument("--sdl3", required=True, type=Path)
    parser.add_argument("--sysroot", default="")
    parser.add_argument("cmd", nargs=argparse.REMAINDER)
    options = parser.parse_args(argv)
    cmd = options.cmd[1:] if options.cmd[:1] == ["--"] else options.cmd
    sdl3 = options.sdl3.resolve()
    path = [str(options.zig.resolve()), "/usr/local/bin", "/usr/bin", "/bin"]
    libs = [str(sdl3 / "lib")]
    pkgconfig = [str(sdl3 / "lib/pkgconfig")]
    env = dict(os.environ)
    with tempfile.TemporaryDirectory(prefix="katzensteg-env-") as tmp:
        if options.sysroot:
            root = options.sysroot
            multiarch = [f"{root}/usr/lib/x86_64-linux-gnu", f"{root}/lib/x86_64-linux-gnu"]
            path.insert(1, f"{root}/usr/bin")
            libs += multiarch + [f"{root}/usr/lib/x86_64-linux-gnu/pulseaudio"]
            env["CPATH"] = f"{root}/usr/include:{root}/usr/include/x86_64-linux-gnu"
            env["LIBRARY_PATH"] = ":".join(multiarch)
            # test_env_scrub.py looks for vulkan/vulkan.h under $VULKAN_SDK/include.
            env["VULKAN_SDK"] = f"{root}/usr"
            for directory in (f"{root}/usr/lib/x86_64-linux-gnu/pkgconfig", f"{root}/usr/share/pkgconfig"):
                for pc in Path(directory).glob("*.pc"):
                    text = re.sub(r"^prefix=/", f"prefix={root}/", pc.read_text(), flags=re.M)
                    (Path(tmp) / pc.name).write_text(text)
            pkgconfig.append(tmp)
        env["PATH"] = ":".join(path)
        env["LD_LIBRARY_PATH"] = ":".join(libs)
        env["PKG_CONFIG_PATH"] = ":".join(pkgconfig)
        return subprocess.call(cmd, env=env)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

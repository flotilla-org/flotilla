#!/usr/bin/env python3
"""Run a first-party build script as Cargo does, in its crate's directory.

  in_crate.py CRATE SCRIPT [ARGS...]

buildscript_run lays the script's declared inputs out as in the tree and
points CARGO_MANIFEST_DIR at that tree's root; this moves both it and the
working directory down to the crate (CRATE, tree-relative), so `../../stdlib`
from a crate resolves as it does under Cargo, within the declared inputs only.

Python rather than a shell script: on Windows the prelude runs an sh_binary's
main as a batch file, so cmd.exe would read a shell script (#4993).
"""
import os
import subprocess
import sys
import tempfile

WINDOWS = os.name == "nt"


def absolute_inputs(env):
    """Buck passes tools and declared inputs (RUSTC, CC, $(location ...)
    values) as paths relative to this directory; keep them valid below the
    crate."""
    for name, value in list(env.items()):
        if value.replace("\\", "/").startswith(("../", "buck-out/")) and os.path.exists(value):
            env[name] = os.path.abspath(value)


def refuse_cargo_and_git(env, refuse):
    """A first-party build script runs neither Cargo nor Git under Buck: what
    it would read from them comes in as declared inputs (buck2/README.md).
    Each stands refused here, and a script that ran either fails, even one
    that would carry on without its answer. Returns the shim for $CARGO."""
    ran = os.path.join(refuse, "ran")
    if WINDOWS:
        # Rust's Command finds only `.exe` files on PATH, so a batch refusal
        # there would never run: refuse Cargo through $CARGO alone, and point
        # Git at no repository, so that any Git command fails.
        with open(os.path.join(refuse, "cargo.bat"), "w", newline="") as f:
            f.write(f'@echo off\r\necho cargo %*>> "{ran}"\r\nexit /b 1\r\n')
        env["GIT_DIR"] = os.path.join(refuse, "no-repository")
        return os.path.join(refuse, "cargo.bat")
    for tool in ("cargo", "git"):
        path = os.path.join(refuse, tool)
        with open(path, "w") as f:
            f.write(f'#!/bin/sh\necho "{tool} $*" >> "{ran}"\nexit 1\n')
        os.chmod(path, 0o755)
    env["PATH"] = refuse + os.pathsep + env.get("PATH", "")
    return os.path.join(refuse, "cargo")


def main():
    crate, script, *args = sys.argv[1:]
    script = os.path.abspath(script)
    env = dict(os.environ)
    absolute_inputs(env)
    env["CARGO_MANIFEST_DIR"] = os.path.join(env["CARGO_MANIFEST_DIR"], crate)
    with tempfile.TemporaryDirectory() as refuse:
        env["CARGO"] = refuse_cargo_and_git(env, refuse)
        status = subprocess.run([script, *args], cwd=env["CARGO_MANIFEST_DIR"], env=env).returncode
        ran = os.path.join(refuse, "ran")
        if os.path.exists(ran):
            print(f"{crate}'s build script ran, under Buck:", file=sys.stderr)
            with open(ran) as f:
                for line in f:
                    print("  " + line.rstrip(), file=sys.stderr)
            print("Give it the value as a declared input instead (buck2/README.md, Build scripts).", file=sys.stderr)
            return 1
    return status


if __name__ == "__main__":
    sys.exit(main())

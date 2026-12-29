#!/usr/bin/env python3
"""Check that a crate's sources are formatted, as `cargo fmt --check` does.

  rustfmt_check.py STAMP [--config FILE] --edition E ROOT... [--edition E ROOT...]

Runs the toolchain's rustfmt with `--check` on each target root of the crate
(rustfmt follows its modules), with the project's rustfmt.toml when it has
one, and writes STAMP when nothing would change. rustfmt prints the diff
otherwise, and the action fails. Buck runs it as `<package>-rustfmt[check]`
(buck2/defs.bzl).
"""
import subprocess
import sys


def main(argv):
    stamp, args = argv[0], argv[1:]
    config = []
    if args[:1] == ["--config"]:
        config = ["--config-path", args[1]]
        args = args[2:]
    status = 0
    it = iter(args)
    by_edition = []
    for arg in it:
        if arg == "--edition":
            by_edition.append((next(it), []))
        else:
            by_edition[-1][1].append(arg)
    for edition, roots in by_edition:
        status |= subprocess.run(["rustfmt", "--check", "--edition", edition, *config, *roots]).returncode
    if status:
        print("rustfmt would reformat the files above: run `cargo fmt` or rustfmt on them.", file=sys.stderr)
        return 1
    open(stamp, "w").close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

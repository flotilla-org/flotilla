#!/usr/bin/env python3
"""Every sibling of `flotilla` reports `flotilla`'s build, as the release requires.

ci/fleet-candidates/build-candidate.sh and scripts/fleet-install run
`flotilla-<command> --version` or `flotilla <command> --version` and look for `wire=<build>`.
This runs both forms for each command crates/flotilla-client/src/sibling.rs names.

FLOTILLA is the built `flotilla`, SIBLING_<command> each built sibling (targets.bzl).
"""
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.dont_write_bytecode = True
PROJECT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PROJECT / "ci/fleet-candidates"))
import generation_validation  # noqa: E402

WIRE = re.compile(r"wire=([^,)\s]+)")


def main():
    commands = generation_validation.sibling_allowlist(PROJECT / "crates/flotilla-client/src/sibling.rs")
    given = {name.removeprefix("SIBLING_"): path for name, path in os.environ.items() if name.startswith("SIBLING_")}
    if set(given) != set(commands):
        sys.exit(f"sibling.rs names {sorted(commands)}, but _SIBLINGS in flotilla/targets.bzl {sorted(given)}: make them the same")

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        # Copies: `flotilla` resolves symlinks, then looks for its siblings beside itself.
        flotilla = root / "bin/flotilla"
        flotilla.parent.mkdir()
        shutil.copy2(os.environ["FLOTILLA"], flotilla)
        for command, path in given.items():
            shutil.copy2(path, root / f"bin/flotilla-{command}")
        # None of the caller's daemon, directories or build.
        environment = {name: os.environ[name] for name in ("PATH", "TMPDIR") if name in os.environ} | {"HOME": directory}

        def version(*args):
            """What `args --version` prints, and the build it names."""
            ran = subprocess.run([*map(str, args), "--version"], env=environment, stdin=subprocess.DEVNULL,
                                 capture_output=True, text=True, timeout=60)
            said = (ran.stdout + ran.stderr).strip()
            wire = WIRE.search(ran.stdout)
            return said, wire.group(1) if wire and ran.returncode == 0 else None

        said, build = version(flotilla)
        if build is None:
            sys.exit(f"flotilla --version names no build: {said}")
        failures = []
        for command in commands:
            for shown, args in ((f"flotilla-{command}", [root / f"bin/flotilla-{command}"]),
                                (f"flotilla {command}", [flotilla, command])):
                said, reported = version(*args)
                print(f"{shown} --version: {said}")
                if reported != build:
                    failures.append(f"`{shown} --version` must report `wire={build}`, flotilla's build; it says: {said}")
        if failures:
            sys.exit("\n".join(failures))


if __name__ == "__main__":
    main()

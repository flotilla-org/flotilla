#!/usr/bin/env python3
"""Rehearse the release chain for one finalized generation before it rolls (#4862).

Run on a rehearsal host (b3, b5) that runs the live generation, before the
generation moves a channel the fleet follows. Each step is a leg the r1040 roll
broke in production:

1. old-installer: the live generation's own `install.sh` stages the generation
   and runs its canary (`--canary`), so an installer that cannot read the new
   generation fails here, not on the fleet.
2. live-store: the generation's CLI validates this host's stored records
   through the running daemon, as an install does before it switches.
3. project-map: the generation's CLI validates the real project-map's
   manifests at the head of its branch, against the generation's skill catalog.
4. release-hosts: the read-only pre-roll gate checks the release hosts'
   installed bootstrap against the generation's source checkout
   (`scripts/fleet-preroll-checks.py`).

Every step runs, and the rehearsal fails if any did; each failure is named.
Promote, sign and finalize run from the run's own commit through
`lab-release-bootstrap`, so no installed copy of them can drift.

    rehearse-release-chain.py GENERATION --source-root CHECKOUT \\
        --project-map-url URL [--project-map-ref main] [--project-map-path flotilla-manifests]
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

SKILLS = "share/flotilla/skills"


class Commands:
    """The process boundary: every external program the rehearsal runs."""

    def run(self, args, *, env=None):
        print("rehearse-release-chain: $ " + " ".join(str(arg) for arg in args), flush=True)
        return subprocess.run([str(arg) for arg in args], env=env).returncode


class Rehearsal:
    def __init__(self, args, commands, fleet_root, config_dir):
        self.args = args
        self.commands = commands
        self.fleet_root = fleet_root
        self.config_dir = config_dir
        self.release = fleet_root / "releases" / args.generation
        self.flotillad = self.release / "bin/flotillad"

    def old_installer(self):
        live = self.fleet_root / "current/install.sh"
        if not live.is_file():
            return f"no live generation installer at {live}"
        if self.commands.run([live, "--canary", self.args.generation]) != 0:
            return f"the live generation's installer could not stage and canary {self.args.generation}"
        return None

    def live_store(self):
        if not self.flotillad.is_file():
            return f"{self.args.generation} is not staged; nothing to validate with"
        socket = self.config_dir / "run/flotilla.sock"
        code = self.commands.run([self.flotillad, "--socket", socket, "validate", "--from-daemon",
                                  "--skill-sources", self.release / SKILLS,
                                  "--skill-catalog", self.release / SKILLS / ".flotilla-skill-catalog.json"])
        return None if code == 0 else "the generation refuses this host's stored records"

    def project_map(self, scratch):
        if not self.flotillad.is_file():
            return f"{self.args.generation} is not staged; nothing to validate with"
        checkout = scratch / "project-map"
        steps = [["git", "init", "--quiet", checkout],
                 ["git", "-C", checkout, "fetch", "--quiet", "--depth=1", "--", self.args.project_map_url,
                  self.args.project_map_ref],
                 ["git", "-C", checkout, "checkout", "--quiet", "--detach", "FETCH_HEAD"]]
        for step in steps:
            if self.commands.run(step) != 0:
                return f"cannot fetch {self.args.project_map_url} {self.args.project_map_ref}"
        code = self.commands.run([self.flotillad, "validate", checkout / self.args.project_map_path,
                                  "--skill-catalog", self.release / SKILLS / ".flotilla-skill-catalog.json"])
        return None if code == 0 else "the generation refuses the project-map's manifests"

    def release_hosts(self):
        manifest = self.release / ".generation.json"
        if not manifest.is_file():
            return f"{self.args.generation} has no verified generation manifest to check the release hosts against"
        gate = self.args.source_root / "scripts/fleet-preroll-checks.py"
        arguments = [sys.executable, gate, self.args.generation, "--source-root", self.args.source_root,
                     "--manifest", manifest]
        if self.args.host_command:
            arguments += ["--host-command", self.args.host_command]
        return None if self.commands.run(arguments) == 0 else "a release host's installed bootstrap differs from the generation's"

    def rehearse(self):
        scratch = Path(tempfile.mkdtemp(prefix="rehearse-release-chain."))
        try:
            steps = [("old-installer", self.old_installer), ("live-store", self.live_store),
                     ("project-map", lambda: self.project_map(scratch)), ("release-hosts", self.release_hosts)]
            failures = []
            for name, step in steps:
                reason = step()
                print(f"rehearse-release-chain: {name}: {'passed' if reason is None else 'FAILED: ' + reason}", flush=True)
                if reason is not None:
                    failures.append(name)
            return failures
        finally:
            shutil.rmtree(scratch, ignore_errors=True)


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("generation")
    parser.add_argument("--source-root", type=Path, required=True,
                        help="a checkout of the generation's own source revision (flotilla's directory)")
    parser.add_argument("--project-map-url", required=True)
    parser.add_argument("--project-map-ref", default="main")
    parser.add_argument("--project-map-path", default="flotilla-manifests")
    parser.add_argument("--host-command", help="passed to the pre-roll gate; see docs/fleet-install.md")
    return parser.parse_args(argv)


def main(argv=None, commands=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    fleet_root = Path(os.environ.get("FLEET_INSTALL_ROOT", Path.home() / ".local/opt/flotilla-fleet"))
    config_dir = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "flotilla"
    failures = Rehearsal(args, commands or Commands(), fleet_root, config_dir).rehearse()
    if failures:
        print(f"rehearse-release-chain: {args.generation} must not roll: {', '.join(failures)} failed", file=sys.stderr)
        return 1
    print(json.dumps({"generation": args.generation, "rehearsal": "passed"}))
    return 0


if __name__ == "__main__":
    sys.exit(main())

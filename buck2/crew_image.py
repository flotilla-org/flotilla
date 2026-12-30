#!/usr/bin/env python3
"""Build the part of a crew vessel's image that this tree's builds use, from
the same layer definitions (flotilla/stdlib/image-layers), so that a CI job in
it reaches the salt a vessel does (`buck2/cache.sh salt --host`) from the same
inputs: the base image by digest, the archive snapshot, the packages.

    buck2/crew_image.py --tag TAG            build it with Docker
    buck2/crew_image.py --print              print its Dockerfile

The daemon composes a vessel's whole image by the same rules
(flotilla-environment's image_dockerfile.rs). A layer this leaves out may add
no compiler and no -dev package; one that did would change the vessel's salt,
which then misses.

A build that fails because a server or the network did is tried again as a host
tries it: the same judge (flotilla-environment's image_failure.rs), tries and
waits. Any other failure ends it at once.
"""
import argparse
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
LAYERS = ROOT / "flotilla/stdlib/image-layers"
USED = ["base-ubuntu-24.04", "crew-utilities", "rust"]
JUDGE = ROOT / "flotilla/crates/flotilla-environment/src/environment/image_failure.rs"
# The seconds between a host's five tries (ImageBuildKind's policy in
# flotilla-provisioning's stored/image_build.rs).
WAITS = [30, 60, 120, 240]


def pins(layer):
    lines = []
    for name, pin in sorted((layer.get("pins") or {}).items()):
        key = "PIN_" + name.upper().replace("-", "_")
        lines.append(f"ARG {key}_VERSION={pin['version']}")
        artifacts = pin.get("artifacts") or {}
        if artifacts:
            artifact = artifacts.get("amd64") or artifacts["any"]
            lines += [f"ARG {key}_{field.upper()}={artifact[field]}" for field in ("url", "sha256")]
    return lines


def dockerfile():
    out, base = [], None
    for index, name in enumerate(USED):
        layer = yaml.safe_load((LAYERS / name / "layer.yaml").read_text())
        base = layer.get("from") or base
        for line in (LAYERS / name / "Dockerfile.fragment").read_text().splitlines():
            if re.match(r"FROM \$\{BASE\}\s*$", line):
                out += [f"FROM {base} AS layer-{index}", *pins(layer), "USER root"]
            elif re.match(r"(?i)FROM\s", line):
                raise SystemExit(f"{name}: a layer with stages of its own: {line}")
            else:
                out.append(line)
        base = f"layer-{index}"
    return "\n".join([*out, "USER crew", ""])


def transient(code, output):
    """Whether a host would try a build that ended like this again."""
    main = f"""#[path = "{JUDGE}"] mod image_failure;
    fn main() {{
        let output = std::io::read_to_string(std::io::stdin()).unwrap();
        let code = std::env::args().nth(1).and_then(|code| code.parse().ok());
        print!("{{}}", image_failure::is_transient(code, &output));
    }}"""
    with tempfile.TemporaryDirectory() as scratch:
        judge = Path(scratch) / "judge"
        # From ROOT, where rust-toolchain.toml pins the compiler.
        subprocess.run(["rustc", "--edition=2021", "--crate-name=judge", "-o", judge, "-"],
                       input=main, text=True, check=True, cwd=ROOT)
        # Python gives a process that a signal ended a negative code; the judge takes none.
        said = subprocess.run([judge, str(code) if code >= 0 else "signal"],
                              input=output, text=True, check=True, stdout=subprocess.PIPE)
    return said.stdout == "true"


def attempt(command, text):
    """Run the build, showing its output as it comes: its exit code and that output."""
    with tempfile.TemporaryFile("w+") as stdin:
        stdin.write(text)
        stdin.seek(0)
        with subprocess.Popen(command, stdin=stdin, stderr=subprocess.PIPE, text=True, errors="replace") as build:
            lines = []
            for line in build.stderr:
                sys.stderr.write(line)
                sys.stderr.flush()
                lines.append(line)
    return build.returncode, "".join(lines)


def build(command, text):
    for wait in [*WAITS, None]:
        code, output = attempt(command, text)
        if code == 0:
            return
        if wait is None or not transient(code, output):
            raise SystemExit(f"crew_image.py: the image build failed (exit code {code})")
        print(f"crew_image.py: a passing fault failed the image build; trying again in {wait} s", file=sys.stderr, flush=True)
        time.sleep(wait)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--tag")
    parser.add_argument("--print", action="store_true")
    args = parser.parse_args()
    text = dockerfile()
    if args.print:
        print(text, end="")
    if args.tag:
        contexts = [f"--build-context={name}={LAYERS / name}" for name in USED]
        with tempfile.TemporaryDirectory() as empty:
            build(["docker", "buildx", "build", "--load", "--tag", args.tag, *contexts, "--file", "-", empty], text)


if __name__ == "__main__":
    main()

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
"""
import argparse
import re
import subprocess
import tempfile
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
LAYERS = ROOT / "flotilla/stdlib/image-layers"
USED = ["base-ubuntu-24.04", "crew-utilities", "rust"]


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
            subprocess.run(["docker", "buildx", "build", "--load", "--tag", args.tag, *contexts, "--file", "-", empty],
                           input=text, text=True, check=True)


if __name__ == "__main__":
    main()

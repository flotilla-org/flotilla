"""Name the tools image by what it is built from, and say whether it exists.

The image holds only the drydock-agent and drydock-init builds, so it changes
only when their workspace crates, the lockfile, the toolchain pin or the image
build itself change. The key covers the contents of exactly those files at one
commit, so every commit with the same agent finds the same image, tagged
`inputs-<key>` once its checks have passed (tools_image.py --name-inputs).
"""
import argparse
import hashlib
import json
import os
import subprocess
from pathlib import Path

from tools_image import DEFAULT_REGISTRY, git_layout, image_name

ROOT = Path(__file__).resolve().parents[1]
# The crates the image carries a build of.
BUILT = ["drydock-agent", "drydock-init"]
# What the tree's Buck2 build adds to a crate's sources and dependencies.
BUILD_INPUTS = [
    ".buckconfig",
    "buck2/defs.bzl",
    "buck2/in_crate.py",
    "buck2/platforms/",
    "buck2/third_party.bzl",
    "drydock/targets.bzl",
    "reindeer.toml",
    "rigging/targets.bzl",
    "third-party/",
    "toolchains/BUCK",
    "toolchains/musl/",
    "toolchains/rust_triple.bzl",
]
# Drydock's own inputs, relative to the drydock directory.
OWN_INPUTS = [
    "ci/tools-image/",
    "ci/tools_image.py",
    "ci/tools_inputs.py",
]


def agent_inputs(metadata, top, prefix=""):
    """Input paths relative to the Git work tree root, as git diff names them.

    The directories of the built crates and every workspace crate they reach by
    path, the workspace's shared files (wherever the workspace root is: drydock's
    own repository, or the root of the merged tree) and drydock's image files.
    """
    workspace = Path(metadata["workspace_root"])
    by_dir = {str(Path(p["manifest_path"]).parent): p for p in metadata["packages"]}
    pending = [str(Path(p["manifest_path"]).parent) for p in metadata["packages"] if p["name"] in BUILT]
    seen = set()
    while pending:
        directory = pending.pop()
        if directory in seen:
            continue
        seen.add(directory)
        pending.extend(d["path"] for d in by_dir[directory]["dependencies"] if d.get("path") in by_dir)

    def rel(path):
        return Path(path).resolve().relative_to(Path(top).resolve()).as_posix()

    crates = sorted(rel(d) + "/" for d in seen)
    # Each project's generated targets hold its crates' flags and dependencies.
    crates += sorted({crate.split("/")[0] + "/BUCK" for crate in crates})
    # The workspace manifest carries shared dependency versions and profiles.
    shared = [rel(workspace / f) for f in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"]]
    shared.append(rel(workspace / ".cargo") + "/")
    # The workflow keeps its name standalone and gains the project prefix in the tree.
    workflow = ".github/workflows/" + (prefix.rstrip("/") + "-" if prefix else "") + "tools-image.yml"
    return crates + shared + BUILD_INPUTS + [prefix + i for i in OWN_INPUTS] + [workflow]


def inputs_key(listing):
    """A key for `git ls-tree -rz` entries. Markdown never reaches the agent build."""
    entries = sorted(entry for entry in listing.split("\0") if entry and not entry.endswith(".md"))
    if not entries:
        raise ValueError("no tools image inputs at this commit")
    return hashlib.sha256("\0".join(entries).encode()).hexdigest()


def key_of(revision, root=ROOT):
    """The key of `revision`, which must be checked out: Cargo reads the crates' dependencies there."""
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=root))
    paths = agent_inputs(metadata, *git_layout(root))
    return inputs_key(subprocess.check_output(["git", "ls-tree", "-rz", "--full-tree", revision, "--", *paths], cwd=root, text=True))


def inputs_tag(name, key):
    return f"{name}:inputs-{key}"


def published(tag):
    # An unreadable registry counts as no image: building again is only slower.
    return subprocess.run(["docker", "buildx", "imagetools", "inspect", tag], stdout=subprocess.DEVNULL).returncode == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--head", required=True, help="the checked-out revision")
    parser.add_argument("--key", action="store_true", help="only print the key (flotilla's release_agent.py reads it)")
    parser.add_argument("--registry", default=DEFAULT_REGISTRY)
    parser.add_argument("--rebuild", action="store_true", help="build even when the image exists")
    args = parser.parse_args()
    key = key_of(args.head)
    if args.key:
        print(key)
        return
    build = args.rebuild or not published(inputs_tag(image_name(args.registry), key))
    lines = f"build={'true' if build else 'false'}\nkey={key}\n"
    print(lines, end="")
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a") as f:
            f.write(lines)


if __name__ == "__main__":
    main()

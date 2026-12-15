"""Decide whether a change touches anything the tools image is built from.

The image holds only the drydock-agent and drydock-init builds, so it changes
only when their workspace crates, the lockfile, the toolchain pin or the image
build itself change. Everything else reuses the published image.
"""
import argparse
import json
import os
import subprocess
from pathlib import Path

from tools_image import git_layout

ROOT = Path(__file__).resolve().parents[1]
# The crates the image carries a build of.
BUILT = ["drydock-agent", "drydock-init"]
# Drydock's own inputs, relative to the drydock directory.
OWN_INPUTS = [
    "ci/tools-image/",
    "ci/tools_image.py",
    "ci/tools_inputs.py",
]
NO_COMMIT = "0" * 40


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
    # The workspace manifest carries shared dependency versions and profiles.
    # The image's context is the workspace root, trimmed by the Dockerfile's
    # own Dockerfile.dockerignore under ci/tools-image/.
    shared = [rel(workspace / f) for f in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"]]
    shared.append(rel(workspace / ".cargo") + "/")
    # The workflow keeps its name standalone and gains the project prefix in the tree.
    workflow = ".github/workflows/" + (prefix.rstrip("/") + "-" if prefix else "") + "tools-image.yml"
    return crates + shared + [prefix + i for i in OWN_INPUTS] + [workflow]


def touches(changed, inputs):
    # Markdown never reaches the agent build.
    built = [path for path in changed if not path.endswith(".md")]
    return any(path == i or (i.endswith("/") and path.startswith(i)) for path in built for i in inputs)


def changed_paths(base, head):
    """Paths changed since base, or None when base can't be compared."""
    if not base or base == NO_COMMIT:
        return None
    if subprocess.run(["git", "cat-file", "-e", f"{base}^{{commit}}"], cwd=ROOT, capture_output=True).returncode != 0:
        return None
    # From the merge base, so a pull request ignores main's own later changes
    # and a force push counts everything since the histories diverged.
    fork = subprocess.check_output(["git", "merge-base", base, head], cwd=ROOT, text=True).strip()
    out = subprocess.check_output(["git", "diff", "--name-only", fork, head], cwd=ROOT, text=True)
    return out.split()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="", help="last built revision; empty or unknown builds")
    parser.add_argument("--head", required=True)
    args = parser.parse_args()
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=ROOT))
    paths = changed_paths(args.base, args.head)
    build = paths is None or touches(paths, agent_inputs(metadata, *git_layout()))
    line = f"build={'true' if build else 'false'}"
    print(line if paths is not None else line + " (no comparable base)")
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a") as f:
            f.write(line + "\n")


if __name__ == "__main__":
    main()

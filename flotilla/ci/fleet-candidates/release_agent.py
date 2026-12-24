#!/usr/bin/env python3
"""Take a candidate's drydock agent from the tools image published for its commit (#5465).

The publish workflow names each image by a key of what the agent is built from
(`inputs-<key>`, drydock/ci/tools_inputs.py), so a commit finds its image without history,
and commits with the same agent share one.

- A commit on main must have its image: one still being published is waited for, and
  without it the candidate is refused.
- Any other commit (a staging batch, a branch) uses the image when there is one. When there
  is none it builds its own agent, and its hosts use the address compiled into the release.
  FLEET_TOOLS_IMAGE names an image for such a commit; main refuses it.
- A commit from before images had keys builds its own agent.

Writes OUTPUT/drydock-agent and prints the image's address, or prints nothing when the
candidate builds its own agent.
"""
import argparse
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import generation_validation as validation

POLL_SECONDS = 30


def on_main(repository, commit):
    """Whether `commit` is on the repository's main. Fetches commits only, no files."""
    with tempfile.TemporaryDirectory(prefix="release-agent-") as directory:
        def git(*arguments):
            return subprocess.run(["git", "-C", directory, *arguments], stdout=subprocess.PIPE, text=True, check=True).stdout
        git("init", "--quiet", "--bare")
        git("fetch", "--quiet", "--no-tags", "--filter=tree:0", repository, "main")
        return commit in git("rev-list", "FETCH_HEAD").split()


def tools_image(tree, commit, repository, named, wait):
    """The address of the image to take the agent from, or None to build one."""
    drydock = Path(tree).resolve() / "drydock"
    script = drydock / "ci/tools_inputs.py"
    if not script.is_file() or "--key" not in script.read_text():
        if named:
            raise validation.ValidationError(f"FLEET_TOOLS_IMAGE is refused: {commit} predates releases that name an image")
        return None
    main = on_main(repository, commit)
    if named:
        if main:
            raise validation.ValidationError(f"FLEET_TOOLS_IMAGE is refused: {commit} is on main, which uses its own image")
        return named
    # The repository the workflow publishes to is the one the checked-in address names.
    published = (drydock / "crates/drydock/tools-image.txt").read_text().strip().split("@")[0]
    key = subprocess.check_output([sys.executable, str(script), "--key", "--head", commit], cwd=drydock, text=True).strip()
    deadline = time.monotonic() + wait
    while True:
        reference = validation.resolve_tools_image(published, f"inputs-{key}")
        if reference is not None or not main:
            return reference
        if time.monotonic() >= deadline:
            raise validation.ValidationError(
                f"{commit} is on main but {published}:inputs-{key} does not exist. Its publish run failed or was "
                "skipped: run the 'drydock: Vessel tools image' workflow on main, then build this candidate again")
        print(f"waiting for {published}:inputs-{key} to be published", file=sys.stderr, flush=True)
        time.sleep(min(POLL_SECONDS, max(0, deadline - time.monotonic())))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--tree", required=True, help="the checkout of the commit")
    parser.add_argument("--commit", required=True)
    parser.add_argument("--repository", required=True, help="where main is read from")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--wait", type=float, default=1800, help="seconds to wait for main's image")
    args = parser.parse_args()
    try:
        reference = tools_image(args.tree, args.commit, args.repository, os.environ.get("FLEET_TOOLS_IMAGE"), args.wait)
        if reference is None:
            print("no published tools image: this candidate builds its own agent", file=sys.stderr)
            return 0
        agent = validation.pull_tools_agent(reference)
    except (subprocess.CalledProcessError, OSError, ValueError) as error:
        print(f"release_agent: {error}", file=sys.stderr)
        return 1
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "drydock-agent").write_bytes(agent)
    print(f"agent taken from {reference}", file=sys.stderr)
    print(reference)
    return 0


if __name__ == "__main__":
    sys.exit(main())

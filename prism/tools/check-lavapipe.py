#!/usr/bin/env python3
"""Prism's visual check over Vulkan, drawn by lavapipe, Mesa's software
driver (mesa-vulkan-drivers), so a Linux runner without a graphics card can
run it (#5436). The reference set was drawn by lavapipe, so a change that
alters a picture fails here before it merges.

    check-lavapipe.py <visual example> [visual's arguments...]
"""
import os
import shutil
import subprocess
import sys
import tempfile

LAVAPIPE = "llvmpipe"


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    exe, args = sys.argv[1], sys.argv[2:]
    out = tempfile.mkdtemp()
    try:
        run = os.path.join(out, "run")
        env = dict(os.environ, WGPU_BACKEND="vulkan", WGPU_ADAPTER_NAME=LAVAPIPE)
        status = subprocess.run([exe, run, *args], env=env).returncode
        report = os.path.join(run, "report.md")
        text = open(report, encoding="utf-8").read() if os.path.isfile(report) else ""
        # The report names the device that drew the views: only lavapipe counts.
        if not any(line.startswith(f"- Drawn by: {LAVAPIPE} ") for line in text.splitlines()):
            print(f"check-lavapipe.py: the views were not drawn by {LAVAPIPE}", file=sys.stderr)
            print("\n".join(text.splitlines()[:20]), file=sys.stderr)
            return 1
        if status:
            for line in text.splitlines():
                if line.startswith("| ") and not line.rstrip().endswith("| ok |") and not line.startswith(("| View", "| ---")):
                    print(line, file=sys.stderr)
        return status
    finally:
        shutil.rmtree(out, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())

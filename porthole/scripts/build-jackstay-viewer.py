#!/usr/bin/env python3
"""Build the tree's Jackstay SDL reference viewer with Buck.

Buck links the viewer against the Jackstay of this commit
(//jackstay:capture-viewer-sdl) and the result is copied to
porthole/target/capture-viewer-sdl/capture-viewer-sdl, where the manual smoke
scripts look for it.
"""
from pathlib import Path
import platform
import subprocess
import sys


def main():
    if platform.system() not in ('Darwin', 'Linux'):
        sys.exit('The SDL reference viewer supports macOS and Linux only')
    tree = Path(__file__).resolve().parents[2]
    viewer = tree / 'porthole/target/capture-viewer-sdl' / 'capture-viewer-sdl'
    viewer.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(['buck2', 'build', '--materializations', 'all', '//jackstay:capture-viewer-sdl', '--out', str(viewer)], cwd=tree, check=True)
    print(viewer)


if __name__ == '__main__':
    main()

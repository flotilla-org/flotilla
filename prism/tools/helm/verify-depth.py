"""Compare each lens to its same-projection reference after camera swaps."""
import os
from pathlib import Path
import subprocess
import sys


def verify(binary, output):
    output.mkdir(parents=True, exist_ok=False)
    for mode in ("forward", "reverse", "primary", "observers"):
        subprocess.run([binary, output / mode], check=True,
                       env={**os.environ, "HELM_DEPTH": mode})
    poses = ["clear", "covered", "swapped", "restored", "plate"]
    if "HELM_PEARL" in os.environ:
        poses.extend(["pearl","under"])
    for mixed, refs in (("primary", ("reverse", "forward")),
                        ("observers", ("forward", "reverse"))):
        for index, reference in enumerate(refs):
            for pose in poses:
                name = f"{pose}-{index}.rgba"
                expected = (output / reference / name).read_bytes()
                actual = (output / mixed / name).read_bytes()
                if not expected or actual != expected:
                    raise RuntimeError(f"{mixed}/{name} differs from {reference}")
    print(f"{len(poses)*4} mixed-role frames matched the corresponding uniform-depth lenses.")


if __name__ == "__main__":
    verify(sys.argv[1], Path(sys.argv[2]))

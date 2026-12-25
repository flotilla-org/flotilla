"""From the repo root, run with OUTPUT FILM [REFERENCE_FILM] and Pillow + numpy."""
import argparse
from pathlib import Path
import subprocess

import numpy as np
from PIL import Image


def capture(binary, destination, take, *options):
    destination.mkdir(parents=True)
    subprocess.run([binary.resolve(), destination,
                    f"take=prism/tools/lampway/takes/{take}.txt",
                    "view=chase,contact,trackside", "at=0,9,13.9,22.9,51.6",
                    "size=1280x720", *options], check=True, stdout=subprocess.DEVNULL)
    names = {p.name for p in destination.glob("*.png")}
    if len(names) != 15:
        raise RuntimeError(f"incomplete capture in {destination}")
    return names


def compare(args):
    differences = []
    for take in ("lamps", "line", "wide", "bad"):
        root = args.output / take
        names = capture(args.film, root / "forward", take)
        if args.reference:
            capture(args.reference, root / "reference", take)
        capture(args.film, root / "reverse", take, "depth=reverse")
        if args.motion:
            for mode in ("field", "fused"):
                for depth in ("forward", "reverse"):
                    capture(args.film, root / f"{mode}-{depth}", take,
                            f"depth={depth}", f"motion={mode}")
        for name in sorted(names):
            original = root / "forward" / name
            if args.reference and original.read_bytes() != (root / "reference" / name).read_bytes():
                raise RuntimeError(f"default changed at {take}/{name}")
            reverse = root / "reverse" / name
            if args.motion:
                for depth in ("forward", "reverse"):
                    separate = root / f"field-{depth}" / name
                    fused = root / f"fused-{depth}" / name
                    if separate.read_bytes() != fused.read_bytes():
                        raise RuntimeError(f"fusion changed {take}/{name} at {depth}")
                original = root / "field-forward" / name
                reverse = root / "field-reverse" / name
            with Image.open(original) as a, Image.open(reverse) as b:
                delta = np.abs(np.asarray(a.convert("RGB"), dtype=np.int16) -
                               np.asarray(b.convert("RGB"), dtype=np.int16))
            differences.append((float(delta.mean()), f"{take}/{name}"))
            print(f"{take}/{name} mean {delta.mean():.4f} max {delta.max()} "
                  f"pixels over 16 {(delta.max(axis=2) > 16).sum()}")
    print(f"mean {np.mean([x for x, _ in differences]):.4f}, worst {max(differences)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("film", type=Path)
    parser.add_argument("reference", type=Path, nargs="?")
    parser.add_argument("--motion", action="store_true",
                        help="require identical fused and separate frames and report field depth differences")
    compare(parser.parse_args())

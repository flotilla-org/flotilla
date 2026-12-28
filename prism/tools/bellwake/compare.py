"""Compare the two Bellwake routes on two adapters, before and after a change."""
import argparse
from pathlib import Path

from PIL import Image, ImageChops, ImageStat


def rgb(path):
    with Image.open(path) as im:
        if im.size != (1280, 720):
            raise ValueError(f"Unexpected frame size at {path}: {im.size}")
        return im.convert("RGB")


def metrics(reference, path):
    delta = ImageChops.difference(reference, rgb(path))
    return (sum(ImageStat.Stat(delta).mean) / 3,
            max(hi for _, hi in delta.getextrema()),
            sum(n for i, n in enumerate(delta.histogram()) if i % 256 > 8))


def compare(reference, before, after, repeat):
    old = new = 0
    for trip, ticks in (("voyage", (0, 800, 3750, 3890)), ("detour", (663, 2300, 4100, 5200))):
        log = trip + ".log"
        trace = (reference / log).read_bytes()
        if not trace or any((root / log).read_bytes() != trace for root in (before, after, repeat)):
            raise ValueError(f"Empty or changed journey at {log}")
        for tick in ticks:
            name = f"{trip}-{tick}.png"
            if (reference / name).read_bytes() != (repeat / name).read_bytes():
                raise ValueError(f"Reference adapter changed at {name}")
            frame = rgb(reference / name)
            a, b = (metrics(frame, root / name) for root in (before, after))
            old += a[2]
            new += b[2]
            print(f"{name:18} mean {a[0]:.4f} -> {b[0]:.4f}  peak {a[1]} -> {b[1]}"
                  f"  channels >8 {a[2]} -> {b[2]}")
    print(f"Total channels differing by more than eight levels {old} -> {new}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ("reference", "before", "after", "repeat"):
        parser.add_argument(role, type=Path)
    compare(**vars(parser.parse_args()))

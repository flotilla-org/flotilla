"""Run the Helm worker in Shot Viewer and compare against local joint delivery."""
import argparse
import os
from pathlib import Path
import subprocess


def frames(path):
    hashes = subprocess.check_output(
        ["ffmpeg", "-v", "error", "-i", path, "-f", "framemd5", "-"],
        text=True,
    )
    return [line for line in hashes.splitlines() if not line.startswith("#")]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path, help="Cargo release directory")
    parser.add_argument("output", type=Path, help="fresh output directory")
    parser.add_argument("--independent", action="store_true")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True)
    release = args.release.resolve()
    film = release / "examples/pose-film"
    worker = release / "prism-helm"
    env = {**os.environ, "HELM_POSE": "local"}
    if args.independent:
        env["HELM_RECIPES"] = str(Path(__file__).resolve().parent / "recipes/independent")
    else:
        env.pop("HELM_RECIPES", None)

    def render(path, *args):
        with (out / "capture.log").open("ab") as log:
            subprocess.run([film, path, *args], check=True, stdout=log, stderr=log,
                           env=env, timeout=90)

    for name, camera in [
        ("sweep", []),
        ("cross", ["view=-0.46,0.27,0.47,0,0.015,0,45"]),
    ]:
        decoded = []
        for transport, route in [("local", []), ("child", [f"worker={worker}"])]:
            target = out / f"{name}-{transport}"
            movie = target.with_suffix(".mp4")
            render(movie, "size=640x360", "fps=24", *camera, *route)
            decoded.append(frames(movie))
            render(target, "size=960x540", "at=0,1,3.25,3.5,5.5", *camera, *route)
        if decoded[0] != decoded[1] or len(decoded[0]) != 144:
            raise RuntimeError(f"{name}: decoded 24 Hz film mismatch")
        control = out / f"{name}-off"
        render(control, "size=960x540", "at=0,1,3.25,3.5,5.5", *camera, "off")
        pngs = sorted(control.glob("*.png"))
        if len(pngs) != 5:
            raise RuntimeError("Missing control poses")
        for i, png in enumerate(pngs):
            before = (out / f"{name}-local" / png.name).read_bytes()
            after = (out / f"{name}-child" / png.name).read_bytes()
            if before != after or (before == png.read_bytes()) != (i == 4):
                raise RuntimeError(f"{name}: incorrect adoption or withdrawal at {png.name}")
        print(f"{name}: 144 decoded film frames and 5 PNGs matched. Both routes visible, withdrawal exact.")


if __name__ == "__main__":
    main()

"""Pack forged textures and fire frames for the game.
    python3 pack.py FORGED_DIR FIRE_DIR ../assets
Needs numpy and Pillow. Alpha carries metalness on skins, height on tiles and
smoke density on fire."""
import sys, glob, os, shutil
import numpy as np
from PIL import Image

forged, fire, out = sys.argv[1:]
os.makedirs(out, exist_ok=True)


def save(name, rgb, alpha, q=86):
    a = np.dstack([rgb, alpha]).clip(0, 255).round().astype(np.uint8)
    Image.fromarray(a, "RGBA").save(f"{out}/{name}.webp", quality=q, alpha_quality=90, method=6, exact=True)  # exact keeps colour where alpha is zero


def load(name, size):
    return np.array(Image.open(f"{forged}/{name}.png").convert("RGB").resize((size, size), Image.LANCZOS), float)


for name, size in (("saffron", 2048), ("woad", 2048), ("spear", 1024), ("pig", 1024), ("pig_n", 1024),
                   ("stone_a", 1024), ("stone_b", 1024), ("kerb", 1024)):
    rgb = load(name, size)
    m = f"{forged}/{name}_metal.npy"
    metal = np.array(Image.fromarray(np.load(m)).resize((size, size)), float) if os.path.exists(m) else np.full((size, size), 255.)
    save(name, rgb, metal, 94 if name == "pig_n" else 86)

for name in ("wall", "turf"):
    n, k = 1024, 160
    a = np.array(Image.open(f"{forged}/../{name}.png").convert("RGB").resize((n + k, n + k), Image.LANCZOS), float)
    r = np.linspace(0, 1, k)
    r = r * r * (3 - 2 * r)
    x = a[:, :n].copy(); x[:, :k] = a[:, :k] * r[None, :, None] + a[:, n:] * (1 - r[None, :, None])
    y = x[:n].copy(); y[:k] = x[:k] * r[:, None, None] + x[n:] * (1 - r[:, None, None])
    lum = y @ [.3, .59, .11]
    save(name, y, 255 * ((lum - lum.min()) / np.ptp(lum)) ** .7, 62)

for kind in ("burst", "plume"):
    sheet = np.zeros((2048, 2048, 4))
    for i in range(64):
        f = np.array(Image.open(f"{fire}/{kind}/f{i + 1:04d}.png").convert("RGBA"), float)
        # Fade the frame edge, where the simulated box cuts the smoke off.
        e = np.minimum(np.arange(256), 255 - np.arange(256)) / 26.
        e = e.clip(0, 1); w = np.minimum.outer(np.minimum(e, 1), e)[..., None]
        sheet[i // 8 * 256:][:256, i % 8 * 256:][:, :256] = f * w
    save(kind, sheet[..., :3], sheet[..., 3], 80)

for f in glob.glob(f"{forged}/*.mesh"):
    shutil.copy(f, out)
print(sum(os.path.getsize(f) for f in glob.glob(f"{out}/*")) / 1e6, "MB")

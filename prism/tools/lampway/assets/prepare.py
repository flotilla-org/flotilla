"""Turn generated pictures into Lampway's surface set.

prepare.py IN_DIR OUT_DIR     needs numpy, scipy and Pillow

Colour is sRGB. Alpha is height for tiles, cover for plants, lamplight for the house.
"""
import sys
import numpy as np
from PIL import Image
from scipy import ndimage as nd

SRC, OUT = sys.argv[1:3]
N = 1024


def load(name, box=None):
    im = Image.open(f"{SRC}/{name}_00001_.png").convert("RGB")
    if box:
        w, h = im.size
        im = im.crop((int(box[0] * w), int(box[1] * h), int(box[2] * w), int(box[3] * h)))
    return np.asarray(im, np.float32) / 255


def resize(a, w=N, h=N):
    # Channel by channel. Pillow would multiply colour by alpha.
    planes = [Image.fromarray((a[..., i].clip(0, 1) * 255 + 0.5).astype(np.uint8)) for i in range(a.shape[2])]
    return np.dstack([np.asarray(p.resize((w, h), Image.LANCZOS), np.float32) / 255 for p in planes])


def save(name, rgba, quality):
    im = Image.fromarray((rgba.clip(0, 1) * 255 + 0.5).astype(np.uint8), "RGBA")
    im.save(f"{OUT}/{name}.webp", quality=quality, alpha_quality=90, method=6, exact=True)


def tile(name, level):
    """Flatten the light, close the seams, and take height from tone."""
    a = resize(load(name))
    broad = np.stack([nd.gaussian_filter(a[..., i], 130, mode="reflect") for i in range(3)], -1)
    a = (a / broad.clip(0.05) * a.mean((0, 1))).clip(0, 1)
    # Along each axis, fade into a copy moved by half a tile near the border.
    # One axis at a time, or the copy's own seam shows at the middle of a side.
    rag = nd.gaussian_filter(np.random.default_rng(4).normal(size=(N, N)), 9, mode="wrap")
    rag = rag / rag.std() * 0.16
    side = np.minimum(np.arange(N), N - 1 - np.arange(N)) / (N * 0.16)
    for axis in (0, 1):
        edge = np.broadcast_to(side[:, None] if axis == 0 else side[None, :], (N, N))
        w = ((edge + rag - 0.35) / 0.3).clip(0, 1)
        w = np.minimum(w, (edge / 0.12).clip(0, 1))[..., None]
        a = a * w + np.roll(a, N // 2, axis) * (1 - w)
    tone = a.mean(-1)
    wide = nd.gaussian_filter(tone, 26, mode="wrap")
    fine = nd.gaussian_filter(tone, 1.2, mode="wrap")
    h = 0.62 * (wide - wide.mean()) / wide.std() + 0.55 * (fine - wide) / (fine - wide).std()
    h = 0.5 + 0.17 * h
    a *= level / a.mean()
    return np.dstack([a, h])


def plant(name, box, tall=False):
    """Cut a plant from a blue ground."""
    a = load(name, box)
    r, g, b = a[..., 0], a[..., 1], a[..., 2]
    cover = ((np.maximum(r, g * 0.93) - b + 0.10) / 0.16).clip(0, 1)
    dark = ((0.34 - a.max(-1)) / 0.12).clip(0, 1) * (b < 0.40)
    cover = np.maximum(cover, dark)
    # Take the blue out of the edges, then let colour bleed under the cut.
    a = a.copy()
    a[..., 2] = np.minimum(b, np.minimum(r, g) * 0.8)
    solid = cover > 0.6
    where = nd.distance_transform_edt(~solid, return_distances=False, return_indices=True)
    a = a[where[0], where[1]]
    if tall:
        # Fade out a pot, a shadow or a cut root at the foot.
        y = np.linspace(0, 1, a.shape[0])[:, None]
        cover = cover * ((1 - y) / 0.03).clip(0, 1)
    return resize(np.dstack([a, cover]))


# Left, top, right, bottom of the glass in the cropped picture.
PANES = [
    (0.165, 0.290, 0.257, 0.462), (0.466, 0.295, 0.551, 0.462), (0.754, 0.300, 0.841, 0.467),
    (0.164, 0.645, 0.253, 0.820), (0.466, 0.650, 0.553, 0.820), (0.758, 0.650, 0.846, 0.822),
]


def house(name, box):
    a = load(name, box)
    h, w = a.shape[:2]
    glass = np.zeros((h, w), np.float32)
    for i, (l, t, r, b) in enumerate(PANES):
        at = np.s_[int(t * h):int(b * h), int(l * w):int(r * w)]
        c = a[at]
        # Frames are blue grey. Only the first window has pale panes instead.
        glass[at] = (c.mean(-1) > 0.60) if i == 0 else ((c[..., 0] - c[..., 2] + 0.06) / 0.10).clip(0, 1)
    return resize(np.dstack([a, nd.gaussian_filter(glass, 0.8)]))


save("crag", tile("crag-11", 0.40), 82)
save("turf", tile("turf-62", 0.36), 78)
save("larch", plant("larch-33", (0.0, 0.17, 0.91, 0.75)), 82)
save("fern", plant("fern-82", (0.02, 0.20, 0.98, 0.93), True), 82)
save("clump", plant("clump-92", (0.14, 0.05, 0.88, 0.90), True), 82)
save("house", house("house-41", (0.112, 0.155, 0.888, 1.0)), 82)

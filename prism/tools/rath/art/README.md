# How the art was made

Generated for Miscount on 28 December 2026, on an RTX 4090. No photo library
or model library was used.

1. [`prompts.json`](prompts.json) holds the text, size and seed of each picture,
   made with Z-Image Turbo in ComfyUI. `key_wide` and `key_fall` set the look
   and aren't in the game.
2. TRELLIS.2 Turbo in ComfyUI turned each cut-out picture into a GLB.
3. [`forge.py`](forge.py), in Blender, wraps each model in a closed skin, reduces
   it, bakes colour and normals, gives the figures 15 bones and writes `.mesh`.
4. [`burst.py`](burst.py) simulates the explosion and the flame in Blender's
   Mantaflow. [`fire.py`](fire.py) renders the saved volumes to 64 frames each.
5. [`pack.py`](pack.py) makes the tiles seamless, lays the fire out in sheets and
   writes everything to [`../assets`](../assets).

```sh
blender -b -P forge.py -- GLB_DIR FORGED_DIR saffron woad spear pig stone_a stone_b kerb
blender -b -P burst.py -- burst BURST_DIR     # and plume
blender -b -P fire.py  -- BURST_DIR FIRE_DIR/burst
python3 pack.py FORGED_DIR FIRE_DIR ../assets
```

The pictures, GLBs and volumes aren't in Git. A new TRELLIS run won't give the
same mesh again, so the files in `assets` are the originals.

TRELLIS.2 weights are MIT licensed. It reads pictures through DINOv3, which has
Meta's own licence. Check that before a commercial release.

| File | Colour | Alpha |
| --- | --- | --- |
| `saffron`, `woad`, `spear`, `pig`, `stone_*`, `kerb` | skin | metalness |
| `pig_n` | normals in the pig's own space | unused |
| `wall`, `turf` | tile | height, from tone |
| `burst`, `plume` | 8 × 8 frames of flame | smoke density |

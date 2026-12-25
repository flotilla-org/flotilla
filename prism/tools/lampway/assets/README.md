# Pictures

Generated for Lampway on 24 December 2026 with Z-Image Turbo in ComfyUI on an RTX 4090.
Nothing here comes from the reference or from a photo library.

`prompts.json` has the text, size and seed of each kept picture. To make them again, start
ComfyUI with the Z-Image Turbo files that `generate.py` names, then:

```sh
python3 generate.py prompts.json
python3 prepare.py /path/to/ComfyUI/output .
```

`prepare.py` needs numpy, scipy and Pillow. It flattens the light and closes the seams of the
two tiles, cuts the plants from their blue ground, and marks the window panes by hand-placed
boxes. All files are 1024 square.

| File | Colour | Alpha |
|---|---|---|
| `crag`, `turf` | tile | height, from tone |
| `larch`, `fern`, `clump` | plant, bled under the cut | cover |
| `house` | front of a house | lit glass |

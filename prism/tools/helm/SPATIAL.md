# Author a moving object in Helm

The [lantern](recipes/independent/a.json) and the [sea star](recipes/independent/b.json)
supply all their geometry and materials as JSON. Edit a copy to try a new shape.
Helm reads one trusted local recipe per placement. The default recipes still use the paper wing.

## Try the pair

Run these commands in `prism/tools/helm` on macOS.

```sh
export CARGO_TARGET_DIR="$(cd ../../.. && pwd)/target" CARGO_PROFILE_RELEASE_DEBUG=0
cargo build --locked --release --features display
out=$(mktemp -d)
cp recipes/independent/a.json "$out/binding.json"
HELM_PAIR=1 HELM_PICK_DEPTH=1 HELM_BINDING="$out/binding.json" \
  "$CARGO_TARGET_DIR/release/prism-helm" --live &
```

1. Drag strip 4 to move the lantern across the deck. Drag strip 2 to spin it.
2. Click the lantern to toggle key 2. The lantern rises and brightens when the key turns on.
3. Replace the file in the same shell. Try picking the star through the gaps between its arms.

```sh
cp recipes/independent/b.json "$out/new" && mv "$out/new" "$out/binding.json"
```

Edit `$out/new` using a fresh copy of either recipe. Rename it over `$out/binding.json` when ready.
To withdraw the object, write `null` to the replacement file.

## Define your own shape

Keep the [relationship](AUTHORING.md) fields `occurrence`, `follow` and `signals`.
Use `orbiting` for the live windows. Pool also offers `published`.
Choose a cap from the [authoring inventory](recipes/independent/inventory.json) for `follow`.
The object travels with the cap after the recipe maps its displayed position.
The inventory lists names and limits for editors. Helm reads only the recipe.

Set these fields inside `spatial`. All are required.

| Field | Meaning |
| --- | --- |
| `anchor` | Name the local origin with 1 to 32 ASCII letters, digits or hyphens. Use a name distinct from panel controls. Helm exposes the posed world point under this name. |
| `toggle` | Choose a local key from `key-1` through `key-15`. Only the host can accept a pick and change its state. |
| `lift_mm` | Give two heights above the displayed cap in panel millimetres, each between 0 and 100. |
| `turn_deg`, `tilt_deg` | Give two angles per field, each between −360 and 360 degrees. Helm tilts about local X then turns about panel Y. |
| `points_mm` | Supply 3 to 48 local `[x,y,z]` triples within 80 mm of the origin. Positive Y points away from the deck. |
| `materials` | Supply 1 to 8 objects with linear `rgb` triples, `roughness` and `emission`. Each channel takes 0 to 1. |
| `faces` | Supply 1 to 26 triangles. Each `[a,b,c,m]` gives three point indices and one material index, all zero based. Each triangle needs at least 0.005 square mm of area. |

Bind `shape.lift`, `shape.turn` and `shape.tilt` to scalar signals.
A value of 0 selects the first endpoint and 1 selects the second. Reverse the endpoints to reverse travel.
Bind `shape.glow` to multiply emission. Omitted drives use 0.5.
Spatial recipes replace the four `wing.*` destinations. Mixing both sets fails validation.

Helm adds two opaque faces per triangle to the world mesh. The host supplies lighting, reflection, camera and depth.
Each triangle costs six 48-byte vertices and six 4-byte indices. The 26-triangle maximum fits the default 8192-byte geometry allowance.
The complete document must fit in 64 KiB. The format accepts no shader, path, script or device command.
Each window retains its displayed pose for picking. A ray through a gap misses the shape and may reach a control behind it.

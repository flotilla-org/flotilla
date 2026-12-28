#!/bin/bash
set -eu
cd "$(dirname "$0")"
compiler=${SLANGC:-slangc}
python3 ../grid.py src/flower_grid.json
build() {
  local name=$1; shift
  local entries=()
  for entry in "$@"; do entries+=(-entry "$entry"); done
  "$compiler" "src/$name.slang" -target wgsl "${entries[@]}" \
    -line-directive-mode none -o "src/$name.wgsl"
  perl -0777 -pi -e 's/\n+\z/\n/' "src/$name.wgsl"
}
build flower leaf leafSun pin pinSun shade cover night grain glow focus
"$compiler" src/flower.slang -DWORLD_DEPTH=1 -entry grain -entry focusedGlow -target wgsl -entry cover -entry night -entry focus \
  -line-directive-mode none -o src/focus-depth.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/focus-depth.wgsl

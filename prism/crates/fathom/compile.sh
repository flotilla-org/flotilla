#!/bin/bash
set -eu
cd "$(dirname "$0")"
compiler=${SLANGC:-slangc}
python3 ../../tools/grid.py src/ocean_grid.json
build() {
  local name=$1; shift
  local entries=()
  for entry in "$@"; do entries+=(-entry "$entry"); done
  "$compiler" "src/shaders/$name.slang" -target wgsl "${entries[@]}" \
    -line-directive-mode none -o "src/shaders/$name.wgsl"
  perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' "src/shaders/$name.wgsl"
}
build ocean raise refractFront focusFront evening skyScreen openSky sea meniscus
build mips halve
build shoal clearCells spawn deposit advance choose offsets scatterFish fishView fishShadow silver
build medium cover gather gatherPaired settle immerse
build medium_samples cover immerse
build medium_alpha cover immerse
build living cover carry snow mote bubble pearl bell veil strand filament stem zooid clone lure star

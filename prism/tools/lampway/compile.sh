#!/bin/bash
# Regenerate the WGSL from the Slang sources. SLANGC=/path/to/slangc
set -eu
cd "$(dirname "$0")"
compiler=${SLANGC:-slangc}
build() {
  local name=$1; shift
  local entries=()
  for entry in "$@"; do entries+=(-entry "$entry"); done
  "$compiler" "src/shaders/$name.slang" -target wgsl "${entries[@]}" \
    -line-directive-mode none -o "src/shaders/$name.wgsl"
  perl -0777 -pi -e 's/\n+\z/\n/' "src/shaders/$name.wgsl"
}
build scene solid solid_cast shade tree tree_cast needles tuft blade frond frond_shade cover heavens \
  streak streak_shade mote mote_shade track track_shade branch_cast branch_cover
build blur cover motion

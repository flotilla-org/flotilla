#!/bin/bash
set -eu
cd "$(dirname "$0")"
compiler=${SLANGC:-slangc}
build() {
  local name=$1; shift
  local entries=()
  for entry in "$@"; do entries+=(-entry "$entry"); done
  "$compiler" "src/shaders/$name.slang" -target wgsl "${entries[@]}" \
    -line-directive-mode none -o "src/shaders/$name.wgsl"
  perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' "src/shaders/$name.wgsl"
}
build works warp warp_cast weft weft_cast wire wire_cast strand lint lint_shade \
  mote mote_shade cloth cloth_cast cloth_shade solid solid_cast solid_shade far far_shade
build air cover gather mingle
build shutter whole carry

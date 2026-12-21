#!/bin/bash
set -eu
cd "$(dirname "$0")"
compiler=${SLANGC:-slangc}
if [[ -z ${SLANGC:-} && -x ../../rig-models/private/slang/bin/slangc ]]; then
  compiler=../../rig-models/private/slang/bin/slangc
fi
for variant in world plain display-world display-plain; do
  equipment=0
  if [[ $variant == *world ]]; then equipment=1; fi
  display=0
  if [[ $variant == display-* ]]; then display=1; fi
  "$compiler" src/world.slang -DPRISM_EQUIPMENT=$equipment -DPRISM_DISPLAY=$display -target wgsl \
  -entry projectFacing -entry captureFacing -entry projectMirror -entry mirrored -entry innerReflection -entry outerReflection -entry projectSolid -entry submerged \
  -entry finish -entry reveal -entry finishCel -entry revealCel -entry sunlight -entry projectWorld -entry innerPane -entry outerPane -entry shade -entry screen -entry screenFar -entry sky -entry study \
  -line-directive-mode none -o "src/$variant.wgsl"
perl -0777 -pi -e 's/\n+\z/\n/' "src/$variant.wgsl"
  "$compiler" src/surfel.slang -DPRISM_EQUIPMENT=$equipment -DPRISM_DISPLAY=$display -target wgsl -entry screen -entry developDisc -line-directive-mode none -o "src/surfel-$variant.wgsl"
  perl -0777 -pi -e 's/\n+\z/\n/' "src/surfel-$variant.wgsl"
done
"$compiler" src/guide.slang -DPRISM_EQUIPMENT=1 -target wgsl \
  -entry guide -line-directive-mode none -o src/guide.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/guide.wgsl
"$compiler" src/spray.slang -DPRISM_EQUIPMENT=0 -target wgsl \
  -entry sheetView -entry sheetMirror -entry scatterSheet \
  -entry sprayView -entry sprayMirror -entry scatterSpray \
  -line-directive-mode none -o src/spray.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/spray.wgsl

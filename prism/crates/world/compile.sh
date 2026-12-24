#!/bin/bash
set -eu
cd "$(dirname "$0")"
python3 materials.py
compiler=${SLANGC:-slangc}
for variant in world plain display-world display-plain; do
  equipment=0
  if [[ $variant == *world ]]; then equipment=1; fi
  display=0
  if [[ $variant == display-* ]]; then display=1; fi
  "$compiler" src/world.slang -DPRISM_EQUIPMENT=$equipment -DPRISM_DISPLAY=$display -target wgsl \
  -entry projectFacing -entry captureFacing -entry projectMirror -entry mirrored -entry innerReflection -entry outerReflection -entry projectSolid -entry submerged \
  -entry finish -entry reveal -entry finishCel -entry revealCel -entry sunlight -entry projectWorld -entry innerPane -entry outerPane -entry shade -entry screen -entry screenFar -entry sky -entry study -entry shadeTerrain -entry shadeLake -entry shadeDry \
  -line-directive-mode none -o "src/$variant.wgsl"
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' "src/$variant.wgsl"
  "$compiler" src/surfel.slang -DPRISM_EQUIPMENT=$equipment -DPRISM_DISPLAY=$display -target wgsl -entry discTile -entry developDisc -line-directive-mode none -o "src/surfel-$variant.wgsl"
  # Surface is internal here. Slang gives every field the same IO location,
  # which WebGPU rejects even though this struct never crosses a stage.
  # Slang writes CRLF on Windows; drop the CR first so the pattern's $ matches.
  perl -pi -e 's/\r$//; if (/^struct Surface_\d+$/ .. /^};/) { s/\@location\(0\) //g }' "src/surfel-$variant.wgsl"
  perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' "src/surfel-$variant.wgsl"
done
"$compiler" src/guide.slang -DPRISM_EQUIPMENT=1 -target wgsl \
  -entry guide -line-directive-mode none -o src/guide.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/guide.wgsl
"$compiler" src/spray.slang -DPRISM_EQUIPMENT=0 -target wgsl \
  -entry sheetView -entry sheetMirror -entry scatterSheet \
  -entry sprayView -entry sprayMirror -entry scatterSpray \
  -line-directive-mode none -o src/spray.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/spray.wgsl
"$compiler" src/rigid.slang -DPRISM_EQUIPMENT=0 -DPRISM_DISPLAY=0 -target wgsl \
  -entry projectRigid -entry shadeRigid -line-directive-mode none -o src/rigid.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/rigid.wgsl
"$compiler" src/hdr.slang -target wgsl -entry cover -entry shrink -entry widen -entry expose \
  -line-directive-mode none -o src/hdr.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/hdr.wgsl
for samples in 1 4; do
  "$compiler" src/axial.slang -DPRISM_SAMPLES=$samples -target wgsl \
    -entry cover -entry forwardZ -entry reverseZ -line-directive-mode none -o "src/axial-$samples.wgsl"
  perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' "src/axial-$samples.wgsl"
done
"$compiler" src/motion.slang -target wgsl -entry cover -entry velocity \
  -line-directive-mode none -o src/motion.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/motion.wgsl
"$compiler" src/motion_blur.slang -target wgsl -entry cover -entry longest -entry spread -entry gather \
  -line-directive-mode none -o src/motion_blur.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/motion_blur.wgsl
"$compiler" src/subjects.slang -target wgsl -entry project -entry subject \
  -line-directive-mode none -o src/subjects.wgsl
perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' src/subjects.wgsl

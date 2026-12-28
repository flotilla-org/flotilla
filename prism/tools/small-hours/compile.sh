#!/bin/bash
set -eu
cd "$(dirname "$0")"
compiler=${SLANGC:-slangc}
python3 ../grid.py src/hours_grid.json
"$compiler" src/hours.slang -target wgsl \
  -entry skin -entry tongue -entry tooth -entry bud -entry limb \
  -entry skinSun -entry tongueSun -entry toothSun -entry budSun -entry limbSun \
  -entry toothFill -entry toothPen -entry tubeFill -entry tubePen -entry outline -entry ink -entry cover -entry press \
  -line-directive-mode none -o src/hours.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/hours.wgsl

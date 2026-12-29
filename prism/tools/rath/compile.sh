#!/bin/bash
set -eu
cd "$(dirname "$0")"
"${SLANGC:-slangc}" src/miscount.slang -target wgsl \
    -entry cover -entry sky -entry place -entry placeSun -entry solid -entry herd -entry herdSun -entry pigs \
    -entry body -entry bodySun -entry dressed -entry stand -entry standSun -entry stones -entry grow -entry blades \
    -entry burn -entry glow -entry air -entry shrink -entry spread -entry finish -entry rule -entry letter \
    -line-directive-mode none -o src/miscount.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/miscount.wgsl

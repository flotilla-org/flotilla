#!/bin/bash
set -eu
cd "$(dirname "$0")"
"${SLANGC:-slangc}" src/bay.slang -target wgsl \
    -entry place -entry castSun -entry gouache -entry cover -entry sky -entry tide -entry rule -entry letter -entry lights \
    -line-directive-mode none -o src/bay.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/bay.wgsl

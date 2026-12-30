#!/bin/bash
set -eu
cd "$(dirname "$0")"
"${SLANGC:-slangc}" src/moth.slang -target wgsl -entry cover -entry studio -entry place -entry jewellery -entry wing -entry outline -entry mechanism -line-directive-mode none -o src/moth.wgsl
perl -0777 -pi -e 's/\n+\z/\n/' src/moth.wgsl

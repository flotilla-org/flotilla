#!/usr/bin/env bash
# The optional Prism client: its Rust, and on a Mac the app built with it.
# Run each feature set separately so workspace feature unification cannot mask leaks.
set -euo pipefail
cd "$(dirname "$0")/.."

normal=$(cargo tree --locked -p wheelhouse-ffi --edges normal --prefix none)
if grep -E '^(prism-.*|wgpu) v' <<<"$normal"; then
    echo "The ordinary C bridge pulled in renderer dependencies" >&2
    exit 1
fi
world=$(cargo tree --locked -p prism-overview --edges normal --prefix none --format '{p}|{f}' |
    grep '^prism-world v')
if [[ ${world##*|} != "" ]]; then
    echo "Unexpected world features in the minimal client: $world" >&2
    exit 1
fi
# native/build.sh names its target, so name it here too: they share what they build.
host=$(rustc -vV | sed -n 's/^host: //p')
cargo test --locked --target "$host" -p prism-overview --lib
cargo test --locked --target "$host" -p wheelhouse-ffi --features prism --lib overview
cargo test --locked --target "$host" -p wheelhouse-ffi --features prism --test overview_allocations

if [[ $(uname -s) = Darwin ]]; then
    # Nothing else compiles uishell_prism.c and what it calls. The app is not run,
    # so Cleat goes without its terminal engine. CI=false leaves out the docking
    # and font tests, which are Buck targets.
    SECONDS=0
    CI=false WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_CLEAT_FEATURES=none bash native/build.sh wheelhouse
    echo "The app with Prism built in ${SECONDS} s"
fi

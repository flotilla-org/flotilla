#!/usr/bin/env bash
# Run each feature set separately so workspace feature unification cannot mask leaks.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $(uname -s) != Darwin ]]; then
    echo "The Wheelhouse Prism bridge is compiled only on macOS" >&2
    exit 1
fi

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
cargo test --locked -p prism-core -p prism-world --lib
cargo check --locked -p prism-world --all-targets --features performance
cargo test --locked -p wheelhouse-ffi --features prism,overview-fleet --lib overview

# Keep independent opt-ins buildable without pulling in the performance set.
cargo check --locked -p prism-world --lib --features compute-vertices
cargo check --locked -p prism-world --tests --features surface-map
cargo check --locked -p prism-world --tests --features performance,surface-map,compute-vertices

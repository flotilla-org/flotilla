#!/bin/bash
# Cargo's unit graphs for the crates Wheelhouse links, one per platform, as
# the build scripts select them (native/build.sh, native/build.bat, web's
# wasm-pack), then the generated Buck targets and Reindeer's (#4863).
set -eu
cd "$(dirname "$0")/.."
out=${1:-$(mktemp -d)}
crates="-p wheelhouse-ffi -p wheelhouse-ingress -p wheelhouse-accesskit -p wheelhouse-git-watcher -p cleat -p jackstay"
graph() { RUSTC_BOOTSTRAP=1 cargo build -Z unstable-options --unit-graph --locked "$@"; }
graph $crates > "$out/linux.json"
graph $crates --target aarch64-apple-darwin --features jackstay/backend-macos > "$out/macos.json"
graph $crates --target x86_64-pc-windows-msvc --features jackstay/backend-windows > "$out/windows.json"
graph -p wheelhouse-wasm --target wasm32-unknown-unknown --release > "$out/wasm32.json"
python3 buck2/gen_rust.py linux="$out/linux.json" macos="$out/macos.json" windows="$out/windows.json" wasm32="$out/wasm32.json"
(cd third-party/rust && reindeer buckify)

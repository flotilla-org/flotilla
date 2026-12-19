#!/bin/bash
# Cargo's unit graphs for the crates Wheelhouse links, one per platform, as
# the build scripts select them (native/build.sh, native/build.bat, web's
# wasm-pack), then the generated Buck targets and Reindeer's (#4863).
set -eu
cd "$(dirname "$0")/.."
out=${1:-$(mktemp -d)}
crates="-p wheelhouse-ffi -p wheelhouse-ingress -p wheelhouse-accesskit -p wheelhouse-git-watcher -p cleat -p jackstay"
graph() { RUSTC_BOOTSTRAP=1 cargo build -Z unstable-options --unit-graph --locked "$@"; }
# The host's own graph is built without --target, so its host units (proc
# macros, build scripts) are that platform's units too; gen_rust.py is told
# which graph that is. Run on Linux or on macOS, the output is the same.
case "$(uname -s)" in
  Linux) host=linux; linux_target=; macos_target="--target aarch64-apple-darwin" ;;
  Darwin) host=macos; linux_target="--target x86_64-unknown-linux-gnu"; macos_target= ;;
  *) echo "unit-graphs.sh runs on Linux or macOS" >&2; exit 1 ;;
esac
graph $crates $linux_target > "$out/linux.json"
graph $crates $macos_target --features jackstay/backend-macos > "$out/macos.json"
graph $crates --target x86_64-pc-windows-msvc --features jackstay/backend-windows > "$out/windows.json"
graph -p wheelhouse-wasm --target wasm32-unknown-unknown --release > "$out/wasm32.json"
python3 buck2/gen_rust.py host=$host linux="$out/linux.json" macos="$out/macos.json" windows="$out/windows.json" wasm32="$out/wasm32.json"
(cd third-party/rust && reindeer buckify)

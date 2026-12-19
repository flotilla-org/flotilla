#!/bin/bash
# Cargo's unit graphs for the crates Wheelhouse links, one per platform, as
# the build scripts select them (native/build.sh, native/build.bat, web's
# wasm-pack), then the generated Buck targets and Reindeer's (#4863).
set -eu
cd "$(dirname "$0")/.."
out=${1:-$(mktemp -d)}
crates="-p wheelhouse-ffi -p wheelhouse-ingress -p wheelhouse-accesskit -p wheelhouse-git-watcher -p cleat -p jackstay"
graph() { RUSTC_BOOTSTRAP=1 cargo build -Z unstable-options --unit-graph --locked "$@"; }
# Each platform's graph is built without --target, as that platform's own
# (rustc-as-host.sh names it the host), so its build scripts and proc macros
# are that platform's units, with the build-dependencies Cargo resolves for
# them under cfg(...): Buck builds and runs them on the platform itself
# (jackstay's build script needs cc on Windows by cfg(windows)). The output is
# the same from any host. wasm32 keeps --target: its build scripts run on the
# build host.
native() { RUSTC_AS_HOST=$1 RUSTC=$PWD/buck2/tools/rustc-as-host.sh graph "${@:2}"; }
native x86_64-unknown-linux-gnu $crates > "$out/linux.json"
native aarch64-apple-darwin $crates --features jackstay/backend-macos > "$out/macos.json"
native x86_64-pc-windows-msvc $crates --features jackstay/backend-windows > "$out/windows.json"
graph -p wheelhouse-wasm --target wasm32-unknown-unknown --release > "$out/wasm32.json"
python3 buck2/gen_rust.py linux="$out/linux.json" macos="$out/macos.json" windows="$out/windows.json" wasm32="$out/wasm32.json"
(cd third-party/rust && reindeer buckify)

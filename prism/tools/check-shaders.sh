#!/usr/bin/env bash
set -euo pipefail
compiler=$(command -v "${SLANGC:-slangc}") || { echo 'Set SLANGC to Slang 2026.24' >&2; exit 1; }
[[ $compiler = /* ]] || compiler="$PWD/$compiler"
export SLANGC="$compiler"
version=$("$compiler" -version 2>&1)
[[ $version == 2026.24 ]] || { echo "Expected Slang 2026.24, found $version" >&2; exit 1; }
cd "$(dirname "$0")/../crates"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir -p "$scratch/world/tests"
cp -R world/src world/compile.sh "$scratch/world/"
(
    cd "$scratch"
    bash world/compile.sh
)
# Comparing directories also catches newly generated files missing from Git.
for tree in world/src; do
    diff -qr "$tree" "$scratch/$tree"
done
echo "Prism shaders match Slang $version"

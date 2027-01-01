#!/usr/bin/env bash
set -euo pipefail
compiler=$(command -v "${SLANGC:-slangc}") || { echo 'Set SLANGC to Slang 2026.24' >&2; exit 1; }
[[ $compiler = /* ]] || compiler="$PWD/$compiler"
export SLANGC="$compiler"
version=$("$compiler" -version 2>&1)
[[ $version == 2026.24 ]] || { echo "Expected Slang 2026.24, found $version" >&2; exit 1; }
cd "$(dirname "$0")/../crates"
root=$(mktemp -d)
scratch=$root/crates
trap 'rm -rf "$root"' EXIT
mkdir -p "$scratch/world/tests" "$scratch/loom" "$scratch/fathom" "$root/tools"
mkdir -p "$scratch/core/src"
cp core/src/material.rs "$scratch/core/src/"
cp ../tools/grid.py "$root/tools/"
cp -R fathom/src fathom/compile.sh "$scratch/fathom/"
cp -R loom/src loom/compile.sh "$scratch/loom/"
cp -R world/src world/materials.py world/compile.sh "$scratch/world/"
cp -R world/tests/rail "$scratch/world/tests/"
for script in ../tools/*/compile.sh; do
    host=$(basename "$(dirname "$script")")
    mkdir -p "$root/tools/$host"
    cp -R "../tools/$host/src" "../tools/$host/compile.sh" "$root/tools/$host/"
    bash "$root/tools/$host/compile.sh"
    diff -qr --strip-trailing-cr "../tools/$host/src" "$root/tools/$host/src"
done
(
    cd "$scratch"
    bash world/compile.sh
    bash loom/compile.sh
    bash fathom/compile.sh
    cd world
    "$SLANGC" tests/rail/observer.slang -target wgsl -entry observe -line-directive-mode none -o tests/rail/observer.wgsl
    perl -0777 -pi -e 's/\r\n/\n/g; s/\n+\z/\n/' tests/rail/observer.wgsl
)
# Comparing directories also catches newly generated files missing from Git.
for tree in world/src world/tests/rail loom/src fathom/src; do
    # A Windows checkout may have CRLF where Slang's output now has LF.
    diff -qr --strip-trailing-cr "$tree" "$scratch/$tree"
done
echo "Prism shaders match Slang $version"

#!/usr/bin/env bash
# Build flotilla's programs with Buck2 into one directory, where each finds its siblings:
#
#   scripts/build-binaries.sh [--release] [--out DIR] [NAME...]
#
# DIR is target/debug, or target/release with --release. Without a NAME it builds what an
# installation runs: flotilla, flotillad, flotilla-people, flotilla-table, flotilla-tui and
# flotilla-vessel.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
profile=debug out='' config=()
while [[ "${1:-}" == --* ]]; do
  case "$1" in
    --release) profile=release; config=(-c flotilla.release=true); shift ;;
    --out) out="$2"; shift 2 ;;
    *) echo "build-binaries.sh: unknown option $1" >&2; exit 2 ;;
  esac
done
out="${out:-$PWD/flotilla/target/$profile}"
[[ $# -gt 0 ]] || set -- flotilla flotillad flotilla-people flotilla-table flotilla-tui flotilla-vessel
buck2/fetch-tools.sh
mkdir -p "$out"
for name; do
  case "$name" in
    flotilla-vessel) target=//flotilla:flotilla-cli-bin-flotilla-vessel ;;
    tender) target=//rigging:tender-bin-tender ;;
    *) target="//flotilla:$name-bin-$name" ;;
  esac
  .tools/bin/buck2 build --materializations all ${config[@]+"${config[@]}"} "$target" --out "$out/$name"
done

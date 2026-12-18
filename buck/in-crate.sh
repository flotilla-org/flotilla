#!/usr/bin/env bash
# Run a first-party build script as Cargo does, in its crate's directory.
#
# buildscript_run lays the script's declared inputs out as in the tree and
# points CARGO_MANIFEST_DIR at that tree's root; this moves both it and the
# working directory down to the crate (the first argument, tree-relative), so
# `../../stdlib` from a crate resolves as it does under Cargo, within the
# declared inputs only.
set -euo pipefail
crate="$1"
shift
exe="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
shift
# Buck passes tools and declared inputs (RUSTC, CC, $(location ...) values) as
# paths relative to this directory; keep them valid below the crate.
while IFS= read -r -d '' entry; do
  name="${entry%%=*}"
  value="${entry#*=}"
  case "$value" in
    ../*|buck-out/*)
      if [[ -e "$value" ]]; then
        export "$name=$(cd "$(dirname "$value")" && pwd)/$(basename "$value")"
      fi
      ;;
  esac
done < <(env -0)
export CARGO_MANIFEST_DIR="$CARGO_MANIFEST_DIR/$crate"
cd "$CARGO_MANIFEST_DIR"
exec "$exe" "$@"

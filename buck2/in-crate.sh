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
# A first-party build script runs neither Cargo nor Git under Buck: what it
# would read from them comes in as declared inputs (buck2/README.md). Each
# stands refused here, and a script that ran either fails, even one that
# would carry on without its answer.
refuse="$(mktemp -d)"
trap 'rm -rf "$refuse"' EXIT
for tool in cargo git; do
  printf '#!/bin/sh\necho "%s $*" >> "%s/ran"\nexit 1\n' "$tool" "$refuse" > "$refuse/$tool"
  chmod +x "$refuse/$tool"
done
export PATH="$refuse:$PATH"
export CARGO="$refuse/cargo"
cd "$CARGO_MANIFEST_DIR"
"$exe" "$@"
if [[ -e "$refuse/ran" ]]; then
  echo "$crate's build script ran, under Buck:" >&2
  sed 's/^/  /' "$refuse/ran" >&2
  echo "Give it the value as a declared input instead (buck2/README.md, Build scripts)." >&2
  exit 1
fi

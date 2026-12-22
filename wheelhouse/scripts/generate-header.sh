#!/bin/sh
# Regenerate crates/wheelhouse-ffi/include/wheelhouse.h from the crate's
# source with cbindgen 0.29.4 ($CBINDGEN, else cbindgen on PATH). With
# --check, fail if the committed header is stale instead; Buck's test is
# //wheelhouse:header, with the pinned cbindgen.
#
# cbindgen reads the workspace from buck2/workspace-graph.json
# ($FLOTILLA_WORKSPACE_GRAPH under Buck) rather than running `cargo metadata`.
set -e
here="$(dirname "$0")"
ffi="$here/../crates/wheelhouse-ffi"
out="$ffi/include/wheelhouse.h"
graph="${FLOTILLA_WORKSPACE_GRAPH:-$here/../../buck2/workspace-graph.json}"
metadata=$(mktemp)
tmp=$(mktemp)
trap 'rm -f "$metadata" "$tmp"' EXIT
"${PYTHON:-python3}" "$here/cbindgen-metadata.py" "$graph" "$metadata"
generate() {
  # The crate, not lib.rs alone, so cbindgen can read wheelhouse-text's types.
  "${CBINDGEN:-cbindgen}" --quiet --config "$ffi/cbindgen.toml" --crate wheelhouse-ffi \
    --metadata "$metadata" --output "$1" "$ffi"
}
if [ "$1" = "--check" ]; then
  generate "$tmp"
  if ! diff -u "$out" "$tmp"; then
    echo "wheelhouse.h is stale: run scripts/generate-header.sh" >&2
    exit 1
  fi
else
  generate "$out"
fi

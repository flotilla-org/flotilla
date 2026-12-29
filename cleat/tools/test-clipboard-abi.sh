#!/usr/bin/env bash
set -euo pipefail
# Run the real C caller against a fresh, private embedded runtime.
if ! command -v jq >/dev/null 2>&1; then
  echo "Install jq to read Cargo's target directory from cargo metadata." >&2
  exit 1
fi
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
clipboard_fixture_dir="$(mktemp -d)"
trap 'rm -rf "$clipboard_fixture_dir"' EXIT
cd "$repo_root"
target_dir="$(cargo metadata --format-version 1 --no-deps --locked | jq -er '.target_directory')"
cargo build -p cleat --locked --features ghostty-vt
clipboard_target_dir="$target_dir/debug"
case "$(uname -s)" in
  Darwin) export DYLD_LIBRARY_PATH="$clipboard_target_dir:$repo_root/.tools/ghostty-install/lib${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}" ;;
  *) export LD_LIBRARY_PATH="$clipboard_target_dir:$repo_root/.tools/ghostty-install/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;;
esac
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -I crates/cleat/include -I crates/cleat-client/include \
  crates/cleat/tests/fixtures/clipboard_abi.c -L "$clipboard_target_dir" \
  -lcleat -o "$clipboard_fixture_dir/clipboard-abi"
"$clipboard_fixture_dir/clipboard-abi" "$clipboard_fixture_dir/runtime"

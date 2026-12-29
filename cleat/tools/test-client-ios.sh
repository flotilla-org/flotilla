#!/usr/bin/env bash
# The client library in an iOS simulator attaches to a daemon on this Mac,
# shows a session's screen and types into it (cleat#435).
#
#   tools/test-client-ios.sh
#
# Needs Xcode with an iPhone simulator, and Ghostty prepared
# (tools/prepare-ghostty-vt.sh). CLEAT_IOS_DEVICE=<udid> chooses the simulator;
# otherwise a booted iPhone, or the first available one, which is shut down
# again.
set -euo pipefail
[ "$(uname -s)" = Darwin ] || { echo "test-client-ios: needs a Mac with Xcode" >&2; exit 1; }
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target=aarch64-apple-ios-sim
work=$(mktemp -d)
booted=
cleanup() {
  if [ -n "$booted" ]; then xcrun simctl shutdown "$booted" || true; fi
  rm -rf "$work"
}
trap cleanup EXIT

rustup target add "$target"
target_dir=$(cargo metadata --format-version 1 --no-deps --locked | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
cargo build -p cleat --locked --features ghostty-vt
cargo build -p cleat-client --locked --target "$target"
xcrun --sdk iphonesimulator clang -target arm64-apple-ios16.0-simulator -std=c11 -Wall -Wextra -Werror \
  -I crates/cleat-client/include crates/cleat-client/harness/attach.c "$target_dir/$target/debug/libcleat_client.a" -o "$work/attach"

device=${CLEAT_IOS_DEVICE:-$(xcrun simctl list devices available --json | python3 -c '
import json, sys
phones = [d for ds in json.load(sys.stdin)["devices"].values() for d in ds if d["name"].startswith("iPhone")]
phones.sort(key=lambda d: d["state"] != "Booted")
print(phones[0]["udid"] if phones else "")')}
[ -n "$device" ] || { echo "test-client-ios: no iPhone simulator; add one in Xcode" >&2; exit 1; }
if [[ "$(xcrun simctl list devices booted)" != *"$device"* ]]; then
  xcrun simctl boot "$device"
  booted=$device
fi
xcrun simctl bootstatus "$device" >/dev/null
export DYLD_LIBRARY_PATH="$PWD/.tools/ghostty-install/lib${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
tools/test-client.sh "$target_dir/debug/cleat" "$work/attach" xcrun simctl spawn "$device"

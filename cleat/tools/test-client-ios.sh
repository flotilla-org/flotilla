#!/usr/bin/env bash
# The client library in an iOS simulator attaches to a daemon on this Mac,
# shows a session's screen and types into it (cleat#435).
#
#   tools/test-client-ios.sh
#
# Needs Xcode with an iPhone simulator. CLEAT_IOS_DEVICE=<udid> chooses the
# simulator; otherwise a booted iPhone, or the first available one, which is
# shut down again.
set -euo pipefail
[ "$(uname -s)" = Darwin ] || { echo "test-client-ios: needs a Mac with Xcode" >&2; exit 1; }
cd "$(dirname "${BASH_SOURCE[0]}")/.."
work=$(mktemp -d)
booted=
cleanup() {
  if [ -n "$booted" ]; then xcrun simctl shutdown "$booted" || true; fi
  rm -rf "$work"
}
trap cleanup EXIT

../buck2/fetch-tools.sh
# One at a time: --show-full-simple-output names no target. The file is read here, so Buck must
# fetch it even where the shared cache's config leaves outputs on the server (buck2/cache.sh remote).
build() { (cd .. && .tools/bin/buck2 build --materializations all --show-full-simple-output "$@"); }
cleat=$(build //cleat:cleat-bin-cleat)
# As //cleat:client-ios, but with everything it needs in the one archive.
client=$(build --target-platforms toolchains//ios:ios '//cleat:cleat-client--no-local-images[staticlib]')
xcrun --sdk iphonesimulator clang -target arm64-apple-ios16.0-simulator -std=c11 -Wall -Wextra -Werror \
  -I crates/cleat-client/include crates/cleat-client/harness/attach.c "$client" -o "$work/attach"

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
tools/test-client.sh "$cleat" "$work/attach" xcrun simctl spawn "$device"

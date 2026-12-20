#!/usr/bin/env bash
# Builds, signs and optionally notarizes TCCProbe.app on a Mac. See README.md.
#
#   ./build.sh --identity "Developer ID Application: … (973L4GV58R)" [--notary-profile NAME] [--out DIR]
#
# The identity is a keychain identity name; the key never leaves the keychain.
# Ad-hoc signing is refused: its designated requirement is the cdhash, so a
# rebuild would look like a new app to TCC and the update step would be void.
set -euo pipefail

identity="" notary_profile="" out="build"
while [ $# -gt 0 ]; do
  case "$1" in
    --identity) identity="$2"; shift 2 ;;
    --notary-profile) notary_profile="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 64 ;;
  esac
done
[ "$(uname -s)" = Darwin ] || { echo "build.sh runs on macOS" >&2; exit 1; }
[ -n "$identity" ] && [ "$identity" != "-" ] || { echo "--identity <keychain identity> is required" >&2; exit 64; }

here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
app="$out/TCCProbe.app"
rm -rf "$app"

swiftc -O -target arm64-apple-macos13 -o "$out/TCCProbe" "$here/src/main.swift"
clang -O2 -Wall -Werror -mmacosx-version-min=13.0 -o "$out/probe-agent" "$here/src/probe.c"

contents="$app/Contents"
helper="$contents/Helpers/TCCProbeAgent.app"
mkdir -p "$contents/MacOS" "$contents/Library/LaunchAgents" "$helper/Contents/MacOS"
cp "$here/bundle/Info.plist" "$contents/Info.plist"
cp "$here/bundle/HelperInfo.plist" "$helper/Contents/Info.plist"
cp "$here"/bundle/work.flotilla.tccprobe.agent-*.plist "$contents/Library/LaunchAgents/"
cp "$out/TCCProbe" "$contents/MacOS/TCCProbe"
cp "$out/probe-agent" "$contents/MacOS/probe-agent"
cp "$out/probe-agent" "$contents/MacOS/probe-child"
cp "$out/probe-agent" "$helper/Contents/MacOS/probe-agent"

sign() { # identifier path
  codesign --force --options runtime --timestamp --sign "$identity" --identifier "$1" "$2"
}
# Inside out: the outer seal covers the inner signatures and the agent plists.
sign work.flotilla.tccprobe.child "$contents/MacOS/probe-child"
sign work.flotilla.tccprobe.agent "$contents/MacOS/probe-agent"
sign work.flotilla.tccprobe.helper "$helper"
sign work.flotilla.tccprobe "$app"
codesign --verify --deep --strict --verbose=2 "$app"
for path in "$contents/MacOS/probe-agent" "$contents/MacOS/probe-child" "$helper" "$app"; do
  codesign --display --requirements - "$path" 2>&1 | sed -n 's/^designated => /  DR: /p' | sed "s|^|${path#"$out"/}|"
done

if [ -n "$notary_profile" ]; then
  zip="$out/TCCProbe.zip"
  rm -f "$zip"
  ditto -c -k --keepParent "$app" "$zip"
  xcrun notarytool submit "$zip" --keychain-profile "$notary_profile" --wait
  xcrun stapler staple "$app"
  rm -f "$zip"
  ditto -c -k --keepParent "$app" "$zip"
  spctl --assess --type execute --verbose=4 "$app"
  echo "notarized: $zip"
fi
echo "built: $app"

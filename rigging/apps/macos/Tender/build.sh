#!/usr/bin/env bash
# Builds Tender.app: the `tender` daemon as an SMAppService LaunchAgent, and
# tenderctl, the small program that registers it. See README.md.
#
#   build.sh [--out DIR] [--bundle-version N] [--identity NAME | --adhoc]
#
# With no signing option the bundle is unsigned, for central signing. --adhoc
# is for CI's structural check only: an ad-hoc designated requirement is the
# cdhash, so every build would be a new app to TCC and to Login Items.
set -euo pipefail

out="" bundle_version="1" identity="" adhoc=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out="$2"; shift 2 ;;
    --bundle-version) bundle_version="$2"; shift 2 ;;
    --identity) identity="$2"; shift 2 ;;
    --adhoc) adhoc=1; shift ;;
    *) echo "unknown argument: $1" >&2; exit 64 ;;
  esac
done
[ "$(uname -s)" = Darwin ] || { echo "Tender.app builds on macOS" >&2; exit 1; }
[ -z "$identity" ] || [ -z "$adhoc" ] || { echo "--identity and --adhoc are exclusive" >&2; exit 64; }
[ "$identity" != "-" ] || { echo "use --adhoc for an ad-hoc signature" >&2; exit 64; }
[[ "$bundle_version" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || { echo "--bundle-version must be numeric, as CFBundleVersion is" >&2; exit 64; }

here="$(cd "$(dirname "$0")" && pwd)"
tender_crate="$here/../../../crates/tender"
target_dir="$(cargo metadata --format-version 1 --no-deps --manifest-path "$tender_crate/Cargo.toml" | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
[ -n "$out" ] || out="$target_dir/release"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
short_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$tender_crate/Cargo.toml" | head -1)"

cargo build --release --locked -p tender --manifest-path "$tender_crate/Cargo.toml"
swift build -c release --package-path "$here"
launcher="$(swift build -c release --package-path "$here" --show-bin-path)/tenderctl"

app="$out/Tender.app"
contents="$app/Contents"
rm -rf "$app"
mkdir -p "$contents/MacOS" "$contents/Library/LaunchAgents"
sed -e "s/@SHORT_VERSION@/$short_version/" -e "s/@BUNDLE_VERSION@/$bundle_version/" "$here/bundle/Info.plist" > "$contents/Info.plist"
plutil -lint "$contents/Info.plist" >/dev/null
# Copied before signing: SMAppService checks the plist against the app's seal.
cp "$here/bundle/work.flotilla.tender.plist" "$contents/Library/LaunchAgents/"
cp "$launcher" "$contents/MacOS/tenderctl"
cp "$target_dir/release/tender" "$contents/MacOS/tender"
# Two files, not one: names that differ only by case collide on a
# case-insensitive volume, and the second copy would replace the first.
[ "$(ls "$contents/MacOS" | wc -l | tr -d " ")" = 2 ] || { echo "Contents/MacOS should hold tenderctl and tender" >&2; exit 1; }
[ "$(plutil -extract CFBundleExecutable raw "$contents/Info.plist")" = tenderctl ] || { echo "CFBundleExecutable should be tenderctl" >&2; exit 1; }

# The agent's program must resolve inside this bundle, under its label's name.
agent_plist="$contents/Library/LaunchAgents/work.flotilla.tender.plist"
[ "$(plutil -extract Label raw "$agent_plist")" = work.flotilla.tender ] || { echo "agent plist label mismatch" >&2; exit 1; }
[ -x "$app/$(plutil -extract BundleProgram raw "$agent_plist")" ] || { echo "agent BundleProgram is not an executable in the bundle" >&2; exit 1; }

if [ -n "$identity" ] || [ -n "$adhoc" ]; then
  if [ -n "$adhoc" ]; then
    sign=(codesign --force --sign -)
  else
    sign=(codesign --force --options runtime --timestamp --sign "$identity")
  fi
  # Inside out. The identifiers never change: launchd checks an updated
  # executable against the designated requirement it registered with
  # (developer.apple.com/forums/thread/795022).
  "${sign[@]}" --identifier work.flotilla.tender.daemon "$contents/MacOS/tender"
  "${sign[@]}" --identifier work.flotilla.tender "$app"
  codesign --verify --deep --strict "$app"
fi
echo "built $app ($short_version, $bundle_version)"

#!/usr/bin/env bash
# Finishes Wheelhouse.app for a Mac without a checkout: puts Tender.app in it,
# signs it inside out and zips it. docs/mac-app.md has the whole procedure.
#
#   native/package-mac.sh --out DIR [--identity NAME | --adhoc]
#                         [--app DIR] [--tender DIR] [--tender-version N]
#
# --app and --tender take a //wheelhouse:Wheelhouse.app and a Tender.app built
# already; otherwise both are built here, for release. With no signing option
# the bundle is unsigned. --adhoc is for CI's check: every ad-hoc build is a new
# app to Login Items.
set -euo pipefail

usage() { echo "$1" >&2; exit 64; }
out="" identity="" adhoc="" app="" tender="" tender_version=1
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out="$2"; shift 2 ;;
    --identity) identity="$2"; shift 2 ;;
    --adhoc) adhoc=1; shift ;;
    --app) app="$2"; shift 2 ;;
    --tender) tender="$2"; shift 2 ;;
    --tender-version) tender_version="$2"; shift 2 ;;
    *) usage "unknown argument: $1" ;;
  esac
done
[ "$(uname -s)" = Darwin ] || { echo "Wheelhouse.app is packaged on macOS" >&2; exit 1; }
[ -n "$out" ] || usage "--out is needed"
[ -z "$identity" ] || [ -z "$adhoc" ] || usage "--identity and --adhoc are exclusive"
[ "$identity" != "-" ] || usage "use --adhoc for an ad-hoc signature"

tree="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ -z "$app" ]; then
  dirty=false
  [ -z "$(git -C "$tree" status --porcelain)" ] || dirty=true
  app="$work/built/Wheelhouse.app"
  mkdir -p "$work/built"
  (cd "$tree" && PATH="$tree/.tools/bin:$PATH" buck2 build --materializations all -c flotilla.release=true \
    -c flotilla.tree_commit="$(git rev-parse HEAD)" -c flotilla.tree_dirty="$dirty" \
    //wheelhouse:Wheelhouse.app --out "$app")
fi
if [ -z "$tender" ]; then
  signing=()
  [ -z "$identity" ] || signing=(--identity "$identity")
  [ -z "$adhoc" ] || signing=(--adhoc)
  # macOS's bash 3.2 calls an empty array unset.
  "$tree/rigging/apps/macos/Tender/build.sh" --out "$work/tender" --bundle-version "$tender_version" ${signing[@]+"${signing[@]}"}
  tender="$work/tender/Tender.app"
fi

bundle="$out/Wheelhouse.app"
contents="$bundle/Contents"
rm -rf "$bundle" "$out/Wheelhouse.zip"
ditto "$app" "$bundle"
# Buck's outputs are read-only.
chmod -R u+w "$bundle"
plutil -lint "$contents/Info.plist" >/dev/null

carried="$(plutil -extract CFBundleVersion raw "$tender/Contents/Info.plist")"
minimum="$(plutil -extract WheelhouseTenderMinimumVersion raw "$contents/Info.plist")"
[ "$(printf '%s\n%s\n' "$minimum" "$carried" | sort -V | head -1)" = "$minimum" ] ||
  { echo "Tender.app is version $carried; Wheelhouse needs $minimum" >&2; exit 1; }
[ -z "$identity" ] || codesign --verify --deep --strict "$tender"
# An archive, not a second Tender.app: launchd's records of an agent are kept
# straight by there being one copy of it on the disk
# (developer.apple.com/forums/thread/862994).
ditto -c -k --keepParent "$tender" "$contents/Resources/Tender.app.zip"

# Every program runs on a Mac with nothing else installed, as old as the
# bundle says it opens on.
oldest="$(plutil -extract LSMinimumSystemVersion raw "$contents/Info.plist")"
for program in "$contents"/MacOS/*; do
  outside="$(otool -L "$program" | tail -n +2 | awk '{print $1}' | grep -Ev '^(/usr/lib/|/System/Library/)' || true)"
  [ -z "$outside" ] || { echo "$(basename "$program") links outside the system: $outside" >&2; exit 1; }
  needs="$(vtool -show-build "$program" | awk '$1 == "minos" || $1 == "version" {print $2; exit}')"
  [ "$(printf '%s\n%s\n' "$needs" "$oldest" | sort -V | tail -1)" = "$oldest" ] ||
    { echo "$(basename "$program") needs macOS $needs; the bundle says $oldest" >&2; exit 1; }
done

if [ -n "$identity" ] || [ -n "$adhoc" ]; then
  # Hardened runtime with no entitlements: nothing here needs one.
  if [ -n "$adhoc" ]; then
    sign=(codesign --force --options runtime --sign -)
  else
    sign=(codesign --force --options runtime --timestamp --sign "$identity")
  fi
  # Inside out. The identifiers never change: macOS keeps what a person
  # allowed an app under them.
  for program in "$contents"/MacOS/*; do
    name="$(basename "$program")"
    [ "$name" = wheelhouse ] || "${sign[@]}" --identifier "work.flotilla.wheelhouse.$name" "$program"
  done
  "${sign[@]}" --identifier work.flotilla.wheelhouse "$bundle"
  codesign --verify --deep --strict "$bundle"
fi
ditto -c -k --keepParent "$bundle" "$out/Wheelhouse.zip"
du -k "$contents"/MacOS/* "$contents/Resources/Tender.app.zip" "$bundle" "$out/Wheelhouse.zip" |
  awk -F'\t' '{printf "%8.1f MB  %s\n", $1/1024, $2}'

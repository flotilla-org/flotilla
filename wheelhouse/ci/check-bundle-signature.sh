#!/bin/bash
# Sign a copy of a Wheelhouse.app ad hoc, as native/build.sh's sign_app_debug
# signs its build (the debug entitlements on the executable), and verify it.
#   ci/check-bundle-signature.sh BUNDLE
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$1" "$work/Wheelhouse.app"
codesign --force --sign - --entitlements native/src/mac/uishell_debug.entitlements "$work/Wheelhouse.app/Contents/MacOS/wheelhouse"
codesign --force --sign - "$work/Wheelhouse.app"
codesign --verify --deep --strict "$work/Wheelhouse.app"
echo "Wheelhouse.app signs and verifies"

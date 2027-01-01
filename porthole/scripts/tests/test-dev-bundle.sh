#!/usr/bin/env bash
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

if ./scripts/dev-bundle.sh --adhoc > /tmp/porthole-dev-bundle-test-adhoc.out 2>&1; then
    cat /tmp/porthole-dev-bundle-test-adhoc.out >&2
    echo "expected dev-bundle.sh --adhoc to fail" >&2
    exit 1
fi
grep -q "not supported" /tmp/porthole-dev-bundle-test-adhoc.out || {
    cat /tmp/porthole-dev-bundle-test-adhoc.out >&2
    echo "expected --adhoc rejection error" >&2
    exit 1
}

if ! security find-identity -v -p codesigning 2>/dev/null | grep -qF '"Developer ID Application: Change Direction Ltd (973L4GV58R)"'; then
    if ./scripts/dev-bundle.sh > /tmp/porthole-dev-bundle-test.out 2>&1; then
        cat /tmp/porthole-dev-bundle-test.out >&2
        echo "expected dev-bundle.sh to fail without its signing identity" >&2
        exit 1
    fi
    grep -q "signing identity required" /tmp/porthole-dev-bundle-test.out || {
        cat /tmp/porthole-dev-bundle-test.out >&2
        echo "expected missing signing identity error" >&2
        exit 1
    }
    echo "dev-bundle: signing identity required"
    exit 0
fi

app="$REPO_ROOT/target/debug/Porthole.app"
./scripts/dev-bundle.sh
codesign -v "$app"
authority="$(codesign -dvv "$app" 2>&1 | sed -n 's/^Authority=//p' | head -1)"
if [[ "$authority" != "Developer ID Application: Change Direction Ltd (973L4GV58R)" ]]; then
    echo "expected dev bundle to be signed by Change Direction Ltd, got: ${authority:-ad hoc}" >&2
    exit 1
fi
exec_name="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")"
test "$exec_name" = "PortholeHelper" || { echo "expected helper executable PortholeHelper, got $exec_name" >&2; exit 1; }
ui_element="$(/usr/libexec/PlistBuddy -c 'Print :LSUIElement' "$app/Contents/Info.plist")"
test "$ui_element" = "true" || { echo "expected LSUIElement=true, got $ui_element" >&2; exit 1; }
if /usr/libexec/PlistBuddy -c 'Print :LSBackgroundOnly' "$app/Contents/Info.plist" >/tmp/porthole-lsbackground.out 2>&1; then
    cat /tmp/porthole-lsbackground.out >&2
    echo "expected LSBackgroundOnly to be absent in helper mode" >&2
    exit 1
fi
test -x "$app/Contents/MacOS/PortholeHelper" || { echo "PortholeHelper missing from bundle" >&2; exit 1; }
timeout 5 "$app/Contents/MacOS/portholed" --help > /dev/null 2>&1 || true
"$app/Contents/MacOS/porthole" --help > /dev/null
test -f "$app/Contents/Resources/icon.png" || { echo "icon.png missing from bundle" >&2; exit 1; }
echo "dev-bundle: ok"

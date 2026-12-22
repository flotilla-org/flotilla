#!/bin/sh
# Build the WKWebView helper against a built Jackstay; //luchs:luchs-webview-capture
# runs this with Buck's libjackstay.dylib and Jackstay's C headers:
#
#   build-helper.sh JACKSTAY_DYLIB JACKSTAY_INCLUDE DESTINATION
#
# DESTINATION receives luchs-webview-capture and the libjackstay.dylib it loads
# through its @executable_path rpath.
set -eu
if [ "$(uname -s)" != Darwin ]; then
    echo 'The WKWebView helper requires macOS.' >&2
    exit 1
fi
if [ $# -ne 3 ]; then
    echo 'usage: build-helper.sh JACKSTAY_DYLIB JACKSTAY_INCLUDE DESTINATION' >&2
    exit 2
fi
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
dylib=$1
jackstay_include=$2
destination=$3
temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT
mkdir -p "$destination"
cp "$dylib" "$temporary/libjackstay.dylib"
if ! otool -D "$temporary/libjackstay.dylib" | grep -Fx '@rpath/libjackstay.dylib' >/dev/null; then
    echo 'Jackstay dylib must have install name @rpath/libjackstay.dylib' >&2
    exit 1
fi
cc -Wall -Wextra -Werror -c "$repo/native/transport/SocketRights.c" -o "$temporary/SocketRights.o"
# The swiftc of the selected Xcode, through xcrun (xcrun(1)).
/usr/bin/xcrun swiftc -import-objc-header "$repo/native/transport/SocketRights.h" "$temporary/SocketRights.o" -O -parse-as-library -framework AppKit -framework WebKit \
    -I "$jackstay_include" -L "$temporary" -ljackstay \
    -Xlinker -rpath -Xlinker @executable_path \
    "$repo/native/macos/CaptureInputWindow.swift" \
    "$repo/native/macos/SnapshotRecovery.swift" \
    "$repo/native/macos/SnapshotChanges.swift" \
    "$repo/native/macos/PageAffordances.swift" \
    "$repo/native/macos/WriterImport.swift" \
    "$repo/native/macos/LuchsWebviewCapture.swift" \
    -o "$temporary/luchs-webview-capture"
if ! otool -L "$temporary/luchs-webview-capture" | grep -F '@rpath/libjackstay.dylib (' >/dev/null; then
    echo 'Helper must link @rpath/libjackstay.dylib' >&2
    exit 1
fi
if ! otool -l "$temporary/luchs-webview-capture" | grep -F 'path @executable_path (offset ' >/dev/null; then
    echo 'Helper must have an @executable_path rpath' >&2
    exit 1
fi
cp "$temporary/libjackstay.dylib" "$temporary/luchs-webview-capture" "$destination/"

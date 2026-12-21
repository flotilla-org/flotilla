#!/bin/sh
# The native helper tests; //luchs:helper-tests runs this with Buck's
# libjackstay.dylib and Jackstay's C headers in LUCHS_JACKSTAY_DYLIB and
# LUCHS_JACKSTAY_INCLUDE.
set -eu
if [ "$(uname -s)" != Darwin ]; then
    echo 'The native helper tests require macOS.' >&2
    exit 1
fi
: "${LUCHS_JACKSTAY_DYLIB:?the built libjackstay.dylib (//luchs:libjackstay)}"
: "${LUCHS_JACKSTAY_INCLUDE:?Jackstay C headers directory (//jackstay:c-headers)}"
swiftc() {
    # The swiftc of the selected Xcode, through xcrun (xcrun(1)).
    /usr/bin/xcrun swiftc "$@"
}
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT
cc -Wall -Wextra -Werror -I "$repo/native/transport" \
    "$repo/native/transport/SocketRights.c" \
    "$repo/native/tests/SocketRightsTests.c" \
    -o "$temporary/socket-rights-tests"
"$temporary/socket-rights-tests"
swiftc -O -parse-as-library \
    "$repo/native/macos/SnapshotRecovery.swift" \
    "$repo/native/tests/SnapshotRecoveryTests.swift" \
    -o "$temporary/snapshot-recovery-tests"
"$temporary/snapshot-recovery-tests"
swiftc -O -parse-as-library \
    "$repo/native/macos/SnapshotChanges.swift" \
    "$repo/native/tests/SnapshotChangesTests.swift" \
    -o "$temporary/snapshot-changes-tests"
"$temporary/snapshot-changes-tests"
swiftc -O -parse-as-library \
    "$repo/native/macos/PageAffordances.swift" \
    "$repo/native/tests/PageAffordancesTests.swift" \
    -o "$temporary/page-affordances-tests"
"$temporary/page-affordances-tests"
# Headless writer-import tests link the same Jackstay dylib as the helper. Its
# install name is @rpath/libjackstay.dylib, so the test binary finds the copy
# beside it through the @executable_path rpath.
cp "$LUCHS_JACKSTAY_DYLIB" "$temporary/libjackstay.dylib"
swiftc -O -parse-as-library -I "$LUCHS_JACKSTAY_INCLUDE" -L "$temporary" -ljackstay \
    -Xlinker -rpath -Xlinker @executable_path \
    "$repo/native/macos/WriterImport.swift" \
    "$repo/native/tests/WriterImportTests.swift" \
    -o "$temporary/writer-import-tests"
"$temporary/writer-import-tests"

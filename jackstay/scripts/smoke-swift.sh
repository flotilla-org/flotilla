#!/usr/bin/env bash
# `buck2 test //jackstay:smoke-swift` runs this with libjackstay.dylib and the
# swift_writer_export example, both built.
set -euo pipefail
[ $# = 2 ] || { echo "usage: $0 LIBJACKSTAY_DYLIB SWIFT_WRITER_EXPORT" >&2; exit 2; }
dylib="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
exporter="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
jackstay_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$jackstay_root"
if [[ "$(uname -s)" != Darwin ]]; then
  echo "The Swift smoke requires macOS and the Xcode command line tools" >&2
  exit 1
fi
swift_smoke_dir="$(mktemp -d)"
trap 'rm -rf "$swift_smoke_dir"' EXIT
cp "$dylib" "$swift_smoke_dir/libjackstay.dylib"
if ! otool -D "$swift_smoke_dir/libjackstay.dylib" | grep -Fx '@rpath/libjackstay.dylib' >/dev/null; then
  echo "Jackstay dylib must have install name @rpath/libjackstay.dylib" >&2
  exit 1
fi
swiftc scripts/swift/writer.swift \
  -I crates/jackstay/include -L "$swift_smoke_dir" -ljackstay \
  -Xlinker -rpath -Xlinker @executable_path \
  -module-cache-path "$swift_smoke_dir/module-cache" \
  -o "$swift_smoke_dir/writer"
if ! otool -L "$swift_smoke_dir/writer" | grep -F '@rpath/libjackstay.dylib (' >/dev/null; then
  echo "Swift smoke must link @rpath/libjackstay.dylib" >&2
  exit 1
fi
if ! otool -l "$swift_smoke_dir/writer" | grep -F 'path @executable_path (offset ' >/dev/null; then
  echo "Swift smoke must have an @executable_path rpath" >&2
  exit 1
fi
env -u DYLD_LIBRARY_PATH -u DYLD_FALLBACK_LIBRARY_PATH \
  "$exporter" "$swift_smoke_dir/writer"
echo "Swift dylib: loaded from beside the executable through @executable_path"

# A missing packaged library must fail at dynamic loading, before Swift main.
mv "$swift_smoke_dir/libjackstay.dylib" "$swift_smoke_dir/libjackstay.dylib.hidden"
if { env -u DYLD_LIBRARY_PATH -u DYLD_FALLBACK_LIBRARY_PATH \
  "$swift_smoke_dir/writer" </dev/null; } > "$swift_smoke_dir/missing-dylib.log" 2>&1; then
  echo "Swift smoke ran without its packaged Jackstay dylib" >&2
  exit 1
fi
if ! grep -Fq 'Library not loaded: @rpath/libjackstay.dylib' "$swift_smoke_dir/missing-dylib.log"; then
  cat "$swift_smoke_dir/missing-dylib.log" >&2
  echo "Swift missing-dylib check failed for an unexpected reason" >&2
  exit 1
fi
mv "$swift_smoke_dir/libjackstay.dylib.hidden" "$swift_smoke_dir/libjackstay.dylib"
echo "Swift dylib mutation: missing library rejected with a dyld diagnostic"

# Mutation check: a broken transitive include must fail even with a warm cache
# from the successful import above. Mutate only a disposable header copy.
# Dereferenced and writable: Buck's test inputs are read-only symlinks.
cp -RL crates/jackstay/include "$swift_smoke_dir/broken-include"
chmod -R u+w "$swift_smoke_dir/broken-include"
sed 's/"jackstay_input.h"/"jackstay_missing_header.h"/' \
  crates/jackstay/include/jackstay_handshake.h \
  > "$swift_smoke_dir/broken-include/jackstay_handshake.h"
if swiftc -typecheck scripts/swift/writer.swift \
  -I "$swift_smoke_dir/broken-include" \
  -module-cache-path "$swift_smoke_dir/module-cache" \
  > "$swift_smoke_dir/mutation.log" 2>&1; then
  echo "Swift imported a module with a broken public header include" >&2
  exit 1
fi
if ! grep -q "'jackstay_missing_header.h' file not found" "$swift_smoke_dir/mutation.log"; then
  cat "$swift_smoke_dir/mutation.log" >&2
  echo "Swift mutation failed for an unexpected reason" >&2
  exit 1
fi
echo "Swift header mutation: broken include rejected"

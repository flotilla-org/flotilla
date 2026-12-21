#!/bin/bash
# Extend a completed verify-tide.sh scratch build. No daily-driver windows.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
d=$(cd "${1:?provide the disposable verify-tide.sh evidence directory}" && pwd -P)
score=${2:?provide the absolute path to the release Orbit score example}
[[ $d == /private/tmp/wh-tide.?????? && -x "$score" && "$score" == /* ]]
test -s "$d/shared-session/viewer-first/results.json"
test -s "$d/shared-session/host-first/receipts.json"
test -s "$d/shared-swap/frames.json"
unset CLEAT_SESSION CLEAT_DAEMON CLEAT_OUTPUT_DAEMON CLEAT_RUNTIME_DIR CARGO_TARGET_DIR WHEELHOUSE_ANDAMENTO_TARGET_DIR
unset TIDE_FIT_PREVIEW TIDE_AUX_SOCKET TIDE_RGBA_SOCKET TIDE_DEMAND_SOCKET PYTHONOPTIMIZE
export FLOTILLA="$d/host" TIDE_WHEELHOUSE="$d/host/wheelhouse"
native="$d/orbit/orbit/tools/prism/tide/design/native"
out=$(mktemp -d "$d/camera.XXXXXX")
echo "Camera evidence in $out"
# Preserve the earlier receiver and both checks. Only this disposable
# binary records a checksum when the native texture is accepted.
(
  cd "$TIDE_WHEELHOUSE"
  git -C "$FLOTILLA" apply "$here/camera-receipts.patch"
  trap 'git -C "$FLOTILLA" apply -R "$here/camera-receipts.patch"' EXIT
  mv build "$out/original"
  trap 'if test -d build; then mv build "$out/probed"; fi; mv "$out/original" build; git -C "$FLOTILLA" apply -R "$here/camera-receipts.patch"' EXIT
  WHEELHOUSE_FLEET_BUILD=1 WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_CFLAGS="-DWH_NATIVE_PREVIEW=1 -lz" \
    bash native/build.sh wheelhouse release
)
mkdir "$out/viewer"
ln -s "$out/probed" "$out/viewer/build"
ln -s "$TIDE_WHEELHOUSE/tools" "$out/viewer/tools"
export TIDE_WHEELHOUSE="$out/viewer"
lib="$FLOTILLA/target/release"
clang -std=c11 -Wall -Wextra -Werror "$here/camera-source.c" -lz \
  -I"$FLOTILLA/jackstay/crates/jackstay/include" -L"$lib" -ljackstay \
  -Wl,-rpath,"$lib" -o "$out/camera-source"
# Compile the same Tide renderer with an additional fixed-camera command.
(
  cd -P "$native/../.."
  extra=$(mktemp -d ../camera.XXXXXX)
  cp Cargo.toml Cargo.lock "$extra/"
  cp -R src "$extra/"
  cd -P "$extra"
  git apply "$here/continuous-tide.patch"
  CARGO_TARGET_DIR="$d/orbit/.local-evidence/tide-target" cargo build --config "$d/shared.toml" --offline --locked --release \
      --features resident,prism-world/surface-map,prism-world/compute-vertices --bin camera
  cp "$d/orbit/.local-evidence/tide-target/release/camera" "$out/held"
)
shasum -a 256 "$out/held" "$out/probed/wheelhouse" "$score" "$d/orbit/.local-evidence/tide-target/release/voyage" "$out/camera-source" >"$out/sources"
python3 -Bu "$here/verify-camera.py" "$native" "$out/camera-source" "$score" "$out/trial" "$out/held"

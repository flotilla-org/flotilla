#!/bin/bash
# Run a trusted local pair of fixture revisions. No changes to either checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
repo=$(cd "$here/../../.." && pwd -P)
orbit=$(cd "${1:?pass the Orbit checkout containing the Tide experiment}" && pwd -P)
base=2a103f7665226d0768b2a52355c393b959718f2f
publisher=8e233ba49dcd6fb2f2d7916cc3cd0ba8d5360ea5
consumer=c322284305f6f08fb3a9dcdf336166675c1be013
git -C "$repo" cat-file -e "$publisher^{commit}"
git -C "$orbit" cat-file -e "$consumer^{commit}"
unset CLEAT_SESSION CLEAT_DAEMON CLEAT_OUTPUT_DAEMON CLEAT_RUNTIME_DIR CARGO_TARGET_DIR WHEELHOUSE_ANDAMENTO_TARGET_DIR
unset TIDE_FIT_PREVIEW TIDE_AUX_SOCKET TIDE_RGBA_SOCKET TIDE_DEMAND_SOCKET PYTHONOPTIMIZE
d=$(mktemp -d /tmp/wh-tide.XXXXXX)
echo "Evidence in $d"
git -C "$repo" worktree add --detach "$d/host" HEAD
# Only the experiment delta. Merging its parent would restore old UI code.
git -C "$repo" diff --binary "$base" "$publisher" | git -C "$d/host" apply -
git -C "$d/host" apply "$here/tide-return.patch"
mkdir "$d/orbit"
git -C "$orbit" archive "$consumer" orbit/tools/prism/{tide,core,world,flotilla.py} | tar -x -C "$d/orbit"
export FLOTILLA="$d/host" TIDE_WHEELHOUSE="$d/host/wheelhouse"
native="$d/orbit/orbit/tools/prism/tide/design/native"
(
  cd "$TIDE_WHEELHOUSE"
  WHEELHOUSE_FLEET_BUILD=1 WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_CFLAGS=-DWH_NATIVE_PREVIEW=1 \
    bash native/build.sh wheelhouse release
  codesign --verify build/wheelhouse
  build/wheelhouse --preview_identity_diagnostics
  cargo test --locked -p wheelhouse-ingress --lib --release --target "$(rustc -vV | sed -n 's/^host: //p')"
)
(
  # Cargo's file URL patches use physical paths, including /private on macOS.
  cd -P "$native/../.."
  ./run build --offline --locked --release --bin voyage
  # The transport fixture checks both the Jackstay source and Cargo workspace.
  # Keep its original workspace pin even when new host packages join the tree.
  git -C "$repo" worktree add --detach "$d/transport-pin" "$base"
  FLOTILLA="$d/transport-pin" ./transport/run --build-only
  git -C "$repo" worktree remove "$d/transport-pin"
)
lib="$FLOTILLA/target/release"
clang -Wall -Wextra -Werror "$native/../reverse/sender.c" -lz \
  -I"$FLOTILLA/jackstay/crates/jackstay/include" -L"$lib" -ljackstay \
  -Wl,-rpath,"$lib" -framework ApplicationServices -o "$d/sender"
session_trial() {
  python3 -Bu "$here/verify-session.py" "$native" "$1" "$d/sender"
  swift "$here/verify-displays.swift" "$1/host-first" "$1/viewer-first"
}
session_trial "$d/session" > "$d/session.log" 2>&1
for trial in trial multiple camera; do
  python3 -Bu "$native/$trial.py" 2>&1 | tee "$d/$trial.log"
done
python3 -Bu "$here/verify-tide-handoff.py" "$native" "$d/swap" 2>&1 | tee "$d/swap.log"
# Build the same fixture against the stacked engine. Only the client changes.
(
  cd -P "$native/../.."
  export CARGO_TARGET_DIR="$d/orbit/.local-evidence/tide-target"
  git apply "$here/shared-tide.patch"
  echo "[patch.\"file://$(cd ../world && pwd -P)\"]" > "$d/shared.toml"
  echo "prism-world = { path = \"$d/host/prism/crates/world\" }" >> "$d/shared.toml"
  cargo build --config "$d/shared.toml" --offline --locked --release \
    --features resident,prism-world/surface-map,prism-world/compute-vertices --bin voyage
)
mkdir "$d/reference"
for case in tide-native tide-subscriptions tide-camera; do
  mv "$d/orbit/.local-evidence/$case" "$d/reference/"
done
for trial in trial multiple camera; do
  python3 -Bu "$native/$trial.py" > "$d/shared-$trial.log" 2>&1
  tail -1 "$d/shared-$trial.log"
done
python3 -Bu "$here/verify-tide-handoff.py" "$native" "$d/shared-swap" >"$d/shared-swap.log" 2>&1
session_trial "$d/shared-session" > "$d/shared-session.log" 2>&1
cmp "$d/session/host-first/results.json" "$d/shared-session/host-first/results.json"
cmp "$d/session/host-first/receipts.json" "$d/shared-session/host-first/receipts.json"
cmp "$d/swap/frames.json" "$d/shared-swap/frames.json"
python3 - "$d" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1])
def captures(base):
    return {p.relative_to(base):p.read_bytes() for p in base.glob('tide-*/*.jpg')}
before = captures(root/'reference')
after = captures(root/'orbit/.local-evidence')
if not before or before != after:
    raise SystemExit(f"Changed captures: {[str(k) for k in before.keys() | after.keys() if before.get(k) != after.get(k)]}")
print(len(before), 'Tide images matched plus six display replacements')
PY
echo "Disposable host retained for inspection. Remove with git worktree remove --force $d/host"

#!/bin/bash
set -eu
cd "$(dirname "$0")"
root=$(cd ../../../.. && pwd)
export CARGO_TARGET_DIR="$root/target" CARGO_INCREMENTAL=0
orbit="${ORBIT_ROOT:-$(dirname "$root")/orbit-integrate-player}/orbit"
test -f "$orbit/tools/prism/games/nightbloom/src/motion.rs" || { echo 'Set ORBIT_ROOT to the absolute Orbit repository path' >&2; exit 1; }
work="$CARGO_TARGET_DIR/moth-orbit-host"
mkdir -p "$work/src"
python3 - "$orbit" "$work" <<'PYTHON'
import json, pathlib, sys
root, build = map(pathlib.Path, sys.argv[1:])
for src, dest, relative in [
    ("main.rs", "src/main.rs", "tools/prism/games/nightbloom/src/motion.rs"),
    ("manifest.in", "Cargo.toml", "tools/events"),
]:
    text = pathlib.Path(src).read_text().replace(f'"orbit/{relative}"', json.dumps(str(root / relative)))
    (build / dest).write_text(text)
PYTHON
cp Cargo.lock "$work/Cargo.lock"
cd "$work"
cargo build --manifest-path "$work/Cargo.toml" --offline --locked --release
exec "$CARGO_TARGET_DIR/release/moth-orbit" "$@"

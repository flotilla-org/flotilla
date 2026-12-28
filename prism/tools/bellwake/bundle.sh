#!/bin/bash
# A local development bundle for Finder. Keep SDL and its dependencies in Homebrew.
set -eu
cd "$(dirname "$0")"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$PWD/../../../target-prism-ride"}
cargo build --locked --release
app="$CARGO_TARGET_DIR/Bellwake.app/Contents"
mkdir -p "$app/MacOS"
cp "$CARGO_TARGET_DIR/release/bellwake" "$app/MacOS/Bellwake"
cat > "$app/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Bellwake</string>
<key>CFBundleName</key><string>Bellwake</string>
<key>CFBundleIdentifier</key><string>local.prism.bellwake</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
echo "$CARGO_TARGET_DIR/Bellwake.app"

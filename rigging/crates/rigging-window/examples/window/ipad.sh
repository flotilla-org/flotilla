#!/bin/sh
# The example as an app for the iPad and iPhone simulators. Prints where it is.
#   xcrun simctl install booted <the app>
#   xcrun simctl launch --console-pty booted work.flotilla.rigging-window.example
set -eu
root=$(cd "$(dirname "$0")/../../../../.." && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
export IPHONEOS_DEPLOYMENT_TARGET=17.0
cd "$root"
cargo build --locked -j "${JOBS:-4}" --target-dir "$target" --target aarch64-apple-ios-sim -p rigging-window --example window >&2
app=$target/aarch64-apple-ios-sim/debug/examples/RiggingWindow.app
rm -rf "$app"
mkdir "$app"
cp "$target/aarch64-apple-ios-sim/debug/examples/window" "$app/window"
cat > "$app/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>work.flotilla.rigging-window.example</string>
<key>CFBundleName</key><string>Rigging window</string>
<key>CFBundleExecutable</key><string>window</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.1</string>
<key>MinimumOSVersion</key><string>17.0</string>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>
<key>LSRequiresIPhoneOS</key><true/>
<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
<key>UILaunchScreen</key><dict/>
<key>UISupportedInterfaceOrientations</key><array>
<string>UIInterfaceOrientationPortrait</string>
<string>UIInterfaceOrientationPortraitUpsideDown</string>
<string>UIInterfaceOrientationLandscapeLeft</string>
<string>UIInterfaceOrientationLandscapeRight</string>
</array>
<key>UIApplicationSceneManifest</key><dict>
<key>UIApplicationSupportsMultipleScenes</key><true/>
</dict>
</dict></plist>
P
codesign --force -s - "$app" >&2
echo "$app"

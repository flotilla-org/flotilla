#!/bin/bash
# Wheelhouse as an app for the iOS Simulator: a proof, not a product build.
# Terminals show nothing (Cleat is built without Ghostty) and Jackstay's views
# are left out. Leaves build/ios/Wheelhouse.app.
set -eu
W="$(cd "$(dirname "$0")/.." && pwd)"; R="$(cd "$W/.." && pwd)"
export IPHONEOS_DEPLOYMENT_TARGET=17.0
T="${CARGO_TARGET_DIR:-$R/target}"
(cd "$R" && cargo build --locked --target aarch64-apple-ios-sim --target-dir "$T" -p wheelhouse-ffi -p wheelhouse-ingress -p cleat --no-default-features --features wheelhouse-ffi/json)
(cd "$W" && python3 tools/embed-sidebar-fixture.py)
mkdir -p "$W/build/ios" "$W/local"
SDK=$(xcrun --sdk iphonesimulator --show-sdk-path); cd "$W/build/ios"
B=$(cd $W && python3 tools/binnacle-include.py)
F="-target arm64-apple-ios17.0-simulator -isysroot $SDK -I$W/native/src -I$W/local -I$W/crates/wheelhouse-ffi/include -I$W/crates/wheelhouse-ingress/include -I$B -I$R/cleat/crates/cleat/include -D_GNU_SOURCE -g -O1 -DBUILD_DEBUG=1 -DBUILD_GIT_HASH=\"proof\" -DBUILD_GIT_HASH_FULL=\"proof\" -x objective-c -Wno-everything -Werror=implicit-function-declaration -D_USE_MATH_DEFINES -Dstrdup=_strdup -Dgnu_printf=printf -ferror-limit=0"
[ -f shell_embed.o ] || xcrun clang $F -c $W/native/src/shell/shell_embed.c -o shell_embed.o
xcrun clang $F -c $W/native/src/uishell/uishell_main.c -o main.o
L=$T/aarch64-apple-ios-sim/debug
A=$PWD/Wheelhouse.app; rm -rf $A; mkdir -p $A/Frameworks
for l in wheelhouse_ffi wheelhouse_ingress cleat; do cp $L/lib$l.dylib $A/Frameworks/; install_name_tool -id @rpath/lib$l.dylib $A/Frameworks/lib$l.dylib 2>/dev/null; done
xcrun clang -target arm64-apple-ios17.0-simulator -isysroot $SDK main.o shell_embed.o $A/Frameworks/libwheelhouse_ffi.dylib $A/Frameworks/libwheelhouse_ingress.dylib $A/Frameworks/libcleat.dylib -Wl,-rpath,@executable_path/Frameworks -framework UIKit -framework Foundation -framework CoreFoundation -framework CoreGraphics -framework CoreText -framework Metal -framework QuartzCore -framework IOSurface -framework Security -lobjc -o $A/Wheelhouse
cat > $A/Info.plist <<'P'
<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>work.flotilla.wheelhouse.proof</string><key>CFBundleName</key><string>Wheelhouse</string><key>CFBundleDisplayName</key><string>Wheelhouse</string><key>CFBundleExecutable</key><string>Wheelhouse</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string><key>CFBundleShortVersionString</key><string>0.1</string><key>MinimumOSVersion</key><string>17.0</string><key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array><key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array><key>UILaunchScreen</key><dict/><key>LSRequiresIPhoneOS</key><true/>
<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
<key>UISupportedInterfaceOrientations~ipad</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationPortraitUpsideDown</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><false/><key>UISceneConfigurations</key><dict><key>UIWindowSceneSessionRoleApplication</key><array><dict><key>UISceneConfigurationName</key><string>Default</string><key>UISceneDelegateClassName</key><string>IOS_WM_SceneDelegate</string></dict></array></dict></dict>
</dict></plist>
P
codesign --force -s - $A/Frameworks/*.dylib $A

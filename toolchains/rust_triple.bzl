"""The rustc target triple for the target platform, for system_rust_toolchain.

The prelude's default (toolchains/rust.bzl's _DEFAULT_TRIPLE) selects on the
OS only and has no case for wasm32-unknown-unknown, whose platform is
toolchains//wasm32:wasm32, or for the iOS simulator (toolchains//ios:ios).
This is the same select with those cases. rust-toolchain.toml installs the
wasm32 standard library; toolchains/ios/BUCK fetches the iOS one.
"""

RUSTC_TARGET_TRIPLE = select({
    "prelude//cpu:wasm32": "wasm32-unknown-unknown",
    "prelude//os:iphoneos": "aarch64-apple-ios-sim",
    "prelude//os:linux": select({
        "prelude//cpu:arm64": "aarch64-unknown-linux-gnu",
        "prelude//cpu:x86_64": "x86_64-unknown-linux-gnu",
    }),
    "prelude//os:macos": select({
        "prelude//cpu:arm64": "aarch64-apple-darwin",
        "prelude//cpu:x86_64": "x86_64-apple-darwin",
    }),
    "prelude//os:windows": select({
        "prelude//cpu:arm64": "aarch64-pc-windows-msvc",
        "prelude//cpu:x86_64": "x86_64-pc-windows-msvc",
    }),
})

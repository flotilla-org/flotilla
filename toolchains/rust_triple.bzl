"""The rustc target triple for the target platform, for system_rust_toolchain.

The prelude's default (toolchains/rust.bzl's _DEFAULT_TRIPLE) selects on the
OS only and has no case for wasm32-unknown-unknown, whose platform is
toolchains//wasm32:wasm32, for wasm32-wasip3 (toolchains//wasip3:wasip3), for
the iOS simulator (toolchains//ios:ios) or for musl (toolchains//musl). This is
the same select with those cases. rust-toolchain.toml installs
wasm32-unknown-unknown's standard library; toolchains/ios/BUCK,
toolchains/musl/BUCK and toolchains/wasip3/BUCK fetch theirs.
"""

RUSTC_TARGET_TRIPLE = select({
    "prelude//cpu:wasm32": select({
        "DEFAULT": "wasm32-unknown-unknown",
        "prelude//os:wasi": "wasm32-wasip3",
    }),
    "prelude//os:iphoneos": "aarch64-apple-ios-sim",
    "prelude//os:linux": select({
        "prelude//cpu:arm64": select({
            "DEFAULT": "aarch64-unknown-linux-gnu",
            "prelude//abi:musl": "aarch64-unknown-linux-musl",
        }),
        "prelude//cpu:x86_64": select({
            "DEFAULT": "x86_64-unknown-linux-gnu",
            "prelude//abi:musl": "x86_64-unknown-linux-musl",
        }),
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

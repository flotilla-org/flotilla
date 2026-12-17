"""A Rust toolchain at an absolute path on the Darwin worker image.

Remote actions get no PATH, so every tool is named by its absolute path. In
the plan these become /nix/store paths from one pinned nixpkgs; this trial
uses the rustup 1.99.0 install baked into the VM.
"""

load("@prelude//rust:rust_toolchain.bzl", "PanicRuntime", "RustToolchainInfo")

def _impl(ctx: AnalysisContext) -> list[Provider]:
    return [
        DefaultInfo(),
        RustToolchainInfo(
            compiler = RunInfo(args = [ctx.attrs.rustc]),
            rustdoc = RunInfo(args = [ctx.attrs.rustdoc]),
            clippy_driver = RunInfo(args = [ctx.attrs.clippy_driver]),
            default_edition = ctx.attrs.default_edition,
            panic_runtime = PanicRuntime("unwind"),
            rustc_target_triple = ctx.attrs.target_triple,
            rustc_flags = ctx.attrs.rustc_flags,
            nightly_features = False,
        ),
    ]

darwin_rust_toolchain = rule(
    impl = _impl,
    attrs = {
        "clippy_driver": attrs.string(),
        "default_edition": attrs.string(default = "2021"),
        "rustc": attrs.string(),
        "rustc_flags": attrs.list(attrs.arg(), default = []),
        "rustdoc": attrs.string(),
        "target_triple": attrs.string(default = "aarch64-apple-darwin"),
    },
    is_toolchain_rule = True,
)

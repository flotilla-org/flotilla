"""Check the committed Prism shaders without changing Wheelhouse's compiler."""

load("//buck2/script_test:defs.bzl", "script_test")

# Prism's WGSL is generated with Slang 2026.24. toolchains//:slang supplies
# Wheelhouse's 2026.21. Keep the pins separate until both consumers agree.
_ARCHIVES = {
    "linux-x86_64": "3fca796a0b71bee278f1cde48fd8fb4e3d18033dd62cd3e556a2661377dc5b47",
    "macos-aarch64": "6cff7c443e2e670bf166d300501c9061ce7627685046be6951aecd22098c284b",
}

def targets():
    for host, digest in _ARCHIVES.items():
        native.http_archive(
            name = "slang-" + host,
            urls = ["https://github.com/shader-slang/slang/releases/download/v2026.24/slang-2026.24-{}.tar.gz".format(host)],
            sha256 = digest,
            type = "tar.gz",
        )
    script_test(
        name = "shaders-match",
        cmd = ["bash", "tools/check-shaders.sh"],
        srcs = native.glob([
            "tools/check-shaders.sh",
            "crates/world/compile.sh",
            "crates/world/src/**/*.slang",
            "crates/world/src/*.wgsl",
            "crates/world/materials.py",
            "crates/world/src/material.rs",
            "crates/world/tests/rail/*.slang",
            "crates/world/tests/rail/*.wgsl",
        ]),
        env = {"SLANGC": select({
            "prelude//os:macos": "$(location :slang-macos-aarch64)/bin/slangc",
            "DEFAULT": "$(location :slang-linux-x86_64)/bin/slangc",
        })},
        compatible_with = ["prelude//os:linux", "prelude//os:macos"],
    )
    # The process-wide allocation counter needs its own executable.
    script_test(
        name = "panel-pick-allocations",
        cmd = ["$(exe :prism-panels-example-pick_cost)"],
    )

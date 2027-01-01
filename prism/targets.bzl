"""Check the committed Prism shaders without changing Wheelhouse's compiler."""

load("//buck2/script_test:defs.bzl", "script_test", "test_slots")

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
            "tools/grid.py",
            "tools/*/compile.sh",
            "tools/*/src/**/*.slang",
            "tools/*/src/**/*.wgsl",
            "tools/*/src/*_grid.json",
            "tools/*/src/*_grid.rs",
            "crates/core/src/material.rs",
            "crates/fathom/compile.sh",
            "crates/fathom/src/**/*.slang",
            "crates/fathom/src/**/*.wgsl",
            "crates/fathom/src/ocean_grid.json",
            "crates/fathom/src/ocean_grid.rs",
            "crates/loom/compile.sh",
            "crates/loom/src/**/*.slang",
            "crates/loom/src/**/*.wgsl",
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
    # DX12 on WARP, for a Windows runner without a graphics card (#5404):
    # naga's HLSL and wgpu's DX12 code, which Linux and macOS never run. CI
    # runs dx12-visual (buck2/platform_tests.py's windows-prism table). WARP
    # draws on every core, so its tests share one slot and run in turn.
    test_slots(name = "warp-slot")

    # Prism's DX12 shaders, compiled once when Prism is built (#5418,
    # src/render/dxil.rs): a host ships this directory as `prism-dxil` beside
    # its executable, and renderers load it instead of compiling with DXC on
    # every run. The example builds the renderers on any DX12 adapter (WARP
    # on a runner; the HLSL is the same on every adapter) and compiles wgpu's
    # HLSL with the Windows SDK's DXC.
    native.genrule(
        name = "dxil",
        out = "prism-dxil",
        cmd_exe = "$(exe :prism-world--performance-example-dxil)",
        compatible_with = ["prelude//os:windows"],
        visibility = ["PUBLIC"],
    )
    # The visual check loads that set strictly: a pass whose DXIL is missing
    # or refused fails it, so the set the build ships draws the references.
    script_test(
        name = "dx12-visual",
        cmd = [
            "{python}", "tools/check-dx12.py", "visual", "$(exe :prism-world--performance-example-visual)",
            "--reference", "crates/world/examples/visual/reference",
        ],
        env = {"PRISM_DXIL": "$(location :dxil)", "PRISM_DXIL_STRICT": "1"},
        srcs = native.glob(["tools/check-dx12.py", "crates/world/examples/visual/reference/**"]),
        slots = ":warp-slot",
        compatible_with = ["prelude//os:windows"],
    )
    # The GPU tests on WARP, to run by hand (`buck2 test //prism:dx12-gpu` on
    # a Windows machine without a graphics card); not in CI, as they take
    # about nine minutes there. Two are left out, as they expect a graphics
    # card's speed: render::race_test ran over 30 minutes on WARP without
    # finishing, and meter::gpu_meter needs a frame every 16 ms of 10 passes
    # at 2048 x 2048 and got 5 samples of the 30 it asks for.
    script_test(
        name = "dx12-gpu",
        cmd = ["{python}", "tools/check-dx12.py", "gpu", "$(exe :prism-world--gpu-unittest)"],
        srcs = ["tools/check-dx12.py"],
        slots = ":warp-slot",
        compatible_with = ["prelude//os:windows"],
    )
    # The visual check over Vulkan on lavapipe, against references lavapipe
    # drew (#5436). Labelled own-job: buck2.yml's prism-linux job runs it
    # (buck2/platform_tests.py's linux-prism table), and the Linux tests that
    # every merge batch waits for leave it out (buck2/affected_tests.py).
    script_test(
        name = "vulkan-visual",
        cmd = [
            "{python}", "tools/check-lavapipe.py", "$(exe :prism-world--performance-example-visual)",
            "--reference", "crates/world/examples/visual/reference",
        ],
        srcs = native.glob(["tools/check-lavapipe.py", "crates/world/examples/visual/reference/**"]),
        labels = ["own-job"],
        compatible_with = ["prelude//os:linux"],
    )

"""Wheelhouse's script checks, the header, wasm and shader checks under Buck2 (#5004).

targets.bzl's `targets()` calls `checks()`. These replace wheelhouse-build.yml's
daily-driver job, wheelhouse-core.yml's wasm, header and independent jobs and
wheelhouse-shaders.yml:

    //wheelhouse:core-wasm32     wheelhouse-core built for wasm32-unknown-unknown
    //wheelhouse:header          the committed C header is cbindgen's output
    //wheelhouse:independent     no Zellij or Flotilla crate in the graph
    //wheelhouse:ffi-*           C clients linked against the exported ABI
    //wheelhouse:shaders-match   the generated shaders match the committed ones
    the rest                     the tools/ and ci/ unit tests
"""

load("//buck2/script_test:defs.bzl", "script_test")

LINUX = ["prelude//os:linux"]

# Linux-only as the daily-driver job ran them: (name, script, the tree files it
# reads beside itself and the script).
PYTHON_TESTS = [
    ("daily-driver", "tools/test-daily-driver.py", ["tools/daily-driver.py", "scripts/run-daily-driver.sh", "data/sidebar/fixture.kdl"]),
    ("attach-audit", "tools/test-attach-audit.py", ["tools/attach-audit.py"]),
    ("daily-driver-windows", "tools/test-daily-driver-windows.py", ["tools/daily-driver.py", "tools/daily-driver-windows.py"]),
    ("build-failures", "tools/test-build-failures.py", ["native/build.sh"]),
    ("terminal-input-readiness", "tools/test-windows-terminal-input-readiness.py", ["tools/test-windows-terminal-input.py"]),
    ("embed-sidebar-fixture", "tools/test-embed-sidebar-fixture.py", ["tools/embed-sidebar-fixture.py", "native/src/uishell/generated/sidebar_fixture.h"]),
    ("claude-to-events", "tools/test-claude-to-events.py", ["tools/claude-to-events.py"]),
    ("shader-reflection", "tools/test-check-shader-reflection.py", ["tools/check-shader-reflection.py"]),
    ("pins", "ci/test_pins.py", ["ci/pins.py", "ci/pins.toml"]),
    ("ui-diagnostics-list", "ci/test_run_ui_diagnostics.py", ["ci/run-ui-diagnostics.py", "ci/ui-diagnostics.toml"]),
    ("windows-checks-list", "ci/test_run_windows_checks.py", ["ci/run-windows-checks.py", "ci/windows-checks.toml", "checks.bzl"]),
]

# Linux's C runtime libraries a Rust staticlib needs (`rustc --print native-static-libs`).
RUST_STD_LIBS = ["-lpthread", "-ldl", "-lm"]

def _ffi_client(name, source, args, srcs):
    """A C client of the exported ABI (crates/wheelhouse-ffi/tests/), built
    warning-free as check-independent-core.py built it, and run on `args`."""
    native.cxx_binary(
        name = name + "-bin",
        srcs = ["crates/wheelhouse-ffi/tests/" + source],
        compiler_flags = ["-std=c11", "-Wall", "-Wextra", "-Werror"],
        link_style = "static_pic",
        deps = [":ffi-c"],
        target_compatible_with = LINUX,
    )
    script_test(
        name = name,
        cmd = ["$(exe :{}-bin)".format(name)] + args,
        srcs = srcs,
        target_compatible_with = LINUX,
    )

def checks():
    # --- wheelhouse-build.yml's daily-driver job ------------------------------
    for name, script, reads in PYTHON_TESTS:
        script_test(
            name = name,
            cmd = ["{python}", script],
            srcs = [script] + reads,
            target_compatible_with = LINUX,
        )

    # The Codex bridge uses Node's own WebSocket client: Node 22 or later, the
    # pinned toolchains//node.
    script_test(
        name = "codex-agent-host",
        cmd = ["node", "tools/test-codex-agent-host.mjs"],
        path = ["$(location toolchains//node:node)/bin"],
        srcs = ["tools/test-codex-agent-host.mjs", "tools/codex-agent-host.mjs"],
        target_compatible_with = LINUX,
    )

    script_test(
        name = "run-daily-driver-syntax",
        cmd = ["bash", "-n", "scripts/run-daily-driver.sh"],
        srcs = ["scripts/run-daily-driver.sh"],
        target_compatible_with = LINUX,
    )

    # Windows runs ci/windows-checks.toml's "unit" group instead, which
    # native\check_windows.bat runs locally too.
    script_test(
        name = "windows-unit",
        cmd = ["{python}", "ci/run-windows-checks.py", "--group", "unit"],
        srcs = native.glob(["ci/**", "tools/**", "scripts/**", "data/sidebar/**"]) + [
            "native/src/uishell/generated/sidebar_fixture.h",
            "checks.bzl",
        ],
        target_compatible_with = ["prelude//os:windows"],
    )

    # --- wheelhouse-core.yml ----------------------------------------------------
    # The core keeps building for wasm32, which the web sidebar (web/) needs.
    native.configured_alias(
        name = "core-wasm32",
        actual = ":wheelhouse-core",
        platform = "toolchains//wasm32:wasm32",
    )

    script_test(
        name = "header",
        cmd = ["sh", "scripts/generate-header.sh", "--check"],
        env = {
            "CBINDGEN": "$(location toolchains//cbindgen:cbindgen)",
            "FLOTILLA_WORKSPACE_GRAPH": "$(location //buck2:workspace-graph.json)",
        },
        srcs = native.glob(["crates/wheelhouse-ffi/**", "crates/wheelhouse-text/**"]) + [
            "scripts/generate-header.sh",
            "scripts/cbindgen-metadata.py",
            "//:Cargo.lock",
        ],
        target_compatible_with = LINUX,
    )

    script_test(
        name = "independent",
        cmd = ["{python}", "scripts/check-independent-core.py"],
        env = {"FLOTILLA_WORKSPACE_GRAPH": "$(location //buck2:workspace-graph.json)"},
        srcs = ["scripts/check-independent-core.py"],
    )

    native.cxx_library(
        name = "ffi-c",
        exported_headers = {"wheelhouse.h": "crates/wheelhouse-ffi/include/wheelhouse.h"},
        header_namespace = "",
        exported_linker_flags = RUST_STD_LIBS,
        exported_deps = [":wheelhouse-ffi"],
        target_compatible_with = LINUX,
    )

    _ffi_client(
        name = "ffi-smoke",
        source = "smoke.c",
        args = ["crates/wheelhouse-core/tests/fixtures/sidebar.kdl", "crates/wheelhouse-core/tests/fixtures/sidebar.jsonl"],
        srcs = ["crates/wheelhouse-core/tests/fixtures/sidebar.kdl", "crates/wheelhouse-core/tests/fixtures/sidebar.jsonl"],
    )
    _ffi_client(
        name = "ffi-text",
        source = "text.c",
        args = ["data"],
        srcs = native.glob(["data/*.ttf"]),
    )
    rich_text_fixtures = ["crates/wheelhouse-rich-text/src/fixtures/" + f for f in ["blocks.md", "gfm.md", "extensions.md", "conversation.jsonl"]]
    _ffi_client(
        name = "ffi-rich-text",
        source = "rich_text.c",
        args = rich_text_fixtures,
        srcs = rich_text_fixtures,
    )

    # --- wheelhouse-shaders.yml -------------------------------------------------
    # Buck's shaders (pinned slang and spirv-cross) against the committed ones,
    # on every OS.
    script_test(
        name = "shaders-match",
        cmd = ["{python}", "tools/check-generated.py", "--built", "$(location :generated)", "shaders/generated", "effects/generated"],
        srcs = native.glob(["native/src/shaders/generated/**", "native/src/effects/generated/**"]) + ["tools/check-generated.py"],
    )

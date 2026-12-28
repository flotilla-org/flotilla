"""fearnought's web package (web/) under Buck2, offline; targets.bzl calls `web()`.

    //fearnought:web-wasm           crates/fearnought-wasm for wasm32, bound by
                                    wasm-bindgen as `pnpm wasm` writes web/wasm
    //fearnought:web-wasm-host      the consumer fixture's own module, which
                                    links the same crate
    //fearnought:web-dist           `pnpm build`'s rolldown and declarations
    //fearnought:web-typecheck      tsc --noEmit
    //fearnought:web-e2e-chromium   e2e/ in Playwright's Chromium
"""

load("@toolchains//node:defs.bzl", "pnpm_build", "pnpm_project", "pnpm_test")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm_bindgen_package")
load("//fearnought/web:pnpm-lock.bzl", "PACKAGES")

def web():
    project = pnpm_project(name = "web", dir = "web", packages = PACKAGES, pnpm = "10.29.3", workspace = ["consumer"])

    wasm_bindgen_package(name = "web-wasm", crate = ":fearnought-wasm", out_name = "fearnought_wasm", visibility = ["PUBLIC"])
    wasm_bindgen_package(name = "web-wasm-host", crate = ":fearnought-wasm-host", out_name = "fearnought_wasm_host")

    # The package, its consumer fixture, and the recordings the demo plays.
    srcs = native.glob(
        ["web/**", "crates/conversation-events/fixtures/claude-code/*.events.jsonl"],
        exclude = [
            "web/**/node_modules/**",
            "web/**/dist/**",
            "web/**/wasm/**",
            "web/test-results/**",
            "web/playwright-report/**",
            "web/pnpm-lock.bzl",
        ],
    )
    wasm = {"web/wasm": ":web-wasm"}

    # The goldens as one directory, for the tests of what shows conversations.
    native.filegroup(
        name = "claude-code-events",
        srcs = {path.split("/")[-1]: path for path in native.glob(["crates/conversation-events/fixtures/claude-code/*.events.jsonl"])},
        visibility = ["PUBLIC"],
    )

    pnpm_build(
        name = "web-dist",
        project = project,
        srcs = srcs,
        overlays = wasm,
        cwd = "web",
        cmd = ["sh", "-c", "rolldown -c && tsc -p tsconfig.build.json"],
        outs = {"web/dist/": "dist"},
        visibility = ["PUBLIC"],
    )

    pnpm_test(
        name = "web-typecheck",
        project = project,
        srcs = srcs,
        overlays = wasm,
        cwd = "web",
        cmd = ["tsc", "--noEmit"],
    )

    pnpm_test(
        name = "web-e2e-chromium",
        project = project,
        srcs = srcs,
        overlays = wasm | {"web/dist": ":web-dist", "web/consumer/wasm": ":web-wasm-host"},
        cwd = "web",
        cmd = ["playwright", "test", "--project", "chromium"],
        browsers = "toolchains//node:playwright-1.64-chromium",
    )

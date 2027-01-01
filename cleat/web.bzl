"""cleat's web package (web/) under Buck2, offline; targets.bzl calls `web()`.

    //cleat:web-wasm           crates/cleat-view-wasm for wasm32, bound by
                               wasm-bindgen as `pnpm wasm` writes web/wasm
    //cleat:web-wasm-host      the consumer fixture's own module, which links
                               the same crate
    //cleat:web-dist           `pnpm build`'s rolldown and declarations; fails if what it ships
                               is not ES2022, as Safari needs
    //cleat:web-typecheck      tsc --noEmit
    //cleat:web-e2e-chromium   e2e/ in Playwright's Chromium
"""

load("@toolchains//node:defs.bzl", "pnpm_build", "pnpm_project", "pnpm_test")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm_bindgen_package")
load("//cleat/web:pnpm-lock.bzl", "PACKAGES")

def web():
    project = pnpm_project(name = "web", dir = "web", packages = PACKAGES, pnpm = "10.29.3", workspace = ["consumer"])

    wasm_bindgen_package(
        name = "web-wasm",
        crate = ":cleat-view-wasm--no-local-images",
        out_name = "cleat_view_wasm",
        visibility = ["PUBLIC"],
    )
    wasm_bindgen_package(name = "web-wasm-host", crate = ":cleat-view-wasm-host--no-local-images", out_name = "cleat_view_wasm_host")

    srcs = native.glob(
        ["web/**"],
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

    pnpm_build(
        name = "web-dist",
        project = project,
        srcs = srcs,
        overlays = wasm,
        cwd = "web",
        cmd = ["sh", "-c", "rolldown -c && tsc -p tsconfig.build.json && acorn --ecma2022 --module --silent dist/*.js wasm/cleat_view_wasm.js"],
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

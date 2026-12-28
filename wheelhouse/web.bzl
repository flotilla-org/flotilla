"""The web page (web/) under Buck2, offline (#5004); targets.bzl calls `web()`.

wheelhouse-core.yml's web job, which ran wasm-pack, `pnpm build` and
Playwright:

    //wheelhouse:web-core   crates/wheelhouse-wasm built for wasm32 and bound by
                            wasm-bindgen, as `pnpm core` wrote src/core
    //wheelhouse:web-dist   tsc and `vite build` over the page, with that core
                            binnacle/web as `pnpm grid` wrote binnacle/, and
                            fearnought/web as `pnpm conversation` writes fearnought/
    //wheelhouse:web-test   tests/ in Playwright's Chromium against
                            `vite preview` of web-dist

pnpm, Node, the npm packages (web/pnpm-lock.bzl, from buck2/pnpm_pins.py)
and the browser are pinned downloads; toolchains/node/defs.bzl documents the
machinery.
"""

load("@toolchains//node:defs.bzl", "pnpm_build", "pnpm_project", "pnpm_test")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm_bindgen_package")
load("//wheelhouse/web:pnpm-lock.bzl", "PACKAGES")

def web():
    project = pnpm_project(name = "web", dir = "web", packages = PACKAGES, pnpm = "10.29.3")

    wasm_bindgen_package(name = "web-core", crate = ":wheelhouse-wasm", out_name = "wheelhouse_wasm")

    # The page and the daily driver's templates and fixture it imports.
    srcs = native.glob(
        ["web/**"],
        exclude = ["web/node_modules/**", "web/dist/**", "web/src/core/**", "web/binnacle/**", "web/fearnought/**", "web/test-results/**", "web/playwright-report/**", "web/pnpm-lock.bzl"],
    ) + ["data/sidebar/daily-driver.kdl", "data/sidebar/fixture.jsonl"]

    # The grid's package and the conversation's, which run on the page's own
    # core: of their wasm only the types are read.
    core = {
        "web/binnacle/dist": "//binnacle:web-dist[dist]",
        "web/binnacle/wasm": "//binnacle:web-wasm",
        "web/fearnought/dist": "//fearnought:web-dist[dist]",
        "web/fearnought/wasm": "//fearnought:web-wasm",
        "web/src/core": ":web-core",
    }

    # package.json's `build` after `pnpm core` and `pnpm grid`.
    pnpm_build(
        name = "web-dist",
        project = project,
        srcs = srcs,
        overlays = core,
        cwd = "web",
        cmd = ["sh", "-c", "tsc && vite build"],
        outs = {"web/dist/": "dist"},
    )

    pnpm_test(
        name = "web-test",
        project = project,
        srcs = srcs,
        overlays = core | {"web/dist": ":web-dist", "web/fearnought/events": "//fearnought:claude-code-events"},
        cwd = "web",
        cmd = ["playwright", "test"],
        env = {"WHEELHOUSE_WEB_BUILT": "1"},
        browsers = "toolchains//node:playwright-1.64-chromium",
    )

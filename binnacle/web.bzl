"""binnacle's web adapter (web/) under Buck2, offline (#5004); targets.bzl calls `web()`.

binnacle-ci.yml's web and e2e jobs, which ran wasm-pack, pnpm and Playwright:

    //binnacle:web-wasm          crates/binnacle-wasm for wasm32, bound by
                                 wasm-bindgen as `pnpm wasm` wrote web/wasm
    //binnacle:surface-wasm32    crates/binnacle-surface for wasm32
    //binnacle:web-dist          `pnpm build`'s rolldown and declarations
    //binnacle:web-typecheck     tsc --noEmit
    //binnacle:web-vitest        vitest run
    //binnacle:wasm-unittest     the crate's tests in wasm under Node, as
    //binnacle:wasm-test-web     `wasm-pack test --node` ran them
    //binnacle:web-e2e-chromium  e2e/ in Playwright's Chromium

With `-c binnacle.all_browsers=true` (binnacle-ci.yml's all-browsers job: pushes,
the nightly run and full-e2e pull requests), also `web-e2e-firefox` and
`web-e2e-webkit`; without it
they are not defined, so `//...` neither fetches those browsers nor runs them.
Screenshot baselines are taken on macOS, so the runs pass --ignore-snapshots
as CI did; pixel comparisons stay a local gate.
"""

load("@toolchains//node:defs.bzl", "pnpm_build", "pnpm_project", "pnpm_test")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm32", "wasm_bindgen_package")
load("//binnacle/web:pnpm-lock.bzl", "PACKAGES")
load("//buck2/script_test:defs.bzl", "script_test")

ALL_BROWSERS = read_config("binnacle", "all_browsers", "") == "true"

LINUX = ["prelude//os:linux", "prelude//cpu:x86_64"]

def web():
    project = pnpm_project(name = "web", dir = "web", packages = PACKAGES, pnpm = "10.29.3", workspace = ["consumer"])

    wasm_bindgen_package(name = "web-wasm", crate = ":binnacle-wasm", out_name = "binnacle_wasm", visibility = ["PUBLIC"])

    wasm32(name = "surface-wasm32", actual = ":binnacle-surface")

    # The adapter, its consumer fixture, and the crates' fixtures the demo,
    # the tests and the fake table server read.
    srcs = native.glob(
        [
            "web/**",
            "crates/binnacle-described/tests/data/**",
            "crates/binnacle-described/tests/fixtures/**",
            "crates/binnacle-format/fixtures/**",
            "crates/binnacle-layout/tests/fixtures/**",
        ],
        exclude = [
            "web/**/node_modules/**",
            "web/**/dist/**",
            "web/wasm/**",
            "web/test-results/**",
            "web/playwright-report/**",
            "web/.hegel/**",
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
        name = "web-vitest",
        project = project,
        srcs = srcs,
        overlays = wasm,
        cwd = "web",
        cmd = ["vitest", "run"],
    )

    # `wasm-pack test --node`: the test binaries for wasm32 under
    # wasm-bindgen-test-runner, in Node.
    for test in ["wasm-unittest", "wasm-test-web"]:
        wasm32(name = "binnacle-{}-wasm32".format(test), actual = ":binnacle-" + test)
        script_test(
            name = test,
            cmd = ["sh", "-c", 'PATH="$NODE_BIN:$PATH" exec "$RUNNER" "$TEST"'],
            env = {
                "NODE_BIN": "$(location toolchains//node:node)/bin",
                "RUNNER": "$(location toolchains//wasm-bindgen:dist[wasm-bindgen-test-runner])",
                "TEST": "$(location :binnacle-{}-wasm32)".format(test),
                "WASM_BINDGEN_TEST_ONLY_NODE": "1",
            },
            target_compatible_with = LINUX,
        )

    browsers = ["chromium"] + (["firefox", "webkit"] if ALL_BROWSERS else [])
    for browser in browsers:
        pnpm_test(
            name = "web-e2e-" + browser,
            project = project,
            srcs = srcs,
            overlays = wasm | {"web/dist": ":web-dist"},
            cwd = "web",
            cmd = ["sh", "-c", "for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo DIAG round $i; rm -rf node_modules/.vite; sudo -n sh -c 'sync; echo 3 > /proc/sys/vm/drop_caches'; playwright test e2e/about-verbs.spec.ts --project=" + browser + " --ignore-snapshots; done 2>&1; exit 1"],
            env = {"BINNACLE_FAKE_TABLES_BIN": "$(location :binnacle-testkit-bin-fake-tables)"},
            browsers = "toolchains//node:playwright-1.64-" + browser,
        )

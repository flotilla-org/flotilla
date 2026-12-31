"""Rigging's hand-written Buck targets; the generated BUCK calls `targets()`."""

load("@toolchains//wasip3:defs.bzl", "wasip3")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm_bindgen_package")
load("//buck2/script_test:defs.bzl", "script_test")

def targets():
    # The components rigging-part-wasm's tests load.
    wasip3(name = "rigging-part-echo-wasm", actual = ":rigging-part-echo[cdylib]")
    wasip3(name = "rigging-part-echo-second-wasm", actual = ":rigging-part-echo--second[cdylib]")

    # rigging-sqlite's suite in Durable Objects, as `rigging-sqlite-test-suite`
    # runs it on files.
    wasm_bindgen_package(
        name = "rigging-sqlite-worker",
        crate = ":rigging-sqlite-testkit",
        out_name = "suite",
    )
    script_test(
        name = "rigging-sqlite-durable-object",
        cmd = [
            "{python}",
            "crates/rigging-sqlite-testkit/durable/run.py",
            "--workerd",
            "$(location toolchains//workerd:dist[bin/workerd])",
            "--package",
            "$(location :rigging-sqlite-worker)",
        ],
        srcs = native.glob(["crates/rigging-sqlite-testkit/durable/**"]),
        target_compatible_with = ["prelude//os:linux", "prelude//cpu:x86_64"],
    )

    # Tender's client library as a browser and an iPhone client build it: the
    # interface, without the sockets of a Tender beside it. The iOS one is a
    # library only, so any host can build it.
    native.configured_alias(
        name = "tender-client-wasm32",
        actual = ":tender-client--no-local[static]",
        platform = "toolchains//wasm32:wasm32",
    )
    native.configured_alias(
        name = "tender-client-ios",
        actual = ":tender-client--no-local[static]",
        platform = "toolchains//ios:ios",
    )
    # A person's devices use Muster too, and a browser can be one.
    native.configured_alias(
        name = "muster-wasm32",
        actual = ":muster[static]",
        platform = "toolchains//wasm32:wasm32",
    )

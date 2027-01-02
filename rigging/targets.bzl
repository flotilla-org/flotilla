"""Rigging's hand-written Buck targets; the generated BUCK calls `targets()`."""

load("@prelude//:rules.bzl", "rust_binary")
load("@toolchains//wasip3:defs.bzl", "wasip3")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm32", "wasm_bindgen_package")
load("//buck2/script_test:defs.bzl", "script_test")

def targets():
    # The components rigging-part-echo's tests load.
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
        srcs = native.glob(["crates/rigging-sqlite-testkit/durable/**"]) + ["ci/workerd.py"],
        target_compatible_with = ["prelude//os:linux", "prelude//cpu:x86_64"],
    )

    # The hub's suite against its Cloudflare program, as `tender-hub-server-test-cases`
    # runs it against the ordinary one.
    wasm_bindgen_package(
        name = "tender-hub-cloudflare",
        crate = ":tender-hub-worker",
        out_name = "hub",
    )
    script_test(
        name = "tender-hub-durable-object",
        cmd = [
            "{python}",
            "crates/tender-hub-testkit/durable/run.py",
            "--workerd",
            "$(location toolchains//workerd:dist[bin/workerd])",
            "--package",
            "$(location :tender-hub-cloudflare)",
            "--cases",
            "$(location :tender-hub-testkit-bin-tender-hub-cases)",
        ],
        srcs = native.glob(["crates/tender-hub-testkit/durable/**"]) + ["ci/workerd.py"],
        target_compatible_with = ["prelude//os:linux", "prelude//cpu:x86_64"],
    )
    # An app with no Tender beside it uses the rules of an end.
    native.configured_alias(name = "tender-hub-ios", actual = ":tender-hub--no-local[static]", platform = "toolchains//ios:ios")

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
    # A machine reached from wasm, in Node: over a stream that can't leave its
    # thread, and with no Tokio runtime.
    wasm32(name = "tender-client-unittest-wasm32", actual = ":tender-client--no-local-unittest")
    script_test(
        name = "tender-client-in-wasm",
        cmd = ["sh", "-c", 'PATH="$NODE_BIN:$PATH" exec "$RUNNER" "$TEST"'],
        env = {
            "NODE_BIN": "$(location toolchains//node:node)/bin",
            "RUNNER": "$(location toolchains//wasm-bindgen:dist[wasm-bindgen-test-runner])",
            "TEST": "$(location :tender-client-unittest-wasm32)",
            "WASM_BINDGEN_TEST_ONLY_NODE": "1",
        },
        target_compatible_with = ["prelude//os:linux"],
    )

    # A person's devices use Muster too, and a browser can be one.
    native.configured_alias(
        name = "muster-wasm32",
        actual = ":muster[static]",
        platform = "toolchains//wasm32:wasm32",
    )

    # The program in front of every packed one (crates/rigging-packed), for the host's CPU.
    # No Cargo target: it has no standard library, so it builds only where a panic aborts.
    musl = "toolchains//musl:" + ("arm64" if native.host_info().arch.is_aarch64 else "x86_64")
    rust_binary(
        name = "rigging-unpacker-program",
        default_target_platform = musl if native.host_info().os.is_linux else None,
        srcs = ["crates/rigging-packed/unpacker/main.rs", "crates/rigging-packed/src/format.rs"],
        crate = "rigging_unpacker",
        crate_root = "crates/rigging-packed/unpacker/main.rs",
        edition = "2024",
        rustc_flags = ["-Copt-level=s", "-Cpanic=abort", "-Cstrip=symbols", "-Cdebuginfo=0", "-Cdebug-assertions=off", "-Coverflow-checks=off"],
        deps = ["//third-party:libc", "//third-party:lzma-rust2"],
        target_compatible_with = ["prelude//os:linux", "prelude//abi:musl"],
    )
    native.configured_alias(
        name = "rigging-unpacker",
        actual = ":rigging-unpacker-program",
        platform = musl,
        target_compatible_with = ["prelude//os:linux"],
        visibility = ["PUBLIC"],
    )

"""fearnought's hand-written Buck targets; the generated BUCK calls `targets()`."""

load("//buck2/script_test:defs.bzl", "script_test")
load(":web.bzl", "web")

def targets():
    # The web package (web.bzl).
    web()

    # What Wheelhouse's C client of Rich Text reads (//wheelhouse:ffi-rich-text).
    for fixture in ["blocks.md", "gfm.md", "extensions.md", "conversation.jsonl"]:
        native.export_file(
            name = "rich-text-" + fixture,
            src = "crates/rich-text/src/fixtures/" + fixture,
            mode = "reference",
            visibility = ["PUBLIC"],
        )

    # Each feeder's own tests, then fearnought-client against the real server
    # running each feeder: the feeders integration test's ignored cases, which
    # need Node and Python (ci/test-feeders.sh).
    script_test(
        name = "feeder-tests",
        cmd = ["bash", "ci/test-feeders.sh"],
        srcs = native.glob(["ci/test-feeders.sh", "feeders/**"]),
        env = {
            "CARGO_BIN_EXE_fearnought-test-feeder": "$(location :fearnought-bin-fearnought-test-feeder)",
            "FEEDERS_TEST": "$(location :fearnought-test-feeders)",
        },
        # The server FEEDERS_TEST starts: it is compiled with its path alone.
        deps = [":fearnought-bin-fearnought"],
        # The Codex feeder uses Node's own WebSocket client (Node 22 or later).
        path = ["$(location toolchains//node:node)/bin"],
        target_compatible_with = ["prelude//os:linux"],
    )

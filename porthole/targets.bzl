"""porthole's hand-written Buck targets; the generated BUCK calls `targets()`."""

load("//buck2/script_test:defs.bzl", "script_test")
load(":native_helpers.bzl", "helper_targets")

def targets():
    # The review and candidate scripts' unit tests (scripts/ci, scripts/fleet).
    for suite in ["ci", "fleet"]:
        script_test(
            name = "scripts-" + suite,
            cmd = ["{python}", "-m", "unittest", "discover", "-s", "scripts/" + suite, "-p", "test_*.py"],
            srcs = native.glob(["scripts/{}/*.py".format(suite)]),
            target_compatible_with = ["prelude//os:linux"],
        )

    # The macOS and Windows helper apps (native_helpers.bzl).
    helper_targets()

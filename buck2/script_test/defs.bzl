"""`script_test`: a test that runs a script or program the tree already has.

The non-Rust checks (Python and shell scripts, Node tests, pnpm suites, a
built binary's diagnostics mode) run under `buck2 test` through this one rule
rather than as steps in a workflow (#5004, PR 1):

    load("//buck2/script_test:defs.bzl", "script_test")

    script_test(
        name = "daily-driver",
        cmd = ["{python}", "tools/test-daily-driver.py"],
        srcs = glob(["tools/**"]),
        env = {"WHEELHOUSE_TEST_BINARY": "$(location :wheelhouse)"},
    )

`cmd` and `env` take Buck's macros (`$(location ...)`, `$(exe ...)`); the paths
they expand to are made absolute before the command runs, so the command may
run in any directory. `{python}` is the host's Python (python3, or python on
Windows). The command runs in `cwd`, tree-relative,
which defaults to the target's package (the project directory, as the
project's workflows ran it).

`srcs` are the files the command reads from the tree: a change to one of them
selects the test (buck2/affected_tests.py) and reruns it. The
command reads them in place, in the checkout, so the test runs locally; making
these tests' inputs a sandbox for remote execution is later work (#5004's
remote-execution PR).

The test passes when the command exits 0. buck2/script_test/run.py documents
the runner.
"""

load("@prelude//python_bootstrap:toolchain.bzl", "PythonBootstrapToolchainInfo")

def _test_slots_impl(ctx: AnalysisContext) -> list[Provider]:
    slots = ctx.actions.write_json("slots.json", {"resources": [{"slot": str(slot)} for slot in range(ctx.attrs.count)]})
    python = ctx.attrs._python_bootstrap[PythonBootstrapToolchainInfo].interpreter
    return [
        DefaultInfo(),
        LocalResourceInfo(
            setup = cmd_args(python, ctx.attrs._setup, slots),
            resource_env_vars = {"BUCK_TEST_SLOT": "slot"},
        ),
    ]

# `count` slots shared by the tests that name this target as their `slots`: at
# most `count` of them run at once, beside whatever else runs. For tests that
# each take much of the machine's memory, which Buck does not weigh: it starts
# a test per core. A test waiting for a slot holds no core, and its timeout
# starts when it runs.
test_slots = rule(
    impl = _test_slots_impl,
    attrs = {
        "count": attrs.int(default = 1),
        "_python_bootstrap": attrs.default_only(attrs.toolchain_dep(default = "toolchains//:python_bootstrap", providers = [PythonBootstrapToolchainInfo])),
        "_setup": attrs.default_only(attrs.source(default = "//buck2/script_test:slots.py")),
    },
)

def _script_test_impl(ctx: AnalysisContext) -> list[Provider]:
    python = ctx.attrs._python_bootstrap[PythonBootstrapToolchainInfo].interpreter
    cwd = ctx.attrs.cwd if ctx.attrs.cwd != None else ctx.label.package
    command = cmd_args(python, ctx.attrs._runner, "--cwd", cwd)
    for name, value in ctx.attrs.env.items():
        command.add("--env", cmd_args(name, "=", value, delimiter = ""))
    for directory in ctx.attrs.path:
        command.add("--path", directory)
    command.add("--")
    command.add(ctx.attrs.cmd)
    inputs = cmd_args(hidden = [ctx.attrs.srcs] + [dep[DefaultInfo].default_outputs + dep[DefaultInfo].other_outputs for dep in ctx.attrs.deps])
    command.add(inputs)
    return [
        # `buck2 build` of the test builds what it runs against.
        DefaultInfo(default_outputs = [], other_outputs = [command]),
        RunInfo(args = command),
        ExternalRunnerTestInfo(
            type = "custom",
            command = [command],
            labels = ctx.attrs.labels,
            contacts = [],
            run_from_project_root = True,
            use_project_relative_paths = True,
            local_resources = {"slots": ctx.attrs.slots.label} if ctx.attrs.slots else {},
            required_local_resources = [RequiredTestLocalResource("slots")] if ctx.attrs.slots else [],
        ),
    ]

script_test = rule(
    impl = _script_test_impl,
    attrs = {
        "cmd": attrs.list(attrs.arg(), doc = "The command; `{python}` is substituted."),
        "cwd": attrs.option(attrs.string(), default = None, doc = "Tree-relative directory to run in; the package by default."),
        "deps": attrs.list(attrs.dep(), default = [], doc = "Targets built before the test runs, beyond those `cmd` and `env` name."),
        "env": attrs.dict(attrs.string(), attrs.arg(), default = {}),
        "labels": attrs.list(attrs.string(), default = [], doc = "`own-job`: a job of its own runs the test (buck2/platform_tests.py), and the Linux tests leave it out (buck2/affected_tests.py's TESTS)."),
        "path": attrs.list(attrs.arg(), default = [], doc = "Directories put first on PATH, such as a pinned tool's bin (`$(location toolchains//node:node)/bin`)."),
        "slots": attrs.option(attrs.dep(providers = [LocalResourceInfo]), default = None, doc = "The `test_slots` the test takes one of while it runs."),
        "srcs": attrs.list(attrs.source(), default = [], doc = "Tree files the command reads."),
        "_python_bootstrap": attrs.default_only(attrs.toolchain_dep(default = "toolchains//:python_bootstrap", providers = [PythonBootstrapToolchainInfo])),
        "_runner": attrs.default_only(attrs.source(default = "//buck2/script_test:run.py")),
    },
)

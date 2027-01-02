"""Settings and rules the generated first-party BUCK files share."""

load("@prelude//rust:cargo_buildscript.bzl", _prelude_buildscript_run = "buildscript_run")
load("@prelude//rust:outputs.bzl", "RustcExtraOutputsInfo")
load("//buck2/script_test:defs.bzl", "script_test")

# Crates that never compile incrementally: rustc 1.101 can give the two compiles
# of one (its metadata and its library) different crate hashes after an edit of
# what they depend on, and then nothing links against it (E0460).
NEVER_INCREMENTAL = ["drydock-part"]

def incremental(crate):
    """Whether CRATE, one of the tree's, compiles with rustc's own incremental
    cache, as under Cargo's dev profile. Such actions run locally only and never
    reach an action cache, so a build that has one (`flotilla.action_cache`,
    buck2/cache.sh) compiles incrementally only the crates being edited
    (`flotilla.incremental_crates`, `buck2/cache.sh editing`), and
    `-c flotilla.incremental=false` turns it off for all.

    Such a crate's outputs keep one path each (`use_content_based_paths`): under
    paths named by content every library was on disk twice, and each edit left
    another copy until the daemon's stale clean, days later."""
    if crate in NEVER_INCREMENTAL:
        return False
    if read_config("flotilla", "action_cache", "false") == "true":
        return crate in read_config("flotilla", "incremental_crates", "").split(" ")
    return read_config("flotilla", "incremental", "true") == "true"

def _compile_fail_configuration(platform: PlatformInfo, refs: struct) -> PlatformInfo:
    case = refs.case[ConstraintValueInfo]
    if case.setting.label in platform.configuration.constraints:
        # Buck requires a transition to change nothing the second time.
        return platform
    constraints = dict(platform.configuration.constraints)
    constraints[case.setting.label] = case
    return PlatformInfo(
        label = platform.label + "-compile-fail",
        configuration = ConfigurationInfo(constraints = constraints, values = platform.configuration.values),
    )

_compile_fail = transition(impl = _compile_fail_configuration, refs = {"case": "root//buck2:compile-fail-case"})

def _compile_fail_diagnostics_impl(ctx: AnalysisContext) -> list[Provider]:
    # The diagnostics of the check build Buck runs for `[diag.txt]`, which
    # writes rustc's output and succeeds whether or not rustc did.
    files = {
        name + ".txt": case[RustcExtraOutputsInfo].metadata.compile_output.diag_txt
        for name, case in ctx.attrs.cases.items()
    }
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir(ctx.attrs.name, files))]

compile_fail_diagnostics = rule(
    doc = """rustc's diagnostics for programs that must fail to compile, as
    trybuild's compile_fail cases under Cargo: a directory of `<case>.txt`.
    Each case is a Rust target compatible only with
    //buck2:compile-fail-case, which this rule's configuration adds, so
    `buck2 build //...` skips the cases themselves.""",
    impl = _compile_fail_diagnostics_impl,
    attrs = {"cases": attrs.dict(attrs.string(), attrs.transition_dep(cfg = _compile_fail))},
)

def buildscript_run(env = {}, **kwargs):
    """The prelude's buildscript_run, with cc-rs left to find MSVC itself on
    Windows: the prelude's compiler shims fail there (msvc_tools' wrappers
    name their paths from the project root, not the script's directory)."""
    _prelude_buildscript_run(
        env = select({
            "DEFAULT": env,
            "prelude//os:windows": env | {"AR": "", "CC": "", "CXX": ""},
        }),
        **kwargs
    )

def _output_path_impl(ctx: AnalysisContext) -> list[Provider]:
    output = ctx.attrs.actual[DefaultInfo].default_outputs[0]
    # `anchor` is an input the reader already has: the prelude makes a value
    # absolute only when it has one (process_env in its rust/build.bzl).
    path = cmd_args(cmd_args(output, ignore_artifacts = True), hidden = ctx.attrs.anchor)
    return [DefaultInfo(), TemplatePlaceholderInfo(keyed_variables = {"path_of": path})]

output_path = rule(
    doc = """Where `actual`'s output goes, without building it: an attribute
    that takes `$(location)` can say `$(path_of :<name>)` instead. An
    integration test is compiled with its package's binaries' paths
    (`env!("CARGO_BIN_EXE_<bin>")`) and only running it needs the binaries,
    which its `run_env` names with `$(location)`. With `$(location)` at
    compile time too, Clippy over the test linked them, and so built every
    library below them (#5257).""",
    impl = _output_path_impl,
    attrs = {
        "actual": attrs.dep(),
        "anchor": attrs.source(),
    },
)

def _rustfmt_check_impl(ctx: AnalysisContext) -> list[Provider]:
    stamp = ctx.actions.declare_output("rustfmt.ok")
    cmd = cmd_args(ctx.attrs._checker[RunInfo], stamp.as_output())
    if ctx.attrs.config:
        cmd.add("--config", ctx.attrs.config)
    for edition, roots in sorted(ctx.attrs.roots.items()):
        cmd.add("--edition", edition, roots)
    cmd.add(cmd_args(hidden = ctx.attrs.srcs))
    ctx.actions.run(cmd, category = "rustfmt_check", local_only = False)
    # The check is a sub-target, so `buck2 build //...` does not fail on
    # formatting; `buck2/lint.py fmt` builds every `[check]`.
    return [DefaultInfo(sub_targets = {"check": [DefaultInfo(default_output = stamp)]})]

rustfmt_check = rule(
    doc = """The format check of one crate: `[check]` runs rustfmt over
    the crate's target roots (`roots`, by edition), with the project's
    rustfmt.toml (`config`), and fails if any file would change. `srcs` are
    every file rustfmt may reach from the roots.""",
    impl = _rustfmt_check_impl,
    attrs = {
        "config": attrs.option(attrs.source(), default = None),
        "roots": attrs.dict(attrs.string(), attrs.list(attrs.source())),
        "srcs": attrs.list(attrs.source()),
        "_checker": attrs.default_only(attrs.exec_dep(default = "root//buck2:rustfmt-check")),
    },
)

def dev_opt_level(level):
    """The flag for a crate the dev profile optimizes (the root Cargo.toml). None in a
    release build, whose toolchain flags optimize every crate further and come before a crate's own."""
    return [] if read_config("flotilla", "release", "") == "true" else ["-Copt-level={}".format(level)]

def release_opt_level(level):
    """The flag for a workspace crate the release profile gives a level of its own (the root
    Cargo.toml). It comes after the toolchain's, so it wins."""
    return ["-Copt-level={}".format(level)] if read_config("flotilla", "release", "") == "true" else []

def release_lto():
    """The flag for a program a release optimizes as one with every crate below it, which makes
    it smaller (drydock's agent by a quarter) and takes longer to build."""
    return ["-Clto=fat"] if read_config("flotilla", "release", "") == "true" else []

def sharded_rust_test(name, shards, rustc_flags, run_env, env = {}, target_compatible_with = [], **kwargs):
    """A `rust_test` run as `shards` tests side by side, for one that would
    take too long alone: its binary is built once, as `<name>-binary`, and
    `<name>-1` to `<name>-<shards>` each run their part of the tests it lists,
    dealt out by their recorded times (buck2/rust_shard.py). `<name>` is all of them."""
    native.rust_binary(
        name = name + "-binary",
        env = env,
        rustc_flags = ["--test"] + rustc_flags,
        target_compatible_with = target_compatible_with,
        **kwargs
    )
    tests = ["{}-{}".format(name, index) for index in range(1, shards + 1)]
    for index, test in enumerate(tests):
        script_test(
            name = test,
            cmd = ["{python}", "buck2/rust_shard.py", "root//{}:{}".format(native.package_name(), name), "{}/{}".format(index + 1, shards), "$(location :{}-binary)".format(name)],
            srcs = ["//buck2:rust_shard.py"],
            cwd = ".",
            # As the prelude runs a rust_test.
            env = env | run_env,
            target_compatible_with = target_compatible_with,
        )
    native.test_suite(name = name, tests = [":" + test for test in tests], visibility = ["PUBLIC"])

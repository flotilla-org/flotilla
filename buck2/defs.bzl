"""Settings and rules the generated first-party BUCK files share."""

load("@prelude//rust:cargo_buildscript.bzl", _prelude_buildscript_run = "buildscript_run")
load("@prelude//rust:outputs.bzl", "RustcExtraOutputsInfo")

def incremental():
    """rustc's own incremental cache for first-party crates, as Cargo's dev
    profile uses. Such actions run locally only and are not cached remotely,
    so a remote-execution build turns it off: `-c flotilla.incremental=false`.
    buck2/cache.sh's action cache turns it off too (`flotilla.action_cache`),
    or the first-party crates would never reach the cache."""
    if read_config("flotilla", "action_cache", "false") == "true":
        return False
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
    doc = """`cargo fmt --check` for one crate: `[check]` runs rustfmt over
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

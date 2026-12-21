# The tree's execution platform (#5028): the prelude's host platform, which
# runs every action locally, with an action cache that buck2/cache.sh turns on.
# With `flotilla.action_cache = true` each action's result is looked up in, and
# written to, the Remote Execution API cache that `[buck2_re_client]` names,
# so a new daemon (a fresh CI runner, the staging lane's next build) reuses
# what an earlier one built instead of rebuilding it. Actions still run here:
# nothing executes remotely. Off, it is the prelude's `default` platform.
#
# An action's cache key is its command line, environment and input digests.
# The host's rustc, C compiler and system libraries are not inputs, so the
# cache's owner names them in `flotilla.cache_salt` (buck2/cache.sh digests the
# toolchain pin, the image and the packages), which goes into every action's
# platform properties and so into its key: another toolchain misses rather than
# reusing a different compiler's output.
#
# With `flotilla.cache_upload_limit_mib` (buck2/cache.sh --upload-limit) an
# action whose outputs pass that many MiB is not written. CI sets 24. Without
# test binaries, a `//...` build still writes 15.7 GiB, about 5.4 GiB in
# bazel-remote, which is at the edge of CI's 6 GiB cap. Under the limit it
# writes 8.9 GiB and still caches 99.2% of the action time. What the limit
# leaves out is 77 actions: the binaries' links (flotillad 532 MiB), the
# staticlibs (wheelhouse-ffi 489 MiB), downloaded toolchains, and the largest
# rlibs. Of those, flotilla-daemon's rlib (413 MiB, 232 s) costs the most.
# The lane's 40 GiB cache has room for all of them, so it sets no limit.
#
# A test binary is never taken from the cache. The prelude compiles each
# crate's `env!("CARGO_MANIFEST_DIR")` as the absolute path of a directory of
# links to its sources in buck-out, which only running the compile makes. A
# test taken from the cache finds no such directory and fails to read its
# fixtures (38 of them in CI). So each `rust_test` (buck2/gen_first_party.py)
# requires `:uncached`, which only an `uncached` variant carries: a local-only
# executor that each platform below registers after itself. The other targets
# take the first, cached platform.
#
# These values are read when the platform is configured, so buck2/cache.sh sets
# them in a user-level config (~/.buckconfig.d/), which Buck reads with the
# cache's address when its daemon starts.
load("@prelude//cfg/exec_platform:marker.bzl", "get_exec_platform_marker")
load("@prelude//platforms:defs.bzl", "host_configuration")

def _host_execution_platform_impl(ctx: AnalysisContext) -> list[Provider]:
    constraints = dict()
    constraints.update(ctx.attrs.cpu_configuration[ConfigurationInfo].constraints)
    constraints.update(ctx.attrs.os_configuration[ConfigurationInfo].constraints)
    if ctx.attrs.uncached:
        uncached = ctx.attrs._uncached_constraint[ConstraintValueInfo]
        constraints[uncached.setting.label] = uncached
    cfg = ConfigurationInfo(constraints = constraints, values = {})

    if ctx.attrs.action_cache and not ctx.attrs.uncached:
        executor_config = CommandExecutorConfig(
            local_enabled = True,
            remote_enabled = False,
            remote_cache_enabled = True,
            allow_cache_uploads = True,
            max_cache_upload_mebibytes = int(ctx.attrs.cache_upload_limit_mib) if ctx.attrs.cache_upload_limit_mib else None,
            remote_execution_properties = {"flotilla-cache-salt": ctx.attrs.cache_salt},
            use_windows_path_separators = ctx.attrs.use_windows_path_separators,
        )
    else:
        executor_config = CommandExecutorConfig(
            local_enabled = True,
            remote_enabled = False,
            use_windows_path_separators = ctx.attrs.use_windows_path_separators,
        )

    name = ctx.label.raw_target()
    platform = ExecutionPlatformInfo(
        label = name,
        configuration = cfg,
        executor_config = executor_config,
    )
    return [
        DefaultInfo(),
        platform,
        PlatformInfo(label = str(name), configuration = cfg),
        ExecutionPlatformRegistrationInfo(
            platforms = [platform] + ([ctx.attrs.uncached_variant[ExecutionPlatformInfo]] if ctx.attrs.uncached_variant else []),
            exec_marker_constraint = get_exec_platform_marker(),
        ),
    ]

def _read_bool(section: str, key: str) -> bool:
    return read_root_config(section, key, "false").lower() in ("true", "1", "yes", "on")

host_execution_platform = rule(
    impl = _host_execution_platform_impl,
    attrs = {
        "action_cache": attrs.bool(default = _read_bool("flotilla", "action_cache")),
        "cache_salt": attrs.string(default = read_root_config("flotilla", "cache_salt", "")),
        "cache_upload_limit_mib": attrs.string(default = read_root_config("flotilla", "cache_upload_limit_mib", "")),
        "cpu_configuration": attrs.dep(providers = [ConfigurationInfo], default = host_configuration.cpu),
        "os_configuration": attrs.dep(providers = [ConfigurationInfo], default = host_configuration.os),
        "uncached": attrs.bool(default = False),
        "uncached_variant": attrs.option(attrs.dep(providers = [ExecutionPlatformInfo]), default = None),
        "use_windows_path_separators": attrs.bool(default = host_info().os.is_windows),
        "_uncached_constraint": attrs.default_only(attrs.dep(providers = [ConstraintValueInfo], default = "root//buck2/platforms:uncached")),
    },
)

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
# action whose outputs pass that many MiB is not written. CI sets one: the
# test binaries are most of what a `//...` build writes, and with them the
# cache outgrows the repository's 10 GB of Actions cache (buck2/README.md).
# The lane's cache has room for all of it, so it sets none.
#
# With `flotilla.cache_uploads = false` nothing is written, only looked up: the
# cache is another machine's, and this build may not write to it.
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
    cfg = ConfigurationInfo(constraints = constraints, values = {})

    if ctx.attrs.action_cache:
        executor_config = CommandExecutorConfig(
            local_enabled = True,
            remote_enabled = False,
            remote_cache_enabled = True,
            allow_cache_uploads = ctx.attrs.cache_uploads,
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
            platforms = [platform],
            exec_marker_constraint = get_exec_platform_marker(),
        ),
    ]

def _read_bool(section: str, key: str, default: str = "false") -> bool:
    return read_root_config(section, key, default).lower() in ("true", "1", "yes", "on")

host_execution_platform = rule(
    impl = _host_execution_platform_impl,
    attrs = {
        "action_cache": attrs.bool(default = _read_bool("flotilla", "action_cache")),
        "cache_salt": attrs.string(default = read_root_config("flotilla", "cache_salt", "")),
        "cache_upload_limit_mib": attrs.string(default = read_root_config("flotilla", "cache_upload_limit_mib", "")),
        "cache_uploads": attrs.bool(default = _read_bool("flotilla", "cache_uploads", "true")),
        "cpu_configuration": attrs.dep(providers = [ConfigurationInfo], default = host_configuration.cpu),
        "os_configuration": attrs.dep(providers = [ConfigurationInfo], default = host_configuration.os),
        "use_windows_path_separators": attrs.bool(default = host_info().os.is_windows),
    },
)

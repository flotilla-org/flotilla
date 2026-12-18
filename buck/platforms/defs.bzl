"""Darwin execution platform served by remote execution only.

The worker advertises its Xcode build and SDK as platform properties, so an
action's key names the Xcode it was built with, and a worker with another
Xcode never picks it up.
"""

DARWIN_RE_PROPERTIES = {
    "OSFamily": "Darwin",
    "cpu_arch": "arm64",
    "xcode_version": "17F113",  # Xcode 26.6, mounted read-only into the VM
    "macos_sdk": "26.5",
}

def _darwin_re_impl(ctx: AnalysisContext) -> list[Provider]:
    cfg = ctx.attrs.platform[PlatformInfo].configuration
    platform = ExecutionPlatformInfo(
        label = ctx.label.raw_target(),
        configuration = cfg,
        executor_config = CommandExecutorConfig(
            local_enabled = False,
            remote_enabled = True,
            use_limited_hybrid = False,
            remote_execution_properties = DARWIN_RE_PROPERTIES,
            remote_execution_use_case = "buck2-default",
            remote_output_paths = "output_paths",
            remote_cache_enabled = True,
            allow_cache_uploads = False,
        ),
    )
    return [DefaultInfo(), ExecutionPlatformRegistrationInfo(platforms = [platform])]

darwin_re_platforms = rule(
    impl = _darwin_re_impl,
    attrs = {"platform": attrs.dep(providers = [PlatformInfo])},
)

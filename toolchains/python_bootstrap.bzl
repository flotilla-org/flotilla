"""The Python that runs the prelude's own tools (rustc_action.py and such)."""

load("@prelude//os_lookup:defs.bzl", "Os", "OsLookup")
load("@prelude//python_bootstrap:toolchain.bzl", "PythonBootstrapToolchainInfo")

def _host_python_bootstrap_toolchain_impl(ctx):
    # On Windows through share_delete.py, which says why; elsewhere as the
    # prelude's system_python_bootstrap_toolchain has it.
    if ctx.attrs._exec_os_type[OsLookup].os == Os("windows"):
        interpreter = cmd_args("python.exe", ctx.attrs.windows_launcher)
    else:
        interpreter = "python3"
    return [
        DefaultInfo(),
        PythonBootstrapToolchainInfo(interpreter = interpreter),
    ]

host_python_bootstrap_toolchain = rule(
    impl = _host_python_bootstrap_toolchain_impl,
    attrs = {
        "windows_launcher": attrs.source(),
        "_exec_os_type": attrs.default_only(attrs.exec_dep(providers = [OsLookup], default = "prelude//os_lookup/targets:os_lookup")),
    },
    is_toolchain_rule = True,
)

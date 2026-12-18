"""A pinned Zig distribution as a Buck toolchain (from kill-check 3, #4864)."""

ZigInfo = provider(fields = {"zig": provider_field(typing.Any)})

def _zig_toolchain_impl(ctx):
    archive = ctx.attrs.distribution[DefaultInfo].default_outputs[0]
    return [
        DefaultInfo(default_output = archive),
        ZigInfo(zig = cmd_args(archive, "/zig", delimiter = "")),
    ]

_zig_toolchain = rule(
    impl = _zig_toolchain_impl,
    attrs = {"distribution": attrs.dep()},
    is_toolchain_rule = True,
)

def zig_toolchain(name, version, sha256, visibility = None):
    native.http_archive(
        name = name + "-dist",
        urls = ["https://ziglang.org/download/{v}/zig-x86_64-linux-{v}.tar.xz".format(v = version)],
        sha256 = sha256,
        strip_prefix = "zig-x86_64-linux-" + version,
        type = "tar.xz",
        visibility = visibility,
    )
    _zig_toolchain(name = name, distribution = ":" + name + "-dist", visibility = visibility)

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

# Host: (archive name, archive type, SHA-256) from ziglang.org/download/index.json.
ZIG_0_16_0 = {
    "linux": ("zig-x86_64-linux-0.16.0", "tar.xz", "70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00"),
    "macos": ("zig-aarch64-macos-0.16.0", "tar.xz", "b23d70deaa879b5c2d486ed3316f7eaa53e84acf6fc9cc747de152450d401489"),
    "windows": ("zig-x86_64-windows-0.16.0", "zip", "68659eb5f1e4eb1437a722f1dd889c5a322c9954607f5edcf337bc3684a75a7e"),
}

def zig_toolchain(name, version, archives, visibility = None):
    """`name`: the toolchain; `name`-dist: the unpacked distribution for the
    host OS (`zig`, or `zig.exe` on Windows, at its top)."""
    for os, (archive, kind, sha256) in archives.items():
        native.http_archive(
            name = "{}-dist-{}".format(name, os),
            urls = ["https://ziglang.org/download/{}/{}.{}".format(version, archive, kind)],
            sha256 = sha256,
            strip_prefix = archive,
            type = kind,
        )
    native.alias(
        name = name + "-dist",
        actual = select({
            "prelude//os:linux": ":{}-dist-linux".format(name),
            "prelude//os:macos": ":{}-dist-macos".format(name),
            "prelude//os:windows": ":{}-dist-windows".format(name),
        }),
        visibility = visibility,
    )
    _zig_toolchain(name = name, distribution = ":" + name + "-dist", visibility = visibility)

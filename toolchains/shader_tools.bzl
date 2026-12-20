"""The shader tools tools/generate-shaders.py pins (wheelhouse), for Buck.

slangc is Slang's release, one checked archive per OS. spirv-cross is built
from its source at the Vulkan SDK tag the script pins, on every OS, so no
host install or Nix store is needed for it.
"""

SLANG_VERSION = "2026.21"

# OS: (release asset suffix, archive type, SHA-256), from
# github.com/shader-slang/slang/releases/tag/v2026.21.
SLANG_ARCHIVES = {
    "linux": ("linux-x86_64.tar.gz", "tar.gz", "691f9341e5bec099eec97ee30a83bcbef541cee7fe3b4de68a821d42f9506c2f"),
    "macos": ("macos-aarch64.tar.gz", "tar.gz", "c3d3c959ba3e0c8fdb6c2a5cf6a471ed097ed19c41820af9fb21625779794fb2"),
    "windows": ("windows-x86_64.zip", "zip", "4b6f509e73397175ed36a341beb7ad15f4fff5feaf5f6d95fecf896c0d86b8de"),
}

def slang_distribution(name, visibility = None):
    """`name`: the host OS's unpacked Slang release (bin/slangc, lib/)."""
    for os, (suffix, kind, sha256) in SLANG_ARCHIVES.items():
        native.http_archive(
            name = "{}-{}".format(name, os),
            urls = ["https://github.com/shader-slang/slang/releases/download/v{v}/slang-{v}-{s}".format(v = SLANG_VERSION, s = suffix)],
            sha256 = sha256,
            type = kind,
        )
    native.alias(
        name = name,
        actual = select({
            "prelude//os:linux": ":{}-linux".format(name),
            "prelude//os:macos": ":{}-macos".format(name),
            "prelude//os:windows": ":{}-windows".format(name),
        }),
        visibility = visibility,
    )

SPIRV_CROSS_TAG = "vulkan-sdk-1.4.363.0"

# The sources of the spirv-cross command line (CMake's spirv-cross target and
# the libraries it links).
SPIRV_CROSS_SOURCES = [
    "main.cpp",
    "spirv_cfg.cpp",
    "spirv_cpp.cpp",
    "spirv_cross.cpp",
    "spirv_cross_parsed_ir.cpp",
    "spirv_cross_util.cpp",
    "spirv_glsl.cpp",
    "spirv_hlsl.cpp",
    "spirv_msl.cpp",
    "spirv_parser.cpp",
    "spirv_reflect.cpp",
]

def spirv_cross(name, visibility = None):
    native.http_archive(
        name = name + "-src",
        urls = ["https://github.com/KhronosGroup/SPIRV-Cross/archive/refs/tags/{}.tar.gz".format(SPIRV_CROSS_TAG)],
        sha256 = "f708982e88b763ef5b0394ed468fc2c3628f68cdab89f2e7a946cd628c04e721",
        strip_prefix = "SPIRV-Cross-" + SPIRV_CROSS_TAG,
        type = "tar.gz",
        sub_targets = SPIRV_CROSS_SOURCES,
    )
    native.cxx_binary(
        name = name,
        srcs = [":{}-src[{}]".format(name, f) for f in SPIRV_CROSS_SOURCES],
        headers = {"gitversion.h": "spirv-cross/gitversion.h"},
        header_namespace = "",
        preprocessor_flags = ["-DHAVE_SPIRV_CROSS_GIT_VERSION"],
        compiler_flags = select({
            "DEFAULT": ["-O2"],
            "prelude//os:windows": ["/O2", "/EHsc", "/nologo"],
        }),
        link_style = "static",
        visibility = visibility,
    )

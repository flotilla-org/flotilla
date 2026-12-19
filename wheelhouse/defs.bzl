# Stage 2 kill-check 1 (#4863). Shared definitions for wheelhouse/BUCK.

def native_tree(files, overrides = {}):
    """Map native/src paths to include paths ("base/base_inc.h"), so the unity
    build's quoted includes resolve inside one tree; `overrides` puts
    generated outputs in place of the committed copies."""
    tree = {f.removeprefix("native/src/"): f for f in files}
    tree.update(overrides)
    return tree

# native/build.sh's clang_common for Linux, less its -I and git-hash flags.
COMMON_C_FLAGS = [
    "-D_GNU_SOURCE",
    "-g",
    '-DBUILD_GIT_HASH="buck2"',
    '-DBUILD_GIT_HASH_FULL="buck2"',
    "-Wno-unknown-warning-option",
    "-Wall",
    "-Wno-missing-braces",
    "-Wno-unused-function",
    "-Wno-writable-strings",
    "-Wno-unused-value",
    "-Wno-unused-variable",
    "-Wno-unused-local-typedef",
    "-Wno-deprecated-register",
    "-Wno-deprecated-declarations",
    "-Wno-unused-but-set-variable",
    "-Wno-single-bit-bitfield-constant-conversion",
    "-Wno-compare-distinct-pointer-types",
    "-Wno-initializer-overrides",
    "-Wno-incompatible-pointer-types-discards-qualifiers",
    "-Wno-for-loop-analysis",
    "-Xclang",
    "-flto-visibility-public-std",
    "-D_USE_MATH_DEFINES",
    "-Dstrdup=_strdup",
    "-Dgnu_printf=printf",
]

LINUX_LINK_FLAGS = ["-lpthread", "-lm", "-lrt", "-ldl"]

# native/build.sh's macOS link line.
MACOS_LINK_FLAGS = [
    "-lpthread",
    "-lm",
    "-framework", "Cocoa",
    "-framework", "Security",
    "-framework", "Metal",
    "-framework", "QuartzCore",
    "-framework", "IOSurface",
    "-framework", "CoreText",
    "-framework", "CoreGraphics",
    "-framework", "CoreFoundation",
    # Named by Rust crates' #[link] attributes (sysinfo's objc2-io-kit and
    # system-configuration). native/build.sh links those crates as cdylibs,
    # where rustc adds them; here clang links the rlibs and must name them.
    "-framework", "IOKit",
    "-framework", "SystemConfiguration",
]

# native/build.bat's cl_common, less its /I flags; the git hash as on Unix.
MSVC_C_FLAGS = [
    "/nologo",
    "/FC",
    "/Z7",
    "/Zc:preprocessor",
    "/utf-8",
    '/DBUILD_GIT_HASH="buck2"',
    '/DBUILD_GIT_HASH_FULL="buck2"',
]

# native/build.bat's cl_link; the system libraries come from the sources'
# #pragma comment(lib, ...).
MSVC_LINK_FLAGS = [
    "/MANIFEST:EMBED",
    "/INCREMENTAL:NO",
    "/noexp",
    "/nocoffgrpinfo",
    "/opt:ref",
    "/opt:icf",
    # Rust std's native libraries (rustc --print native-static-libs on
    # x86_64-pc-windows-msvc, less /defaultlib:msvcrt, which std's objects
    # name themselves). native/build.bat links the Rust crates as DLLs, which
    # carry them; here link.exe links the rlibs and must name them (ntdll's
    # NtCreateNamedPipeFile, for std's process pipes).
    "kernel32.lib",
    "ntdll.lib",
    "userenv.lib",
    "ws2_32.lib",
    "dbghelp.lib",
]

"""Wheelhouse's native app under Buck2 (#4944); the generated BUCK calls `targets()`.

    //wheelhouse:wheelhouse          the native app (Linux, macOS, Windows)
    //wheelhouse:wheelhouse-release  the same, its C optimised
                                     (with -c flotilla.release=true, its Rust too)
    //wheelhouse:wheelhouse-prism  the app with the optional Prism client (macOS);
                                   -pages, -controls and -pages-controls add its optional parts
    //wheelhouse:Wheelhouse.app      the macOS bundle, unsigned and without Tender
                                     (native/package-mac.sh finishes it)
    //wheelhouse:wheelhouse-windows  wheelhouse.exe with the bundled ConPTY beside it
    //wheelhouse:metagen-out         metagen's generated sources
    //wheelhouse:shaders             tools/generate-shaders.py's outputs

native/build.sh and native/build.bat build these targets into build/. The Rust
crates (wheelhouse-ffi, cleat, jackstay, ...) link into the executable as Rust
libraries.
"""

load(":checks.bzl", "checks")
load(":native_checks.bzl", "native_checks")
load(":web.bzl", "web")

STAGE = "$(exe //buck2:stage)"

# The commit the app reports (BUILD_GIT_HASH), from -c flotilla.tree_commit=.
TREE_COMMIT = read_config("flotilla", "tree_commit", "") or "unknown"

# Extra C compiler flags for one build (native/build.sh's WHEELHOUSE_CFLAGS).
EXTRA_CFLAGS = read_config("wheelhouse", "cflags", "").split()

# A Linux host whose X11, GL, FreeType and Wayland development files are
# unpacked under a directory rather than installed in /usr names it here.
LINUX_SYSROOT = read_config("wheelhouse", "linux_sysroot", "")

def native_tree(files, overrides = {}):
    """native/src paths as include paths ("base/base_inc.h"), so the unity
    build's quoted includes resolve inside one tree; `overrides` puts generated
    outputs in place of the committed copies."""
    tree = {f.removeprefix("native/src/"): f for f in files}
    tree.update(overrides)
    return tree

# gcc's flags for the app's C.
GCC_FLAGS = [
    "-g",
    "-D_GNU_SOURCE",
    "-Wno-unknown-warning-option",
    "-Wall",
    "-Wno-missing-braces",
    "-Wno-unused-function",
    "-Wno-attributes",
    "-Wno-unused-value",
    "-Wno-unused-variable",
    "-Wno-unused-local-typedef",
    "-Wno-deprecated-declarations",
    "-Wno-unused-but-set-variable",
    "-Wno-compare-distinct-pointer-types",
    "-D_USE_MATH_DEFINES",
    "-Dstrdup=_strdup",
    "-Dgnu_printf=printf",
]

# clang's.
CLANG_FLAGS = [
    "-g",
    "-D_GNU_SOURCE",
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

# cl.exe's.
MSVC_FLAGS = ["/nologo", "/FC", "/Z7", "/Zc:preprocessor", "/utf-8"]

def _hash_flags(prefix):
    return [
        '{}DBUILD_GIT_HASH="{}"'.format(prefix, TREE_COMMIT[:12]),
        '{}DBUILD_GIT_HASH_FULL="{}"'.format(prefix, TREE_COMMIT),
    ]

# The default build.
DEBUG_FLAGS = select({
    "DEFAULT": ["-O0", "-DBUILD_DEBUG=1"],
    "prelude//os:windows": ["/Od", "/Ob1", "/DBUILD_DEBUG=1"],
})

# The release build's C. Build it with `-c flotilla.release=true` (toolchains/BUCK)
# for the Rust libraries' release profile too, as native/build.sh's `release` does.
RELEASE_FLAGS = select({
    "DEFAULT": ["-O2", "-DBUILD_DEBUG=0"],
    "prelude//os:windows": ["/O2", "/DBUILD_DEBUG=0"],
})

# The app with the optional Prism client, by the parts it adds: its C flags. Each links
# wheelhouse-ffi's variant of the same name (VARIANTS, buck2/gen_first_party.py).
PRISM_APPS = {
    "prism": ["-DWH_PRISM=1"],
    "prism-controls": ["-DWH_PRISM=1"],
    "prism-pages": ["-DWH_PRISM=1", "-DWH_PRISM_PAGES=1"],
    "prism-pages-controls": ["-DWH_PRISM=1", "-DWH_PRISM_PAGES=1"],
}

# What Wheelhouse.app runs, beside each other as `flotilla` looks for its
# siblings; wheelhouse-suite's PROGRAMS are the ones beside wheelhouse.
MAC_PROGRAMS = {
    "wheelhouse": ":wheelhouse-release",
    "flotilla": "//flotilla:flotilla-bin-flotilla",
    "flotilla-table": "//flotilla:flotilla-table-bin-flotilla-table",
    "flotilla-tui": "//flotilla:flotilla-tui-bin-flotilla-tui",
    "flotilla-mcp": "//flotilla:flotilla-mcp-bin-flotilla-mcp",
    "flotilla-people": "//flotilla:flotilla-people-bin-flotilla-people",
    "cleat": "//cleat:cleat-bin-cleat",
}

# The oldest macOS the app opens on, as Tender.app's LSMinimumSystemVersion:
# unset, clang takes the building Mac's own.
MACOS_MINIMUM = "-mmacosx-version-min=13.0"

C_FLAGS = select({
    "DEFAULT": GCC_FLAGS + _hash_flags("-"),
    # macOS compiles everything as Objective-C.
    "prelude//os:macos": CLANG_FLAGS + _hash_flags("-") + ["-x", "objective-c", MACOS_MINIMUM],
    "prelude//os:windows": MSVC_FLAGS + _hash_flags("/"),
}) + EXTRA_CFLAGS

LINUX_SYSTEM_INCLUDES = (
    ["-isystem", LINUX_SYSROOT + "/usr/include"] if LINUX_SYSROOT else []
) + ["-isystem", LINUX_SYSROOT + "/usr/include/freetype2"]

LINUX_LIBS = ["-lpthread", "-lm", "-lrt", "-ldl"]

# The macOS link line.
MACOS_LINK_FLAGS = [
    MACOS_MINIMUM,
    "-lpthread",
    "-lm",
    "-framework",
    "Cocoa",
    "-framework",
    "Security",
    "-framework",
    "Metal",
    "-framework",
    "QuartzCore",
    "-framework",
    "IOSurface",
    "-framework",
    "CoreText",
    "-framework",
    "CoreGraphics",
    "-framework",
    "CoreFoundation",
    # Named by Rust crates' #[link] attributes (sysinfo's objc2-io-kit,
    # system-configuration). Where the scripts link those crates into a
    # cdylib rustc adds them; here clang links the Rust libraries itself.
    "-framework",
    "IOKit",
    "-framework",
    "SystemConfiguration",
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
    # Rust std's native libraries (`rustc --print native-static-libs` on
    # x86_64-pc-windows-msvc, less msvcrt, which std's objects name
    # themselves). The scripts link the Rust crates as DLLs, which carry them;
    # here link.exe links the Rust libraries and must name them.
    "kernel32.lib",
    "ntdll.lib",
    "userenv.lib",
    "ws2_32.lib",
    "dbghelp.lib",
]

# metagen finds the tree from its own location (<project>/build/metagen) and
# writes each layer's generated/ folder in place.
METAGEN_OUTPUTS = [
    "draw/generated/draw.meta.c",
    "draw/generated/draw.meta.h",
    "render/d3d11/generated/render_d3d11.meta.c",
    "render/d3d11/generated/render_d3d11.meta.h",
    "render/generated/render.meta.c",
    "render/generated/render.meta.h",
    "render/opengl/generated/render_opengl.meta.c",
    "render/opengl/generated/render_opengl.meta.h",
    "shell/generated/shell.embed.meta.c",
    "shell/generated/shell.meta.c",
    "shell/generated/shell.meta.h",
    "text/generated/text.meta.c",
    "text/generated/text.meta.h",
    "ui/generated/ui.meta.c",
    "ui/generated/ui.meta.h",
    "uishell/generated/uishell.meta.c",
    "uishell/generated/uishell.meta.h",
    "window_manager/generated/window_manager.meta.c",
    "window_manager/generated/window_manager.meta.h",
]

SHADER_NAMES = ["blur", "composite", "finalize", "finalize_alpha", "mesh", "rect"]
EFFECT_NAMES = ["crt"]
SHADER_EXTS = ["vert", "frag", "vs.hlsl", "fs.hlsl", "vs.metal", "fs.metal"]
SHADER_OUTPUTS = (
    ["shaders/generated/%s.%s" % (n, e) for n in SHADER_NAMES for e in SHADER_EXTS] +
    ["shaders/generated/core_shaders_%s.h" % t for t in ["glsl", "hlsl", "msl"]] +
    ["shaders/generated/shader_layouts.h"] +
    ["effects/generated/%s.%s" % (n, e) for n in EFFECT_NAMES for e in SHADER_EXTS] +
    ["effects/generated/effects_embed.h"]
)

SIDEBAR_FIXTURE = "uishell/generated/sidebar_fixture.h"

# :wheelhouse-windows's files.
WINDOWS_APP_FILES = ["wheelhouse.exe", "conpty.dll", "OpenConsole.exe", "conpty-LICENSE.txt", "ghostty-vt.dll"]

# tools/wayland-include.py's outputs, Linux only.
WAYLAND_PROTOCOLS = ["wayland", "xdg-shell", "xdg-decoration-unstable-v1", "cursor-shape-v1", "tablet-v2"]
WAYLAND_OUTPUTS = ["wayland_protocols/%s-protocol.%s" % (n, e) for n in WAYLAND_PROTOCOLS for e in ["h", "c"]]

# Every generated file, by its path under native/src, so check-generated.py
# can compare Buck's with the committed copies (:generated).
GENERATED = (
    {f: ":metagen-out[%s]" % f for f in METAGEN_OUTPUTS} |
    {f: ":shaders[%s]" % f for f in SHADER_OUTPUTS} |
    {SIDEBAR_FIXTURE: ":sidebar-fixture[%s]" % SIDEBAR_FIXTURE}
)

def _collect(outputs):
    return " ".join(["--collect " + f for f in outputs])

def targets():
    # Every source the unity build includes is a "header": the build is one
    # translation unit that #includes .c files by path from native/src.
    native_sources = native.glob(
        ["native/src/**/*.c", "native/src/**/*.h", "native/src/**/*.mdesk"],
        exclude = ["native/src/**/generated/**"],
    )

    # --- metagen ------------------------------------------------------------
    native.cxx_binary(
        name = "metagen",
        srcs = ["native/src/metagen/metagen_main.c"],
        headers = native_tree(native_sources),
        header_namespace = "",
        compiler_flags = C_FLAGS + select({
            "DEFAULT": ["-O0", "-DBUILD_DEBUG=1"],
            "prelude//os:windows": ["/Od", "/DBUILD_DEBUG=1"],
        }),
        linker_flags = select({
            "DEFAULT": [],
            "prelude//os:linux": LINUX_LIBS,
        }),
        link_style = "static",
    )

    native.genrule(
        name = "metagen-out",
        # The fonts and icon shell.mdesk embeds (@embed_file "../data/...").
        srcs = native.glob(["native/src/**/*.mdesk", "data/*.ttf", "data/*.png", "data/*.ico"]),
        outs = {f: [f] for f in METAGEN_OUTPUTS},
        default_outs = METAGEN_OUTPUTS,
        cmd = " ".join([
            STAGE,
            "--put $(exe :metagen)=build/metagen.exe",
            "--cwd build",
            "--collect-root native/src",
            _collect(METAGEN_OUTPUTS),
            "-- {tree}/build/metagen.exe",
        ]),
        visibility = ["PUBLIC"],
    )

    # --- shaders --------------------------------------------------------------
    # tools/generate-shaders.py with its pinned tools (toolchains//:slang,
    # toolchains//:spirv-cross), which it checks, as one action.
    native.genrule(
        name = "shaders",
        srcs = native.glob(["native/src/shaders/*.slang", "native/src/effects/*.slang"]) + [
            "tools/generate-shaders.py",
            "tools/check-shader-reflection.py",
        ],
        outs = {f: [f] for f in SHADER_OUTPUTS},
        default_outs = SHADER_OUTPUTS,
        cmd = " ".join([
            STAGE,
            "--path SLANGC=$(location toolchains//:slang)/bin/slangc",
            "--path SPIRV_CROSS=$(exe toolchains//:spirv-cross)",
            "--mkdir native/src/shaders/generated",
            "--mkdir native/src/effects/generated",
            "--mkdir tmp",
            "--collect-root native/src",
            _collect(SHADER_OUTPUTS),
            "-- {python} {tree}/tools/generate-shaders.py",
        ]),
        visibility = ["PUBLIC"],
    )

    # --- the other generated sources --------------------------------------------
    native.genrule(
        name = "sidebar-fixture",
        srcs = native.glob(["data/sidebar/**"]) + ["tools/embed-sidebar-fixture.py"],
        outs = {SIDEBAR_FIXTURE: [SIDEBAR_FIXTURE]},
        default_outs = [SIDEBAR_FIXTURE],
        cmd = " ".join([
            STAGE,
            "--mkdir native/src/uishell/generated",
            "--collect-root native/src",
            "--collect " + SIDEBAR_FIXTURE,
            "-- {python} {tree}/tools/embed-sidebar-fixture.py",
        ]),
    )

    # The Wayland window manager's protocol code, from the host's protocol XML
    # and wayland-scanner.
    native.genrule(
        name = "wayland-protocols",
        srcs = ["tools/wayland-include.py"],
        outs = {f: [f] for f in WAYLAND_OUTPUTS},
        default_outs = WAYLAND_OUTPUTS,
        cmd = " ".join([
            STAGE,
            "--collect-root build/generated",
            _collect(WAYLAND_OUTPUTS),
            "-- {python} {tree}/tools/wayland-include.py",
        ]),
        target_compatible_with = ["prelude//os:linux"],
    )

    # Every generated source as one directory laid out as native/src, for
    # comparing with the committed copies (tools/check-generated.py).
    native.genrule(
        name = "generated",
        srcs = GENERATED,
        out = "src",
        cmd = "$(exe //buck2:stage) --collect-root . " + _collect(GENERATED.keys()) + " -- {python} -c pass",
        visibility = ["PUBLIC"],
    )

    # --- the native app -------------------------------------------------------
    for name, ffi in [("rust-c", ":wheelhouse-ffi")] + [("rust-c-" + prism, ":wheelhouse-ffi--" + prism) for prism in PRISM_APPS]:
        native.cxx_library(
            name = name,
            exported_headers = {
                "accesskit.h": "crates/wheelhouse-accesskit/include/accesskit.h",
                "ingress.h": "crates/wheelhouse-ingress/include/ingress.h",
                "wheelhouse.h": "crates/wheelhouse-ffi/include/wheelhouse.h",
                "window.h": "crates/wheelhouse-window/include/window.h",
            },
            header_namespace = "",
            exported_deps = [
                ffi,
                ":jackstay-libs",
                ":wheelhouse-ingress",
                ":wheelhouse-accesskit",
                ":wheelhouse-git-watcher",
                "//cleat:cleat-c",
                "//jackstay:jackstay-c",
                "//binnacle:binnacle-c",
            ] + select({"DEFAULT": [], "prelude//os:macos": [":wheelhouse-window"]}),
            target_compatible_with = [] if ffi == ":wheelhouse-ffi" else ["prelude//os:macos"],
        )

    # data/logo.rc: the executable's icon and manifest .
    # link.exe gets the .res itself, as build.bat gives it, not the prelude's
    # windows_resource object: link converts every .res in one cvtres run with
    # the manifest /MANIFEST:EMBED makes, while a cvtres object beside that
    # manifest is refused (LNK1241) or, writable, left in a second .rsrc
    # (LNK4078) where the loader never reads the manifest, and the app fails
    # to start without Common Controls 6 (0xC0000138).
    native.genrule(
        name = "logo",
        srcs = ["data/logo.rc", "data/logo.ico"],
        out = "logo.res",
        # msvc_tools' rc.bat names its paths from the project root, which a
        # genrule's directory is not: run_msvc_tool and rc.exe's json instead.
        cmd_exe = "$(exe prelude//toolchains/msvc:run_msvc_tool) $(location prelude//toolchains/msvc:msvc_tools[rc.exe][json]) /nologo /fo %OUT% %SRCDIR%\\data\\logo.rc",
        target_compatible_with = ["prelude//os:windows"],
    )

    native.export_file(
        name = "natvis",
        src = "native/src/natvis/base.natvis",
    )

    # The host's libraries, as a dependency so they come
    # after the objects that use them on ld's left-to-right search.
    native.cxx_library(
        name = "system-libs",
        exported_linker_flags = select({
            "DEFAULT": [],
            "prelude//os:linux": [
                "-lX11",
                "-lXext",
                "-lXrandr",
                "-lXrender",
                "-lGL",
                "-lEGL",
                "-lfreetype",
            ] + LINUX_LIBS,
        }),
    )

    # What Jackstay's Linux backend needs from the host, for every C link of
    # wheelhouse-ffi: Buck builds Jackstay with that backend, and the session
    # in wheelhouse-ffi reaches its PipeWire shim. --no-as-needed, so the library stays wherever
    # the link line puts it relative to the Rust archives that use it.
    native.cxx_library(
        name = "jackstay-libs",
        exported_linker_flags = select({
            "DEFAULT": [],
            "prelude//os:linux": ["-Wl,--push-state,--no-as-needed", "-lpipewire-0.3", "-Wl,--pop-state"],
        }),
    )

    app_headers = select({
        "DEFAULT": native_tree(native_sources, GENERATED),
        "prelude//os:linux": native_tree(native_sources, GENERATED | {f: ":wayland-protocols[%s]" % f for f in WAYLAND_OUTPUTS}),
    })
    linux_link = [
        "-L" + LINUX_SYSROOT + "/usr/lib/x86_64-linux-gnu",
        "-Wl,-rpath-link," + LINUX_SYSROOT + "/usr/lib/x86_64-linux-gnu",
    ] if LINUX_SYSROOT else []

    # wheelhouse-prism's overview draws through prism-overview, in Metal.
    for name, optimisation, rust, compatible in [
        ("wheelhouse", DEBUG_FLAGS, ":rust-c", []),
        ("wheelhouse-release", RELEASE_FLAGS, ":rust-c", []),
    ] + [
        ("wheelhouse-" + prism + suffix, optimisation + flags, ":rust-c-" + prism, ["prelude//os:macos"])
        for prism, flags in PRISM_APPS.items()
        for suffix, optimisation in [("", DEBUG_FLAGS), ("-release", RELEASE_FLAGS)]
    ]:
        native.cxx_binary(
            name = name,
            srcs = ["buck2/uishell_unity.c", "buck2/shell_embed_unity.c"],
            headers = app_headers,
            header_namespace = "",
            compiler_flags = C_FLAGS + optimisation + select({
                "DEFAULT": ["-DWHEELHOUSE_JACKSTAY=1", "-DWHEELHOUSE_ACCESSKIT=1"],
                "prelude//os:windows": ["/DWHEELHOUSE_JACKSTAY=1", "/DWHEELHOUSE_ACCESSKIT=1"],
            }) + select({
                "DEFAULT": [],
                "prelude//os:linux": LINUX_SYSTEM_INCLUDES,
            }),
            linker_flags = select({
                "prelude//os:linux": linux_link,
                "prelude//os:macos": MACOS_LINK_FLAGS,
                "prelude//os:windows": MSVC_LINK_FLAGS + ["/NATVIS:$(location :natvis)", "$(location :logo)"],
            }),
            # PIC: gcc links a PIE by default.
            link_style = "static_pic",
            deps = [rust, ":system-libs"],
            target_compatible_with = compatible,
            visibility = ["PUBLIC"],
        )

    # --- macOS: the bundle and the Swift driver --------------------------------
    # All of Wheelhouse.app but Tender, which goes in signed: native/package-mac.sh
    # adds it and signs the whole. docs/mac-app.md says what each part is for.
    native.genrule(
        name = "Wheelhouse.app",
        srcs = ["native/src/mac/uishell_Info.plist", "native/src/mac/uishell.icns"],
        out = "Wheelhouse.app",
        cmd = " && ".join([
            "mkdir -p $OUT/Contents/MacOS $OUT/Contents/Resources",
            "cp $SRCDIR/native/src/mac/uishell_Info.plist $OUT/Contents/Info.plist",
            "cp $SRCDIR/native/src/mac/uishell.icns $OUT/Contents/Resources/wheelhouse.icns",
        ] + ["cp $(location %s) $OUT/Contents/MacOS/%s" % (target, name) for name, target in MAC_PROGRAMS.items()] + [
            "chmod +x $OUT/Contents/MacOS/*",
        ]),
        target_compatible_with = ["prelude//os:macos"],
        visibility = ["PUBLIC"],
    )

    # The Jackstay native-surface driver tools/test-jackstay-native.py
    # compiles, unoptimised as that script builds it.
    native.genrule(
        name = "jackstay-native-driver",
        srcs = ["tools/jackstay-native-driver.swift"],
        out = "jackstay-native-driver",
        cmd = "/usr/bin/xcrun swiftc $SRCDIR/tools/jackstay-native-driver.swift -o $OUT",
        target_compatible_with = ["prelude//os:macos"],
    )

    # The process whose frames it shows and whose input it counts, on Jackstay's own library.
    native.cxx_binary(
        name = "jackstay-native-source",
        srcs = ["tools/jackstay-native-source.c"],
        compiler_flags = ["-Wall", "-Wextra", "-Werror"],
        linker_flags = select({
            "DEFAULT": [],
            "prelude//os:macos": MACOS_LINK_FLAGS,
        }),
        link_style = "static_pic",
        deps = ["//jackstay:jackstay", "//jackstay:jackstay-c"],
        target_compatible_with = ["prelude//os:macos"],
    )

    # --- Windows: the bundled ConPTY beside the executable ---------------------
    # Cleat loads conpty.dll only from the host executable's directory, and
    # only with OpenConsole.exe beside it; otherwise panes fall back to the
    # inbox ConPTY, which drops Kitty graphics (cleat ADR 0006).
    for suffix in ["", "-release"]:
        native.genrule(
            name = "wheelhouse-windows" + suffix,
            out = "wheelhouse",
            cmd = " ".join([
                STAGE,
                "--put $(location :wheelhouse{})=wheelhouse.exe".format(suffix),
                "--put $(location //cleat:conpty)/runtimes/win-x64/native/conpty.dll=conpty.dll",
                "--put $(location //cleat:conpty)/build/native/runtimes/x64/OpenConsole.exe=OpenConsole.exe",
                "--put $(location //cleat:conpty-licence)=conpty-LICENSE.txt",
                # Cleat links Ghostty's DLL on Windows, so its DLL goes beside the app.
                "--put $(location //cleat/ghostty:ghostty-vt-install[dll])=ghostty-vt.dll",
                _collect(WINDOWS_APP_FILES),
                "-- {python} -c pass",
            ]),
            target_compatible_with = ["prelude//os:windows"],
            visibility = ["PUBLIC"],
        )

    checks()
    web()
    native_checks(struct(
        stage = STAGE,
        headers = app_headers,
        c_flags = C_FLAGS,
        linux_includes = LINUX_SYSTEM_INCLUDES,
        linux_link = linux_link + LINUX_LIBS,
        macos_link = MACOS_LINK_FLAGS,
        windows_link = MSVC_LINK_FLAGS,
        windows_app_files = WINDOWS_APP_FILES,
    ))

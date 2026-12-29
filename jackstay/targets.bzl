"""Jackstay's hand-written Buck targets; the generated BUCK calls `targets()`.

    //jackstay:jackstay-c             the C ABI: the headers beside the library
    //jackstay:smoke-swift            the C ABI imported by a Swift program (macOS)
    //jackstay:capture-viewer-sdl     the SDL reference viewer (Linux, macOS)
    //jackstay:capture-viewer-d3d11   the D3D11 reference viewer (Windows)
    //jackstay:smoke-viewer           the viewer's offline smoke (SDL dummy driver)
    //jackstay:smoke-viewer-d3d11     scripts/smoke-viewer.ps1 against d3d11_source
    //jackstay:viewer-*               the viewer's contract and process tests
    //jackstay:abi-*                  the public headers under cc and Zig 0.16.0

The viewers and their tests link Jackstay as the Rust library (static), as
Wheelhouse does, rather than the cdylib CMake linked.
"""

load("//buck2/script_test:defs.bzl", "script_test")

# The tree's Linux sysroot (.buckconfig.local), where SDL2's development files
# are unpacked instead of installed in /usr; unset on CI's runners.
LINUX_SYSROOT = read_config("wheelhouse", "linux_sysroot", "")

SYSROOT_LIB = LINUX_SYSROOT + "/usr/lib/x86_64-linux-gnu"
# libpulse (SDL2's) finds its private libpulsecommon through a RUNPATH under
# /usr, so the sysroot's copy is named at link time and, below, at run time.
SYSROOT_LIB_FLAGS = [
    "-L" + SYSROOT_LIB,
    "-Wl,-rpath-link," + SYSROOT_LIB,
    "-Wl,-rpath-link," + SYSROOT_LIB + "/pulseaudio",
] if LINUX_SYSROOT else []

# Tests see only the environment they declare, so they name the sysroot's
# libraries themselves.
SYSROOT_TEST_ENV = select({
    "DEFAULT": [],
    "prelude//os:linux": ["--env", "LD_LIBRARY_PATH={}:{}/pulseaudio".format(SYSROOT_LIB, SYSROOT_LIB)] if LINUX_SYSROOT else [],
})

VIEWER_DIR = "tools/capture-viewer-sdl/"

# pkg-config's `sdl2` flags. macOS: Homebrew's sdl2 on the arm64 runners, as
# the unix job installed it.
SDL_CFLAGS = select({
    "prelude//os:linux": [
        "-isystem",
        LINUX_SYSROOT + "/usr/include/SDL2",
        # SDL_config.h includes <SDL2/_real_SDL_config.h> from the multiarch
        # directory, which gcc searches only under its own root.
        "-isystem",
        LINUX_SYSROOT + "/usr/include/x86_64-linux-gnu",
        "-D_REENTRANT",
    ] if LINUX_SYSROOT else ["-isystem", "/usr/include/SDL2", "-D_REENTRANT"],
    "prelude//os:macos": ["-I/opt/homebrew/include/SDL2", "-D_THREAD_SAFE"],
    "DEFAULT": [],
})

SDL_LDFLAGS = select({
    "prelude//os:linux": SYSROOT_LIB_FLAGS + ["-lSDL2"],
    "prelude//os:macos": ["-L/opt/homebrew/lib", "-lSDL2"],
    "DEFAULT": [],
})

# Native libraries the Rust library needs once a C linker links it (its build
# script's rustc-link-lib lines reach only rustc's links): Rust std's on
# Linux, backend-macos's frameworks on macOS.
RUST_LINK_FLAGS = select({
    "prelude//os:linux": SYSROOT_LIB_FLAGS + ["-lpthread", "-lm", "-ldl", "-lrt"],
    "prelude//os:macos": [
        "-lm",
        "-framework",
        "Foundation",
        "-framework",
        "Metal",
        "-framework",
        "IOSurface",
        "-framework",
        "CoreFoundation",
    ],
    "DEFAULT": [],
})

# CMake's C_STANDARD 11 with its default extensions.
C_FLAGS = ["-std=gnu11"]
WARNINGS = ["-Wall", "-Wextra", "-Werror"]

UNIX = ["prelude//os:linux", "prelude//os:macos"]

HEADERS = ["capture_transfer.h", "jackstay_ring.h", "jackstay_input.h", "jackstay_handshake.h", "jackstay_audio.h", "jackstay_linked.h"]

# The viewer's headers by name, with its Objective-C sources, which the
# wrappers below include.
def _viewer_headers():
    return {h.split("/")[-1]: h for h in native.glob([VIEWER_DIR + "src/*.h", VIEWER_DIR + "src/*.m", VIEWER_DIR + "tests/*.m"])}

OBJC = ["metal_present", "viewer_native_scroll", "metal_present_smoke"]

# The tree's C toolchain (toolchains//:cxx, the prelude's system_cxx_toolchain)
# has no Objective-C compiler, so a `.m` source fails analysis. Each `.m` is
# compiled through a one-line C file that includes it, as Objective-C with
# ARC, which the present shim relies on (__bridge_retained/__bridge_transfer).
OBJC_FLAGS = ["-x", "objective-c", "-fobjc-arc"]

def _objc_srcs(stems):
    return [(":objc-" + stem, OBJC_FLAGS) for stem in stems]

def _c_program(name, srcs, sdl = False, warnings = True, defines = [], raw_headers = [], macos_srcs = [], macos_link = []):
    """One of the SDL viewer's programs, as CMakeLists.txt built it."""
    native.cxx_binary(
        name = name,
        srcs = [VIEWER_DIR + s for s in srcs] + select({
            "DEFAULT": [],
            "prelude//os:macos": _objc_srcs(macos_srcs),
        }),
        headers = _viewer_headers(),
        header_namespace = "",
        raw_headers = [VIEWER_DIR + h for h in raw_headers],
        compiler_flags = C_FLAGS + (WARNINGS if warnings else []) + ["-D" + d for d in defines],
        linker_flags = select({
            "DEFAULT": [],
            "prelude//os:macos": macos_link,
        }),
        link_style = "static_pic",
        # Libraries as dependencies, so ld sees them after the objects.
        deps = [":jackstay-c"] + ([":sdl2"] if sdl else []) + [":native-libs"],
        # Any of these (target_compatible_with would require all).
        compatible_with = UNIX,
        visibility = ["PUBLIC"],
    )

def _check(name, cmd, timeout, env = {}, fail = False, expect = None, quiet = False, zig_cache = None, srcs = [], compatible = UNIX):
    """A test that runs `cmd` under scripts/check-command.py, on any of the
    `compatible` OSes."""
    flags = ["--timeout", str(timeout)]
    for key, value in env.items():
        flags += ["--env", key + "=" + value]
    if fail:
        flags.append("--fail")
    if expect:
        flags += ["--expect", expect]
    if quiet:
        flags.append("--quiet")
    if zig_cache:
        flags += ["--zig-cache", "$(location {})".format(zig_cache)]
    script_test(
        name = name,
        cmd = ["{python}", "scripts/check-command.py"] + flags + SYSROOT_TEST_ENV + ["--"] + cmd,
        srcs = ["scripts/check-command.py"] + srcs,
        compatible_with = compatible,
    )

def targets():
    # Jackstay's cdylib under the install name Swift programs link
    # and check (scripts/smoke-swift.sh, luchs's helper). Buck names it after its target
    # (lib<package>_<name>), so set the id and re-sign ad hoc: changing a
    # load command invalidates the linker's signature, which arm64 requires
    # (install_name_tool(1), codesign(1)).
    native.genrule(
        name = "libjackstay",
        out = "libjackstay.dylib",
        cmd = " && ".join([
            "cp $(location :jackstay[cdylib]) $OUT",
            "chmod u+w $OUT",
            "/usr/bin/xcrun install_name_tool -id @rpath/libjackstay.dylib $OUT",
            "/usr/bin/xcrun codesign --force --sign - $OUT",
        ]),
        target_compatible_with = ["prelude//os:macos"],
        visibility = ["PUBLIC"],
    )

    script_test(
        name = "smoke-swift",
        cmd = ["scripts/smoke-swift.sh", "$(location :libjackstay)", "$(location :jackstay-example-swift_writer_export)"],
        srcs = ["scripts/smoke-swift.sh"] + native.glob(["scripts/swift/**", "crates/jackstay/include/**"]),
        target_compatible_with = ["prelude//os:macos"],
        visibility = ["PUBLIC"],
    )

    # The frame description and the linked hand-over, as a browser and an
    # iPhone client build them. The iOS one is a library only, so any host can
    # build it.
    native.configured_alias(
        name = "frame-wasm32",
        actual = ":jackstay-frame[static]",
        platform = "toolchains//wasm32:wasm32",
    )
    native.configured_alias(
        name = "frame-ios",
        actual = ":jackstay-frame[static]",
        platform = "toolchains//ios:ios",
    )

    # The C ABI Wheelhouse's native app links: the headers beside the library.
    native.cxx_library(
        name = "jackstay-c",
        exported_headers = {h.removeprefix("crates/jackstay/include/"): h for h in native.glob(["crates/jackstay/include/*.h"])},
        header_namespace = "",
        exported_deps = [":jackstay"],
        visibility = ["PUBLIC"],
    )

    # The include directory as one tree, module.modulemap included: luchs's
    # Swift helper imports it as a Clang module.
    native.filegroup(
        name = "c-headers",
        srcs = {h.removeprefix("crates/jackstay/include/"): h for h in native.glob(["crates/jackstay/include/*"])},
        visibility = ["PUBLIC"],
    )

    native.cxx_library(
        name = "sdl2",
        exported_preprocessor_flags = SDL_CFLAGS,
        exported_linker_flags = SDL_LDFLAGS,
        compatible_with = UNIX,
    )

    native.cxx_library(
        name = "native-libs",
        exported_linker_flags = RUST_LINK_FLAGS,
        compatible_with = UNIX,
    )

    # --- the SDL reference viewer and its test programs (Linux, macOS) --------
    for stem in OBJC:
        native.genrule(
            name = "objc-" + stem,
            out = stem + ".objc.c",
            cmd = "echo '#include \"{}.m\"' > $OUT".format(stem),
            target_compatible_with = ["prelude//os:macos"],
        )
    _c_program(
        name = "capture-viewer-sdl",
        srcs = ["src/main.c", "src/viewer_audio.c", "src/viewer_input.c", "src/viewer_affordances.c", "src/viewer_scroll.c", "src/viewer_navigation.c"],
        sdl = True,
        warnings = False,
        macos_srcs = ["metal_present", "viewer_native_scroll"],
        macos_link = ["-framework", "AppKit", "-lobjc", "-framework", "QuartzCore"],
    )
    _c_program(name = "cpu-setup-smoke", srcs = ["tests/cpu_setup_smoke.c"], defines = ["_POSIX_C_SOURCE=200809L", "_DARWIN_C_SOURCE"])
    # The input source on Windows too, for Wheelhouse's Jackstay acceptance
    # test there (abi-zig-windows-input-source compiles it for Windows).
    native.cxx_binary(
        name = "capture-input-source",
        srcs = [VIEWER_DIR + "src/input_source.c"],
        headers = _viewer_headers(),
        header_namespace = "",
        compiler_flags = select({
            "DEFAULT": C_FLAGS + WARNINGS + ["-D_DARWIN_C_SOURCE"],
            "prelude//os:windows": ["/std:c11", "/W4", "/WX"],
        }),
        linker_flags = select({
            "DEFAULT": [],
            # Rust std's native libraries, as for capture-viewer-d3d11.
            "prelude//os:windows": ["kernel32.lib", "ntdll.lib", "userenv.lib", "ws2_32.lib", "dbghelp.lib"],
        }),
        link_style = "static_pic",
        deps = [":jackstay-c"] + select({
            "DEFAULT": [":native-libs"],
            "prelude//os:windows": [],
        }),
        compatible_with = UNIX + ["prelude//os:windows"],
        visibility = ["PUBLIC"],
    )
    _c_program(name = "handshake-source-fixture", srcs = ["tests/handshake_source.c"])
    _c_program(name = "audio-contract", srcs = ["tests/audio.c", "src/viewer_audio.c"], sdl = True)
    _c_program(name = "audio-source-fixture", srcs = ["tests/audio_source.c"], defines = ["_DARWIN_C_SOURCE"])
    _c_program(
        name = "scroll-input-contract",
        srcs = ["tests/scroll_input.c", "src/viewer_input.c", "src/viewer_navigation.c"],
        sdl = True,
        macos_srcs = ["viewer_native_scroll"],
        macos_link = ["-framework", "AppKit", "-lobjc"],
    )
    _c_program(name = "window-presentation-contract", srcs = ["tests/window_presentation.c", "src/viewer_affordances.c", "src/viewer_scroll.c", "src/viewer_navigation.c"], sdl = True)
    _c_program(name = "cursor-contract", srcs = ["tests/cursor.c", "src/viewer_scroll.c", "src/viewer_navigation.c"], sdl = True, raw_headers = ["src/viewer_affordances.c"])
    _c_program(name = "scroll-geometry-contract", srcs = ["tests/scroll_geometry.c", "src/viewer_scroll.c"], sdl = True)
    _c_program(name = "navigation-contract", srcs = ["tests/navigation.c", "src/viewer_navigation.c", "src/viewer_affordances.c", "src/viewer_scroll.c"], sdl = True)
    _c_program(name = "navigation-send-contract", srcs = ["tests/navigation_send.c"], sdl = True, raw_headers = ["src/viewer_navigation.c"])
    _c_program(
        name = "input-close-contract",
        srcs = ["tests/input_close.c", "src/viewer_navigation.c"],
        sdl = True,
        raw_headers = ["src/viewer_input.c"],
        macos_srcs = ["viewer_native_scroll"],
        macos_link = ["-framework", "AppKit", "-lobjc"],
    )
    _c_program(name = "scroll-self-test-contract", srcs = ["tests/scroll_self_test.c"], sdl = True)

    # The Metal presenter on a real device: a manual hardware check, never a
    # test (it does not create capture sources or prove frame ordering).
    native.cxx_binary(
        name = "metal-presenter-smoke",
        srcs = _objc_srcs(["metal_present_smoke", "metal_present"]),
        headers = _viewer_headers(),
        header_namespace = "",
        linker_flags = ["-framework", "QuartzCore"],
        deps = [":jackstay-c", ":native-libs"],
        target_compatible_with = ["prelude//os:macos"],
    )

    # jackstay-producer's examples the toolkit process tests run.
    for example in ["minimal", "scroll", "navigation"]:
        native.rust_binary(
            name = "producer-example-" + example,
            srcs = ["crates/jackstay-producer/examples/{}.rs".format(example)],
            crate = example,
            crate_root = "crates/jackstay-producer/examples/{}.rs".format(example),
            edition = "2024",
            # backend-linux links PipeWire, from the sysroot where one is set.
            linker_flags = select({
                "DEFAULT": [],
                "prelude//os:linux": SYSROOT_LIB_FLAGS,
            }),
            deps = [":jackstay", ":jackstay-producer"],
            # wheelhouse's Jackstay acceptance test drives the navigation one.
            visibility = ["PUBLIC"],
        )

    # --- the viewer's tests (CMakeLists.txt's CTest cases) ---------------------
    viewer = "$(location :capture-viewer-sdl)"
    dummy = {"SDL_VIDEODRIVER": "dummy"}

    # scripts/smoke-viewer.sh's run, and CTest's synthetic_c_abi.
    _check("smoke-viewer", [viewer, "--frames", "30"], 15, env = dummy, expect = "acquired_frames=30")
    _check("viewer-delayed-cpu-acquisition", [viewer, "--frames", "3", "--hold-ms", "25"], 15, env = dummy, expect = "acquired_frames=3")
    _check("viewer-unsupported-native", [viewer, "--native", "--frames", "1"], 5, fail = True, compatible = ["prelude//os:linux"])
    _check("viewer-cross-process-cpu-setup", ["$(location :cpu-setup-smoke)"], 20)
    _check("viewer-missing-cpu-socket-argument", [viewer, "--cpu-socket"], 5, fail = True)
    _check("viewer-conflicting-cpu-source", [viewer, "--cpu-socket", "/unused", "--porthole-socket", "/unused"], 5, fail = True)
    _check("viewer-cpu-socket", ["$(location :cpu-setup-smoke)", "--viewer", viewer], 20, env = dummy, expect = "acquired_frames=3")
    for contract in ["audio-contract", "scroll-input-contract", "window-presentation-contract", "cursor-contract", "scroll-geometry-contract", "navigation-contract", "navigation-send-contract", "input-close-contract", "scroll-self-test-contract"]:
        _check(
            "viewer-" + contract,
            ["$(location :{})".format(contract)],
            # CTest gave the audio contract 30 s on an otherwise idle runner;
            # beside a test per core one run took longer (8 s and 13 s in two
            # others).
            90 if contract == "audio-contract" else 10,
            env = {} if contract == "audio-contract" else dummy,
        )

    # (test, script, source program, timeout): the process tests, each script
    # given its source and the viewer.
    for name, script, source, timeout in [
        ("viewer-cooperative-input", "input_processes.py", ":capture-input-source", 20),
        ("viewer-handshake-affordances", "handshake_processes.py", ":handshake-source-fixture", 30),
        ("viewer-audio-processes", "audio_processes.py", ":audio-source-fixture", 30),
        ("viewer-typing-input", "typing_processes.py", ":capture-input-source", 30),
        ("viewer-toolkit", "toolkit_processes.py", ":producer-example-minimal", 90),
        ("viewer-scroll-toolkit", "scroll_processes.py", ":producer-example-scroll", 90),
        ("viewer-navigation-toolkit", "navigation_processes.py", ":producer-example-navigation", 90),
    ]:
        _check(
            name,
            ["{python}", VIEWER_DIR + "tests/" + script, "$(location {})".format(source), viewer],
            timeout,
            srcs = [VIEWER_DIR + "tests/" + script],
        )

    # --- the D3D11 reference viewer (Windows) ----------------------------------
    native.cxx_binary(
        name = "capture-viewer-d3d11",
        srcs = ["tools/capture-viewer-d3d11/src/main.c"],
        compiler_flags = ["/std:c11", "/W4", "/WX", "/D_CRT_SECURE_NO_WARNINGS"],
        linker_flags = [
            "d3d11.lib",
            "dxgi.lib",
            "d3dcompiler.lib",
            "dxguid.lib",
            "user32.lib",
            # Rust std's native libraries (`rustc --print native-static-libs`
            # on x86_64-pc-windows-msvc), as //wheelhouse:wheelhouse names them.
            "kernel32.lib",
            "ntdll.lib",
            "userenv.lib",
            "ws2_32.lib",
            "dbghelp.lib",
        ],
        deps = [":jackstay-c"],
        target_compatible_with = ["prelude//os:windows"],
        visibility = ["PUBLIC"],
    )

    # The synthetic D3D11 source smoke-viewer.ps1 serves the viewer from.
    native.rust_binary(
        name = "d3d11-source",
        srcs = ["crates/jackstay/examples/d3d11_source.rs", "crates/jackstay/tests/support/window.rs"],
        crate = "d3d11_source",
        crate_root = "crates/jackstay/examples/d3d11_source.rs",
        edition = "2024",
        deps = [":jackstay", "//third-party:windows"],
        target_compatible_with = ["prelude//os:windows"],
        # Wheelhouse's Jackstay acceptance test serves its D3D11 modes from it.
        visibility = ["PUBLIC"],
    )

    # The workflow's `smoke-viewer.ps1 -Frames 30`, on the runner's default
    # adapter (typically only the Basic Render Driver).
    script_test(
        name = "smoke-viewer-d3d11",
        cmd = [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            "scripts/smoke-viewer.ps1",
            "-Frames",
            "30",
            "-Viewer",
            "$(location :capture-viewer-d3d11)",
            "-SourceExe",
            "$(location :d3d11-source)",
        ],
        srcs = ["scripts/smoke-viewer.ps1"],
        target_compatible_with = ["prelude//os:windows"],
    )

    # --- the public headers: cc and Zig 0.16.0 (the abi job) -------------------
    linux = ["prelude//os:linux"]
    include = "crates/jackstay/include/"
    headers = [include + h for h in HEADERS]
    for h in HEADERS:
        stem = h.removesuffix(".h").removeprefix("jackstay_")
        _check("abi-cc-" + stem, ["cc", "-std=c11", "-fsyntax-only", include + h], 60, srcs = headers, compatible = linux)
    smoke = "crates/jackstay/src/native/c_abi_header_smoke.c"
    _check("abi-cc-header-smoke", ["cc", "-std=c11", "-I", include, "-fsyntax-only", smoke], 60, srcs = headers + [smoke], compatible = linux)

    # A linked source needs the header alone.
    linked = "crates/jackstay/src/native/c_linked_source.c"
    _check("abi-cc-linked-source", ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", include, "-c", linked, "-o", "{tmp}/linked.o"], 60, srcs = headers + [linked], compatible = linux)

    zig = "$(location toolchains//:zig-dist)/zig"
    windows_cc = [zig, "cc", "-target", "x86_64-windows-gnu", "-std=c11"]

    # (test, extra flags, source): Windows declarations (HANDLE setup objects,
    # Local Endpoint setup), the ABI 0.10 D3D11 entry points of a
    # backend-windows build, the D3D11 viewer, the reference source's Local
    # Endpoint mode, and the playback contract tests/playback_ffi.rs runs.
    for name, flags, source in [
        ("abi-zig-windows-header-smoke", ["-Wall", "-Werror"], smoke),
        ("abi-zig-windows-backend-header-smoke", ["-Wall", "-Werror", "-DJACKSTAY_BACKEND_WINDOWS"], smoke),
        ("abi-zig-windows-viewer-d3d11", ["-Wall", "-Wextra", "-Werror"], "tools/capture-viewer-d3d11/src/main.c"),
        ("abi-zig-windows-input-source", ["-Wall", "-Wextra", "-Werror"], VIEWER_DIR + "src/input_source.c"),
        ("abi-zig-windows-playback-contract", ["-Wall", "-Wextra", "-Werror"], "crates/jackstay/src/native/c_playback_contract.c"),
    ]:
        _check(
            name,
            windows_cc + flags + ["-I", include, "-c", source, "-o", "{tmp}/out.obj"],
            120,
            srcs = headers + [source],
            compatible = linux,
        )
    # Zig compiles its C translator the first time it is asked to translate:
    # 47 s of CPU, and minutes on a busy runner (#5076). That is a build step,
    # not part of a check, which then takes under a second.
    native.genrule(
        name = "zig-translate-cache",
        srcs = {"zig": "toolchains//:zig-dist"},
        out = "zig-cache",
        cmd = "echo > $TMP/empty.h && ZIG_GLOBAL_CACHE_DIR=$OUT ZIG_LOCAL_CACHE_DIR=$TMP/local $SRCDIR/zig/zig translate-c -lc $TMP/empty.h > $TMP/empty.zig",
        target_compatible_with = linux,
    )
    for h in HEADERS:
        stem = h.removesuffix(".h").removeprefix("jackstay_")
        _check("abi-zig-translate-" + stem, [zig, "translate-c", "-lc", include + h], 60, quiet = True, zig_cache = ":zig-translate-cache", srcs = headers, compatible = linux)

"""Wheelhouse's native app checks under Buck2 (#5004): what the native job of the
former wheelhouse-build.yml ran against the app native/build.sh and build.bat
built, now against Buck's app.

targets.bzl's `targets()` calls `native_checks()`.

    //wheelhouse:app-tree      the app in build/, with the font fixtures glyph_raster
                               reads from <app dir>/../native/src beside it
    //wheelhouse:native-libs   the core's and the ingress's cdylibs, named as Cargo
                               names them, for the ctypes tests
    //wheelhouse:*-harness     the C harnesses the tests run
    the rest                   the tests
"""

load("//buck2/script_test:defs.bzl", "script_test")

LINUX = ["prelude//os:linux"]
MACOS = ["prelude//os:macos"]
WINDOWS = ["prelude//os:windows"]
UNIX = LINUX + MACOS

# The app as the tests run it; Windows finds wheelhouse.exe from it too.
APP = "$(location :app-tree)/build/wheelhouse"
APP_EXE = APP + ".exe"

FONT_FIXTURES = ["native/src/font_cache/tests/fixtures/wheelhouse-test-%s.ttf" % f for f in ["colr", "sbix", "var"]]

# Software GL under Xvfb, as the native job set it.
SOFTWARE_GL = {"LIBGL_ALWAYS_SOFTWARE": "1"}

def _on(oses):
    """Compatibility with any one of `oses`."""
    return {"compatible_with": oses} if len(oses) > 1 else {"target_compatible_with": oses}

def _on_display(cmd):
    """`cmd` under Xvfb on Linux, as is elsewhere. The server doesn't reset when
    a test's last client leaves: the next one can find no display meanwhile."""
    return select({
        "DEFAULT": cmd,
        "prelude//os:linux": ["xvfb-run", "-a", "-s", "-screen 0 1280x1024x24 -noreset"] + cmd,
    })

def _run(name, cmd, oses, srcs = [], env = {}, **kwargs):
    script_test(name = name, cmd = cmd, srcs = srcs, env = env, **(_on(oses) | kwargs))

def _puts(pairs):
    return " ".join(["--put {}={} --collect {}".format(src, dst, dst) for src, dst in pairs])

def native_checks(build):
    """`build`: what targets.bzl builds the app with (stage, headers,
    c_flags, linux_includes, linux_link, macos_link, windows_link,
    windows_app_files)."""

    # --- what the tests run ---------------------------------------------------
    native.genrule(
        name = "app-tree",
        srcs = FONT_FIXTURES,
        out = "app",
        cmd = select({
            "DEFAULT": " ".join([build.stage, _puts([("$(location :wheelhouse)", "build/wheelhouse")])]),
            "prelude//os:windows": " ".join([build.stage, _puts([
                ("$(location :wheelhouse-windows)/" + f, "build/" + f)
                for f in build.windows_app_files
            ])]),
        }) + " " + " ".join(["--collect " + f for f in FONT_FIXTURES]) + " -- {python} -c pass",
    )

    native.genrule(
        name = "native-libs",
        out = "lib",
        # tools/test-ingress.py runs the git watcher from beside them, on Unix.
        cmd = build.stage + " " + select({
            "DEFAULT": _puts([
                ("$(location :wheelhouse-ffi[cdylib])", "libwheelhouse_ffi.so"),
                ("$(location :wheelhouse-ingress[cdylib])", "libwheelhouse_ingress.so"),
                ("$(location :wheelhouse-git-watcher-bin-wheelhouse-git-watcher)", "wheelhouse-git-watcher"),
            ]),
            "prelude//os:macos": _puts([
                ("$(location :wheelhouse-ffi[cdylib])", "libwheelhouse_ffi.dylib"),
                ("$(location :wheelhouse-ingress[cdylib])", "libwheelhouse_ingress.dylib"),
                ("$(location :wheelhouse-git-watcher-bin-wheelhouse-git-watcher)", "wheelhouse-git-watcher"),
            ]),
            "prelude//os:windows": _puts([
                ("$(location :wheelhouse-ffi[cdylib])", "wheelhouse_ffi.dll"),
                ("$(location :wheelhouse-ingress[cdylib])", "wheelhouse_ingress.dll"),
            ]),
        }) + " -- {python} -c pass",
    )

    # --- the app's own diagnostics ----------------------------------------------
    _run("jackstay-geometry", [APP, "--jackstay_geometry_diagnostics"], UNIX + WINDOWS)
    _run("terminal-clipboard", [APP, "--terminal_clipboard_diagnostics"], UNIX)
    _run(
        "section-placement",
        ["{python}", "tools/test-section-placement.py", APP],
        UNIX + WINDOWS,
        srcs = ["tools/test-section-placement.py", "data/sidebar/daily-driver.kdl"],
    )

    # tools/test-x11-popup.py's X11 client, built here rather than by the test.
    native.cxx_binary(
        name = "x11-popup-driver",
        srcs = ["tools/x11-popup-driver.c"],
        compiler_flags = ["-Wall", "-Wextra", "-Werror"] + build.linux_includes,
        linker_flags = build.linux_link,
        # -lX11 after the object, on ld's left-to-right search.
        deps = [":system-libs"],
        target_compatible_with = LINUX,
    )
    ui_srcs = native.glob(["ci/run-ui-diagnostics.py", "ci/ui-diagnostics.toml", "tools/**", "data/**"])
    _run(
        "ui-diagnostics",
        select({
            "prelude//os:linux": ["{python}", "ci/run-ui-diagnostics.py", "--os", "linux", "--binary", APP],
            "prelude//os:macos": ["{python}", "ci/run-ui-diagnostics.py", "--os", "macos", "--binary", APP],
            "prelude//os:windows": ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                                    "tools/run-windows-diagnostics.ps1", "-Exe", APP_EXE],
        }),
        UNIX + WINDOWS,
        srcs = ui_srcs,
        # The macOS list's remote- and shared-terminal checks drive a Cleat
        # daemon.
        env = select({
            "DEFAULT": SOFTWARE_GL,
            "prelude//os:linux": SOFTWARE_GL | {"WHEELHOUSE_X11_DRIVER": "$(location :x11-popup-driver)"},
            "prelude//os:macos": {"WHEELHOUSE_CLEAT_BIN": "$(location //cleat:cleat-bin-cleat)"},
        }),
    )

    # The same over rigging-window's window manager, until it is the Mac's only one.
    _run(
        "ui-diagnostics-rigging",
        ["{python}", "ci/run-ui-diagnostics.py", "--os", "macos", "--binary", APP],
        MACOS,
        srcs = ui_srcs,
        env = {"WHEELHOUSE_CLEAT_BIN": "$(location //cleat:cleat-bin-cleat)", "WHEELHOUSE_WINDOW_MANAGER": "rigging"},
    )

    # --- the core's C ABI from Python (ctypes), and the app over ingress --------
    _run(
        "native-sidebar",
        ["{python}", "tools/test-native-sidebar.py", "$(location :wheelhouse-ffi[cdylib])"],
        UNIX,
        srcs = ["tools/test-native-sidebar.py", "data/sidebar/daily-driver.kdl", "data/sidebar/fixture.jsonl",
                "native/src/uishell/uishell_sidebar_chips.h"],
    )
    app_env = SOFTWARE_GL | {"WHEELHOUSE_TEST_BINARY": APP}
    _run(
        "ingress",
        _on_display(["{python}", "tools/test-ingress.py", "$(location :native-libs)"]),
        UNIX + WINDOWS,
        srcs = ["tools/test-ingress.py", "tools/ingress-pipe.py", "tools/png.py", "tools/workspace_seed.py"],
        env = app_env,
    )
    # It moves the X pointer and types.
    _run(
        "open-table",
        _on_display(["{python}", "tools/test-open-table.py"]),
        LINUX,
        srcs = ["tools/test-open-table.py", "tools/served_app.py", "tools/workspace_seed.py", "data/sidebar/daily-driver.kdl",
                "crates/wheelhouse-tables-http/tests/data/flotilla-tables.json"],
        env = app_env | {"FAKE_TABLES": "$(location //binnacle:binnacle-testkit-bin-fake-tables)"},
    )
    _run(
        "home",
        _on_display(["{python}", "tools/test-home.py"]),
        LINUX,
        srcs = ["tools/test-home.py", "tools/served_app.py", "tools/workspace_seed.py", "data/sidebar/daily-driver.kdl"],
        env = app_env | {"FAKE_TABLES": "$(location //binnacle:binnacle-testkit-bin-fake-tables)"},
    )
    _run(
        "start-in-place",
        _on_display(["{python}", "tools/test-start-in-place.py"]),
        LINUX,
        srcs = ["tools/test-start-in-place.py", "tools/served_app.py", "tools/workspace_seed.py", "data/sidebar/daily-driver.kdl"],
        env = app_env | {
            "FAKE_TABLES": "$(location //binnacle:binnacle-testkit-bin-fake-tables)",
            "FEARNOUGHT": "$(location //fearnought:fearnought-bin-fearnought)",
        },
    )
    _run(
        "backgrounds",
        _on_display(["{python}", "tools/test-backgrounds.py"]),
        LINUX,
        srcs = ["tools/test-backgrounds.py", "tools/served_app.py", "tools/png.py", "tools/workspace_seed.py", "data/sidebar/daily-driver.kdl"],
        env = app_env,
    )
    _run(
        "tool-strip",
        _on_display(["{python}", "tools/test-tool-strip.py"]),
        LINUX,
        srcs = ["tools/test-tool-strip.py", "tools/served_app.py", "tools/workspace_seed.py", "data/sidebar/daily-driver.kdl"],
        env = app_env | {
            "FAKE_TABLES": "$(location //binnacle:binnacle-testkit-bin-fake-tables)",
            "FEARNOUGHT": "$(location //fearnought:fearnought-bin-fearnought)",
        },
    )
    _run("table-startup", _on_display(["{python}", "tools/test-table-startup.py"]), UNIX + WINDOWS,
         srcs = ["tools/test-table-startup.py"], env = app_env)
    _run("fresh-sidebar", _on_display(["{python}", "tools/test-fresh-sidebar.py"]), UNIX + WINDOWS,
         srcs = ["tools/test-fresh-sidebar.py"], env = app_env)

    # --- Jackstay media and input --------------------------------------------------
    # Wheelhouse's consumer against Jackstay's reference source and navigation
    # producer, over Local Endpoints; on Windows also against Jackstay's
    # d3d11_source (import, and read back on an adapter mismatch or without a
    # renderer device).
    native.cxx_binary(
        name = "jackstay-session-harness",
        srcs = ["tools/test-jackstay-session.c"],
        headers = build.headers,
        header_namespace = "",
        compiler_flags = build.c_flags + select({
            "DEFAULT": ["-O0", "-DBUILD_DEBUG=1"],
            "prelude//os:windows": ["/Od", "/DBUILD_DEBUG=1"],
        }),
        linker_flags = select({
            "prelude//os:linux": build.linux_link,
            "prelude//os:macos": build.macos_link,
            # Rust std's libraries, for the statically linked session.
            "prelude//os:windows": build.windows_link,
        }),
        link_style = "static_pic",
        # The session is in wheelhouse-ffi; Jackstay's headers come with jackstay-c.
        deps = [":wheelhouse-ffi", ":jackstay-libs", "//jackstay:jackstay-c"],
        compatible_with = UNIX + WINDOWS,
    )
    jackstay_cmd = ["{python}", "tools/test-jackstay.py",
                    "--consumer", "$(location :jackstay-session-harness)",
                    "--source", "$(location //jackstay:capture-input-source)",
                    "--navigation", "$(location //jackstay:producer-example-navigation)"]
    _run(
        "jackstay",
        select({
            "DEFAULT": ["xvfb-run", "-a"] + jackstay_cmd + ["--ui-binary", APP],
            "prelude//os:macos": jackstay_cmd + ["--ui-binary", APP],
            "prelude//os:windows": jackstay_cmd + ["--ui-binary", APP_EXE,
                                                   "--d3d11-source", "$(location //jackstay:d3d11-source)"],
        }),
        UNIX + WINDOWS,
        srcs = ["tools/test-jackstay.py"],
        env = SOFTWARE_GL,
    )

    # --- generated sources --------------------------------------------------------
    # Metagen's output and the sidebar fixture against the committed copies
    # (checks.bzl's shaders-match compares the shaders). Windows is metagen's
    # reference platform; Linux's matches it. macOS walks native/src in
    # another order.
    _run(
        "generated-sources",
        ["{python}", "tools/check-generated.py", "--built", "$(location :generated)"] +
        ["%s/generated" % d for d in ["draw", "render", "render/d3d11", "render/opengl", "shell", "text", "ui", "uishell", "window_manager"]],
        LINUX + WINDOWS,
        srcs = native.glob(["native/src/**/generated/**"]) + ["tools/check-generated.py"],
    )

    # --- C harnesses --------------------------------------------------------------
    # The startup environment policy, without a window (cl /W4 on Windows).
    _harness(
        build,
        name = "terminal-environment",
        srcs = ["tools/test-terminal-environment.c"],
        compiler_flags = select({
            "DEFAULT": ["-std=c11", "-D_POSIX_C_SOURCE=200809L", "-Wall", "-Wextra", "-Werror"],
            "prelude//os:windows": ["/nologo", "/W4"],
        }),
        oses = UNIX + WINDOWS,
    )

    # The docking validity, restore and drag query, the arrangement module, the
    # popup slot assignment and the glass quality cap, on the core's rules.
    for name, source in [("docking-validity", "docking"), ("arrangement", "arrangement"), ("popup-slots", "popup_slots"), ("glass", "glass")]:
        _harness(
            build,
            name = name,
            srcs = ["native/src/shell/tests/%s.c" % source],
            compiler_flags = build.c_flags + ["-O0", "-DBUILD_DEBUG=1"],
            deps = [":rust-c", ":system-libs"],
            oses = UNIX,
        )

    # The production amalgamation with a test's entry point, headless (WM,
    # renderer and fonts stubbed), against the real core and Cleat:
    # tools/shell_harness.py writes its source.
    for name, script_name in [("docking-integration", "docking_integration"), ("state-behaviour", "state_behaviour"), ("frame-loop", "frame_loop"), ("terminal-size", "terminal_size")]:
        native.genrule(
            name = name + "-source",
            srcs = ["tools/shell_harness.py", "native/src/uishell/uishell_main.c"],
            outs = {script_name + ".c": [script_name + ".c"]},
            default_outs = [script_name + ".c"],
            cmd = build.stage + " --collect {0}.c -- {{python}} {{tree}}/tools/shell_harness.py {0} {{tree}}/{0}.c".format(script_name),
            target_compatible_with = LINUX,
        )
        native.cxx_binary(
            name = name + "-harness",
            srcs = [":%s-source" % name, "buck2/shell_embed_unity.c"],
            headers = build.headers,
            header_namespace = "",
            compiler_flags = build.c_flags + build.linux_includes + [
                "-O0",
                "-DBUILD_DEBUG=1",
                "-DNO_ASYNC=1",
                "-DWM_STUB=1",
                "-DR_BACKEND=0",
                "-DFP_BACKEND=0",
                "-ffunction-sections",
                "-fdata-sections",
            ],
            linker_flags = build.linux_link + ["-Wl,--gc-sections"],
            link_style = "static_pic",
            deps = [":rust-c", ":system-libs"],
            target_compatible_with = LINUX,
        )
    _run(
        "docking-integration",
        ["$(location :docking-integration-harness)", "--async_thread_count:1"],
        LINUX,
        srcs = native.glob(["native/src/shell/tests/**"]),
    )
    _run(
        "docking-integration-flush",
        ["$(location :docking-integration-harness)", "--async_thread_count:1", "--flush"],
        LINUX,
        srcs = native.glob(["native/src/shell/tests/**"]),
    )
    # When a frame builds, with a fake clock and events.
    _run(
        "frame-loop",
        ["$(location :frame-loop-harness)", "--async_thread_count:1"],
        LINUX,
        srcs = native.glob(["native/src/shell/tests/**"]),
    )
    _run(
        "state-behaviour",
        ["{python}", "tools/test-state-behaviour.py", "--binary", "$(location :state-behaviour-harness)",
         "--fake-tables", "$(location //binnacle:binnacle-testkit-bin-fake-tables)"],
        LINUX,
        srcs = native.glob(["native/src/uishell/tests/**"]) + ["tools/test-state-behaviour.py"],
    )
    # Which Views size their terminals, against a private Cleat daemon.
    _run(
        "terminal-size",
        ["{python}", "tools/test-terminal-size.py", "--binary", "$(location :terminal-size-harness)",
         "--cleat", "$(location //cleat:cleat-bin-cleat)"],
        LINUX,
        srcs = ["native/src/uishell/tests/terminal_size.c", "tools/test-terminal-size.py"],
    )

    # fontique's font picks beside fontconfig's or CoreText's (#560): the
    # tables it prints are docs/research/fontique-parity.md's evidence.
    _run("fontique-parity", ["$(location //rigging:rigging-text-test-parity)", "--ignored", "--nocapture"], UNIX)

    # --- macOS ----------------------------------------------------------------------
    # CoreText and the real font cache and draw runs, without a window or GPU.
    _harness(
        build,
        name = "mac-text-positions",
        srcs = ["native/src/mac/font_provider/tests/text_positions.c"],
        compiler_flags = build.c_flags + ["-O0"],
        oses = MACOS,
    )

    # Both window managers' key, text input, scroll and touch event translation; they need a
    # graphical login, which GitHub's macOS runners have.
    for name, source in [("mac-key-events", "key_events"), ("mac-text-input", "text_input"), ("mac-scroll-events", "scroll_events"), ("mac-touch-events", "touch_events")]:
        _harness(
            build,
            name = name,
            srcs = ["native/src/mac/window_manager/tests/%s.c" % source],
            compiler_flags = build.c_flags + ["-O0"],
            oses = MACOS,
            deps = [":rust-c", ":system-libs"],
        )
        _run(name + "-rigging", ["$(location :%s-harness)" % name], MACOS, env = {"WHEELHOUSE_WINDOW_MANAGER": "rigging"})

    # The same made-up input through both, event by event.
    _harness(
        build,
        name = "mac-event-trace",
        srcs = ["native/src/mac/window_manager/tests/event_trace.c"],
        compiler_flags = build.c_flags + ["-O0"],
        oses = MACOS,
        deps = [":rust-c", ":system-libs"],
        cmd = ["{python}", "tools/compare-mac-window-managers.py", "events", "$(location :mac-event-trace-harness)"],
        test_srcs = ["tools/compare-mac-window-managers.py"],
    )

    # Wheelhouse.app packaged with Tender.app and signed ad hoc, then opened
    # as a Mac without a checkout opens it.
    _run(
        "mac-app",
        ["bash", "ci/check-mac-app.sh", "$(location :Wheelhouse.app)", "$(location //rigging:tender-bin-tender)"],
        MACOS,
        srcs = ["ci/check-mac-app.sh", "native/package-mac.sh"],
    )

    # --- Windows ----------------------------------------------------------------------
    ps1 = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]
    _run(
        "ui-diagnostics-preview",
        ps1 + ["tools/run-windows-diagnostics.ps1", "-Exe", APP_EXE, "-Diagnostics", "preview", "-NoPreviewBudget"],
        WINDOWS,
        srcs = ui_srcs,
    )

    # An in-process pane must run under the bundled OpenConsole.exe beside
    # wheelhouse.exe; the inbox run shows the check tells the two apart.
    for expect in ["bundled", "inbox"]:
        _run(
            "conpty-" + expect,
            ps1 + ["tools/check-windows-conpty.ps1", "-Expect", expect, "-Exe", APP_EXE],
            WINDOWS,
            srcs = ["tools/check-windows-conpty.ps1"],
        )
    _run(
        "windows-terminal-input",
        ["{python}", "tools/test-windows-terminal-input.py", APP_EXE],
        WINDOWS,
        srcs = ["tools/test-windows-terminal-input.py"],
    )

def _harness(build, name, srcs, compiler_flags, oses, deps = [], cmd = None, test_srcs = []):
    """A C harness built from native/src's tree, and a test that runs it, or
    `cmd`, in the project directory."""
    native.cxx_binary(
        name = name + "-harness",
        srcs = srcs,
        headers = build.headers,
        header_namespace = "",
        compiler_flags = compiler_flags,
        linker_flags = select({
            "DEFAULT": [],
            "prelude//os:linux": build.linux_link,
            # Every framework the app links, the harnesses' among them.
            "prelude//os:macos": build.macos_link,
        }),
        link_style = "static_pic",
        deps = deps,
        **_on(oses)
    )
    _run(name, cmd or ["$(location :%s-harness)" % name], oses, srcs = srcs + test_srcs)

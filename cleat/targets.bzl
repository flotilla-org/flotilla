"""Cleat's hand-written Buck targets; the generated BUCK calls `targets()`."""

load("@toolchains//node:defs.bzl", "pnpm_project", "pnpm_test")
load("@toolchains//wasm-bindgen:defs.bzl", "wasm_bindgen_package")
load("//buck2/script_test:defs.bzl", "script_test")
load("//cleat:web.bzl", terminal_web = "web")
load("//cleat/crates/cleat-client-web/web:pnpm-lock.bzl", CLIENT_WEB_PACKAGES = "PACKAGES")

CONPTY_PACKAGE = "Microsoft.Windows.Console.ConPTY"
CONPTY_VERSION = "1.24.260710001"
CONPTY_SHA256 = "175640566a3b59c4b132070ee96c2c77e5ab7edd2e92732a5eb3610bbf63d90e"
CONPTY_DLL = "runtimes/win-x64/native/conpty.dll"
OPENCONSOLE_EXE = "build/native/runtimes/x64/OpenConsole.exe"

def targets():
    terminal_web()

    # The client as a browser and an iPhone build it. The iOS one is a library
    # only, so any host can build it.
    native.configured_alias(
        name = "client-wasm32",
        actual = ":cleat-client--no-local-images[static]",
        platform = "toolchains//wasm32:wasm32",
    )
    native.configured_alias(
        name = "client-ios",
        actual = ":cleat-client--no-local-images[static]",
        platform = "toolchains//ios:ios",
    )

    # A program that links the client alone attaches to a daemon and types
    # (tools/test-client-ios.sh runs the same one in the iOS simulator).
    native.cxx_library(
        name = "client-c",
        exported_headers = {"cleat_client.h": "crates/cleat-client/include/cleat_client.h"},
        header_namespace = "",
        exported_deps = [":cleat-client--no-local-images"],
        visibility = ["PUBLIC"],
    )
    native.cxx_binary(
        name = "client-attach",
        srcs = ["crates/cleat-client/harness/attach.c"],
        compiler_flags = ["-std=c11", "-Wall", "-Wextra", "-Werror"],
        deps = [":client-c"],
    )
    script_test(
        name = "client-attach-test",
        cmd = ["bash", "tools/test-client.sh", "$(location :cleat-bin-cleat)", "$(location :client-attach)"],
        srcs = ["tools/test-client.sh"],
        target_compatible_with = ["prelude//os:linux"],
    )

    # A page does the same in Chromium, over a WebSocket.
    web = "crates/cleat-client-web/web"
    wasm_bindgen_package(name = "client-web-wasm", crate = ":cleat-client-web--no-local-images", out_name = "cleat_client_web")
    pnpm_test(
        name = "client-web-chromium",
        project = pnpm_project(name = "client-web", dir = web, packages = CLIENT_WEB_PACKAGES, pnpm = "10.29.3"),
        srcs = native.glob([web + "/*"], exclude = [web + "/pnpm-lock.bzl"]),
        overlays = {web + "/wasm": ":client-web-wasm"},
        cwd = web,
        cmd = ["playwright", "test"],
        env = {"CLEAT_TEST_BIN": "$(location :cleat-bin-cleat)"},
        browsers = "toolchains//node:playwright-1.64-chromium",
    )

    # The C ABI Wheelhouse's native app links: the headers beside the library.
    native.cxx_library(
        name = "cleat-c",
        exported_headers = {
            "cleat_client.h": "crates/cleat-client/include/cleat_client.h",
            "cleat_host.h": "crates/cleat/include/cleat_host.h",
        },
        header_namespace = "",
        exported_deps = [":cleat"],
        visibility = ["PUBLIC"],
    )

    # The C ABI's clipboard ownership contract, from C, against a private embedded runtime.
    native.cxx_binary(
        name = "clipboard-abi-caller",
        srcs = ["crates/cleat/tests/fixtures/clipboard_abi.c"],
        compiler_flags = ["-std=c11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG"],
        linker_flags = ["-lpthread", "-lm", "-lrt", "-ldl"],
        link_style = "static_pic",
        deps = [":cleat-c"],
        target_compatible_with = ["prelude//os:linux"],
    )
    script_test(
        name = "clipboard-abi",
        cmd = ["sh", "-eu", "-c", 'dir=`mktemp -d`; trap "rm -rf $dir" EXIT; "$0" "$dir/runtime"', "$(location :clipboard-abi-caller)"],
        srcs = [],
        target_compatible_with = ["prelude//os:linux"],
    )

    # The bundled ConPTY tools/conpty.toml pins (ADR 0006): Microsoft's NuGet
    # package, checked. buck2/gen_first_party.py refuses a pin here that
    # differs from conpty.toml's.
    native.http_archive(
        name = "conpty",
        urls = ["https://www.nuget.org/api/v2/package/{}/{}".format(CONPTY_PACKAGE, CONPTY_VERSION)],
        sha256 = CONPTY_SHA256,
        type = "zip",
        sub_targets = [CONPTY_DLL, OPENCONSOLE_EXE],
        visibility = ["PUBLIC"],
    )

    # On Windows, conpty.dll and the OpenConsole.exe it starts from beside
    # itself, as runtime files of every executable that links Cleat: Buck puts
    # a dependency's shared libraries beside the executable, as Cargo's build
    # script copied these (Cleat loads conpty.dll only from its executable's
    # directory). Nothing links against them: with no import library, the
    # prelude adds no link input on Windows. Only Cleat's Windows deps name
    # them (PLATFORM_DEPS in buck2/gen_first_party.py, #5004).
    native.prebuilt_cxx_library(
        name = "conpty-runtime",
        shared_lib = ":conpty[{}]".format(CONPTY_DLL),
        soname = "conpty.dll",
        preferred_linkage = "shared",
        exported_deps = [":openconsole-runtime"],
        visibility = ["PUBLIC"],
    )

    native.prebuilt_cxx_library(
        name = "openconsole-runtime",
        shared_lib = ":conpty[{}]".format(OPENCONSOLE_EXE),
        soname = "OpenConsole.exe",
        preferred_linkage = "shared",
    )

    # xterm-ghostty from the pinned Ghostty source compiles with the host's
    # `tic`, advertises 256 colours, and emits deterministically.
    script_test(
        name = "terminfo",
        cmd = [
            "{python}",
            "tools/check-ghostty-terminfo.py",
            "$(location toolchains//:zig-dist)/zig",
            "$(location //cleat/ghostty:ghostty-src)",
        ],
        srcs = ["tools/check-ghostty-terminfo.py", "tools/emit-ghostty-terminfo.zig"],
        target_compatible_with = ["prelude//os:linux"],
    )

    native.export_file(
        name = "conpty-licence",
        src = "tools/conpty-LICENSE.txt",
        visibility = ["PUBLIC"],
    )

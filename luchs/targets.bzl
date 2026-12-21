"""Luchs's hand-written Buck targets; the generated BUCK calls `targets()`.

    //luchs:luchs-webview-capture  the macOS WKWebView helper, with libjackstay.dylib beside it
    //luchs:helper-tests           the helper's native tests (macOS)
    //luchs:LuchsCEF.app           the optional CEF spike bundle (macOS arm64, opt-in)

The CEF targets build only with `-c luchs.cef=true`. Without it they are
incompatible with every platform, so `buck2 build //...` and `buck2 test //...`
skip them on macOS as on the other OSes, and a per-PR run never downloads CEF:

    buck2 build -c luchs.cef=true //luchs:LuchsCEF.app --out target/cef/LuchsCEF.app
"""

load("//buck2:defs.bzl", "buildscript_run", "incremental")
load("//buck2/script_test:defs.bzl", "script_test")

MACOS = ["prelude//os:macos"]

# The pinned distribution is macOS arm64 only (scripts/build-cef.py checks it too).
CEF = ["prelude//os:macos", "prelude//cpu:arm64", ":cef-enabled"]

# From https://cef-builds.spotifycdn.com/index.json (macosarm64, type minimal);
# the index publishes SHA-1 b7081f6609e5edccf07be96b5d7977329fbe1bdf, and the
# SHA-256 is of the same file.
CEF_ARCHIVE = "cef_binary_154.0.34+g14c5a08+chromium-154.0.8037.98_macosarm64_minimal"
CEF_SHA256 = "b7efb24bcce34b94e836a9f545005aea210e08abdf4ee1483ea03b8daf93f080"

# CEF's own CMake build of libcef_dll_wrapper, as its CMakeLists.txt documents.
# From https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2-SHA-256.txt.
CMAKE_VERSION = "4.5.2"
CMAKE_SHA256 = "55d0cc30ab949dfa074a84cce5b90b45554ed035e032cd6470bc8dae09e86778"

PKG_ENV = {
    "CARGO_PKG_AUTHORS": "",
    "CARGO_PKG_DESCRIPTION": "",
    "CARGO_PKG_HOMEPAGE": "",
    "CARGO_PKG_LICENSE": "MIT OR Apache-2.0",
    "CARGO_PKG_NAME": "luchs",
    "CARGO_PKG_REPOSITORY": "https://github.com/flotilla-org/luchs",
    "CARGO_PKG_RUST_VERSION": "1.99",
    "CARGO_PKG_VERSION": "0.1.0",
    "CARGO_PKG_VERSION_MAJOR": "0",
    "CARGO_PKG_VERSION_MINOR": "1",
    "CARGO_PKG_VERSION_PATCH": "0",
    "CARGO_PKG_VERSION_PRE": "",
}

LUCHS_DEPS = [
    "//jackstay:jackstay",
    "//jackstay:jackstay-producer",
    "//third-party:clap",
    "//third-party:libc",
    "//third-party:rustix",
    "//third-party:serde",
    "//third-party:serde_json",
    "//third-party:signal-hook",
    "//third-party:tempfile",
    "//third-party:url",
]

def _crate_srcs():
    return native.glob(
        ["crates/luchs/**", "native/cef/engine.mm"],
        exclude = ["crates/luchs/target/**", "crates/luchs/**/node_modules/**", "crates/luchs/tests/**", "crates/luchs/benches/**"],
    )

def _helper():
    # Jackstay's cdylib under the install name the helper links and checks
    # (scripts/build-helper.sh). Buck names it after its target
    # (lib<package>_<name>), so set the id and re-sign ad hoc: changing a
    # load command invalidates the linker's signature, which arm64 requires
    # (install_name_tool(1), codesign(1)).
    native.genrule(
        name = "libjackstay",
        out = "libjackstay.dylib",
        cmd = " && ".join([
            "cp $(location //jackstay:jackstay[cdylib]) $OUT",
            "chmod u+w $OUT",
            "/usr/bin/xcrun install_name_tool -id @rpath/libjackstay.dylib $OUT",
            "/usr/bin/xcrun codesign --force --sign - $OUT",
        ]),
        target_compatible_with = MACOS,
    )

    native.genrule(
        name = "luchs-webview-capture",
        srcs = ["scripts/build-helper.sh"] + native.glob(["native/transport/*", "native/macos/*.swift"]),
        out = "helper",
        cmd = "$SRCDIR/scripts/build-helper.sh $(location :libjackstay) $(location //jackstay:c-headers) $OUT",
        target_compatible_with = MACOS,
        visibility = ["PUBLIC"],
    )

    # scripts/test-helper.sh; depends on the helper so that one `buck2 test`
    # also builds it, as CI built it before running these tests.
    script_test(
        name = "helper-tests",
        cmd = ["scripts/test-helper.sh"],
        srcs = ["scripts/test-helper.sh"] + native.glob(["native/transport/*", "native/macos/*.swift", "native/tests/*"]),
        env = {
            "LUCHS_JACKSTAY_DYLIB": "$(location :libjackstay)",
            "LUCHS_JACKSTAY_INCLUDE": "$(location //jackstay:c-headers)",
        },
        deps = [":luchs-webview-capture"],
        labels = ["macos"],
        target_compatible_with = MACOS,
    )

def _cef():
    # `-c luchs.cef=true` opts in (Buck2's config_setting matches buckconfig
    # values: https://buck2.build/docs/api/rules/#config_setting).
    native.config_setting(
        name = "cef-enabled",
        values = {"luchs.cef": "true"},
    )

    native.http_archive(
        name = "cef-sdk",
        urls = ["https://cef-builds.spotifycdn.com/" + CEF_ARCHIVE.replace("+", "%2B") + ".tar.bz2"],
        sha256 = CEF_SHA256,
        strip_prefix = CEF_ARCHIVE,
        type = "tar.bz2",
        labels = ["cef"],
        target_compatible_with = CEF,
    )

    native.http_archive(
        name = "cmake",
        urls = ["https://github.com/Kitware/CMake/releases/download/v{0}/cmake-{0}-macos-universal.tar.gz".format(CMAKE_VERSION)],
        sha256 = CMAKE_SHA256,
        strip_prefix = "cmake-{}-macos-universal/CMake.app/Contents".format(CMAKE_VERSION),
        labels = ["cef"],
        target_compatible_with = CEF,
    )

    # libcef_dll_wrapper.a with the flags scripts/build-cef.py used. Make
    # (Xcode's /usr/bin/make) instead of Ninja: CEF's CMake supports both and
    # puts the static library in the same place.
    native.genrule(
        name = "cef-wrapper",
        out = "libcef_dll_wrapper",
        cmd = " && ".join([
            "$(location :cmake)/bin/cmake -S $(location :cef-sdk) -B $BUCK_SCRATCH_PATH/wrapper -G 'Unix Makefiles'" +
            " -DCMAKE_BUILD_TYPE=Release -DPROJECT_ARCH=arm64 -DUSE_SANDBOX=ON",
            "$(location :cmake)/bin/cmake --build $BUCK_SCRATCH_PATH/wrapper --target libcef_dll_wrapper -j 2",
            "mkdir -p $OUT",
            "cp $BUCK_SCRATCH_PATH/wrapper/libcef_dll_wrapper/libcef_dll_wrapper.a $OUT/",
        ]),
        labels = ["cef"],
        target_compatible_with = CEF,
    )

    # luchs with the `cef` feature: the generated targets' twins. build.rs
    # compiles native/cef/engine.mm against the SDK and links the wrapper.
    buildscript_run(
        name = "luchs-cef-build-script-run",
        package_name = "luchs",
        buildscript_rule = ":luchs-build-script-in-crate",
        manifest_files = {"luchs/crates/luchs/" + f.removeprefix("crates/luchs/"): f for f in native.glob(
            ["crates/luchs/**"],
            exclude = ["crates/luchs/target/**", "crates/luchs/**/node_modules/**", "crates/luchs/tests/**", "crates/luchs/benches/**"],
        )} | {
            # build.rs reads ../../native/cef/engine.mm, which includes bridge.h.
            "luchs/native/cef/bridge.h": "native/cef/bridge.h",
            "luchs/native/cef/engine.mm": "native/cef/engine.mm",
        },
        features = ["cef"],
        env = PKG_ENV | {
            "CEF_ROOT": "$(location :cef-sdk)",
            "CEF_WRAPPER_LIB": "$(location :cef-wrapper)",
        },
        version = "0.1.0",
        rustc_link_lib = True,
        rustc_link_search = True,
        target_compatible_with = CEF,
    )

    crate_env = PKG_ENV | {
        "CARGO_CRATE_NAME": "luchs",
        "CARGO_MANIFEST_DIR": "crates/luchs",
        "OUT_DIR": "$(location :luchs-cef-build-script-run[out_dir])",
    }
    rustc_flags = ["@$(location :luchs-cef-build-script-run[rustc_flags])"]

    native.rust_library(
        name = "luchs-cef",
        srcs = _crate_srcs(),
        crate = "luchs",
        crate_root = "crates/luchs/src/lib.rs",
        edition = "2024",
        features = ["cef"],
        env = crate_env,
        rustc_flags = rustc_flags,
        deps = LUCHS_DEPS,
        incremental_enabled = incremental(),
        labels = ["cef"],
        target_compatible_with = CEF,
    )

    native.rust_binary(
        name = "luchs-cef-bin",
        srcs = _crate_srcs(),
        crate = "luchs",
        crate_root = "crates/luchs/src/main.rs",
        edition = "2024",
        features = ["cef"],
        env = crate_env | {"CARGO_BIN_NAME": "luchs"},
        rustc_flags = rustc_flags,
        deps = LUCHS_DEPS + [":luchs-cef"],
        incremental_enabled = incremental(),
        labels = ["cef"],
        target_compatible_with = CEF,
    )

    native.python_bootstrap_binary(
        name = "build-cef",
        main = "scripts/build-cef.py",
        labels = ["cef"],
    )

    native.genrule(
        name = "LuchsCEF.app",
        srcs = ["native/cef/helper.mm"],
        out = "LuchsCEF.app",
        cmd = " ".join([
            "$(exe :build-cef)",
            "--cef-root $(location :cef-sdk)",
            "--wrapper-lib $(location :cef-wrapper)",
            "--luchs $(location :luchs-cef-bin)",
            "--helper-source native/cef/helper.mm",
            "--output $OUT",
        ]),
        labels = ["cef", "manual"],
        target_compatible_with = CEF,
        visibility = ["PUBLIC"],
    )

def targets():
    _helper()
    _cef()

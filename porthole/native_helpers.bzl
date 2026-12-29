"""porthole's native helper apps under Buck (#5004), loaded by targets.bzl.

    //porthole:PortholeHelper       the macOS helper executable (Xcode's swiftc)
    //porthole:windows-helper       the Windows helper, published offline
    //porthole:windows-helper-channel-checks  its channel identity checks

`cargo xtask bundle --platform macos` puts PortholeHelper in Porthole.app
beside the Rust binaries and signs it. The Windows helper's Rust worker
(apps/windows/PortholeHelper/Worker) is not built here yet; build.ps1 still
builds it with Cargo.
"""

load("//buck2/script_test:defs.bzl", "script_test")

# The SDK global.json pins (rollForward: disable), for win-x64. The URL is
# releases.json's for 10.0.401 (release 10.0.12, runtime 10.0.12); the file
# matches its SHA-512, and this is the zip's SHA-256:
# https://dotnetcli.blob.core.windows.net/dotnet/release-metadata/10.0/releases.json
DOTNET_SDK_VERSION = "10.0.401"
DOTNET_SDK_SHA256 = "c1b96dea223e1ab2af8a51187e0cc96338d14c68834be1656136be18953cea09"

# (id, version, SHA-256 of the .nupkg) for everything restore fetches:
# Helper/packages.lock.json's closure, the Windows SDK projection pack the
# target framework (net10.0-windows10.0.26100.0) names (the SDK's
# BundledVersions.props: 10.0.26100.57), and the win-x64 runtime packs a
# self-contained publish takes, ASP.NET Core's included, because the SDK
# fetches every shared framework's runtime pack unless
# DisableTransitiveFrameworkReferenceDownloads is set, and the Windows App
# SDK reaches Microsoft.WindowsDesktop.App transitively. The targeting packs
# and the win-x64 apphost ship in the Windows SDK's packs/ folder.
NUGET_PACKAGES = [
    ("microsoft.aspnetcore.app.runtime.win-x64", "10.0.12", "59025d88c8f5178e8569f91c7cbc56ad3ead3d83a777477d17fade3f9cdd8103"),
    ("microsoft.netcore.app.runtime.win-x64", "10.0.12", "0f63dee7ca4383cb16848966f81e439399e2058e1671ebe27e5eaf4b200e8691"),
    ("microsoft.windowsdesktop.app.runtime.win-x64", "10.0.12", "68bce56d2402969d82ac77fbd2b2a54f55fda86ea060366e6ddb832353dab80a"),
    ("microsoft.windows.sdk.net.ref", "10.0.26100.57", "eaa0e3b938319f75beac5c046c84ef57212c2743e9263e0db33b2019ab70b524"),
    ("microsoft.web.webview2", "1.0.3719.77", "2f6be3a10a1a8d6d1fde986af4131dab344f8181fffe75590824e0f4b037ed73"),
    ("microsoft.windows.ai.machinelearning", "2.1.74", "691165fa3c07a04b752cbf4a07e93ed13a418e9dea1ee89eb163d2225e2ba3af"),
    ("microsoft.windows.sdk.buildtools", "10.0.26100.4654", "5f5783658a200f83ea2addfd406e2303a901b27ad7c49b0347c34aefcc21883d"),
    ("microsoft.windows.sdk.buildtools.msix", "1.7.251221100", "e61c560805029f5ae15433be52e153f3862b6faaf725292638a9ece592f7a060"),
    ("microsoft.windowsappsdk", "2.5.1", "2e26de1253e2e2a288a75387523e2f8b402c05f117d42013df9875887a70933a"),
    ("microsoft.windowsappsdk.ai", "2.5.5", "108143ad35b20c8df7a885995ce4258e7c2e6ba74c9b60d2d819cbc46980b6fb"),
    ("microsoft.windowsappsdk.base", "2.0.4", "e3e13478c4c80c59ed5f8f89542fe49a2985daa484753e93a5858e90c2d46a4d"),
    ("microsoft.windowsappsdk.dwrite", "2.1.0", "91746abd6a780b84001f9c465507830d5a24c79912bc4aa0d35938c71c1c6b5f"),
    ("microsoft.windowsappsdk.foundation", "2.3.12", "ce04d01d68cb16b5dc85a5c9efb8162dba876bc2e5b766b5968979899d4efa9e"),
    ("microsoft.windowsappsdk.interactiveexperiences", "2.1.9", "f9159d73e3e46717f159606e43b4acf8336aaff5bdd4d395fe3a93fdb41437ac"),
    ("microsoft.windowsappsdk.ml", "2.1.94", "549e92cd397b9d90ea9f08334db6c79dfa78fc49b47bd3d26a53eb1df2f21191"),
    ("microsoft.windowsappsdk.runtime", "2.5.1", "2fbd27012291be50cafed6942306964281d37167af6a6af3887e1163ec5cf063"),
    ("microsoft.windowsappsdk.search", "2.5.5", "b5876fe0091a6a14c34e46b5bc898621e80b5ed598f45574b90deb84bf33f023"),
    ("microsoft.windowsappsdk.widgets", "2.0.5", "7f1b585ef8f012784d2cb91b86e809814ceccab74183a5979ef45db141779cb5"),
    ("microsoft.windowsappsdk.winui", "2.3.9", "d36145bd6c0f46fc04e07fb4af365d093fb42c39b625948d0ead07a0b26fce96"),
    ("system.numerics.tensors", "9.0.0", "b750243c36002a62b28b1ac5d3fbc284ad340ba1494cc36aca110611a0b1f959"),
]

WINDOWS = ["prelude//os:windows"]

def helper_targets():
    # --- macOS: PortholeHelper ----------------------------------------------
    # The flags SwiftPM gives Package.swift's executable target in its release
    # configuration: Swift 6 language mode (swift-tools-version 6.0), macOS
    # 13 (platforms), and -parse-as-library because the target has @main and
    # no main.swift. xcrun picks the selected Xcode's swiftc and macOS SDK
    # (`man xcrun`). The module cache lives in the action's scratch directory,
    # so no serialized module refers to another checkout; without the
    # toolchain rpath the helper links only the OS's Swift runtime.
    native.genrule(
        name = "PortholeHelper",
        srcs = native.glob(["apps/macos/PortholeHelper/Sources/PortholeHelper/*.swift"]),
        out = "PortholeHelper",
        cmd = " ".join([
            "/usr/bin/xcrun swiftc",
            "-swift-version 6",
            "-module-name PortholeHelper",
            "-parse-as-library",
            "-O -whole-module-optimization",
            "-no-toolchain-stdlib-rpath",
            "-module-cache-path $BUCK_SCRATCH_PATH/module-cache",
            "-target",
        ]) + select({
            "prelude//cpu:arm64": " arm64-apple-macosx13.0",
            "prelude//cpu:x86_64": " x86_64-apple-macosx13.0",
        }) + " $SRCDIR/apps/macos/PortholeHelper/Sources/PortholeHelper/*.swift -o $OUT",
        target_compatible_with = ["prelude//os:macos"],
        visibility = ["PUBLIC"],
    )

    # --- Windows: the WinUI helper ------------------------------------------
    native.http_archive(
        name = "dotnet-sdk",
        urls = ["https://builds.dotnet.microsoft.com/dotnet/Sdk/{v}/dotnet-sdk-{v}-win-x64.zip".format(v = DOTNET_SDK_VERSION)],
        sha256 = DOTNET_SDK_SHA256,
        type = "zip",
        target_compatible_with = WINDOWS,
    )

    feed = {}
    for (id, version, sha256) in NUGET_PACKAGES:
        nupkg = "{}.{}.nupkg".format(id, version)
        native.http_file(
            name = "nuget-" + nupkg,
            urls = ["https://api.nuget.org/v3-flatcontainer/{}/{}/{}".format(id, version, nupkg)],
            sha256 = sha256,
            out = nupkg,
            target_compatible_with = WINDOWS,
        )
        feed["feed/" + nupkg] = ":nuget-" + nupkg

    native.python_bootstrap_binary(
        name = "dotnet-publish",
        main = "apps/windows/PortholeHelper/publish.py",
    )

    # build.ps1's restore and publish, offline against the pinned feed.
    sources = native.glob(
        [
            "apps/windows/PortholeHelper/global.json",
            "apps/windows/PortholeHelper/Helper/**",
            "apps/windows/PortholeHelper/ChannelChecks/**",
        ],
        exclude = ["apps/windows/PortholeHelper/*/bin/**", "apps/windows/PortholeHelper/*/obj/**"],
    )
    native.genrule(
        name = "windows-helper",
        srcs = {f: f for f in sources} | {"assets/icon.png": "assets/icon.png"} | feed,
        out = "windows-helper",
        cmd = "$(exe :dotnet-publish) $(location :dotnet-sdk)",
        target_compatible_with = WINDOWS,
        visibility = ["PUBLIC"],
    )

    # build.ps1's `dotnet run --project ChannelChecks`, on the SDK's runtime.
    script_test(
        name = "windows-helper-channel-checks",
        cmd = [
            "$(location :dotnet-sdk)/dotnet.exe",
            "$(location :windows-helper)/ChannelChecks/ChannelChecks.dll",
        ],
        env = {"DOTNET_CLI_TELEMETRY_OPTOUT": "1", "DOTNET_NOLOGO": "1"},
        target_compatible_with = WINDOWS,
    )

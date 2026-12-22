#!/usr/bin/env python3
"""Publish the Windows helper offline: //porthole:windows-helper's action.

  publish.py SDK

SDK is the unpacked .NET SDK (//porthole:dotnet-sdk). The genrule's sources
are in $SRCDIR, laid out as porthole/ is, with the pinned .nupkg files in
$SRCDIR/feed: a local feed
(https://learn.microsoft.com/nuget/hosting-packages/local-feeds). Its scratch
directory is $BUCK_SCRATCH_PATH. The output, $OUT, gets Helper/ (the
self-contained WinUI app, as build.ps1 publishes it) and ChannelChecks/ (the
channel identity checks, run by //porthole:windows-helper-channel-checks).

Restore reads only the feed (`--configfile`: "only the settings from this file
will be used", https://learn.microsoft.com/dotnet/core/tools/dotnet-restore)
in locked mode against packages.lock.json, with an unreachable proxy so that
anything missing from the feed fails rather than downloads.
"""
import os
import shutil
import subprocess
import sys
from pathlib import Path

PROJECT = Path("apps/windows/PortholeHelper")


def main(sdk):
    sdk, feed = Path(sdk).resolve(), Path(os.environ["SRCDIR"], "feed").resolve()
    out, tmp = Path(os.environ["OUT"]).resolve(), Path(os.environ["BUCK_SCRATCH_PATH"]).resolve()
    # MSBuild writes obj/ beside each project: build in a writable copy.
    work = tmp / "src"
    srcdir = Path(os.environ["SRCDIR"])
    shutil.copytree(srcdir, work, ignore=lambda d, names: ["feed"] if Path(d) == srcdir else [])
    config = tmp / "nuget.config"
    config.write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n<configuration>\n'
        "  <packageSources><clear />"
        f'<add key="pinned" value="{feed}" /></packageSources>\n'
        "  <fallbackPackageFolders><clear /></fallbackPackageFolders>\n"
        "</configuration>\n"
    )
    env = dict(os.environ)
    env.update({
        # https://learn.microsoft.com/dotnet/core/tools/dotnet-environment-variables
        "DOTNET_ROOT": str(sdk),
        "DOTNET_CLI_HOME": str(tmp / "home"),
        "NUGET_PACKAGES": str(tmp / "packages"),
        "DOTNET_NOLOGO": "1",
        "DOTNET_SKIP_FIRST_TIME_EXPERIENCE": "1",
        "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
        "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false",
        "HTTP_PROXY": "http://127.0.0.1:9",
        "HTTPS_PROXY": "http://127.0.0.1:9",
        "NO_PROXY": "",
    })
    dotnet = str(sdk / ("dotnet.exe" if os.name == "nt" else "dotnet"))
    project = work / PROJECT

    def run(*args):
        print("+ dotnet", " ".join(args), flush=True)
        subprocess.run([dotnet, *args], cwd=project, env=env, check=True)

    # global.json beside the projects pins the SDK version (rollForward: disable).
    for csproj in ["Helper/Helper.csproj", "ChannelChecks/ChannelChecks.csproj"]:
        run("restore", csproj, "--locked-mode", "--configfile", str(config))
    run("publish", "Helper/Helper.csproj", "-c", "Release", "--no-restore", "-o", str(out / "Helper"))
    run("build", "ChannelChecks/ChannelChecks.csproj", "-c", "Release", "--no-restore", "-o", str(out / "ChannelChecks"))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(*sys.argv[1:])

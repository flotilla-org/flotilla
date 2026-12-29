# Build the programs the manual Windows scripts run, with Buck2, into porthole\target\debug.
# buck2 is .tools\bin's, from buck2/fetch-tools.sh.
$ErrorActionPreference = 'Stop'
$porthole = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$out = Join-Path $porthole 'target\debug'
$programs = @{
    'porthole.exe' = 'porthole-bin-porthole'
    'portholed.exe' = 'portholed-bin-portholed'
    'examples\desktop_fixture.exe' = 'porthole-adapter-windows-example-desktop_fixture'
    'examples\capture_fixture.exe' = 'porthole-adapter-windows-example-capture_fixture'
    'examples\windows_capture_server.exe' = 'portholed-example-windows_capture_server'
    'examples\windows_native_capture_consumer.exe' = 'portholed-example-windows_native_capture_consumer'
}
New-Item -ItemType Directory -Force -Path (Join-Path $out 'examples') | Out-Null
Push-Location (Join-Path $porthole '..')
try {
    foreach ($name in $programs.Keys) {
        & .tools\bin\buck2.exe build --materializations all "//porthole:$($programs[$name])" --out (Join-Path $out $name)
        if ($LASTEXITCODE -ne 0) { throw "buck2 build of $name failed" }
    }
} finally { Pop-Location }

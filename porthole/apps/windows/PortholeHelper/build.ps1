$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    # Buck restores offline from the pinned SDK and packages (porthole/native_helpers.bzl).
    & buck2 test //porthole:windows-helper-channel-checks
    if ($LASTEXITCODE) { throw 'Channel identity checks failed' }
    if (Test-Path publish) { Remove-Item -Recurse -Force publish }
    & buck2 build --materializations all //porthole:windows-helper --out publish\buck
    if ($LASTEXITCODE) { throw 'WinUI publish failed' }
    Copy-Item -Recurse -LiteralPath 'publish\buck\Helper' -Destination 'publish\Helper'
    Remove-Item -Recurse -Force 'publish\buck'
    & "$env:USERPROFILE\.cargo\bin\cargo.exe" build --manifest-path Worker\Cargo.toml --release --locked
    if ($LASTEXITCODE) { throw 'Rust build failed' }
    $workerDir = Join-Path $PSScriptRoot 'publish\Helper\Worker'
    New-Item -ItemType Directory -Force $workerDir | Out-Null
    Copy-Item -LiteralPath 'Worker\target\release\PortholeConsoleWorker.exe' -Destination $workerDir
    $root = (Resolve-Path 'publish\Helper').Path
    $files = @(Get-ChildItem -LiteralPath $root -File -Recurse | ForEach-Object {
        [ordered]@{ path = $_.FullName.Substring($root.Length + 1); sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash }
    })
    $files | ConvertTo-Json | Set-Content -Encoding UTF8 'publish\files.json'
} finally { Pop-Location }

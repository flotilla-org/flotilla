param(
  # Diagnostics to run, by the name in their --<name>_diagnostics flag. The
  # default is the Windows list in ci/ui-diagnostics.toml.
  [string[]]$Diagnostics = @(),
  [string]$Exe = "",
  # Per diagnostic; ci/run-ui-diagnostics.py's TIMEOUT_SECONDS, which Linux and macOS use.
  [int]$TimeoutSeconds = 120,
  [switch]$NoPreviewBudget
)

# Runs each UI diagnostic in its own process with a throwaway --user/--project,
# prints its output, and exits non-zero if any fail or time out. Build first
# with `build wheelhouse`.

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
if(-not $PSBoundParameters.ContainsKey("Diagnostics")) {
  $Diagnostics = @(& python (Join-Path (Join-Path $RepoRoot "ci") "run-ui-diagnostics.py") --os windows --names)
  if($LASTEXITCODE -ne 0) {
    throw "Could not read the Windows list from ci\ui-diagnostics.toml (needs python 3.11+ on PATH)"
  }
}
# `powershell -File` passes "a,b" as one string; accept comma lists either way.
$Diagnostics = @($Diagnostics | ForEach-Object { $_ -split "," } | Where-Object { $_ })
if([string]::IsNullOrWhiteSpace($Exe)) {
  $Exe = Join-Path $RepoRoot "build\wheelhouse.exe"
}
if(-not (Test-Path $Exe)) {
  throw "Wheelhouse executable not found: $Exe (run native\build.bat wheelhouse first)"
}
$Exe = (Resolve-Path $Exe).Path

$Results = @()
foreach($Name in $Diagnostics) {
  $WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("wheelhouse-diag-" + [System.Guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
  $StdOut = Join-Path $WorkDir "stdout.txt"
  $StdErr = Join-Path $WorkDir "stderr.txt"
  $Arguments = @("`"--user:$WorkDir\user`"", "`"--project:$WorkDir\project`"", "--${Name}_diagnostics")

  if($Name -eq "shared_ui") {
    $Arguments += "`"--shared_ui_fixture_dir:$WorkDir`""
  }

  if($NoPreviewBudget) {
    $Arguments += @("--no_preview_refresh_budget", "--no_preview_surface_budget", "--no_preview_render_budget")
  }

  Write-Host "=== $Name"
  $Timer = [System.Diagnostics.Stopwatch]::StartNew()
  $Process = Start-Process -FilePath $Exe -ArgumentList $Arguments -WorkingDirectory $WorkDir `
    -RedirectStandardOutput $StdOut -RedirectStandardError $StdErr -PassThru -NoNewWindow
  # Touching Handle caches it so ExitCode stays readable after the process exits.
  $null = $Process.Handle
  if($Process.WaitForExit($TimeoutSeconds * 1000)) {
    $Process.WaitForExit()
    $Status = if($Process.ExitCode -eq 0) { "pass" } else { "fail (exit $($Process.ExitCode))" }
  }
  else {
    # /T takes the process's children too.
    & taskkill.exe /F /T /PID $Process.Id 2>&1 | Out-Null
    if($LASTEXITCODE -ne 0) { $Process.Kill() }
    $Process.WaitForExit()
    $Status = "fail (timed out after ${TimeoutSeconds}s)"
    [Console]::Error.WriteLine("run-ui-diagnostics: timed out after ${TimeoutSeconds}s: $Name")
  }
  $Timer.Stop()

  foreach($Stream in @($StdOut, $StdErr)) {
    if(Test-Path $Stream) {
      $Text = (Get-Content -Raw $Stream)
      if(-not [string]::IsNullOrWhiteSpace($Text)) { Write-Host $Text.TrimEnd() }
    }
  }
  Write-Host "--- ${Name}: $Status ($([int]$Timer.Elapsed.TotalSeconds)s)"
  $Results += [pscustomobject]@{ Diagnostic = $Name; Result = $Status }
  Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue
}

$Results | Format-Table -AutoSize | Out-String | Write-Host
$Failed = @($Results | Where-Object { $_.Result -ne "pass" })
if($Failed.Count -ne 0) {
  Write-Host "$($Failed.Count) of $($Results.Count) diagnostics failed."
  exit 1
}
Write-Host "All $($Results.Count) diagnostics passed."
exit 0

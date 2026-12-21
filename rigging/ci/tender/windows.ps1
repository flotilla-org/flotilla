# Runs Tender's Local Endpoint, daemon, Binding and pairing tests on a
# disposable Windows CI runner. It first provisions OpenSSH for Windows' sshd,
# so that `ssh tender-peer` reaches this account on this machine with Git Bash
# as its shell, which the pairing test needs. It replaces the administrators'
# authorized keys, sshd's default shell and this account's ssh_config: never
# run it on a machine you keep.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'windows.ps1 reconfigures sshd and ssh for this account; it runs only on a CI runner'
}

if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
    Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 | Out-Null
}
$openssh = Join-Path $env:SystemRoot 'System32\OpenSSH'
$dot = Join-Path $env:USERPROFILE '.ssh'
New-Item -ItemType Directory -Force $dot | Out-Null
$key = Join-Path $dot 'tender_test'
& (Join-Path $openssh 'ssh-keygen.exe') -q -t ed25519 -N '' -f $key

# Administrators authenticate against this file alone, which only
# Administrators and SYSTEM may hold.
$programData = Join-Path $env:ProgramData 'ssh'
New-Item -ItemType Directory -Force $programData | Out-Null
$authorized = Join-Path $programData 'administrators_authorized_keys'
Copy-Item "$key.pub" $authorized -Force
icacls.exe $authorized /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F' | Out-Null

New-Item -Path 'HKLM:\SOFTWARE\OpenSSH' -Force | Out-Null
New-ItemProperty -Path 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell -Value (Join-Path $env:ProgramFiles 'Git\bin\bash.exe') -PropertyType String -Force | Out-Null
# sshd writes its sshd_config on first start. Its log, to read on failure,
# then goes to a file; the settings lead, since the file ends in a Match block.
Start-Service sshd
$sshdConfig = Join-Path $programData 'sshd_config'
$sshdLog = Join-Path $programData 'logs\sshd.log'
Set-Content -Encoding ascii $sshdConfig ("SyslogFacility LOCAL0`nLogLevel DEBUG`n" + (Get-Content -Raw $sshdConfig))
Restart-Service sshd

& (Join-Path $openssh 'ssh-keyscan.exe') -t ed25519 localhost 2>$null | Set-Content -Encoding ascii (Join-Path $dot 'known_hosts')
@"
Host tender-peer
  HostName localhost
  User $env:USERNAME
  IdentityFile $($key -replace '\\', '/')
  IdentitiesOnly yes
  StrictHostKeyChecking yes
"@ | Set-Content -Encoding ascii (Join-Path $dot 'config')
& (Join-Path $openssh 'ssh.exe') -o BatchMode=yes tender-peer 'echo "tender-peer runs $0 as $(id -un)"'

# Tender runs `ssh` from PATH; it is OpenSSH for Windows', not Git's.
$env:PATH = "$openssh;$env:PATH"
$env:TENDER_TEST_SSH = 'tender-peer'
# Run every suite before failing, so one run reports every failure.
$PSNativeCommandUseErrorActionPreference = $false
cargo test --locked --no-fail-fast -p rigging-stream -p rigging-http-serve -p rigging-paths -p tender-types
$crates = $LASTEXITCODE
cargo test --locked --no-fail-fast -p tender --lib --test daemon --test bindings
if ($crates -ne 0 -or $LASTEXITCODE -ne 0) {
    if (Test-Path $sshdLog) { Get-Content $sshdLog -Tail 300 }
    exit 1
}

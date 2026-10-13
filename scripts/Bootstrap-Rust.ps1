[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
$pins = Get-Content -LiteralPath (Join-Path $taskRoot 'tools/toolchain-pins.json') -Raw | ConvertFrom-Json
$downloads = Join-Path $taskRoot 'tools/downloads'
New-Item -ItemType Directory -Force -Path $downloads | Out-Null
$installer = Join-Path $downloads 'rustup-init.exe'
if (-not (Test-Path -LiteralPath $installer)) {
    Invoke-WebRequest -Uri $pins.rust.windows_installer_url -OutFile $installer
}
if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant() -ne $pins.rust.windows_installer_sha256) {
    throw 'Rustup installer differs from the pinned download. Review a new release before changing the pin.'
}
$env:CARGO_HOME = Join-Path $taskRoot 'tools/cargo'
$env:RUSTUP_HOME = Join-Path $taskRoot 'tools/rustup'
$env:RUSTUP_INIT_SKIP_PATH_CHECK = 'yes'
& $installer -y --no-modify-path --profile minimal --default-toolchain $pins.rust.version --default-host x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) { throw 'Isolated Rust setup failed.' }
& (Join-Path $env:CARGO_HOME 'bin/rustup.exe') target add x86_64-unknown-linux-musl aarch64-linux-android
if ($LASTEXITCODE -ne 0) { throw 'Target setup failed.' }
& (Join-Path $env:CARGO_HOME 'bin/rustup.exe') component add rustfmt clippy
if ($LASTEXITCODE -ne 0) { throw 'Component setup failed.' }
Push-Location $taskRoot
try {
    & (Join-Path $env:CARGO_HOME 'bin/cargo.exe') fetch --locked
    if ($LASTEXITCODE -ne 0) { throw 'Locked dependency download failed.' }
} finally { Pop-Location }
Write-Output 'Project-local Rust installed. Shared PATH and existing project tools were not changed.'

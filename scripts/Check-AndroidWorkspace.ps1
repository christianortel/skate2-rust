param()
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    $env:CARGO_TARGET_DIR = Join-Path $projectRoot 'private/build/android-check'
    $stamp = Get-Date -AsUTC -Format 'yyyyMMddTHHmmssZ'
    New-Item -ItemType Directory -Force private/evidence | Out-Null
    & cargo check --workspace --target aarch64-linux-android --locked --offline --message-format=json > "private/evidence/android-workspace-check-$stamp.jsonl" 2> "private/evidence/android-workspace-check-$stamp.stderr.txt"
    $checkExit = $LASTEXITCODE
    [pscustomobject]@{
        schema_version=1; target='aarch64-linux-android'; rustc=(& rustc --version).Trim()
        command='cargo check --workspace --target aarch64-linux-android --locked --offline --message-format=json'
        exit_code=$checkExit; checked_only=$true; linked=$false; executed=$false; apk_created=$false
    } | ConvertTo-Json | Set-Content "private/evidence/android-workspace-check-$stamp.json"
    if ($checkExit -ne 0) { throw 'Android workspace compile check failed; see private evidence.' }
    Write-Output 'Android workspace compile check passed. This check does not link or execute an Android application.'
} finally { Pop-Location }

param([switch]$SkipDownloads)
$ErrorActionPreference = 'Stop'
$pins = Get-Content (Join-Path $PSScriptRoot 'analysis-pins.json') -Raw | ConvertFrom-Json
$providerRoot = Join-Path $PSScriptRoot 'providers'
$downloadRoot = Join-Path $providerRoot 'downloads'
$reaRoot = Join-Path $PSScriptRoot 'rea-cli'
New-Item -ItemType Directory -Force $downloadRoot, $reaRoot | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'analysis-rea-package.json') -Destination (Join-Path $reaRoot 'package.json')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'analysis-rea-package-lock.json') -Destination (Join-Path $reaRoot 'package-lock.json')
& npm.cmd ci --prefix $reaRoot --cache (Join-Path $reaRoot 'npm-cache') --ignore-scripts --no-audit --no-fund
if ($LASTEXITCODE -ne 0) { throw 'Pinned local REA install failed.' }
foreach ($entry in @($pins.ghidra, $pins.jdk)) {
    $filename = [Uri]::UnescapeDataString(([Uri]$entry.url).Segments[-1])
    $archive = Join-Path $downloadRoot $filename
    if (-not (Test-Path -LiteralPath $archive)) {
        if ($SkipDownloads) { throw ('Missing archive: ' + $filename) }
        Invoke-WebRequest $entry.url -OutFile $archive
    }
    $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($hash -ne $entry.sha256) { throw ('SHA-256 mismatch for ' + $filename) }
    $expectedDirectory = if ($entry -eq $pins.ghidra) { 'ghidra_12.1.4_PUBLIC' } else { 'jdk-21.0.12.1+1' }
    if (-not (Test-Path -LiteralPath (Join-Path $providerRoot $expectedDirectory))) {
        Expand-Archive -LiteralPath $archive -DestinationPath $providerRoot
    }
}
Write-Output 'Pinned analysis tools prepared locally. No MCP registration or global configuration was changed.'
& (Join-Path $PSScriptRoot 'rea.ps1') doctor --provider ghidra --json

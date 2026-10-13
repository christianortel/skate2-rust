[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$GameDirectory,
    [Parameter(Mandatory=$true)][string]$SdkInstall,
    [Parameter(Mandatory=$true)][string]$CMake,
    [Parameter(Mandatory=$true)][string]$Ninja,
    [Parameter(Mandatory=$true)][string]$ClangCl
)
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
$gameSource = (Resolve-Path -LiteralPath $GameDirectory).Path
$sdk = (Resolve-Path -LiteralPath $SdkInstall).Path
Push-Location $taskRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    $output = Join-Path $taskRoot 'private/images/skate2-mapped.bin'
    if (Test-Path -LiteralPath $output) { throw 'Reference image already exists. Preserve it; use a separate workspace for another baseline.' }
    cargo run --locked --offline -p skate-import -- verify-xex (Join-Path $gameSource 'default.xex')
    if ($LASTEXITCODE -ne 0) { throw 'Unsupported XEX; extraction refused.' }
    New-Item -ItemType Directory -Force -Path tools/reference-extractor,private/images,private/evidence,private/reference-game,private/reference-run | Out-Null
    Copy-Item -LiteralPath (Join-Path $gameSource 'default.xex') -Destination private/reference-game/default.xex
    foreach ($name in @('rexruntime.dll','rexgpu-xenos.dll')) {
        Copy-Item -LiteralPath (Join-Path $sdk ('bin/' + $name)) -Destination tools/reference-extractor
    }
    & $CMake -S scripts/reference-extractor -B tools/reference-extractor/build -G Ninja "-DCMAKE_MAKE_PROGRAM=$Ninja" "-DCMAKE_CXX_COMPILER=$ClangCl" "-DCMAKE_PREFIX_PATH=$sdk" -DCMAKE_BUILD_TYPE=Release
    if ($LASTEXITCODE -ne 0) { throw 'Reference helper configure failed.' }
    & $CMake --build tools/reference-extractor/build --parallel 2
    if ($LASTEXITCODE -ne 0) { throw 'Reference helper build failed.' }
    $env:PATH = (Join-Path $taskRoot 'tools/reference-extractor') + ';' + $env:PATH
    Push-Location private/reference-run
    try {
        & (Join-Path $taskRoot 'tools/reference-extractor/build/reference-extractor.exe') (Join-Path $taskRoot 'private/reference-game') $output *> (Join-Path $taskRoot 'private/evidence/reference-extraction.txt')
        if ($LASTEXITCODE -ne 0) { throw 'Reference image extraction failed.' }
    } finally { Pop-Location }
    Get-FileHash -LiteralPath $output,(Join-Path $taskRoot 'tools/reference-extractor/build/reference-extractor.exe'),(Join-Path $taskRoot 'tools/reference-extractor/rexruntime.dll') -Algorithm SHA256 | ConvertTo-Json | Set-Content private/evidence/extraction-hashes.json
    cargo run --locked --offline -p skate-import -- inspect-image $output > private/evidence/mapped-image.json
    if ($LASTEXITCODE -ne 0) { throw 'Mapped-image inspection failed.' }
} finally { Pop-Location }

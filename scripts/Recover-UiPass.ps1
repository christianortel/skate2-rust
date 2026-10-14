param(
    [Parameter(Mandatory=$true)][string]$ScreensBig,
    [string]$OutputDirectory = 'private/renderer/ui-pass',
    [string]$Probe = 'target/debug/render-probe.exe',
    [ValidateRange(0,42)][int]$Frame = 2,
    [ValidateSet('vulkan','dx12')][string]$Backend = 'vulkan'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
# Resolve caller paths before switching into the root required by private outputs.
$archive = (Resolve-Path -LiteralPath $ScreensBig).Path
$probePath = if ([IO.Path]::IsPathRooted($Probe)) { $Probe } else { Join-Path $root $Probe }
Push-Location $root
try {
    if (-not (Test-Path -LiteralPath $probePath -PathType Leaf)) { throw 'Build render-probe with --features gpu first.' }
    foreach ($extension in @('apt','const','geo','rx2')) {
        $target = Join-Path $OutputDirectory "pressstart_legal.$extension"
        & $probePath extract-big $archive "data\fe\source\screens\main\pressstart_legal.$extension" $target
        if ($LASTEXITCODE -ne 0) { throw "Extraction failed for $extension. Use a fresh private output directory." }
    }
    $scene = Join-Path $OutputDirectory "scene-frame$Frame.json"
    & $probePath recover-ui (Join-Path $OutputDirectory 'pressstart_legal.apt') (Join-Path $OutputDirectory 'pressstart_legal.const') (Join-Path $OutputDirectory 'pressstart_legal.geo') (Join-Path $OutputDirectory 'pressstart_legal.rx2') $scene $Frame
    if ($LASTEXITCODE -ne 0) { throw 'UI recovery failed.' }
    & $probePath render-ui $scene (Join-Path $OutputDirectory "$Backend-frame$Frame.png") $Backend (Join-Path $OutputDirectory "$Backend-frame$Frame-report.json")
    if ($LASTEXITCODE -ne 0) { throw 'Native asset pass failed.' }
    Write-Host 'Completed an experimental recovered UI asset pass. Original frame parity, full boot and performance remain unproven.'
} finally { Pop-Location }

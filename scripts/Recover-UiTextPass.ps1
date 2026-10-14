param(
    [Parameter(Mandatory=$true)][string]$ScreensBig,
    [Parameter(Mandatory=$true)][string]$MiscBootBig,
    [string]$OutputDirectory = 'private/renderer/ui-text-pass-repro',
    [string]$Probe = 'target/debug/render-probe.exe',
    [ValidateRange(0,42)][int]$Frame = 24,
    [ValidateSet('vulkan','dx12')][string]$Backend = 'vulkan'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$screens = (Resolve-Path -LiteralPath $ScreensBig).Path
$misc = (Resolve-Path -LiteralPath $MiscBootBig).Path
$probePath = if ([IO.Path]::IsPathRooted($Probe)) { $Probe } else { Join-Path $root $Probe }
Push-Location $root
try {
    foreach ($extension in @('apt','const','geo','rx2')) {
        & $probePath extract-big $screens "data\fe\source\screens\main\pressstart_legal.$extension" (Join-Path $OutputDirectory "pressstart_legal.$extension")
        if ($LASTEXITCODE -ne 0) { throw 'UI extraction failed. Use a fresh private output directory.' }
    }
    foreach ($language in @('English','Labels')) {
        $directory = $language.ToLowerInvariant()
        & $probePath extract-big $misc "data\fe\languages\$directory\LANGUAGE_${language}_Global_skate2ng.BIN" (Join-Path $OutputDirectory "${language}_Global.bin")
        if ($LASTEXITCODE -ne 0) { throw 'Language extraction failed.' }
    }
    foreach ($extension in @('bmpFont','rx2')) {
        & $probePath extract-big $misc "data\fe\fonts\helvetica_bold.$extension" (Join-Path $OutputDirectory "helvetica_bold.$extension")
        if ($LASTEXITCODE -ne 0) { throw 'Font extraction failed.' }
    }
    $scene = Join-Path $OutputDirectory "scene-frame$Frame.json"
    $textScene = Join-Path $OutputDirectory "scene-initial-text-frame$Frame.json"
    & $probePath recover-ui (Join-Path $OutputDirectory 'pressstart_legal.apt') (Join-Path $OutputDirectory 'pressstart_legal.const') (Join-Path $OutputDirectory 'pressstart_legal.geo') (Join-Path $OutputDirectory 'pressstart_legal.rx2') $scene $Frame
    if ($LASTEXITCODE -ne 0) { throw 'UI metadata recovery failed.' }
    & $probePath add-ui-text $scene (Join-Path $OutputDirectory 'Labels_Global.bin') (Join-Path $OutputDirectory 'English_Global.bin') (Join-Path $OutputDirectory 'helvetica_bold.bmpFont') (Join-Path $OutputDirectory 'helvetica_bold.rx2') $textScene
    if ($LASTEXITCODE -ne 0) { throw 'Original initial text layout failed.' }
    & $probePath render-ui $textScene (Join-Path $OutputDirectory "$Backend-initial-text-frame$Frame.png") $Backend (Join-Path $OutputDirectory "$Backend-initial-text-frame$Frame-report.json")
    if ($LASTEXITCODE -ne 0) { throw 'Native initial-text asset pass failed.' }
    Write-Host 'Rendered original localized initial text with recovered font atlas/metrics. This independent asset pass does not execute a completed constructor, capture live submissions, or establish EAText/frame parity.'
} finally { Pop-Location }

param(
    [Parameter(Mandatory=$true)][string]$MiscbootBig,
    [string]$OutputDirectory = 'private/renderer/ui-text',
    [string]$Probe = 'target/debug/render-probe.exe'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$archive = (Resolve-Path -LiteralPath $MiscbootBig).Path
$probePath = if ([IO.Path]::IsPathRooted($Probe)) { $Probe } else { Join-Path $root $Probe }
Push-Location $root
try {
    foreach ($language in @('English','Labels')) {
        foreach ($part in @('FrontEnd','Global')) {
            & $probePath extract-big $archive "data\fe\languages\$($language.ToLowerInvariant())\LANGUAGE_${language}_${part}_skate2ng.BIN" (Join-Path $OutputDirectory "${language}_${part}.bin")
            if ($LASTEXITCODE -ne 0) { throw 'Language extraction failed; use a fresh private output directory.' }
        }
    }
    foreach ($part in @('FrontEnd','Global')) {
        & $probePath inspect-language (Join-Path $OutputDirectory "Labels_${part}.bin") (Join-Path $OutputDirectory "English_${part}.bin") (Join-Path $OutputDirectory "language-${part}.json")
        if ($LASTEXITCODE -ne 0) { throw 'Key-based language inspection failed.' }
    }
    foreach ($extension in @('bmpFont','rx2')) {
        & $probePath extract-big $archive "data\fe\fonts\helvetica_bold.$extension" (Join-Path $OutputDirectory "helvetica_bold.$extension")
        if ($LASTEXITCODE -ne 0) { throw 'Font extraction failed.' }
    }
    & $probePath inspect-font (Join-Path $OutputDirectory 'helvetica_bold.bmpFont') (Join-Path $OutputDirectory 'helvetica_bold.rx2') (Join-Path $OutputDirectory 'font.json')
    if ($LASTEXITCODE -ne 0) { throw 'Font metadata/atlas inspection failed.' }
    Write-Host 'Recovered private language/font metadata; native text layout and ActionScript execution remain separate requirements.'
} finally { Pop-Location }

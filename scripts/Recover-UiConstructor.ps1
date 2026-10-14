param(
    [Parameter(Mandatory=$true)][string]$ScreensBig,
    [string]$OutputDirectory = 'private/renderer/constructor-repro',
    [string]$Probe = 'target/debug/render-probe.exe'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$archive = (Resolve-Path -LiteralPath $ScreensBig).Path
$probePath = if ([IO.Path]::IsPathRooted($Probe)) { $Probe } else { Join-Path $root $Probe }
Push-Location $root
try {
    foreach ($extension in @('apt','const','geo','rx2')) {
        & $probePath extract-big $archive "data\fe\source\screens\main\pressstart_legal.$extension" (Join-Path $OutputDirectory "pressstart_legal.$extension")
        if ($LASTEXITCODE -ne 0) { throw 'Legal-screen extraction failed. Use a fresh private output directory.' }
    }
    foreach ($extension in @('apt','const')) {
        & $probePath extract-big $archive "data\fe\source\helper\screenmanager.$extension" (Join-Path $OutputDirectory "screenmanager.$extension")
        if ($LASTEXITCODE -ne 0) { throw 'Screen manager extraction failed.' }
    }
    $apt = Join-Path $OutputDirectory 'pressstart_legal.apt'
    $const = Join-Path $OutputDirectory 'pressstart_legal.const'
    $geo = Join-Path $OutputDirectory 'pressstart_legal.geo'
    $rx2 = Join-Path $OutputDirectory 'pressstart_legal.rx2'
    if ((Get-FileHash -LiteralPath $apt -Algorithm SHA256).Hash.ToLowerInvariant() -ne '1c1199b8d3ab824df785facd8212420e7b3ce622a88c12adbdc865659ba3be7e') { throw 'Unrecognized legal-screen input; the observed constructor checkpoint cannot be asserted.' }
    foreach ($definition in @('hd-ntsc','hd-pal','sd-ntsc','sd-pal')) {
        $parts = $definition.Split('-')
        $reportPath = Join-Path $OutputDirectory "$definition.json"
        & $probePath execute-ui-constructor $apt $const $geo $rx2 $parts[0] $parts[1] $reportPath
        # The constructor must stop, not manufacture a successful callback.
        if ($LASTEXITCODE -ne 1) { throw "Expected a strict constructor stop for $definition." }
        $report = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
        if ($report.status -ne 'blocked' -or $report.constructor_complete -or $report.renderer_submission -or $report.instructions_attempted -ne 56 -or $report.instructions_completed -ne 53 -or $report.fault.offset -ne 6012) { throw 'The observed constructor boundary changed; inspect the trace before updating this checkpoint.' }
        if (($report.events | Where-Object {$_.name -eq 'Game.IsHighDef'}).Count -ne 0) { throw 'HD branch unexpectedly ran beyond the unresolved callback.' }
    }
    $manager = Join-Path $OutputDirectory 'screenmanager.apt'
    if ((Get-FileHash -LiteralPath $manager -Algorithm SHA256).Hash.ToLowerInvariant() -ne '077bfcfb3bddd1f2b1f6bed2ff45e20e87d20440f5f0bb035505a875a6f3b792') { throw 'Unrecognized screen manager; do not apply recovered action offsets.' }
    foreach ($offset in @(296,316,5688)) {
        & $probePath inspect-actions $manager (Join-Path $OutputDirectory 'screenmanager.const') $offset (Join-Path $OutputDirectory "screenmanager-actions-$offset.json")
        if ($LASTEXITCODE -ne 0) { throw "Screen manager action inspection failed at $offset." }
    }
    $managerReportPath = Join-Path $OutputDirectory 'screenmanager-execution.json'
    & $probePath execute-screenmanager $manager (Join-Path $OutputDirectory 'screenmanager.const') $managerReportPath
    if ($LASTEXITCODE -ne 1) { throw 'Expected a strict screen-manager initializer stop.' }
    $managerReport = Get-Content -LiteralPath $managerReportPath -Raw | ConvertFrom-Json -AsHashtable
    if ($managerReport.status -ne 'blocked' -or $managerReport.constructor_complete -or $managerReport.renderer_submission -or $managerReport.instructions_attempted -ne 287 -or $managerReport.instructions_completed -ne 285 -or $managerReport.fault.offset -ne 384 -or $managerReport.fault.message -ne 'unresolved NewObject class Array; original instance allocation is not implemented') { throw 'The helper constructor boundary changed; inspect the original bytes and host contract before updating this checkpoint.' }
    $emptyPop = @($managerReport.events | Where-Object {$_.event -eq 'discard-stack-value' -and $_.offset -eq 5741 -and $_.removed -eq $false})
    if ($emptyPop.Count -ne 1) { throw 'Missing original stack-floor Pop evidence.' }
    $parentCall = @($managerReport.events | Where-Object {$_.event -eq 'native-call' -and $_.offset -eq 376 -and $_.name -eq 'MovieClip.constructor'})
    if ($parentCall.Count -ne 1 -or $parentCall[0].arguments.Count -ne 0 -or $parentCall[0].this.name -ne 'inherited-prototype@0x4a6') { throw 'Missing original parent-constructor receiver evidence.' }
    Write-Host 'Verified four explicit display/region inputs stop at the original registration callback. No constructor completion or live renderer submission is claimed.'
    Write-Host 'Verified original zero-depth Pop and MovieClip parent-constructor rules. The helper stops at unimplemented Array instance allocation; native registration is not reached.'
} finally { Pop-Location }

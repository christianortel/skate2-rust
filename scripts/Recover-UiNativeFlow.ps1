param(
    [Parameter(Mandatory=$true)][string]$ScreensBig,
    [Parameter(Mandatory=$true)][string]$Image,
    [string]$OutputDirectory = 'private/renderer/flow-repro',
    [string]$Probe = 'target/debug/render-probe.exe'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$archive = (Resolve-Path -LiteralPath $ScreensBig).Path
$imagePath = (Resolve-Path -LiteralPath $Image).Path
$probePath = if ([IO.Path]::IsPathRooted($Probe)) { $Probe } else { Join-Path $root $Probe }
Push-Location $root
try {
    # Reproduce the normal strict stop first; isolated callback tests below do
    # not resume this constructor or establish the native application state.
    & (Join-Path $PSScriptRoot 'Recover-UiConstructor.ps1') -ScreensBig $archive -OutputDirectory $OutputDirectory -Probe $probePath
    $contractPath = Join-Path $OutputDirectory 'native-flow-contract.json'
    & $probePath inspect-native-flow $imagePath $contractPath
    if ($LASTEXITCODE -ne 0) { throw 'Original native Flow contract inspection failed.' }
    $contract = Get-Content -LiteralPath $contractPath -Raw | ConvertFrom-Json
    if ($contract.templates.Count -ne 145 -or $contract.input_enums.Count -ne 56 -or $contract.executed) { throw 'Native Flow table evidence changed.' }
    $reportPath = Join-Path $OutputDirectory 'template-callback-probe.json'
    & $probePath probe-template-registration (Join-Path $OutputDirectory 'screenmanager.apt') (Join-Path $OutputDirectory 'screenmanager.const') $imagePath $reportPath
    if ($LASTEXITCODE -ne 0) { throw 'Isolated original template callback test failed.' }
    $report = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
    if ($report.status -ne 'isolated-callbacks-completed' -or $report.callback_cases.Count -ne 145 -or $report.omitted_cases.Count -ne 0 -or $report.registry_named_entries -ne 145 -or $report.registry_dense_length -ne 0 -or $report.instructions_attempted -ne 2465 -or $report.instructions_completed -ne 2465) { throw 'The isolated registration callback evidence changed.' }
    if ($null -ne $contract.templates[0].filename -or $contract.templates[0].url_argument -cne 'source/screens/(null)' -or !$contract.templates[0].null_filename_formatting_resolved) { throw 'The original null-filename fallback must remain explicit.' }
    if (@($report.callback_cases.object.object | Sort-Object -Unique).Count -ne 145 -or @($report.callback_cases.name | Sort-Object -Unique).Count -ne 145) { throw 'Each native template must retain a distinct name and record identity.' }
    for ($index = 0; $index -lt 145; $index++) {
        $row = $contract.templates[$index]
        $case = $report.callback_cases[$index]
        if ($case.index -ne $index -or $case.name -cne $row.name -or $case.apt_type -ne 14 -or $null -ne $case.prototype -or $case.record.Count -ne 4 -or $case.record[0] -cne $row.url_argument -or $case.record[1] -ne 0 -or $case.record[2] -ne 0 -or $case.record[3] -cne $row.screen_type_argument) { throw "Native template record $index differs from the original callback arguments." }
    }
    if ($report.helper_constructor_resumed -or $report.helper_constructor_complete -or $report.native_flow_invoked -or $report.native_flow_complete -or $report.renderer_submission -or $report.full_game_boot -or $report.source_helper_stop.offset -ne 1168) { throw 'Isolated callback tests must not advance the Flow or boot boundary.' }
    Write-Host 'Verified all 145 original isolated template callbacks, including the original null-string fallback. Normal Flow, legal-screen registration and game boot remain blocked.'
} finally { Pop-Location }

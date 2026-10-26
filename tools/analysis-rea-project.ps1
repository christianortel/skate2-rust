# SPDX-License-Identifier: MIT
# Project adapter of pinned MIT REA handlers; this does not change REA CLI admission.
param(
    [Parameter(Mandatory=$true)][string]$Request,
    [Parameter(Mandatory=$true)][string]$OutputDirectory,
    [Parameter(Mandatory=$true)][string]$ProjectDirectory,
    [Parameter(Mandatory=$true)][string]$ProjectName,
    [Parameter(Mandatory=$true)][string]$ProgramName
)
$ErrorActionPreference = 'Stop'
$helper = Join-Path $PSScriptRoot 'analysis-rea-project.mjs'
$preparedText = & node $helper prepare $Request $OutputDirectory $ProjectDirectory $ProjectName $ProgramName
if ($LASTEXITCODE -ne 0) { throw 'REA project adapter preparation failed.' }
$prepared = ($preparedText -join "`n") | ConvertFrom-Json
$ghidraArguments = @(
    $prepared.project_directory, $prepared.project_name,
    '-process', $prepared.program_name, '-readOnly', '-noanalysis',
    '-scriptPath', $prepared.output_directory,
    '-postScript', 'ProjectPpcReaBridgeBatch.java', $prepared.request_path, $prepared.observation_path,
    '-log', $prepared.log_path, '-scriptlog', $prepared.script_log_path
)
& (Join-Path $PSScriptRoot 'analysis-ghidra.ps1') @ghidraArguments
$providerExit = $LASTEXITCODE
& node $helper verify $prepared.output_directory $providerExit
exit $LASTEXITCODE

param([Parameter(ValueFromRemainingArguments=$true)][string[]]$ReaArguments)
$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$saved = @{}
$settings = @{
    GHIDRA_INSTALL_DIR = Join-Path $PSScriptRoot 'providers/ghidra_12.1.4_PUBLIC'
    JAVA_HOME = Join-Path $PSScriptRoot 'providers/jdk-21.0.12.1+1'
    REA_ANALYSIS_PROVIDER = 'ghidra'
    TEMP = Join-Path $project 'private/analysis/rea-temp'
    TMP = Join-Path $project 'private/analysis/rea-temp'
}
try {
    New-Item -ItemType Directory -Force $settings.TEMP | Out-Null
    foreach ($key in $settings.Keys) {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, $settings[$key], 'Process')
    }
    & node (Join-Path $PSScriptRoot 'rea-cli/node_modules/rea-agents/scripts/rea.mjs') @ReaArguments
    exit $LASTEXITCODE
} finally {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key], 'Process') }
}

# Changes only this PowerShell process. Never installs or updates shared tools.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
$env:CARGO_HOME = Join-Path $taskRoot 'tools\cargo'
$env:RUSTUP_HOME = Join-Path $taskRoot 'tools\rustup'
$env:CARGO_TARGET_DIR = Join-Path $taskRoot 'target'
$env:PATH = (Join-Path $env:CARGO_HOME 'bin') + ';' + $env:PATH
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (Test-Path -LiteralPath $vswhere) {
    $vsPath = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vsPath) {
        $vcvars = Join-Path $vsPath 'VC\Auxiliary\Build\vcvars64.bat'
        if ($vcvars -match '["%\r\n]') { throw 'Invalid compiler environment path.' }
        $lines = & $env:ComSpec /d /s /c ('"{0}" >nul && set' -f $vcvars)
        if ($LASTEXITCODE -ne 0) { throw 'Compiler environment setup failed.' }
        foreach ($line in $lines) {
            if ($line -match '^([^=]+)=(.*)$') {
                [Environment]::SetEnvironmentVariable($Matches[1], $Matches[2], 'Process')
            }
        }
    }
}
& (Join-Path $env:CARGO_HOME 'bin\rustc.exe') --version
if ($LASTEXITCODE -ne 0) { throw 'Run the isolated toolchain bootstrap first.' }

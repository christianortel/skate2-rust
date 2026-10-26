[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string]$Probe,
    [string]$Python,
    [switch]$Optimize
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$analysisRoot = [System.IO.Path]::GetFullPath((Join-Path $projectRoot 'private/analysis'))
$probeInput = if ([System.IO.Path]::IsPathRooted($Probe)) { $Probe } else { Join-Path $projectRoot $Probe }
$probePath = [System.IO.Path]::GetFullPath($probeInput)
$analysisPrefix = $analysisRoot.TrimEnd([char[]]@('\', '/')) + [System.IO.Path]::DirectorySeparatorChar
if (!$probePath.StartsWith($analysisPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw 'The probe must be a directory inside this workspace''s private/analysis folder.'
}
$probeItem = Get-Item -LiteralPath $probePath
if (!$probeItem.PSIsContainer) { throw 'The probe path must name a directory.' }
for ($cursor = $probeItem; $null -ne $cursor; $cursor = $cursor.Parent) {
    if ($cursor.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
        throw "The probe path must not traverse a symbolic link or junction: $($cursor.FullName)"
    }
    if ($cursor.FullName.TrimEnd([char[]]@('\', '/')) -eq $analysisRoot.TrimEnd([char[]]@('\', '/'))) { break }
}
$builderName = if ($Optimize) { 'build-native-startup-opt1.py' } else { 'build-native-startup-fast.py' }
$builder = Join-Path $analysisRoot $builderName
if (!(Test-Path -LiteralPath $builder -PathType Leaf)) { throw "Native startup builder is missing: $builder" }
if (!(Test-Path -LiteralPath (Join-Path $probePath 'precompile-manifest.json') -PathType Leaf)) {
    throw 'The probe must contain its frozen precompile-manifest.json.'
}

function Test-PythonRuntime {
    param([string]$Executable, [string[]]$Arguments = @())
    try {
        & $Executable @Arguments -c 'import sys; sys.exit(0 if sys.version_info >= (3, 12) else 1)' 2>$null | Out-Null
        return $LASTEXITCODE -eq 0
    } catch {
        return $false
    }
}

Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    $pythonPath = $null
    $pythonArguments = @()
    if ($Python) {
        $pythonPath = (Resolve-Path -LiteralPath $Python).ProviderPath
        if (!(Test-Path -LiteralPath $pythonPath -PathType Leaf) -or !(Test-PythonRuntime $pythonPath)) {
            throw 'The supplied -Python executable must run Python 3.12 or newer.'
        }
    } else {
        foreach ($name in @('python', 'python3', 'py')) {
            foreach ($command in @(Get-Command $name -CommandType Application -ErrorAction SilentlyContinue)) {
                $arguments = if ($name -eq 'py') { @('-3') } else { @() }
                if (Test-PythonRuntime -Executable $command.Source -Arguments $arguments) {
                    $pythonPath = $command.Source
                    $pythonArguments = $arguments
                    break
                }
            }
            if ($pythonPath) { break }
        }
        if (!$pythonPath) {
            $bundledPython = Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cache/codex-runtimes/codex-primary-runtime/dependencies/python/python.exe'
            if ((Test-Path -LiteralPath $bundledPython -PathType Leaf) -and (Test-PythonRuntime $bundledPython)) {
                $pythonPath = $bundledPython
            }
        }
        if (!$pythonPath) { throw 'Python 3.12 or newer is required. Supply its executable with -Python.' }
    }
    Write-Verbose "Using Python: $pythonPath"
    & $pythonPath @pythonArguments $builder $probePath
    if ($LASTEXITCODE -ne 0) { throw "Native startup build failed with exit code $LASTEXITCODE. See the probe's retained build log." }
} finally {
    Pop-Location
}

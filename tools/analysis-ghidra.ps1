param([Parameter(ValueFromRemainingArguments=$true)][string[]]$GhidraArguments)
$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$providerRoot = Join-Path $PSScriptRoot 'providers'
$analysisRoot = Join-Path $project 'private/analysis'
$privateRoot = [IO.Path]::GetFullPath((Join-Path $project 'private'))
function Assert-PrivateAnalysisPath([string]$Value, [bool]$MustBeNew = $false) {
    $full = [IO.Path]::GetFullPath($Value, $project)
    if (!$full.StartsWith($privateRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Ghidra project and evidence paths must stay inside this workspace private directory.'
    }
    $relative = [IO.Path]::GetRelativePath($privateRoot, $full)
    if (($relative -split '[\\/]') | Where-Object { $_ -match ':|[. ]$' }) { throw 'Unsupported analysis output filename.' }
    $probe = $full
    while ($probe.Length -ge $privateRoot.Length) {
        if (Test-Path -LiteralPath $probe) {
            if ((Get-Item -Force -LiteralPath $probe).Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw 'Ghidra output paths must not contain symlinks or junctions.'
            }
        }
        $probe = Split-Path -Parent $probe
    }
    if ($MustBeNew -and (Test-Path -LiteralPath $full)) { throw 'Refusing to overwrite existing Ghidra evidence.' }
    return $full
}
if ($GhidraArguments.Count -lt 2) { throw 'A private project directory and project name are required.' }
$projectDirectory = Assert-PrivateAnalysisPath $GhidraArguments[0]
$projectName = $GhidraArguments[1]
if ($projectName -match '[\\/:]' -or $projectName -match '[. ]$') { throw 'Project name must be a plain filename.' }
if ($GhidraArguments -contains '-overwrite' -or $GhidraArguments -contains '-deleteProject') {
    throw 'Preserved analysis projects cannot be overwritten or deleted by this wrapper.'
}
if ($GhidraArguments -notcontains '-process') {
    foreach ($suffix in @('.gpr','.rep')) { Assert-PrivateAnalysisPath (Join-Path $projectDirectory ($projectName + $suffix)) $true | Out-Null }
}
for ($i = 2; $i -lt $GhidraArguments.Count; $i++) {
    if ($GhidraArguments[$i] -in @('-log','-scriptlog')) {
        if ($i + 1 -ge $GhidraArguments.Count) { throw 'Missing Ghidra log path.' }
        Assert-PrivateAnalysisPath $GhidraArguments[$i + 1] $true | Out-Null
    }
    if ($GhidraArguments[$i] -eq '-postScript' -and $i + 1 -lt $GhidraArguments.Count -and $GhidraArguments[$i + 1] -eq 'BoundedPpcEvidence.java') {
        if ($i + 3 -ge $GhidraArguments.Count) { throw 'Bounded evidence requires target and output paths.' }
        Assert-PrivateAnalysisPath $GhidraArguments[$i + 3] $true | Out-Null
    }
}
foreach ($name in @('home','temp','settings','cache','projects')) {
    New-Item -ItemType Directory -Force (Join-Path $analysisRoot $name) | Out-Null
}
$java = Join-Path $providerRoot 'jdk-21.0.12.1+1/bin/java.exe'
$classpath = Join-Path $providerRoot 'ghidra_12.1.4_PUBLIC/Ghidra/Framework/Utility/lib/Utility.jar'
$vm = @(
    '-Xmx2G', '-XX:ParallelGCThreads=2', '-XX:CICompilerCount=2', '-XX:-UsePerfData',
    '-Djava.system.class.loader=ghidra.GhidraClassLoader', '-Dfile.encoding=UTF8',
    '-Duser.country=US', '-Duser.language=en', '-Djava.awt.headless=true', '-Xshare:off',
    ('-Duser.home=' + (Join-Path $analysisRoot 'home')),
    ('-Djava.io.tmpdir=' + (Join-Path $analysisRoot 'temp')),
    ('-Dapplication.settingsdir=' + (Join-Path $analysisRoot 'settings')),
    ('-Dapplication.cachedir=' + (Join-Path $analysisRoot 'cache'))
    ('-Dskate.analysis.privateRoot=' + $privateRoot)
)
Push-Location $project
try {
    & $java @vm -cp $classpath ghidra.Ghidra ghidra.app.util.headless.AnalyzeHeadless @GhidraArguments
    $result = $LASTEXITCODE
} finally { Pop-Location }
exit $result

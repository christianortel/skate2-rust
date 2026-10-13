# Reproducible analysis helper; no game content is embedded in this script.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Archive,
    [string]$OutputDirectory = 'private/renderer',
    [string]$Probe = 'target/debug/render-probe.exe'
)
$ErrorActionPreference = 'Stop'
$workspaceRoot = Split-Path -Parent $PSScriptRoot
$privateRoot = [IO.Path]::GetFullPath((Join-Path $workspaceRoot 'private'))
$reportRoot = [IO.Path]::GetFullPath($OutputDirectory, $workspaceRoot)
if (!$reportRoot.StartsWith($privateRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Game-derived output must be a subdirectory of this workspace private directory.'
}
# Reject junction/symlink ancestors so the private-only rule is not defeated by a redirect.
$ancestor = $reportRoot
while ($ancestor -and $ancestor.Length -ge $workspaceRoot.Length) {
    if (Test-Path -LiteralPath $ancestor) {
        $item = Get-Item -LiteralPath $ancestor -Force
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Output ancestors must not be reparse points.' }
    }
    $ancestor = Split-Path -Parent $ancestor
}
$null = New-Item -ItemType Directory -Force -Path $reportRoot
$probe = (Resolve-Path -LiteralPath ([IO.Path]::GetFullPath($Probe, $workspaceRoot))).Path
$archive = (Resolve-Path -LiteralPath $Archive).Path
$inventoryText = & $probe inspect-big $archive
if ($LASTEXITCODE -ne 0) { throw 'Rust BIG4/RefPack inspection failed.' }
$inventory = ($inventoryText -join "`n") | ConvertFrom-Json
if ($inventory.archive_sha256 -ne '5c0511dd79ecf16540c65a3c09416443fecc2e1d4739f1c8b8a46fdfefce832f' -or $inventory.entries.Count -ne 900) {
    throw 'Archive revision/count mismatch; this recovery applies only to the verified Skate 2 render archive.'
}
function Assert-NoFileRedirect([string]$path) {
    if ((Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Private output must not be a reparse point.'
    }
}
Assert-NoFileRedirect (Join-Path $reportRoot 'render-big-inventory.json')
Assert-NoFileRedirect (Join-Path $reportRoot 'material-recovery.json')
$inventoryText | Set-Content -LiteralPath (Join-Path $reportRoot 'render-big-inventory.json')
$outputRoot = Join-Path $reportRoot 'recovered'
Assert-NoFileRedirect $outputRoot
$null = New-Item -ItemType Directory -Force -Path $outputRoot
$settings = [System.Xml.XmlReaderSettings]::new()
$settings.DtdProcessing = [System.Xml.DtdProcessing]::Prohibit
$settings.XmlResolver = $null
$settings.MaxCharactersInDocument = 16777216
function Read-PrivateXml([string]$path) {
    $reader = [System.Xml.XmlReader]::Create($path, $settings)
    try { $document = [System.Xml.XmlDocument]::new(); $document.XmlResolver = $null; $document.Load($reader); return $document }
    finally { $reader.Dispose() }
}
function Extract-Entry($entry) {
    $leaf = ($entry.name -split '\\')[-2..-1] -join '__'
    $outputPath = Join-Path $outputRoot $leaf
    Assert-NoFileRedirect $outputPath
    if (!(Test-Path -LiteralPath $outputPath)) {
        $null = & $probe extract-big $archive $entry.name $outputPath
        if ($LASTEXITCODE -ne 0) { throw "Extraction failed: $($entry.name)" }
    }
    if ((Get-FileHash -LiteralPath $outputPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $entry.decoded_sha256) { throw "Hash mismatch: $leaf" }
    return $outputPath
}
$materials = @()
foreach ($entry in $inventory.entries | Where-Object { $_.name.EndsWith('.xml') }) {
    $document = Read-PrivateXml (Extract-Entry $entry)
    $directory = $entry.name.Substring(0, $entry.name.LastIndexOf('\') + 1)
    if ([int]$document.File.Header.vbCount -ne $document.SelectNodes('/File/VertexProgram/Program').Count -or
        [int]$document.File.Header.pbCount -ne $document.SelectNodes('/File/PixelProgram/Program').Count -or
        [int]$document.File.Header.tecCount -ne $document.SelectNodes('/File/Technique').Count) { throw 'Material header count mismatch.' }
    $programs = @()
    foreach ($program in $document.SelectNodes('/File/VertexProgram/Program|/File/PixelProgram/Program')) {
        $asset = @($inventory.entries | Where-Object { $_.name -ceq ($directory + $program.GetAttribute('name')) })
        if ($asset.Count -ne 1 -or $asset[0].decoded_bytes -ne [int]$program.GetAttribute('size')) { throw "Program reference/size mismatch in $($entry.name)" }
        $programs += [ordered]@{id=$program.GetAttribute('id'); name=$program.GetAttribute('name'); bytes=[int]$program.GetAttribute('size'); sha256=$asset[0].decoded_sha256}
    }
    $passes = @()
    foreach ($technique in $document.SelectNodes('/File/Technique')) {
        foreach ($pass in $technique.SelectNodes('Pass')) {
            foreach ($binding in @($pass.VertexShader.index, $pass.PixelShader.index)) {
                if (@($programs | Where-Object {$_.id -ceq $binding}).Count -ne 1) { throw 'Invalid material program binding.' }
            }
            $states = @($pass.SelectNodes('State') | ForEach-Object {[ordered]@{name=$_.GetAttribute('name');value=$_.GetAttribute('value')}})
            $samplers = @($pass.SelectNodes('Sampler') | ForEach-Object {[ordered]@{name=$_.GetAttribute('name'); states=@($_.SelectNodes('SamplerState') | ForEach-Object {[ordered]@{name=$_.GetAttribute('name');value=$_.GetAttribute('value')}})}})
            $passes += [ordered]@{technique=$technique.GetAttribute('name');id=$pass.GetAttribute('id'); vertex_program=$pass.VertexShader.index; pixel_program=$pass.PixelShader.index;states=$states;samplers=$samplers}
        }
    }
    $materials += [ordered]@{archive_name=$entry.name;sha256=$entry.decoded_sha256;programs=$programs;passes=$passes}
}
$shaderSources = @()
foreach ($entry in $inventory.entries | Where-Object { $_.name.EndsWith('.updb') }) {
    $document = Read-PrivateXml (Extract-Entry $entry)
    $shader = $document.SelectSingleNode('/shader-pdb/shaders/shader')
    $sources = @($document.SelectNodes('/shader-pdb/files/file'))
    if (!$shader -or !$sources.Count) { throw "No shader/source evidence: $($entry.name)" }
    $entrypoint = $shader.GetAttribute('entrypoint')
    $sourceText = ($sources | ForEach-Object {$_.InnerText}) -join "`n"
    if (!$entrypoint -or $sourceText -notmatch ('\b' + [regex]::Escape($entrypoint) + '\s*\(')) { throw 'Shader entrypoint absent from embedded source.' }
    $shaderSources += [ordered]@{
        archive_name=$entry.name;sha256=$entry.decoded_sha256;
        entrypoint=$entrypoint;target=$shader.GetAttribute('target');entrypoint_present_in_source=$true;
        source_file_count=$sources.Count;source_characters=($sources | ForEach-Object {$_.InnerText.Length} | Measure-Object -Sum).Sum;
        constant_names=@($shader.SelectNodes('constanttable/*') | ForEach-Object {$_.OuterXml})
    }
}
if ($materials.Count -ne 124 -or $shaderSources.Count -ne 386) { throw 'Unexpected shader/material recovery counts.' }
[ordered]@{status='recovered-material-metadata-and-shader-debug-source-only';archive_sha256=$inventory.archive_sha256;material_count=$materials.Count;shader_debug_count=$shaderSources.Count;materials=$materials;shader_debug=$shaderSources;limitations=@('No geometry, draw-time constants, texture payloads, or camera capture.','Debug source has not yet been matched to executed Xbox shader output.','No renderer execution or performance result.') } | ConvertTo-Json -Depth 15 | Set-Content -LiteralPath (Join-Path $reportRoot 'material-recovery.json')
Write-Output "Recovered $($materials.Count) material XMLs and $($shaderSources.Count) shader debug XMLs; referenced binary shader lengths and extraction hashes checked."

param(
    [Parameter(Mandatory)][string]$Report,
    [Parameter(Mandatory)][ValidatePattern('^startup-[0-9]+$')][string]$Name
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
function Get-NormalizedPath([string]$Value) {
    # Rust canonicalization on Windows records an extended-length path.
    if ($Value.StartsWith('\\?\UNC\', [StringComparison]::OrdinalIgnoreCase)) {
        $Value = '\\' + $Value.Substring(8)
    } elseif ($Value.StartsWith('\\?\', [StringComparison]::OrdinalIgnoreCase)) {
        $Value = $Value.Substring(4)
    }
    [IO.Path]::GetFullPath($Value, $projectRoot)
}
$privateRoot = [IO.Path]::GetFullPath((Join-Path $projectRoot 'private'))
$reportPath = Get-NormalizedPath $Report
$bootPrefix = [IO.Path]::GetFullPath((Join-Path $privateRoot 'boot')) + [IO.Path]::DirectorySeparatorChar
if (!$reportPath.StartsWith($bootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'The execution report must be inside private/boot.'
}
$state = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
if ($state.schema_version -notin @(3,4,5,6) -or !$state.native_execution -or $state.host_os -ne 'windows') {
    throw 'A schema 3, 4, 5 or 6 executed Windows checkpoint is required.'
}
if ($state.schema_version -ge 4 -and $null -eq $state.named_objects) { throw 'Schema 4 or later requires the native object snapshot.' }
if ($state.schema_version -ge 5 -and
    ($null -eq $state.fpscr_unknown_mask -or $null -eq $state.fpr_integer_mask -or !$state.floating_provenance_policy)) {
    throw 'Schema 5 requires floating-point provenance and undefined-status metadata.'
}
if ($state.schema_version -ge 6 -and
    ($null -eq $state.cr_unknown_mask -or !$state.integer_condition_provenance_policy -or
     $null -eq $state.content_files -or !$state.content_file_policy)) {
    throw 'Schema 6 requires integer condition provenance and native content-file state.'
}
$destination = Join-Path $privateRoot "boot/checkpoints/$Name"
if (Test-Path -LiteralPath $destination) { throw 'Refusing to replace a checkpoint.' }
for ($ancestor = Split-Path -Parent $destination; $ancestor; $ancestor = Split-Path -Parent $ancestor) {
    if ((Test-Path -LiteralPath $ancestor) -and
        ((Get-Item -LiteralPath $ancestor -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Checkpoint destination ancestors must not be reparse points.'
    }
}

$validated = @{}
function Assert-Digest([string]$Path, [string]$Expected) {
    if (!$Expected -or (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $Expected) {
        throw "Checkpoint source does not match executed evidence: $Path"
    }
    $validated[$Path] = $Expected
}
$generated = Join-Path $privateRoot 'boot/generated.rs'
$binary = Join-Path $privateRoot 'build/boot/x86_64-pc-windows-msvc/release/skate-native-boot.exe'
$harness = Join-Path $projectRoot 'tools/native-boot.rs'
Assert-Digest $generated $state.compiled_generated_source_sha256
Assert-Digest $binary $state.native_executable_sha256
Assert-Digest $harness $state.compiled_harness_source_sha256
Assert-Digest (Join-Path $privateRoot 'boot/Cargo.lock') $state.compiled_lockfile_sha256
Assert-Digest (Join-Path $projectRoot 'crates/private_output.rs') $state.compiled_private_output_sha256
foreach ($entry in $state.runtime_source_sha256.PSObject.Properties) {
    $parts = $entry.Name.Split('/', 2)
    if ($parts.Count -ne 2 -or $parts[0] -notin @('native-platform', 'ppc-runtime', 'skate-runtime', 'skate-import') -or $parts[1] -notmatch '^[a-z_]+\.rs$') {
        throw 'Unexpected runtime source key in execution report.'
    }
    Assert-Digest (Join-Path $projectRoot "crates/$($parts[0])/src/$($parts[1])") $entry.Value
}
if ($null -ne $state.runtime_manifest_sha256) {
    foreach ($entry in $state.runtime_manifest_sha256.PSObject.Properties) {
        if ($entry.Name -notin @('native-platform', 'ppc-runtime', 'skate-runtime', 'skate-import')) {
            throw 'Unexpected runtime manifest key in execution report.'
        }
        Assert-Digest (Join-Path $projectRoot "crates/$($entry.Name)/Cargo.toml") $entry.Value
    }
}

$files = [ordered]@{
    'execution.json' = $reportPath
    'generated.rs' = $generated
    'skate-native-boot.exe' = $binary
    'native-boot.rs' = $harness
    'boot-slice.spec' = (Join-Path $projectRoot 'config/boot-slice.spec')
    'Cargo.lock' = (Join-Path $privateRoot 'boot/Cargo.lock')
}
if ($null -ne $state.memory_dump) {
    $dump = Get-NormalizedPath $state.memory_dump.path
    if (!$dump.StartsWith($bootPrefix, [StringComparison]::OrdinalIgnoreCase)) { throw 'Unexpected memory snapshot location.' }
    Assert-Digest $dump $state.memory_dump.sha256
    $files['execution.memory.bin'] = $dump
}
$runtimeCrates = @('ppc-runtime', 'skate-runtime', 'skate-import')
if ($state.runtime_source_sha256.PSObject.Properties.Name -contains 'native-platform/lib.rs') {
    $runtimeCrates += 'native-platform'
}
foreach ($crate in $runtimeCrates) {
    $crateRoot = Join-Path $projectRoot "crates/$crate"
    $files["$crate/Cargo.toml"] = Join-Path $crateRoot 'Cargo.toml'
    foreach ($file in Get-ChildItem -LiteralPath (Join-Path $crateRoot 'src') -File -Recurse) {
        $relative = [IO.Path]::GetRelativePath($crateRoot, $file.FullName).Replace('\', '/')
        $files["$crate/$relative"] = $file.FullName
    }
}
$files['private_output.rs'] = Join-Path $projectRoot 'crates/private_output.rs'

# Copy only after all recorded execution identities passed. Each output is new;
# an interrupted copy leaves no final manifest and cannot replace prior evidence.
New-Item -ItemType Directory -Path $destination | Out-Null
$artifacts = foreach ($entry in $files.GetEnumerator()) {
    $target = Join-Path $destination $entry.Key
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
    [IO.File]::Copy($entry.Value, $target, $false)
    $digest = (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($validated.ContainsKey($entry.Value) -and $digest -ne $validated[$entry.Value]) {
        throw 'A checked source changed while preserving the checkpoint.'
    }
    [pscustomobject]@{
        path = $entry.Key
        bytes = (Get-Item -LiteralPath $target).Length
        sha256 = $digest
        execution_digest_checked = $validated.ContainsKey($entry.Value)
    }
}
[pscustomobject]@{
    schema_version = 1
    source_report = [IO.Path]::GetRelativePath($projectRoot, $reportPath).Replace('\', '/')
    source_frozen = $true
    unrecorded_files_policy = 'Files without execution_digest_checked are accompanying snapshots; their identity was not recorded by the executed binary.'
    gameplay_boot_complete = $false
    artifacts = @($artifacts)
} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $destination 'manifest.json') -Encoding utf8
Write-Output "Preserved checked native executable and sources: $destination"

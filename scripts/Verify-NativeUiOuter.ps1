param(
    [Parameter(Mandatory=$true)][string]$HashReference,
    [Parameter(Mandatory=$true)][string]$ObjectReference,
    [string]$Report = ('private/renderer/native-outer-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssfffffffZ') + '.json')
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$reference = (Resolve-Path -LiteralPath $HashReference).Path
$objectReferencePath = (Resolve-Path -LiteralPath $ObjectReference).Path
function Set-PrivateBuildFile([string]$Relative, [string]$Content) {
    # Fixed build files are replaced by rename, never by truncating a possible
    # hardlink. Every parent must remain a real directory below private.
    $path = [IO.Path]::GetFullPath((Join-Path $root $Relative))
    $private = [IO.Path]::GetFullPath((Join-Path $root 'private'))
    if (!$path.StartsWith($private + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) { throw 'Build file outside private.' }
    $parent = $root
    foreach ($part in $Relative.Split('/')[0..($Relative.Split('/').Count - 2)]) {
        $parent = Join-Path $parent $part
        $item = Get-Item -LiteralPath $parent -Force -ErrorAction SilentlyContinue
        if ($null -eq $item) {
            [IO.Directory]::CreateDirectory($parent) | Out-Null
            $item = Get-Item -LiteralPath $parent -Force
        }
        if (!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Private build parent is redirected.' }
    }
    $temporary = $path + '.' + [Guid]::NewGuid().ToString('N') + '.tmp'
    try {
        [IO.File]::WriteAllText($temporary, $Content, [Text.UTF8Encoding]::new($false))
        [IO.File]::Move($temporary, $path, $true)
    } finally { if ([IO.File]::Exists($temporary)) { [IO.File]::Delete($temporary) } }
}
Push-Location $root
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    if ((Get-FileHash -LiteralPath private/images/skate2-rust.bin -Algorithm SHA256).Hash.ToLowerInvariant() -ne 'de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11') { throw 'Unrecognized original UI image.' }
    if ((Get-FileHash -LiteralPath $reference -Algorithm SHA256).Hash.ToLowerInvariant() -ne '77b36331580d6ef38ec399be65ef64e859ba0cb8cf1bd5c8bd993b772cedac3f') { throw 'Unrecognized independent hash reference.' }
    if ((Get-FileHash -LiteralPath $objectReferencePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne 'cca84889fda45bb4276a35abbca2d69e333883ababa6519dfa6a72b2799b8ec0') { throw 'Unrecognized independent object reference.' }
    Set-PrivateBuildFile 'private/ui-outer/src/main.rs' (Get-Content -LiteralPath crates/render-probe/tools/native-ui-outer.rs -Raw)
    Set-PrivateBuildFile 'private/ui-outer/Cargo.toml' @'
[package]
name = "skate-native-ui-outer"
version = "0.1.0"
edition = "2024"
[workspace]
[dependencies]
ppc-runtime = { path = "../../crates/ppc-runtime" }
skate-runtime = { path = "../../crates/skate-runtime" }
render-probe = { path = "../../crates/render-probe" }
serde_json = "=1.0.145"
[profile.release]
overflow-checks = true
'@
    $env:CARGO_INCREMENTAL = '0'
    cargo run -p ppc-aot --locked --offline --target-dir private/renderer-target -- private/images/skate2-rust.bin 82000000 crates/render-probe/tools/ui-outer.spec private/ui-outer/generated.rs --bounded --extern=827AF300 --extern=82D083AC --native-exchange=8240B0E8 --native-exchange=825725D4 --native-exchange=82794764 --exclude=823DAE4C:823DB620
    if ($LASTEXITCODE -ne 0) { throw 'Original UI outer constructor translation failed.' }
    cargo test --manifest-path private/ui-outer/Cargo.toml --offline --target-dir private/renderer-target hash_adapter
    if ($LASTEXITCODE -ne 0) { throw 'Native hash boundary regressions failed.' }
    cargo run --manifest-path private/ui-outer/Cargo.toml --offline --target-dir private/renderer-target -- private/game/default.xex $reference $objectReferencePath $Report
    if ($LASTEXITCODE -ne 0) { throw 'Bounded original UI outer constructor verification failed.' }
    $result = Get-Content -LiteralPath $Report -Raw | ConvertFrom-Json
    if ($result.translated_original_instructions -ne 1608 -or $result.reference_hash_cases -ne 515 -or $result.object_reference_bytes_compared -ne 9776 -or $result.fault -ne 'UnsupportedTarget(2184429904)' -or $result.singleton_allocated -or $result.singleton_installed -or $result.outer_singleton_complete -or $result.native_flow_complete -or $result.helper_resumed -or $result.renderer_submission -or $result.full_game_boot) { throw 'Focused UI outer constructor boundary changed.' }
    foreach ($source in $result.compiled_sources) {
        $path = switch ($source.path) { 'harness' { 'private/ui-outer/src/main.rs' }; 'generated' { 'private/ui-outer/generated.rs' }; 'lockfile' { 'private/ui-outer/Cargo.lock' }; default { $source.path } }
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $source.sha256) { throw "Executed source differs from current file: $path" }
    }
    if ((Get-FileHash -LiteralPath private/renderer-target/debug/skate-native-ui-outer.exe -Algorithm SHA256).Hash.ToLowerInvariant() -ne $result.native_executable_sha256) { throw 'Executed UI outer constructor binary identity changed.' }
    Write-Host "Verified 1608 original UI constructor instructions, 515 hash cases and all 9776 object/guard bytes. Stopped at the first resource allocator; singleton, Flow and game boot remain incomplete. Evidence: $Report"
} finally { Pop-Location }

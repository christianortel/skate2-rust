param(
    [Parameter(Mandatory=$true)][string]$HashReference,
    [string]$Report = ('private/renderer/native-member-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssfffffffZ') + '.json')
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$reference = (Resolve-Path -LiteralPath $HashReference).Path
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
    if ((Get-FileHash -LiteralPath $reference -Algorithm SHA256).Hash.ToLowerInvariant() -ne 'dd918a0f99be222fac80bb10f5d707c265be31af135d27553e69744ae088ed52') { throw 'Unrecognized independent hash reference.' }
    Set-PrivateBuildFile 'private/ui-member/src/main.rs' (Get-Content -LiteralPath crates/render-probe/tools/native-ui-member.rs -Raw)
    Set-PrivateBuildFile 'private/ui-member/Cargo.toml' @'
[package]
name = "skate-native-ui-member"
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
    cargo run -p ppc-aot --locked --offline --target-dir private/renderer-target -- private/images/skate2-rust.bin 82000000 crates/render-probe/tools/ui-member.spec private/ui-member/generated.rs --bounded --extern=827AF300 --extern=82D083AC --native-exchange=8240B0E8
    if ($LASTEXITCODE -ne 0) { throw 'Original UI member translation failed.' }
    cargo test --manifest-path private/ui-member/Cargo.toml --offline --target-dir private/renderer-target hash_adapter
    if ($LASTEXITCODE -ne 0) { throw 'Native hash boundary regressions failed.' }
    cargo run --manifest-path private/ui-member/Cargo.toml --offline --target-dir private/renderer-target -- private/game/default.xex $reference $Report
    if ($LASTEXITCODE -ne 0) { throw 'Focused original UI member did not complete.' }
    $result = Get-Content -LiteralPath $Report -Raw | ConvertFrom-Json
    if ($result.translated_original_instructions -ne 119 -or $result.reference_hash_cases -ne 515 -or $result.name_hash -ne 312581133 -or $result.outer_singleton_complete -or $result.native_flow_complete -or $result.helper_resumed -or $result.renderer_submission -or $result.full_game_boot) { throw 'Focused UI member boundary changed.' }
    foreach ($source in $result.compiled_sources) {
        $path = switch ($source.path) { 'harness' { 'private/ui-member/src/main.rs' }; 'generated' { 'private/ui-member/generated.rs' }; 'lockfile' { 'private/ui-member/Cargo.lock' }; default { $source.path } }
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $source.sha256) { throw "Executed source differs from current file: $path" }
    }
    if ((Get-FileHash -LiteralPath private/renderer-target/debug/skate-native-ui-member.exe -Algorithm SHA256).Hash.ToLowerInvariant() -ne $result.native_executable_sha256) { throw 'Executed UI member binary identity changed.' }
    Write-Host "Verified original native UI member and 515 independent hash cases. Outer singleton, Flow and game boot remain incomplete. Evidence: $Report"
} finally { Pop-Location }

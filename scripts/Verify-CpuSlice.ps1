param(
    [string]$MappedImage = 'private/images/skate2-rust.bin',
    [string]$FunctionSpec = 'private/cpu/functions.spec',
    [string]$Harness = 'private/cpu/slice_harness.rs'
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    if (!(Test-Path -LiteralPath $MappedImage) -or !(Test-Path -LiteralPath $FunctionSpec) -or !(Test-Path -LiteralPath $Harness)) {
        throw 'Private image, function inventory, and harness are required. These game-derived inputs are not distributed with source.'
    }
    cargo test -p ppc-runtime -p ppc-aot --offline
    if ($LASTEXITCODE -ne 0) { throw 'CPU crate tests failed' }
    cargo run -p ppc-aot --offline -- $MappedImage 82000000 $FunctionSpec private/cpu/generated.rs
    if ($LASTEXITCODE -ne 0) { throw 'AOT generation failed' }
    rustc --edition=2024 --crate-name ppc_runtime --crate-type rlib -C opt-level=2 crates/ppc-runtime/src/lib.rs -o private/cpu/libppc_runtime.rlib
    if ($LASTEXITCODE -ne 0) { throw 'Runtime compilation failed' }
    rustc --edition=2024 -C opt-level=2 -C overflow-checks=yes $Harness --extern ppc_runtime=private/cpu/libppc_runtime.rlib -o private/cpu/slice-harness-windows.exe
    if ($LASTEXITCODE -ne 0) { throw 'Native slice compilation failed' }
    & private/cpu/slice-harness-windows.exe private/cpu/rust-windows.snapshots.bin
    if ($LASTEXITCODE -ne 0) { throw 'Native slice checks failed' }
    $rustHash = (Get-FileHash -LiteralPath private/cpu/rust-windows.snapshots.bin -Algorithm SHA256).Hash
    if (Test-Path -LiteralPath private/cpu/cpp-windows.snapshots.bin) {
        $referenceHash = (Get-FileHash -LiteralPath private/cpu/cpp-windows.snapshots.bin -Algorithm SHA256).Hash
        if ($rustHash -ne $referenceHash) { throw "Reference mismatch: Rust $rustHash versus C++ $referenceHash" }
        Write-Output "Snapshot SHA-256 matches existing local C++ evidence: $rustHash"
    } else { Write-Output "Rust snapshot SHA-256: $rustHash; C++ oracle evidence has not been generated locally." }
} finally { Pop-Location }

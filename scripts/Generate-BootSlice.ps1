param(
    [string]$MappedImage = 'private/images/skate2-rust.bin',
    [string]$Output = 'private/boot/generated.rs'
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    $expectedHash = 'de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11'
    $actualHash = (Get-FileHash -LiteralPath $MappedImage -Algorithm SHA256).Hash
    if ($actualHash -ne $expectedHash) { throw 'Boot inventory requires the pinned direct Rust image.' }
    # The CLI enforces private output paths, rejects reparse/hard links, and
    # atomically replaces generated source only after successful translation.
    cargo run -p ppc-aot --offline -- $MappedImage 82000000 config/boot-slice.spec $Output --bounded --native-atomic=82C83970 --native-exchange=82CF6CFC --native-exchange=829B0560 --native-atomic=829B0594 --native-atomic=829B05E4 --exclude=82C752C0:82C752D8 --exclude=82C94308:82C94328 --extern=82D0888C --extern=82D08AEC --extern=82D088FC --extern=82D0895C --extern=82D088EC --extern=82D07FEC --extern=82D083AC --extern=82D07FAC --extern=82D07F9C --extern=82D0884C --extern=82D0831C --extern=82D085EC --extern=82D0830C --extern=82D0832C --extern=82D0869C --extern=82D0842C --extern=82D083FC --extern=82D087DC --extern=82D0879C --extern=82D089CC --extern=82D07FCC --extern=82D07FDC --extern=82D08A3C --extern=82D08A4C --extern=82D0880C --extern=82D083CC --extern=82D0896C
    if ($LASTEXITCODE -ne 0) { throw 'Bounded boot AOT generation failed.' }
    Write-Output 'Generated private native Rust boot statements. Compile/run with the private boot harness separately.'
} finally { Pop-Location }

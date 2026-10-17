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
    cargo run -p ppc-aot --offline -- $MappedImage 82000000 config/boot-slice.spec $Output --bounded --fault-unsupported-instructions --native-exchange=827A32AC --native-exchange=827A32C8 --native-exchange=827A32E4 --native-exchange=827A3300 --native-exchange=827A331C --exclude=823DAEF0:823DB040 --exclude=829F71CC:829F7210 --local-target=823DAEEC:823DB574 --local-target=823DAEEC:823DB594 --local-target=823DAEEC:823DB20C --local-target=823DAEEC:823DB258 --local-target=823DAEEC:823DB2A4 --local-target=823DAEEC:823DB394 --local-target=823DAEEC:823DB280 --local-target=823DAEEC:823DB040 --local-target=823DAEEC:823DB1E8 --local-target=823DAEEC:823DB1C4 --local-target=823DAEEC:823DB230 --local-target=823DAEEC:823DB55C --local-target=823DAEEC:823DB17C --local-target=823DAEEC:823DB478 --local-target=823DAEEC:823DB29C --local-target=823DAEEC:823DB134 --local-target=823DAEEC:823DB2B0 --local-target=829F71C8:829F7220 --local-target=829F71C8:829F7224 --local-target=829F71C8:829F7210 --local-target=829F71C8:829F721C --extern=82D0877C --extern=82D085CC --native-atomic=82C83970 --native-exchange=82CF6CFC --native-exchange=829B0560 --native-atomic=829B0594 --native-atomic=829B05E4 --native-exchange=827A2D58 --native-exchange=827A2D74 --native-exchange=827A2D90 --native-exchange=827A2DAC --native-exchange=827A2DC8 --exclude=82C752C0:82C752D8 --exclude=82C94308:82C94328 --exclude=82A0280C:82A02840 --exclude=827A0868:827A0880 --exclude=827A09BC:827A09CC --local-target=827A09B8:827A09CC --local-target=827A09B8:827A0A10 --local-target=827A09B8:827A0A74 --local-target=827A09B8:827A0AAC --local-target=827A0864:827A0880 --local-target=827A0864:827A0888 --local-target=82A02808:82A02840 --local-target=82A02808:82A02A08 --local-target=82A02808:82A028A4 --local-target=82A02808:82A028B8 --local-target=82A02808:82A028F4 --local-target=82A02808:82A02944 --local-target=82A02808:82A029BC --local-target=82A02808:82A029C4 --local-target=82A02808:82A029CC --local-target=82A02808:82A029D4 --local-target=82A02808:82A029DC --local-target=82A02808:82A029F0 --local-target=82A02808:82A02A04 --extern=82D0888C --extern=82D08AEC --extern=82D088FC --extern=82D0895C --extern=82D088EC --extern=82D07FEC --extern=82D083AC --extern=82D07FAC --extern=82D07F9C --extern=82D0884C --extern=82D0831C --extern=82D085EC --extern=82D0830C --extern=82D0832C --extern=82D0869C --extern=82D0842C --extern=82D083FC --extern=82D087DC --extern=82D0879C --extern=82D089CC --extern=82D07FCC --extern=82D07FDC --extern=82D08A3C --extern=82D08A4C --extern=82D0880C --extern=82D083CC --extern=82D0896C
    if ($LASTEXITCODE -ne 0) { throw 'Bounded boot AOT generation failed.' }
    Write-Output 'Generated private native Rust boot statements. Compile/run with the private boot harness separately.'
} finally { Pop-Location }

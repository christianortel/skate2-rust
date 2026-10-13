param(
    [ValidateSet('Windows','Linux','Android')][string[]]$Targets = @('Linux','Android'),
    [string]$Harness = 'private/cpu/slice_harness.rs'
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    if (!(Test-Path -LiteralPath $Harness) -or !(Test-Path -LiteralPath 'private/cpu/generated.rs')) {
        throw 'Generate the private game-derived Rust slice and harness before cross-compiling.'
    }
    $sysroot = (& rustc --print sysroot).Trim()
    $rustLld = Join-Path $sysroot 'lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe'
    $ndkBin = Join-Path $projectRoot 'tools/android/android-ndk-r30/toolchains/llvm/prebuilt/windows-x86_64/bin'
    $builds = @()
    foreach ($platform in $Targets) {
        $target = switch ($platform) {
            'Windows' { 'x86_64-pc-windows-msvc' }
            'Linux' { 'x86_64-unknown-linux-musl' }
            'Android' { 'aarch64-linux-android' }
        }
        $out = Join-Path $projectRoot ('private/cpu/targets/' + $platform.ToLowerInvariant())
        New-Item -ItemType Directory -Force $out | Out-Null
        $rlib = Join-Path $out 'libppc_runtime.rlib'
        $binary = Join-Path $out $(if ($platform -eq 'Windows') { 'slice-harness.exe' } else { 'slice-harness' })
        & rustc --edition=2024 --crate-name ppc_runtime --crate-type rlib --target $target -C opt-level=2 -C overflow-checks=yes crates/ppc-runtime/src/lib.rs -o $rlib
        if ($LASTEXITCODE -ne 0) { throw "$platform runtime compilation failed" }
        $linkOptions = @()
        if ($platform -eq 'Linux') { $linkOptions = @('-C',('linker=' + $rustLld)) }
        if ($platform -eq 'Android') {
            $clang = Join-Path $ndkBin 'clang.exe'
            if (!(Test-Path -LiteralPath $clang)) { throw 'The pinned portable NDK r30 is missing.' }
            $linkOptions = @('-C',('linker=' + $clang),'-C','link-arg=--target=aarch64-linux-android26')
        }
        & rustc --edition=2024 --target $target -C opt-level=2 -C overflow-checks=yes @linkOptions $Harness --extern ('ppc_runtime=' + $rlib) -o $binary
        if ($LASTEXITCODE -ne 0) { throw "$platform slice compilation failed" }
        if ($platform -ne 'Windows' -and (Test-Path -LiteralPath (Join-Path $ndkBin 'llvm-readelf.exe'))) {
            & (Join-Path $ndkBin 'llvm-readelf.exe') -h -l -d -n $binary | Set-Content (Join-Path $out 'elf-report.txt')
            if ($LASTEXITCODE -ne 0) { throw "$platform ELF inspection failed" }
        }
        $builds += [pscustomobject]@{
            platform=$platform; target=$target; artifact=$binary
            sha256=(Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
            bytes=(Get-Item -LiteralPath $binary).Length
            status='compiled; execution requires separate validation'
            provisional_android_api=$(if ($platform -eq 'Android') {26} else {$null})
        }
    }
    $stamp = Get-Date -AsUTC -Format 'yyyyMMddTHHmmssZ'
    New-Item -ItemType Directory -Force private/evidence | Out-Null
    $manifest = "private/evidence/cross-builds-$stamp.json"
    [pscustomobject]@{
        schema_version=1; rustc=(& rustc --version).Trim(); builds=$builds
        generated_source_sha256=(Get-FileHash -LiteralPath private/cpu/generated.rs -Algorithm SHA256).Hash.ToLowerInvariant()
        harness_sha256=(Get-FileHash -LiteralPath $Harness -Algorithm SHA256).Hash.ToLowerInvariant()
    } | ConvertTo-Json -Depth 5 | Set-Content $manifest
    $builds | Select-Object platform,target,sha256,status | Format-Table
    Write-Output "Build evidence: $manifest"
} finally { Pop-Location }

param(
    [ValidateSet('Windows','Linux','AndroidBuild')][string]$Platform = 'Windows',
    [string]$Distro = 'Skate2RustResearch',
    [switch]$DumpMemory
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    if (!(Test-Path private/boot/generated.rs) -or !(Test-Path private/game/default.xex)) {
        throw 'Generate the bounded private boot translation and import the supported executable first.'
    }
    New-Item -ItemType Directory -Force private/boot/src,private/evidence | Out-Null
    Copy-Item -LiteralPath tools/native-boot.rs -Destination private/boot/src/main.rs
    @'
[package]
name = "skate-native-boot"
version = "0.1.0"
edition = "2024"
[workspace]
[dependencies]
ppc-runtime = { path = "../../crates/ppc-runtime" }
skate-runtime = { path = "../../crates/skate-runtime" }
skate-import = { path = "../../crates/skate-import" }
serde_json = "=1.0.145"
[profile.release]
overflow-checks = true
'@ | Set-Content -Encoding utf8 private/boot/Cargo.toml
    $target = switch ($Platform) {
        'Windows' { 'x86_64-pc-windows-msvc' }
        'Linux' { 'x86_64-unknown-linux-musl' }
        'AndroidBuild' { 'aarch64-linux-android' }
    }
    $stamp = Get-Date -AsUTC -Format 'yyyyMMddTHHmmssZ'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_TARGET_DIR = Join-Path $projectRoot 'private/build/boot'
    if ($Platform -eq 'Linux') {
        $sysroot = (& rustc --print sysroot).Trim()
        $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = Join-Path $sysroot 'lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe'
    }
    if ($Platform -eq 'AndroidBuild') {
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = Join-Path $projectRoot 'tools/android/android-ndk-r30/toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe'
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = '-C link-arg=--target=aarch64-linux-android26'
        if (!(Test-Path -LiteralPath $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER)) { throw 'Pinned NDK r30 is missing.' }
    }
    & cargo build --manifest-path private/boot/Cargo.toml --release --target $target --offline
    if ($LASTEXITCODE -ne 0) { throw 'Native startup compilation failed.' }
    $suffix = if ($Platform -eq 'Windows') { '.exe' } else { '' }
    $binary = "private/build/boot/$target/release/skate-native-boot$suffix"
    $report = "private/boot/native-$($Platform.ToLowerInvariant())-$stamp.json"
    $runExit = $null
    $runOptions = @()
    if ($DumpMemory) { $runOptions += '--dump-memory' }
    if ($Platform -eq 'Windows') {
        & $binary private/game/default.xex $report @runOptions
        $runExit = $LASTEXITCODE
    } elseif ($Platform -eq 'Linux') {
        if ($projectRoot -notmatch '^([A-Za-z]):\\(.*)$') { throw 'Linux runner requires a drive-based workspace.' }
        $linuxRoot = '/mnt/' + $Matches[1].ToLowerInvariant() + '/' + $Matches[2].Replace('\','/')
        & wsl.exe --distribution $Distro --cd $linuxRoot --exec ($linuxRoot + '/' + $binary) private/game/default.xex $report @runOptions
        $runExit = $LASTEXITCODE
    }
    if ($null -ne $runExit -and $runExit -notin @(0,2)) { throw "Native startup runner failed with exit $runExit." }
    if ($null -ne $runExit -and !(Test-Path -LiteralPath $report)) { throw 'Runner did not produce its execution report.' }
    [pscustomobject]@{
        schema_version=1; target=$target; binary=$binary
        executable_sha256=(Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
        generated_source_sha256=(Get-FileHash -LiteralPath private/boot/generated.rs -Algorithm SHA256).Hash.ToLowerInvariant()
        rustc=(& rustc --version).Trim(); linked=$true; executed=($null -ne $runExit)
        exit_code=$runExit; execution_report=$(if ($null -ne $runExit) {$report} else {$null})
        gameplay_boot_complete=$false; apk_created=$false
        context=$(if ($Platform -eq 'Linux') {"WSL2 native Linux: $Distro"} else {$Platform})
    } | ConvertTo-Json | Set-Content "private/evidence/native-boot-$($Platform.ToLowerInvariant())-$stamp.json"
    Write-Output "Native startup evidence saved; a bounded stop is not a completed game boot."
} finally { Pop-Location }

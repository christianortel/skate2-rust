param()
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    $stamp = Get-Date -AsUTC -Format 'yyyyMMddTHHmmssZ'
    New-Item -ItemType Directory -Force private/evidence | Out-Null
    $ndkRoot = Join-Path $projectRoot 'tools/android/android-ndk-r30'
    $clang = Join-Path $ndkRoot 'toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe'
    $latestLinux = Get-ChildItem -LiteralPath private/evidence -Filter 'linux-execution-*.json' -File | Sort-Object Name | Select-Object -Last 1
    [pscustomobject]@{
        schema_version=1; captured_at_utc=$stamp
        windows_host=[pscustomobject]@{
            os=[Environment]::OSVersion.VersionString
            rustc_verbose=@(& rustc -vV)
            cargo=(& cargo --version).Trim()
            installed_targets=@(& rustup target list --installed)
            visual_cpp_tools_version=$env:VCToolsVersion
            windows_sdk_version=$env:WindowsSDKVersion
        }
        linux=[pscustomobject]@{
            target='x86_64-unknown-linux-musl'; linker='rust-lld bundled with Rust 1.99.0'
            most_recent_execution_evidence=$(if($latestLinux){$latestLinux.Name}else{$null})
            recorded_execution_context=$(if($latestLinux){Get-Content -LiteralPath $latestLinux.FullName -Raw | ConvertFrom-Json}else{$null})
            observed_now=$false
        }
        android=[pscustomobject]@{
            target='aarch64-linux-android'; provisional_build_api=26
            ndk_properties=$(if(Test-Path -LiteralPath (Join-Path $ndkRoot 'source.properties')){@(Get-Content -LiteralPath (Join-Path $ndkRoot 'source.properties'))}else{$null})
            clang=$(if(Test-Path -LiteralPath $clang){@(& $clang --version)}else{$null})
            executed_on_device=$false; apk_created=$false
        }
    } | ConvertTo-Json -Depth 8 | Set-Content "private/evidence/platform-toolchains-$stamp.json"
    Write-Output "Toolchain evidence: private/evidence/platform-toolchains-$stamp.json"
} finally { Pop-Location }

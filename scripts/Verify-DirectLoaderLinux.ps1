param(
    [string]$Distro = 'Skate2RustResearch',
    [string]$InputXex = 'private/game/default.xex',
    [string]$WindowsImage = 'private/images/skate2-rust.bin',
    [string]$LinuxWorkspacePath
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    if (!(Test-Path -LiteralPath $InputXex) -or !(Test-Path -LiteralPath $WindowsImage)) {
        throw 'The supported private XEX and direct Rust-Windows image are required.'
    }
    if (!$LinuxWorkspacePath) {
        if ($projectRoot -notmatch '^([A-Za-z]):\\(.*)$') { throw 'Specify -LinuxWorkspacePath for a non-drive workspace.' }
        $LinuxWorkspacePath = '/mnt/' + $Matches[1].ToLowerInvariant() + '/' + $Matches[2].Replace('\','/')
    }
    function Convert-ToLinuxPath([string]$localPath) {
        $full = [IO.Path]::GetFullPath($localPath, $projectRoot)
        if (!$full.StartsWith($projectRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
            throw 'Inputs, outputs and executable must be inside the workspace.'
        }
        return $LinuxWorkspacePath.TrimEnd('/') + '/' + $full.Substring($projectRoot.Length + 1).Replace('\','/')
    }
    $stamp = Get-Date -AsUTC -Format 'yyyyMMddTHHmmssZ'
    New-Item -ItemType Directory -Force private/evidence,private/images | Out-Null
    $env:CARGO_TARGET_DIR = Join-Path $projectRoot 'private/build/linux-loader'
    $sysroot = (& rustc --print sysroot).Trim()
    $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = Join-Path $sysroot 'lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe'
    & cargo build -p skate-import --release --locked --offline --target x86_64-unknown-linux-musl > "private/evidence/linux-direct-loader-build-$stamp.stdout.txt" 2> "private/evidence/linux-direct-loader-build-$stamp.stderr.txt"
    if ($LASTEXITCODE -ne 0) { throw 'Native Linux importer compilation failed.' }
    $binary = Join-Path $env:CARGO_TARGET_DIR 'x86_64-unknown-linux-musl/release/skate-import'
    $image = "private/images/skate2-rust-linux-$stamp.bin"
    $report = @(& wsl.exe --distribution $Distro --exec (Convert-ToLinuxPath $binary) extract-image (Convert-ToLinuxPath $InputXex) (Convert-ToLinuxPath $image))
    $extractExit = $LASTEXITCODE
    $report | Set-Content "private/evidence/linux-direct-extraction-$stamp.json"
    if ($extractExit -ne 0) { throw 'Native Linux direct extraction failed.' }
    $decoded = ($report -join "`n") | ConvertFrom-Json
    $actual = (Get-FileHash -LiteralPath $image -Algorithm SHA256).Hash.ToLowerInvariant()
    $expected = (Get-FileHash -LiteralPath $WindowsImage -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected -or $actual -ne $decoded.image_sha256) { throw 'Linux direct image differs from Windows or its extraction report.' }
    [pscustomobject]@{
        schema_version=1; distro=$Distro; native_linux_execution=$true
        executable_sha256=(Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
        source_sha256=$decoded.source_sha256; image_sha256=$actual; windows_image_sha256=$expected
        images_match=$true; image_bytes=(Get-Item -LiteralPath $image).Length
        compressed_blocks_verified=$decoded.compressed_blocks_verified; lzx_chunks=$decoded.lzx_chunks
        page_digest_semantics_verified=$decoded.page_digest_semantics_verified
        raw_page_sha1_matches=$decoded.raw_page_sha1_matches; page_descriptors=$decoded.page_descriptors
        import_fixups_applied=$decoded.import_fixups_applied
        comparison_scope='Same direct Rust implementation on native Windows and native Linux; no emulator or SDK used by this run.'
    } | ConvertTo-Json -Depth 4 | Set-Content "private/evidence/linux-direct-comparison-$stamp.json"
    Write-Output "Native Linux direct extraction matches Windows: $actual"
    Write-Output "Evidence: private/evidence/linux-direct-comparison-$stamp.json"
} finally { Pop-Location }

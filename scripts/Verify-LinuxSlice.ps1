param(
    [string]$Distro = 'Skate2RustResearch',
    [string]$Slice = 'private/cpu/targets/linux/slice-harness',
    [string]$Reference = 'private/cpu/rust-windows.snapshots.bin',
    [ValidateSet('rust-cross-platform','cpp-oracle')][string]$ReferenceScope = 'rust-cross-platform',
    [string]$LinuxWorkspacePath
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    . (Join-Path $PSScriptRoot 'Enter-RustEnvironment.ps1')
    if (!$LinuxWorkspacePath) {
        if ($projectRoot -notmatch '^([A-Za-z]):\\(.*)$') { throw 'Specify -LinuxWorkspacePath for non-drive workspace locations.' }
        $LinuxWorkspacePath = '/mnt/' + $Matches[1].ToLowerInvariant() + '/' + $Matches[2].Replace('\','/')
    }
    function Convert-ToLinuxWorkspacePath([string]$windowsPath) {
        $fullPath = [IO.Path]::GetFullPath($windowsPath, $projectRoot)
        if (!$fullPath.StartsWith($projectRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
            throw 'Refusing to execute or write an artifact outside this workspace.'
        }
        return $LinuxWorkspacePath.TrimEnd('/') + '/' + $fullPath.Substring($projectRoot.Length + 1).Replace('\','/')
    }
    if (!(Test-Path -LiteralPath $Slice) -or !(Test-Path -LiteralPath $Reference)) {
        throw 'Build the native Linux slice and generate the selected reference snapshots first.'
    }
    $stamp = Get-Date -AsUTC -Format 'yyyyMMddTHHmmssZ'
    New-Item -ItemType Directory -Force private/evidence/linux-tests,private/cpu/linux | Out-Null
    $snapshots = "private/cpu/linux/rust-states-$stamp.bin"
    $runOutput = & wsl.exe --distribution $Distro --exec (Convert-ToLinuxWorkspacePath $Slice) (Convert-ToLinuxWorkspacePath $snapshots)
    $sliceExit = $LASTEXITCODE
    $runOutput | Set-Content "private/evidence/linux-tests/slice-$stamp.txt"
    if ($sliceExit -ne 0) { throw 'Native Linux slice execution failed.' }
    $actual = (Get-FileHash -LiteralPath $snapshots -Algorithm SHA256).Hash.ToLowerInvariant()
    $expected = (Get-FileHash -LiteralPath $Reference -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) { throw "Native Linux snapshot mismatch: $actual versus $expected" }
    $sysroot = (& rustc --print sysroot).Trim()
    $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = Join-Path $sysroot 'lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe'
    $env:CARGO_TARGET_DIR = Join-Path $projectRoot 'private/build/linux-tests'
    $messages = @(& cargo test --workspace --locked --offline --target x86_64-unknown-linux-musl --no-run --message-format=json 2> "private/evidence/linux-tests/build-$stamp.stderr.txt")
    $buildExit = $LASTEXITCODE
    $messages | Set-Content "private/evidence/linux-tests/build-$stamp.jsonl"
    if ($buildExit -ne 0) { throw 'Linux test cross-compilation failed.' }
    $executables = @($messages | ForEach-Object {
        try {
            $item = $_ | ConvertFrom-Json -ErrorAction Stop
            if ($item.reason -eq 'compiler-artifact' -and $item.profile.test -and $item.executable) { $item.executable }
        } catch { }
    } | Sort-Object -Unique)
    if (!$executables.Count) { throw 'Cargo produced no native Linux test executables.' }
    $testResults = @()
    foreach ($executable in $executables) {
        $name = [IO.Path]::GetFileName($executable)
        $output = & wsl.exe --distribution $Distro --exec (Convert-ToLinuxWorkspacePath $executable) --nocapture
        $testExit = $LASTEXITCODE
        $output | Set-Content "private/evidence/linux-tests/$name-$stamp.txt"
        $testResults += [pscustomobject]@{name=$name;exit_code=$testExit;sha256=(Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash.ToLowerInvariant()}
        if ($testExit -ne 0) { throw "Native Linux tests failed: $name" }
    }
    $hostInfo = & wsl.exe --distribution $Distro --exec uname -srvmo
    if ($LASTEXITCODE -ne 0) { throw 'Could not capture the Linux kernel context.' }
    [pscustomobject]@{
        schema_version=1; distro=$Distro; host_context=$hostInfo; native_linux_execution=$true
        physical_steamos_test=$false; slice_sha256=(Get-FileHash -LiteralPath $Slice -Algorithm SHA256).Hash.ToLowerInvariant()
        snapshot_sha256=$actual; reference_sha256=$expected; snapshot_bytes=(Get-Item -LiteralPath $snapshots).Length
        snapshots_match=$true; comparison_scope=$ReferenceScope; tests=$testResults; slice_stdout=$runOutput
    } | ConvertTo-Json -Depth 5 | Set-Content "private/evidence/linux-execution-$stamp.json"
    Write-Output "Native Linux snapshots match: $actual"
    Write-Output "Executed $($executables.Count) Linux test binaries; evidence private/evidence/linux-execution-$stamp.json"
} finally { Pop-Location }

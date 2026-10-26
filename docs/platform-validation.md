# Platform validation

Windows update, 2026-10-26: original-entry v62 reaches the 16-million-statement diagnostic ceiling while initializing source-proven database record 520 of 4,901. It retains 4,231 selected ranges, nine actual workers and 19 native reads totaling 1,724,744 requested bytes. A 431-case whole-function snapshot audit verifies all 84 captured iterator keys terminate correctly, without heap changes; no current lookup or CFG defect was found. The next optimized build retains source/runtime behavior and strict failures while allowing the finite database workload larger diagnostic ceilings. No optimized-entry result is accepted yet. All 238 source snapshot records and actual compiler inputs agree. Original graphics initialization and a usable game window remain unreached; separate synthetic D3D12 pipeline-state validation is not a game frame. Evidence: `private/analysis/natural-entry-unified-v62/execution-boundary-verification.json`, `private/analysis/hash-iterator-p62-audit-v2/report.json`, and `private/renderer/native-pipeline-state-gpu-v1/implementation.json`. Broad 601-test/848-case checks remain historical; Linux/Android gameplay is unverified.

Current development priority is the native Windows game. Linux, Android and multiplayer work is deferred until that path is established. Earlier platform results below remain evidence for their recorded source snapshots, not current game support claims.

Historical Windows source composition: **584 passed, two live-display tests excluded**, with strict all-target/GPU Clippy and formatting. The exact rebuilt `LWA` compiler passes 848 original-function cases, comparing 16,150,080 legacy bytes and 64 independently checked FPSCR fields. Its snapshots and selected generated functions remain byte-identical to the preceding regression. Evidence: `private/evidence/windows-lwa-20261025-v1-tested-sources.json` and `cpu-regression-lwa-20261025-v1/freeze.json`.

Complete original-state acceptance is through natural-entry v15, using the earlier 579-tested kernel. Later REA-assisted v18 contains 3,749 selected ranges and executes original startup to the unavailable content-device query, with source/executable and execution-boundary verification; full newer changed-state acceptance is separate. A distinct hidden Win32/D3D12 component verifies actual queue completion and surface presentation, while title initialization remains unconnected. Neither result establishes a usable game window or playable area. Evidence: `private/analysis/natural-entry-unified-v15/freeze.json`, `natural-entry-unified-v18/execution-boundary-verification.json` and `private/renderer/native-windows-owner-v1/freeze.json`.

Earlier native-worker composition: **545 tests**, strict all-target/GPU Clippy and formatting pass, with two live-display tests excluded. Natural-entry v3 executes five original workers and the native startup/timing path to the socket-event wait, preserving actual pending waits and joining every worker. This remains a startup diagnostic without game-driven rendering or gameplay. Source and execution scopes: `private/evidence/windows-direct-worker-20261025-v2-tested-sources.json` and `private/analysis/natural-entry-unified-v3/freeze.json`.

Windows update, 2026-10-25: 532 workspace tests pass with strict all-target/GPU Clippy and formatting; two live-display tests are excluded. The original XEX entry executes static initialization and application core startup with three real workers, stopping at the next network call. The newer Winsock launch adapter is tested separately and awaits original-game integration. Neither result establishes a usable game window, gameplay or a player package. Evidence: `private/evidence/windows-network-20261025-v1-tested-sources.json` and `private/analysis/natural-entry-unified-v1/freeze.json`.

Two optional GPU builds were already running when that priority changed. The Android ARM64 `render-probe --features gpu` binary linked successfully with NDK r30 at provisional API 26; it was not executed and no APK was created. The Linux musl GPU build failed to link because its self-contained linker environment could not find `-ldl`. The isolated Alpine WSL environment exposed `/dev/dxg`, but the inspected paths had no native Vulkan loader. No Linux GPU pass was executed, and no portability repair was attempted after the priority change. Exact Cargo output and artifact hashes are preserved in `private/evidence/gpu-cross-builds-20261014.json` and its referenced logs.

Snapshot status: 2026-10-13. This is a standalone Skate 2 research project with Linux and Android as later targets. There is no cross-game integration requirement. The binaries below execute or compile only the bounded translation test; none is a playable game, launcher, SteamOS package or Android APK.

## Checked results

| Lane | Actual artifact and check | Result | Boundary |
| --- | --- | --- | --- |
| Windows x64 | Native Rust six-function slice against the isolated existing C++ function-body oracle | 848 deterministic scenarios; 16,150,336 output bytes match exactly | Synthetic machine states and synthetic indirect-call target; no console trace or full-game boot |
| Linux x64 | Native `x86_64-unknown-linux-musl` ELF executed inside WSL2, Alpine 3.24.2 x86_64, kernel `6.6.87.2-microsoft-standard-WSL2` | Same 848 scenarios and output hash as Windows Rust/C++; unknown indirect target rejected | Real Linux code execution in a VM; physical Linux/SteamOS graphics, controls and lifecycle untested |
| Linux workspace tests | Cargo-produced native Linux test executables for `ppc-runtime`, `ppc-aot`, `skate-import`, `render-probe` | 43 tests passed, zero failed, across eight test executables | Includes generated CPU semantics, strict return/FP gates, import and private-output validation, and renderer asset/evidence validation; no GPU scene rendering |
| Linux direct Rust importer | Native Linux importer verified, decrypted and decompressed the actual supplied XEX | Its 15,794,176-byte image matches the direct Rust-Windows image exactly; all 98 compressed blocks verified, 482 LZX chunks decoded | No emulator/SDK used; page-descriptor digest semantics remain unresolved; no game execution |
| Android ARM64 slice | Linked ELF64 AArch64 PIE with Android NDK r30 and API 26 build target | Compilation and ELF inspection passed | Not executed on Android; not an APK; no device support claim |
| Android Rust workspace | `cargo check --workspace --target aarch64-linux-android --locked --offline` | All four workspace crates checked successfully | `cargo check` does not link or execute the workspace applications |
| Retroid Pocket 5 | User-reported available device | No attached-device execution evidence | Model, Android build, controller axes, Vulkan features and sustained performance remain to be collected on-device |
| Steam Deck / physical Linux | No physical device available for this run | Untested | WSL2 does not substitute for Gaming Mode, suspend/resume or Vulkan/driver tests |

The common state-output SHA-256 is:

```text
6c0cc8ad8084e9aeed15a2d3650c8d3be1d7c8348ea38249755360f928a2a3a7
```

This agreement supports the selected Rust translation and explicit guest-memory approach on Windows/Linux x64. Floating-point cases are deliberately exact finite values; exceptional values, full FPSCR behavior and broader CPU semantics remain incomplete. Android instruction selection and linking have been exercised, but ARM64 execution equivalence remains unproven until the same output is obtained on an Android device.

The final Linux suite includes Unix-specific literal-backslash filename and symbolic-link output regressions, plus hardlink-preserving output replacement. Its four generated-native semantics tests cover the bounded CPU guards independently of the 848 valid-state snapshots. The final platform builds use the regenerated slice with strict LR-return and unsupported floating-point checks; its valid-state output digest remains unchanged.

The direct Rust image SHA-256 on both Windows and native Linux is `de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11`. This establishes platform equivalence for the same Rust extractor. Independent comparison with the historical SDK image finds only 47 import-fixup bytes in 12 variable slots; its entire mapped code section agrees. Neither comparison resolves the 241 stored page-descriptor hash semantics: reports retain `page_digest_semantics_verified=false` and zero naive raw-page matches. See `docs/direct-loader.md` for that format boundary.

## Reproducible development checks

Prerequisites are the isolated Rust toolchain, locally installed target standard libraries, original supported XEX, and private generated source/harness. The default image is now `private/images/skate2-rust.bin`, produced directly by the Rust importer. Linux platform equivalence normally compares against Rust-Windows snapshots; the C++ oracle is an optional independent historical comparison. No SDK, emulator executable or C++ loader is required for the normal extraction/build/execution workflow. Private game-derived inputs are not published with source. Tool versions and official download digests are pinned in `tools/platform-pins.json`. No script modifies the earlier C++ project.

From the project root in PowerShell:

```powershell
& scripts/Verify-CpuSlice.ps1
& scripts/Build-CpuSliceTargets.ps1 -Targets Linux,Android
& scripts/Verify-LinuxSlice.ps1 -Distro Skate2RustResearch
& scripts/Verify-DirectLoaderLinux.ps1 -Distro Skate2RustResearch
& scripts/Check-AndroidWorkspace.ps1
& scripts/Capture-PlatformToolchains.ps1
```

`Build-CpuSliceTargets.ps1` links the runtime and actual private translated slice for each selected target. It writes target binaries and ELF reports under `private/cpu/targets/`, with an immutable timestamped build manifest under `private/evidence/`. Its optional Windows target compiles a separate copy without replacing the C++ oracle or existing game executable.

`Verify-LinuxSlice.ps1` uses an already registered named WSL distribution. It does not install or unregister distributions or change the default. It runs the native Linux slice, compares the complete output digest with Rust-Windows snapshots, compiles all workspace test executables with Cargo's JSON artifact output, then executes those Linux binaries directly using `wsl --exec`. Its manifest labels this `rust-cross-platform`, which establishes platform equivalence rather than an independent implementation oracle. An optional `-Reference private/cpu/cpp-windows.snapshots.bin -ReferenceScope cpp-oracle` compares with the preserved C++ evidence. Both comparisons retain the expected digest. The default `/mnt/<drive>` workspace mapping can be overridden with `-LinuxWorkspacePath` for a nonstandard mount layout.

`Verify-DirectLoaderLinux.ps1` builds the Rust importer for native Linux, executes it against the original private XEX in the same distribution, and compares a fresh timestamped image with the Windows direct-extraction image. It preserves the complete extractor report and a separate comparison manifest. It invokes no SDK or emulator. Its cache is `private/build/linux-loader`; the image writer refuses to replace an existing file.

`Check-AndroidWorkspace.ps1` is deliberately recorded as a compile check. The separate slice build supplies the successful Android link proof. `Capture-PlatformToolchains.ps1` captures the Windows host Rust/Cargo/MSVC/SDK versions, installed Rust targets, pinned NDK properties and Clang version, plus the latest recorded Linux execution context. It does not present that historical Linux record as a new execution.

The scripts' filesystem caches and build products remain in this workspace. Linux test artifacts use `private/build/linux-tests`; Android check artifacts use `private/build/android-check`. Their environment changes affect only the invoking PowerShell process. Running Linux processes requires access to the local WSL service, which may be unavailable inside a restricted agent sandbox.

## Toolchain and runtime boundaries

The checked host uses Rust 1.99.0, Cargo 1.99.0, MSVC tools 14.44.35207 and Windows SDK 10.0.26100.0. The Linux slice is a native x64 musl-target ELF using Rust's bundled `rust-lld`; it does not launch a Windows executable, Wine or Proton. The musl C runtime belongs to this development target and is an explicit bundled non-Rust runtime dependency to review before Linux player packaging. It does not make the project source non-Rust, but it must remain in the dependency/license inventory.

The Android slice uses NDK `30.0.16248370` (`r30`), `clang --target=aarch64-linux-android26`, and Rust's `aarch64-linux-android` target. ELF inspection confirms AArch64, `/system/bin/linker64`, and the platform libraries `libc.so` and `libdl.so`. No ReXGlue/Xenia C++ library is linked into this slice. The NDK is a development tool; Android's loader and system libraries are platform dependencies.

API 26 is a provisional link configuration chosen for this CPU-only experiment. It is not the supported Android floor, a graphics requirement, or a claim that every device at that API works. Rust's [Android target documentation](https://doc.rust-lang.org/rustc/platform-support/android.html) describes cross-compilation and ELF/std support. Android's [NDK integration guide](https://developer.android.com/ndk/guides/other_build_systems) documents target/API selection; the build script uses its direct Clang invocation approach. The actual application's API/device floor depends on measured renderer, storage, lifecycle and input requirements.

## Private evidence index

| Evidence | Contents |
| --- | --- |
| `private/cpu/windows-comparison.json` | Windows Rust/C++ byte-for-byte comparison and scope |
| `private/cpu/linux/rust-states.bin` | Initial matching native Linux state snapshots |
| `private/evidence/linux-execution-20261013T233730Z.json` | Final guarded direct-image 848-case Rust platform comparison and all eight Linux test executable hashes/exit codes |
| `private/evidence/linux-tests/*-20261013T233730Z.txt` | Individual outputs: 5 AOT library, 3 AOT CLI, 4 generated native semantics, 5 runtime, 6 render-probe, 17 importer library, 3 importer CLI tests; one zero-test renderer binary harness |
| `private/evidence/linux-direct-extraction-20261013T233731Z.json` | Native Linux direct extraction's complete format/integrity report, after the CLI private-output guard |
| `private/evidence/linux-direct-comparison-20261013T233731Z.json` | Linux/Windows direct-image hash equivalence and explicit unresolved page-digest status |
| `private/evidence/cross-builds-20261013T233717Z.json` | Final linked Linux/Android slice hashes and private source identities |
| `private/cpu/targets/android/elf-report.txt` | Android machine type, interpreter, imports and NDK/API note |
| `private/evidence/android-workspace-check-20261013T233712Z.json` | Final workspace check including path and CPU guards; timestamped siblings preserve command diagnostics |
| `private/evidence/platform-toolchains-20261013T233759Z.json` | Windows/Linux/Android development toolchain metadata |

Evidence files can contain local paths and are excluded from public staging. Build hashes are specific to this build invocation; reproducible commands and pinned dependencies are established, but clean-machine bit-identical executable reproducibility has not yet been demonstrated.

## Next platform gates

The first Android execution gate is to run the existing ARM64 slice on the Retroid Pocket 5 and compare the same 848 state records. Record the actual model, OS/API, ABI and execution result. This should precede any gameplay or supported-device statement. An Adreno/Mali device matrix remains a later graphics requirement; no GPU is inferred from a device nickname.

The next graphics gate on both Linux and Android is an actual recovered Skate 2 pass with queried features/formats, image checks and GPU/CPU timings. The Android [native Vulkan guidance](https://developer.android.com/games/develop/vulkan/native-engine-support) requires runtime device/API capability checks; Android version alone is insufficient. No Vulkan result follows from the CPU ELF.

Physical Linux/SteamOS and Android acceptance still requires graphics, game streaming, input, audio, saves, lifecycle, sustained gameplay and usable compiled packaging. The available Retroid hardware and later opt-in external tests can supply missing evidence. Multiplayer remains a separate unimplemented track: these local CPU results establish neither sessions nor cross-platform replication.

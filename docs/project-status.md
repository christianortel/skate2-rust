# Project status and evidence

Checkpoint: 2026-10-13. **This is a native Rust recompilation research project, not a playable port yet.** Linux is the lead target; Windows and Android remain required. The requested standalone game, launcher/settings, dedicated renderer, campaign, replay, audio, saves and full multiplayer are not replaced by a compile check or a working menu.

The final execution path must contain compiled native Rust game code and platform adapters. No Xenia/ReXGlue runtime, carried-forward C++ game, general PowerPC interpreter/JIT, Wine, Proton or streaming is acceptable. Development comparisons are separate from this invariant and must not become player dependencies.

## Implemented and checked

- A separate local Git repository, Rust workspace, tool/cache directories, imported data and private evidence. The existing C++ project was used as a read-only reference.
- Exact supported XEX revision verified. Rust importer copied and verified 141 files / 6,747,643,866 bytes. A completed interrupted stage was resumed only after manifest, source and staged-data revalidation.
- Direct Rust AES-CBC/SHA-1/LZX extraction of the supported image now replaces the development SDK extractor in the normal workflow. The entire code section matches the historical reference; all 47 differing bytes fall in 12 recorded kernel variable-import slots in its data section, with no unexplained differences. No import fixups are applied by Rust. Page-descriptor digest interpretation remains unverified, separately from the successful whole-file and compressed-block integrity checks.
- Safe Rust memory/AOT implementation for six actual game functions / 33 machine words. Native Windows and Linux runs matched all 848 bounded test scenarios against an isolated C++ reference. All 16,150,336 snapshot bytes matched; this is not original-console fidelity proof.
- Final Windows validation passed 40 tests, strict Clippy checks and the release build; native Linux passed 43 tests, including three Unix-specific path checks. Regression checks cover return-target changes, unsupported floating loads/stores, cross-platform import filenames and private output boundaries. Generated AOT output is replaced without truncating another hardlink to an original file. Native Windows binary imports contain only the inventoried system/CRT libraries.
- Android ARM64 ELF of the same slice linked successfully; workspace compile checks passed. No Android execution, APK or Retroid gameplay result exists.
- Actual `render.big` recovery: 900 entries, 124 material descriptions, 386 shader debug XMLs containing HLSL, and verified program links. Geometry/camera/draw capture, shader output parity and a dedicated rendered pass remain absent.
- REA installed and capability-tested locally. Its pinned provider rejects this target. Direct Ghidra mapped the same six function ranges; all 33 words/range hashes matched, with only 32 decoded because the VMX128 store is unsupported by the generic decoder.

The current source has no success-returning game-service stubs and forbids unsafe code in authored Rust crates. Absent services stay absent. External libraries, system runtimes and development tools remain separately inventoried.

## Milestones

| Gate | Status | Next dependency |
| --- | --- | --- |
| A — isolated project and pinned inputs | Established for this research environment | Clean-host reproducibility and later device/toolchain expansion |
| B — verified Rust slice | Bounded Windows/Linux proof; incomplete acceptance | Real indirect target state, full CPU/FP status semantics and Android execution |
| C — CPU/runtime boot path | Not implemented | Broader verified translation, loader/import handling and real reached services |
| D — dedicated renderer prototype | Not achieved | Complete real draw workload, native pass, image comparison and measured cost |
| E — playable Free Skate and career | Not implemented | CPU/runtime, renderer, input, audio, streaming, saves and gameplay integration |
| F — PC features and controlled performance | Not achieved | Faithful gameplay baseline; timing/display/controller checks and fair comparisons |
| G — two-PC private Free Skate | Not implemented | Executed session/replication investigation and independent clients |
| H — wider gameplay and player release | Not available | Sustained coverage, clean installs, packaging and distribution review |
| I — native SteamOS gameplay | Untested | Actual Deck hardware; WSL is only a Linux CPU test environment |
| J — native Android gameplay | Build-only CPU proof | Retroid execution, Vulkan capabilities, lifecycle, controls and sustained play |
| K — cross-platform private session | Not implemented | Each platform playable plus compatible replicated game state |

## Claims to evidence

| Claim | Local evidence | What it does not establish |
| --- | --- | --- |
| Correct supported input and complete private copy | `private/evidence/xex-verification.json`, `import.json`, `private/game/import-manifest.json` | Other revisions, ISO extraction or game boot |
| Machine words drive AOT Rust | `private/cpu/function-evidence.json`, `generated.rs`, `private/analysis/bounded-validation.json` | Complete function discovery, executable-wide semantics |
| Emulator-independent extraction | `private/images/skate2-rust.bin`, `private/analysis/direct-vs-reference-image.json`, `direct-rust-bounded-validation.json` | A bootable runtime or verified legacy page-descriptor digest algorithm |
| Bounded Windows equivalence | `private/cpu/windows-comparison.json`, paired complete snapshot files | Original-console execution or full FPSCR behavior |
| Final Windows build, lints and regression checks | Timestamped `private/evidence/windows-checkpoint-*.json` with source/artifact hashes and logs | Clean-host install, gameplay, or performance |
| Native Linux slice execution | Timestamped `private/evidence/linux-execution-*.json` and corresponding test output | SteamOS, GPU/controls, physical-device support |
| Android code generation and link | `private/evidence/cross-builds-*.json`, `private/cpu/targets/android/elf-report.txt` | Android execution, APK, sustained performance |
| Shader asset recovery | `private/renderer/repro-clean/material-recovery.json`, archive inventory | Correct shader output or dedicated rendering |
| REA limitation verified | `private/analysis/rea-xex-attempt.json`, provider diagnostic and pinned source docs | That REA decompiled or recompiled Skate 2 |
| No demonstrated renderer gain | No equivalent pass/scene benchmark yet | Any FPS, latency, power or superiority claim |

## Engineering decision and remaining blockers

Keep the bounded AOT approach with explicit guest addresses. Do not generate the entire discovered function set before verifying the missing semantics. Native shader reconstruction is promising because original HLSL and material metadata exist, but there is no measured renderer result. The next graphics task is the real font-pass capture documented in [renderer experiment](renderer-experiment.md), followed by warehouse/alley and demanding animated scenes. A structural workload manifest is not a capture.

The Retroid Pocket 5 is available for later testing but has not been connected or exercised in this run. Physical Linux/Steam Deck testing will need external testers once a useful package exists. No public package, release, server or game asset has been uploaded. No performance claim, fixed player issue, universal Android specification or multiplayer ETA is supported.

See [architecture](architecture.md), [executable inventory](executable-inventory.md), [platform evidence](platform-validation.md), [hardware and regression matrix](hardware-validation.md), and [multiplayer acceptance](multiplayer.md) for the concrete follow-on gates.

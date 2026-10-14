# Project status and evidence

Checkpoint: 2026-10-13 (local date). **This is a native Rust recompilation research project, not a playable port yet.** The latest user instruction makes a working Windows x64 Rust game the immediate priority. Linux, Android and multiplayer follow that result; the original Linux-first order is superseded. The requested standalone game, launcher/settings, dedicated renderer, campaign, replay, audio, saves and full multiplayer are not replaced by a compile check or a working menu.

The full-game goal is active. Work now follows the real Windows startup path and reconstructs the corresponding native rendering behavior. A successful Windows acceptance requires original startup to reach a usable game window, functioning input, and actual playable gameplay. Independent asset previews and bounded startup probes do not satisfy that acceptance.

The final execution path must contain compiled native Rust game code and platform adapters. No Xenia/ReXGlue runtime, carried-forward C++ game, general PowerPC interpreter/JIT, Wine, Proton or streaming is acceptable. Development comparisons are separate from this invariant and must not become player dependencies.

## Implemented and checked

- A separate local Git repository, Rust workspace, tool/cache directories, imported data and private evidence. The existing C++ project was used as a read-only reference.
- Exact supported XEX revision verified. Rust importer copied and verified 141 files / 6,747,643,866 bytes. A completed interrupted stage was resumed only after manifest, source and staged-data revalidation.
- Direct Rust AES-CBC/SHA-1/LZX extraction of the supported image now replaces the development SDK extractor in the normal workflow. The entire code section matches the historical reference; all 47 differing bytes fall in 12 recorded kernel variable-import slots in its data section, with no unexplained differences. No import fixups are applied by Rust. Page-descriptor digest interpretation remains unverified, separately from the successful whole-file and compressed-block integrity checks.
- Safe Rust memory/AOT implementation for six actual game functions / 33 machine words. Native Windows and Linux runs matched all 848 bounded test scenarios against an isolated C++ reference. All 16,150,336 snapshot bytes matched; this is not original-console fidelity proof.
- The earlier committed baseline passed 40 Windows tests, strict Clippy checks and a release build; native Linux passed 43 tests. Subsequent startup/renderer checks are recorded separately below. Regression checks cover return-target changes, unsupported floating loads/stores, cross-platform import filenames and private output boundaries. Generated AOT output is replaced without truncating another hardlink to an original file.
- Android ARM64 ELF of the same slice linked successfully; workspace compile checks passed. No Android execution, APK or Retroid gameplay result exists.
- Native startup checkpoint 04 executes 1,031 original instructions through the real entry, heap reserve/commit, initial process query and critical-section initialization, stopping explicitly at untranslated helper `82C74B18`. Windows and native Linux produced identical complete register state, service/call traces and hashes of all 10 mapped regions / 16,138,521 bytes from identical generated source. The same Android executable linked but was not run. These cross-platform checks were underway before the Windows-first priority change; further platform work is deferred.
- Latest Windows checkpoint 11 translates 46 function ranges and executes 4,805 original instructions with 34 completed service calls. Heap initialization, real calloc allocations, the executable privilege check, TLS setup, callback registration and early initializer tables execute. It stops at untranslated initializer `82C87E78`, reached through the actual table walker at `82C786C8`. The frozen native executable, generated source, runtime sources, complete state and hashes are preserved under `private/boot/checkpoints/startup-11/`; earlier checkpoints remain intact.
- The first allocation's entire 64 KiB heap matches independently calculated metadata, list and payload mutations. The subsequent entire heap, TLS and image regions match the original CRT setup and callback registration's expected writes. Optional complete memory snapshots allow independent inspection of every mapped region. The original translated memset also passes 12,336 cases against independently constructed buffers, including unchanged surrounding bytes.
- `skate-runtime` now owns reached XEX metadata/header/privilege queries, sparse initial thread fields, declared TLS slots, bounded heap reserve/commit and uncontended recursive critical sections. Twenty-one runtime tests passed. Unknown services, DPC execution, contention, unsupported VM flags and code gaps remain explicit faults.
- The current Windows checkpoint passed all 101 workspace tests with GPU features enabled, strict Clippy and formatting checks. All 848 original real-function regression cases still match the preserved complete C++ reference snapshots. These are bounded implementation checks, not full-game or original-console fidelity proof.
- Actual `render.big` recovery: 900 entries, 124 material descriptions, 386 shader debug XMLs containing HLSL, and verified program links. A separate native UI pass recovered actual APT/GEO placement, 5 draws / 10 triangles and 3 textures at 1280x720. Windows Vulkan and DX12 on the RTX 3060 Laptop produced identical RGBA output. Three text nodes and two action controls are omitted; original-frame parity and game-connected rendering remain unproven.
- A later independent Windows Vulkan asset preview also renders the original font atlas and keyed initial localized strings: 78 draws / 156 triangles / 4 textures at authored frame 24. Live constructor behavior changes that text; this preview explicitly does not execute the constructor. Font layout policy and original image parity remain unverified.
- A separate bounded Rust APT script executor completes 53 original script operations, with 56 attempted across nested calls, before the legal-screen constructor stops at unresolved `ScreenManager.OnLoaded`. All four HD/SD and PAL/NTSC inputs reproduce this boundary. The original ScreenManager helper separately completes 271 operations and faults on an empty-stack `Pop` at offset `0x166D`; its operand-stack convention remains unresolved. Registry and native listener state are also still needed for screen loading. No result is fabricated and no blocked constructor state is sent to the renderer.
- REA installed and capability-tested locally. Its pinned provider rejects this target. Direct Ghidra mapped the same six function ranges; all 33 words/range hashes matched, with only 32 decoded because the VMX128 store is unsupported by the generic decoder.

The current source has no success-returning game-service stubs and forbids unsafe code in authored Rust crates. Absent services stay absent. External libraries, system runtimes and development tools remain separately inventoried.

## Milestones

| Gate | Status | Next dependency |
| --- | --- | --- |
| A — isolated project and pinned inputs | Established for this research environment | Clean-host reproducibility and later device/toolchain expansion |
| B — verified Rust slice | Bounded Windows/Linux proof; incomplete acceptance | Real indirect target state, full CPU/FP status semantics and Android execution |
| C — CPU/runtime boot path | Real bounded startup executes; full boot incomplete | Next actual table initializer, remaining initialization and reached services |
| D — dedicated renderer prototype | Partial native original UI asset pass | Runtime action/text state, game integration, original image comparison and measured cost |
| E — playable Free Skate and career | Not implemented | CPU/runtime, renderer, input, audio, streaming, saves and gameplay integration |
| F — PC features and controlled performance | Not achieved | Faithful gameplay baseline; timing/display/controller checks and fair comparisons |
| G — two-PC private Free Skate | Not implemented | Executed session/replication investigation and independent clients |
| H — wider gameplay and player release | Not available | Sustained coverage, clean installs, packaging and distribution review |
| I — native SteamOS gameplay | Deferred behind working Windows game | Actual Deck hardware; WSL is only a Linux CPU test environment |
| J — native Android gameplay | Deferred; build evidence only | User will connect Retroid later; device execution, lifecycle, controls and sustained play |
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
| Reached native startup services and complete stopped state | `private/boot/windows-linux-checkpoint04.json`, its two reports and `scripts/Verify-NativeBoot.ps1` | Completed boot, original-console trace parity, or a game window |
| Further Windows startup and frozen artifact | `private/boot/checkpoints/startup-11/manifest.json`, `execution.json`, native executable and source snapshots | Behavior beyond the next untranslated initializer |
| Whole-region allocation and CRT state checks | `private/analysis/first-calloc-execution-comparison.json`, `post-calloc-execution-comparison.json`, `pre-crt-execution-comparison.json`, `pointer-init-execution-comparison.json`, corresponding raw dumps | Unexecuted allocator branches, threading or original-console parity |
| Current Windows regression checks | `private/evidence/windows-allocation-final-tests-20261014T004355Z.txt`, corresponding strict Clippy log, latest real-slice regression log | Full-title correctness or gameplay performance |
| Partial native UI rendering | `private/renderer/ui-repro/scene-frame2.json`, paired Vulkan/DX12 reports and PNGs | Dynamic text/action state, original image parity, gameplay or a performance gain |
| Original script execution and reproducible initial-text preview | `private/renderer/constructor-repro-v4/`, `private/renderer/ui-text-repro-v2/`, their recovery scripts | Completed constructor, game-connected rendering or original font-layout parity |
| REA limitation verified | `private/analysis/rea-xex-attempt.json`, provider diagnostic and pinned source docs | That REA decompiled or recompiled Skate 2 |
| No demonstrated renderer gain | No equivalent pass/scene benchmark yet | Any FPS, latency, power or superiority claim |

## Engineering decision and remaining blockers

Keep the bounded AOT approach with explicit guest addresses. Extend the actual Windows startup path and implement reached services; do not substitute success stubs for unknown behavior. The partial legal-screen asset render provides real geometry/texture evidence, but ActionScript-driven text and display state are still unresolved. Connect the dedicated renderer only when its game-facing behavior is established. A structural workload manifest or standalone preview is not a running game.

The Retroid Pocket 5 is available for later testing but has not been connected or exercised in this run. Physical Linux/Steam Deck testing will need external testers once a useful package exists. No public package, release, server or game asset has been uploaded. No performance claim, fixed player issue, universal Android specification or multiplayer ETA is supported.

See [architecture](architecture.md), [executable inventory](executable-inventory.md), [platform evidence](platform-validation.md), [hardware and regression matrix](hardware-validation.md), and [multiplayer acceptance](multiplayer.md) for the concrete follow-on gates.

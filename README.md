# Skate 2 Rust research

An isolated effort to rebuild the supported Xbox 360 Skate 2 revision as a native Rust application. **Windows x64 comes first**, following the user's latest priority; Linux x64, Android ARM64 and multiplayer follow the working Windows game. This is a standalone Skate 2 project.

**The game is not playable in this repository yet.** The original XEX entry executes static initialization, network startup and archive loading in native Rust, with nine real worker threads, Windows Winsock initialization, and reads from the verified `render.big` archive. Its native graphics profile is installed, but the original device initialization call has not been reached. Independent GPU probes render recovered world meshes and materials; no game-driven frame, controllable skater or usable game window is established. Campaign, audio, saves and multiplayer remain ahead.

The first implemented result is a small machine-word-to-Rust AOT translator, checked big-endian guest memory, a direct Rust XEX extractor/importer, and recovery tools for actual game shader assets. **The normal import-to-AOT path requires no emulator or ReXGlue/Xenia binary or library.** See [current evidence and milestones](docs/project-status.md), [CPU experiment](docs/cpu-slice.md), [direct loader](docs/direct-loader.md), [renderer experiment](docs/renderer-experiment.md), and [platform checks](docs/platform-validation.md).

The active goal is the full native game. The immediate sequence is Windows startup, game-connected rendering, controls and playable Free Skate, then the remaining game systems. See [startup translation](docs/boot-translation.md) and [native services](docs/boot-path.md) for reached behavior and explicit missing dependencies.

## Build the engineering tools

Use Rust 1.99.0 and `Cargo.lock`. On Windows, the project-local toolchain is loaded with:

```powershell
. scripts/Enter-RustEnvironment.ps1
cargo test --workspace --locked --offline
cargo build --workspace --release --locked --offline
```

On a native Linux development host with that Rust toolchain installed:

```sh
cargo test --workspace --locked
cargo build --workspace --release --locked
```

Offline builds require the locked dependencies to have been fetched first. These are developer commands, not a player installation workflow. Portable tool setup and cross-platform checks are documented under `scripts/` and `docs/`.

To build a frozen private native-entry candidate on Windows, use `scripts/Build-NativeStartup.ps1 -Probe private/analysis/<candidate>`. The wrapper loads the isolated Rust/MSVC environment, finds Python, and invokes the source-bound incremental builder. Its output is a startup research executable; compilation does not establish a working game. Fresh candidates that require the frozen opt1 profile use the same command with `-Optimize`; this keeps overflow checks and debug assertions enabled and uses a separate build cache.

With the supported inputs imported and extracted, reproduce the Windows startup probe:

```powershell
scripts/Generate-BootSlice.ps1
scripts/Verify-NativeBoot.ps1 -Platform Windows -DumpMemory
cargo build -p render-probe --features gpu --locked --offline
scripts/Recover-UiPass.ps1 -ScreensBig private/game/data/fe/screens.big -OutputDirectory private/renderer/new-ui-pass
```

Startup reports preserve the exact next fault instead of claiming a successful boot. The optional `-DumpMemory` switch also saves all mapped regions for independent checks of heap, TLS and initializer mutations. The UI probe uses optional `render-probe/gpu` dependencies and saves private offscreen captures; it does not launch the game. `scripts/Recover-UiConstructor.ps1` reproduces the separate bounded original-script execution and its unresolved screen-registration boundary.

## Local inputs

The importer accepts an extracted directory containing `default.xex` and `data`. It validates title ID `4541087F`, media ID `6ADB5821`, version `0.0.0.2`, and SHA-256 `116ba3ee37fcf0d8db60b7d47c971fdb6d3eb2a7a4d3cfc3611a06704a588ae5`. It refuses other revisions and existing destinations. It copies and hashes the executable and game data; system updates and unrelated archive metadata are excluded.

```powershell
target/release/skate-import.exe verify-xex "<extracted-folder>/default.xex"
target/release/skate-import.exe import "<extracted-folder>" private/game
target/release/skate-import.exe extract-image private/game/default.xex private/images/skate2-rust.bin
```

Keep original assets, binaries, generated game-derived Rust, captures, saves and local evidence under ignored private directories. No game download or public asset redistribution is provided. The existing C++ project is an external read-only reference with independent binaries, settings and saves.

Run the development extraction and AOT commands from this repository's workspace root. Their output checks require its ignored `private/` directory, reject redirected paths, and prevent a nested directory merely named `private` from bypassing that boundary. The importer also rejects filenames that would change meaning between Linux and Windows.

`extract-image` handles the pinned XEX's AES-CBC and normal LZX data directly in Rust, verifies the whole input SHA-256 and compressed-block SHA-1 chain, and checks the mapped PE structure. It applies no compatibility-runtime import fixups and does not execute the game. Legacy page-descriptor digest semantics are unresolved and reported explicitly; those digests are not claimed to be verified.

REA's MIT Ghidra bridge code now performs bounded analysis of the real PowerPC64 image through our [project adapter](tools/analysis-rea-project.ps1). Its verified v3 probe returned 16 observations, compared 676 source bytes and checked 278 instruction positions including overlap, while all nine preserved Ghidra project files stayed unchanged. This analysis led to the eight-byte getter at `829AD508`, which was statically translated and executed in native Rust in `natural-entry-unified-v16`; that run next stopped at untranslated target `828AC170`. No game-driven frame is established.

The adapter reuses the installed REA 6.4.0 source pin with an independently verified PowerPC project. Historical stock CLI rejection of XEX/big-endian PowerPC raw input remains valid; the reviewed upstream 6.8.0 also does not admit this Xenon target. No global setup or package upgrade was performed. See [analysis tools](docs/analysis-tools.md) for the command, private request schema and limits, including unresolved VMX128 coverage. REA supplies analysis; translation and verification remain explicit project work.

Newly authored project code is MIT licensed. External tools and reference material retain their own licenses; see [provenance](docs/reference-provenance.md) and `licenses/`.

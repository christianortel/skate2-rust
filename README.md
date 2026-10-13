# Skate 2 Rust research

An isolated effort to rebuild the supported Xbox 360 Skate 2 revision as a native Rust application, with **Linux as the lead platform**, plus Windows x64 and Android ARM64. This is a standalone Skate 2 project.

**The game is not playable in this repository yet.** There is no game launcher, dedicated renderer, campaign, audio, save system, or multiplayer implementation. The current executables are engineering tools and a privately generated CPU test slice. They do not start the existing C++ game or a PowerPC emulator.

The first implemented result is a small machine-word-to-Rust AOT translator, checked big-endian guest memory, a direct Rust XEX extractor/importer, and recovery tools for actual game shader assets. **The normal import-to-AOT path requires no emulator or ReXGlue/Xenia binary or library.** See [current evidence and milestones](docs/project-status.md), [CPU experiment](docs/cpu-slice.md), [direct loader](docs/direct-loader.md), [renderer experiment](docs/renderer-experiment.md), and [platform checks](docs/platform-validation.md).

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

REA is installed as a local analysis CLI, but its pinned provider does not accept this XEX or PowerPC big-endian raw input. The verified fallback and its VMX128 limitation are described in [analysis tools](docs/analysis-tools.md). REA is not an automatic game-to-Rust converter.

Newly authored project code is MIT licensed. External tools and reference material retain their own licenses; see [provenance](docs/reference-provenance.md) and `licenses/`.

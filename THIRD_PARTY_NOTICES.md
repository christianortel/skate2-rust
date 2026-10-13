# Third-party boundaries

Newly authored project code is MIT licensed. That grant excludes original game files, private generated game-derived code and third-party software. No original game assets or translated game-source files are staged for publication.

The Rust dependency graph is fixed by `Cargo.lock`. `licenses/rust-dependencies.json` records each external package/version/license; available upstream license texts are retained in `licenses/rust/`. Hashing and serialization dependencies are Rust libraries, but may use unsafe code or architecture intrinsics internally. `forbid(unsafe_code)` applies to this project's crates, not a blanket audit of dependencies or the standard library.

| Material | Role and boundary |
| --- | --- |
| REA | MIT external CLI for provider capability checks; pinned XEX/PPC target unsupported. No REA application runtime linkage. |
| Ghidra | Apache-2.0 external analysis tool with its own bundled notices; partial generic PowerPC decoder. |
| Temurin JDK | External Ghidra runtime, GPL-2.0 with Classpath exception and bundled notices. Not a player dependency. |
| ReXGlue / Xenia-derived SDK | BSD-3-Clause development-only XEX extraction and independent C++ oracle. Not linked into Rust game/tool binaries. Preserve existing patch provenance. |
| Existing C++ game project | Read-only reference bodies and discovery leads. Private oracle/body copies retain provenance; no C++ player executable is wrapped. |
| RustCrypto AES/SHA and lzxd | Pinned Rust implementations used by direct XEX extraction. No native compression or emulator library is linked. Legacy XEX format constants/layouts were consulted from credited public technical references. |
| Halo CE universal | Pinned Android architecture reference; no code transplanted. Root CC0 and component-specific licenses remain separate. |
| Skate 3 recompile | Pinned renderer design reference; no code transplanted or performance claims adopted. |
| Rust / LLVM / Windows SDK / NDK | Compiler, linker and platform development tools. Tool and system-library licenses apply. These are not Rust-authored application components. |
| Alpine / Linux / WSL2 | Isolated Linux test environment, not a player distribution or SteamOS validation. |

Complete reference revisions and tool limits are in [reference provenance](docs/reference-provenance.md), `tools/analysis-pins.json` and `tools/toolchain-pins.json`. Whole portable tool distributions remain in ignored local directories with their vendor notices; they are not release content. There is currently no third-party codec dependency because the audio/video paths have not been implemented. Any future native codec is an explicit runtime exception requiring inventory and a scope decision.

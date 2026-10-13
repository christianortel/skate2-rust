# Reference provenance

Pins were resolved on 2026-10-12; the feasibility study continued on 2026-10-13. This table distinguishes the exact local development dependency from newer upstream documentation. Merely reading a project does not add its runtime to the Rust application.

| Reference | Exact revision/version | Observed use | License and scope |
| --- | --- | --- | --- |
| [REA](https://github.com/morluto/rea/tree/1770f38cfc6cbe87491d0de8b8730c305c5cf8ea) | source `1770f38cfc6cbe87491d0de8b8730c305c5cf8ea`, npm `6.4.0` | Installed local CLI; provider diagnosis and exact XEX rejection; architecture boundary documented | MIT; preserved `licenses/REA-MIT.txt`; package dependencies retain their own notices |
| [ReXGlue local SDK](https://github.com/rexglue/rexglue-sdk/tree/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2) | `f5337cdc947ff6d4c4196737e2c807a48f2a1fc2` | Historical read-only extraction baseline, function-boundary leads and optional C++ comparison; replaced by direct Rust extraction in the normal path | BSD-3-Clause, includes Xenia attribution; preserved notice. Local patch state must accompany a benchmark/oracle claim |
| [ReXGlue current documentation](https://github.com/rexglue/rexglue-sdk/tree/c94f5ebdcb3c9d1a460ca48e04f9758448f8d518) | `c94f5ebdcb3c9d1a460ca48e04f9758448f8d518` | AOT PowerPC-to-C++ approach and dependency ancestry study | BSD-3-Clause with Xenia attribution; this commit was not substituted for the local SDK |
| [Xenia](https://github.com/xenia-project/xenia/tree/95a5c3ee250f80c3b9d139658649d9ffb6db3eec) | `95a5c3ee250f80c3b9d139658649d9ffb6db3eec` | Primary emulator documentation and semantic/renderer research ancestry | BSD-3-Clause; preserved `licenses/Xenia-BSD-3-Clause.txt`; no independent executable comparison run at this pin |
| [Ghidra](https://github.com/NationalSecurityAgency/ghidra/releases/tag/Ghidra_12.1.4_build) | `12.1.4` | Direct bounded static PowerPC analysis, outside REA's unsupported admission boundary | Apache-2.0 plus bundled component notices; portable development tool |
| [Temurin](https://github.com/adoptium/temurin21-binaries/releases/tag/jdk-21.0.12.1%2B1) | `21.0.12.1+1` | Ghidra's isolated Java runtime | GPL-2.0 with Classpath Exception and bundled legal notices; no Java game runtime implied |
| [Halo CE Universal](https://github.com/harryvinett/halo-ce-universal/tree/13d1ae224f450dadfbdf53807183e91be5b7d9d0) | `13d1ae224f450dadfbdf53807183e91be5b7d9d0` | Read-only Android implementation study below | Root CC0-1.0; dependencies have separate terms (e.g. musl/SDL and GPL notice in `libs/d3d8`). No code transplanted |

The upstream license files are cached privately with the source snapshots and copies of the top-level notices are preserved under `licenses/`. Project-authored generic code is MIT where compatible; that does not relicense original game bytes, assets, reconstructed game code or dependencies. No game data or game-derived generated source is eligible for public staging by default.

`private/analysis/existing-project-patch-inventory.json` records the existing project's patch-file names, lengths and SHA-256 values without modifying them. It is an inventory of available patch files, not proof that every patch is applied to the SDK. Benchmarking the old runtime requires the exact applied diff and executable hash in addition to this manifest.

## Halo Android: source observations and resulting questions

The pinned [Android README](https://github.com/harryvinett/halo-ce-universal/blob/13d1ae224f450dadfbdf53807183e91be5b7d9d0/port/android/README.md) describes an ARM64 app that uses an ILP32 AArch64 guest to retain 32-bit layouts, an LP64 host, OpenGL ES, SDL3 and explicit ABI conversion. Its documented API/device support describes Halo only.

The actual [memory implementation](https://github.com/harryvinett/halo-ce-universal/blob/13d1ae224f450dadfbdf53807183e91be5b7d9d0/port/android/host/host_memory.c) attempts address reservations with `MAP_FIXED_NOREPLACE` and maintains low-address allocations. Skate 2 instead needs its guest addresses represented as checked offsets, independent of host pointers. Whether a later large direct-address reservation is useful must be measured on real Android hardware; Halo's layout is not transferable evidence.

The [launcher source](https://github.com/harryvinett/halo-ce-universal/blob/13d1ae224f450dadfbdf53807183e91be5b7d9d0/port/android/app/src/main/java/com/halo/decomp/LauncherActivity.java) uses Android's folder picker and copies data through `.partial` files before rename. This is a useful workflow reference for a Rust-backed, hash-verified importer. Its presence is not proof of interrupted-copy or storage-exhaustion coverage in either project.

The [input source](https://github.com/harryvinett/halo-ce-universal/blob/13d1ae224f450dadfbdf53807183e91be5b7d9d0/port/linux/src/xinput_sdl.c) reads left/right trigger axes separately and maps positional gamepad buttons. The [host SDL bridge](https://github.com/harryvinett/halo-ce-universal/blob/13d1ae224f450dadfbdf53807183e91be5b7d9d0/port/android/host/host_sdl.c) converts host SDL objects to handles and routes guest audio callbacks across threads. These are explicit interoperability tasks, not automatic consequences of a language conversion.

[HaloActivity](https://github.com/harryvinett/halo-ce-universal/blob/13d1ae224f450dadfbdf53807183e91be5b7d9d0/port/android/app/src/main/java/com/halo/decomp/HaloActivity.java) extends SDLActivity and requests a high-refresh display mode. That source alone does not prove suspend/resume, safe areas, audio-focus or thermal behavior. None of those capabilities has been inherited or tested for Skate 2. Halo multiplayer behavior was not executed here and makes no claim about EA/Skate session services.

## Attribution and runtime boundary

The normal importer/extraction/AOT/native-slice path is authored in Rust and does not load an emulator or ReXGlue/Xenia C++ library. The new bounded XEX loader uses the format layout, field meanings and public retail-format constant as research references; it does not carry over their loader/runtime implementation. It uses pinned Rust crates `aes 0.8.4`, `sha1 0.10.6` and `lzxd 0.2.7`, each declaring `MIT OR Apache-2.0`. Those dependencies retain their own authorship, license notices and Cargo checksums. The importer crate forbids unsafe Rust in its own code; that statement does not audit all dependencies or compiler-generated operations.

The isolated SDK extractor and C++ differential comparator are optional research tools and retain their native dependency provenance. Their historical results remain available, but neither is required to extract the original executable or run the Rust slice. Generic Rust memory and AOT machinery is new work; function addresses and machine words are private game-derived inputs. The eventual dedicated renderer and platform adapters require their own dependency/unsafe/FFI inventories. System GPU drivers, graphics APIs, shaders, toolchains and analysis tools are not represented as Rust code.

Direct Rust and SDK-mapped images differ only at 12 recorded imported-variable value slots, with identical mapped code sections. That comparison is evidence about extraction and SDK fixups, not a substitute for implementing the imported services. The 241 page-descriptor hashes remain an explicit unresolved format question; the report does not call them verified.

No speedup, playable platform, cross-game compatibility or multiplayer result follows from these references. Current measurements, execution checks and limitations belong in the feasibility and validation reports.

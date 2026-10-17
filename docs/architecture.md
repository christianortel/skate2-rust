# Architecture decision: native Windows first

Decision date: 2026-10-13. The requested product is a standalone Skate 2 port. The latest user instruction puts a working native Windows x64 Rust game first, superseding the original Linux-first order. Linux x64, Android ARM64 and multiplayer remain later requirements sharing the Rust core. No cross-game integration is in scope. These are implementation priorities, not supported-platform claims.

## Evidence supporting the current direction

Six real functions can be translated directly from PowerPC machine words into Rust statements and compiled for a host CPU. Native Windows and Linux runs agree with the isolated C++ reference for the bounded cases. Explicit `u32` guest addresses backed by checked owned buffers work without reserving a 4 GB host range or equating host pointers with guest pointers. That is a useful foundation for ARM64 portability.

The actual renderer archive includes material definitions and embedded shader source. This supports investigating game-specific native rendering. It does not yet justify an entire renderer replacement: mesh/texture layouts, draw-time constants, skinning and camera state are not recovered sufficiently to render a faithful pass.

Use a mixed strategy: preserve understood original control flow through ahead-of-time translation; reconstruct services and renderer interfaces only when behavior can be specified and compared. Wholesale idiomatic reconstruction has no demonstrated fidelity advantage for unknown physics or campaign code. Translating every discovered function immediately would propagate unsupported CPU semantics and leave the main renderer hypothesis untested.

## Component boundaries

| Component | Intended responsibility | Implemented now |
| --- | --- | --- |
| `ppc-aot` | Decode verified instruction ranges and generate Rust before player execution | Small strict emitter; unsupported words/targets are errors |
| `ppc-runtime` | Guest register/layout semantics and explicit checked 32-bit memory | Sparse memory and bounded scalar/FP/vector/call slice |
| Game module | Translated/recovered Skate 2 gameplay, physics, animation, campaign and replay | Private bounded startup and earlier six-function regression slice; no completed boot |
| Importer | Revision checks, read-only source, validated copies, useful errors | Rust XEX verifier, direct AES/LZX extractor, inventory, staged importer, mapped-image inspector |
| Platform services | Narrow time/thread/file/input/audio/config/save/lifecycle adapters | Reached header/privilege, reservation/commit, thread-query, TLS, clock, counted strings, critical sections and title-owned synchronization objects; unsupported forms fault |
| Renderer | Owned game-level meshes/materials/textures/constants and ordered native passes | Partial original UI asset pass on Windows Vulkan/DX12; not connected to game startup |
| Launcher / game settings | Controller-friendly setup, import, display/input/audio settings, errors | Planned; no launcher masquerading as a game |
| Networking | Private host/join, transport, replication, authority, version compatibility | Investigation and acceptance plan only |

Render packets must describe verified game content. Windows Vulkan is the first graphics lane, with DX12 also exercised by the current probe. Optional wgpu 30.0 provides native GPU access for the recovered UI workload. Linux/Android graphics validation follows the working Windows game. Broader renderer selection remains subject to fidelity and measured cost; no performance advantage has been established.

Platform adapters must not expose host pointers to persistent or guest data. Use fixed-width serialization with specified byte order; reject out-of-range offsets. Simulation updates, rendered frames and presentations need distinct counters. Do not alter physics or trick timing as a quality setting. Settings for internal resolution, shadows, reflections, post-processing, AA and residency need separately measured costs.

The startup synchronization adapter owns Rust mutex/semaphore state and opaque title handles. It records creation, reopening, recursive acquisition, release and handle destruction. These are native runtime objects in the title's namespace, not borrowed emulator objects or host-pointer values. This stage requires exclusive execution of one title thread. Contention, APC delivery, scheduled waits, other object namespaces and last-handle closure of an owned mutex still stop explicitly. Their future implementation needs actual scheduling and object-lifetime work; successful immediate acquisition cannot establish that coverage.

The counted ANSI boundary writes the console's eight-byte, big-endian descriptor while retaining the source pointer. The normal length and source-aliasing contract is corroborated by Microsoft's [RtlInitAnsiString documentation](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-rtlinitansistring); the console layout comes from the pinned reference and original caller. It supports terminated lengths through 65,534 bytes; oversized strings fault because desktop and reference console implementations disagree on overflow behavior. Critical sections retain the reached 28-byte console layout, including the packed spin count. The sparse thread last-error word is written by translated game code before the first read on the reached constructor path. Original-console differential validation remains outstanding.

Schema 4 startup evidence records native object identities, live handles, counts/ownership and the completed transition history alongside guest memory and source hashes. The report comparator requires equal schema versions and compares this state, including objects already closed. Older frozen reports remain unchanged.

## Application state and player workflow

Reserve application identifier `org.skate2rust.research`; it is distinct from the existing C++ release. Development state is under ignored `private/`. Future Linux paths should follow XDG config/data/cache conventions under `skate2-rust`; Windows should use a dedicated LocalAppData directory; Android should use its application sandbox and a system document picker. These adapters are not implemented yet.

A Rust launcher will provide first-run import, controller-friendly display/input/audio settings and actionable diagnostics. Once the game UI works, expose the same versioned settings there. Launching from Steam Gaming Mode and a normal Android application icon are separate packaging checks. Player packages must not require a compiler, shell or analysis tools. Keep original saves untouched; any import must be opt-in and verified from a protected copy.

## Dependency and safety boundary

The current Rust tools use the standard library plus pinned Rust serialization, hash, AES and LZX crates. Direct XEX extraction for the supported revision now runs entirely through those Rust libraries; normal import and AOT generation require no emulator or compatibility-runtime executable. The earlier XEX extraction helper and differential C++ oracle remain **optional historical development references**, inventoried separately. The direct loader does not apply kernel/import patches or provide a bootable runtime. Legacy page-descriptor digest semantics remain explicitly unresolved; whole-file and compressed-block checks are verified.

New Rust crates forbid unsafe code. Future graphics/OS bindings and native codecs need a separate unsafe/FFI inventory and lifetime review. Shader languages, drivers, the Rust compiler, operating-system APIs and external analysis tools are not Rust application code. The MIT license on authored tools does not relicense game-derived output or third-party code.

## Gates before scaling

The 2026-10-17 execution order runs three tracks in parallel toward one real Windows Free Skate area. Translation work establishes instruction-family semantics and inventories complete dependency groups. Platform work implements verified title file/resource and execution services. Renderer work recovers actual world resources and the game-level submission boundary. A successful startup checkpoint or independent asset view does not advance the playable acceptance gate by itself.

The first playable integration requires the original area, skater movement, collision, animation and camera driven by translated game code, with working controller input in the native Windows application. Launcher polish, other platforms and multiplayer follow this baseline. Static discovery reports must distinguish function-extent leads, reachable code, unclassified words, unresolved indirect targets, emitted code, compiled code and executed behavior. Do not infer completion percentages from these counts.

1. Extend CPU verification to nontrivial control flow, CR/XER, full FP/FPSCR, VMX128, atomics/reservations and the actual ABI, using stronger reference traces. Recover executed indirect targets rather than assuming synthetic vtables cover them.
2. Recover a real game-level draw workload with camera, geometry, textures, constants and ordered states. Demonstrate output fidelity and measure equivalent passes before committing the renderer architecture.
3. Implement the services reached by a bounded boot path, recording coverage and every missing behavior. A missing service must remain an explicit failure.
4. Prove Free Skate and career, then sustained timing, saves/audio/replay, controller/lifecycle and clean installation on each platform.
5. Validate two-client private sessions, then internet traversal, wider modes, matchmaking and cross-platform sessions.

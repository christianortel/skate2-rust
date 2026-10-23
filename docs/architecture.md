# Architecture decision: native Windows first

Decision date: 2026-10-13. The requested product is a standalone Skate 2 port. The latest user instruction puts a working native Windows x64 Rust game first, superseding the original Linux-first order. Linux x64, Android ARM64 and multiplayer remain later requirements sharing the Rust core. No cross-game integration is in scope. These are implementation priorities, not supported-platform claims.

## Evidence supporting the current direction

Six real functions can be translated directly from PowerPC machine words into Rust statements and compiled for a host CPU. Native Windows and Linux runs agree with the isolated C++ reference for the bounded cases. Explicit `u32` guest addresses backed by checked owned buffers work without reserving a 4 GB host range or equating host pointers with guest pointers. That is a useful foundation for ARM64 portability.

The actual renderer archive includes material definitions and embedded shader source. The native renderer now draws a real Training Facility sector, decodes 304 world textures, and accepts bounded owned mesh selections. Original mesh/material relocation and native file reads have separate executed evidence. Draw-time constants, skinning, camera, material selection and the live scene producer remain insufficiently recovered for a faithful game-driven pass.

Use a mixed strategy: preserve understood original control flow through ahead-of-time translation; reconstruct services and renderer interfaces only when behavior can be specified and compared. Wholesale idiomatic reconstruction has no demonstrated fidelity advantage for unknown physics or campaign code. Translating every discovered function immediately would propagate unsupported CPU semantics and leave the main renderer hypothesis untested.

## Component boundaries

| Component | Intended responsibility | Implemented now |
| --- | --- | --- |
| `ppc-aot` | Decode verified instruction ranges and generate Rust before player execution | Small strict emitter; unsupported words/targets are errors |
| `ppc-runtime` | Guest register/layout semantics and explicit checked 32-bit memory | Sparse memory and bounded scalar/FP/vector/call slice |
| Game module | Translated/recovered Skate 2 gameplay, physics, animation, campaign and replay | Private bounded startup and earlier six-function regression slice; no completed boot |
| Importer | Revision checks, read-only source, validated copies, useful errors | Rust XEX verifier, direct AES/LZX extractor, inventory, staged importer, mapped-image inspector |
| Platform services | Narrow time/thread/file/input/audio/config/save/lifecycle adapters | Reached startup services plus verified original title-file size/seek/read/close on Windows; unsupported forms fault |
| Renderer | Owned game-level meshes/materials/textures/constants and ordered native passes | Original UI asset pass, Training Facility geometry, validated world textures and owned mesh selections on Vulkan/DX12; no live game frame |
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

The importer, CPU/runtime, translator and renderer crates forbid unsafe code in their authored implementations. The isolated `native-platform` crate is a reviewed exception for Windows operating-system calls, using pinned `windows-sys 0.61.2`. Its safe `file_information(&File)` API borrows an already-owned handle; that API's three unsafe call sites are `GetFileType`, then `GetFileInformationByHandleEx` with typed `FILE_BASIC_INFO` and `FILE_STANDARD_INFO` buffers and their exact sizes. It does not receive guest pointers, transfer handle ownership or move the file cursor. Failed native calls, negative times/sizes, directories, reparse points and deletion-pending files do not yield successful metadata. The two metadata queries are not represented as an atomic snapshot.

The separate `native-platform::thread` API binds to its creating Rust thread and obtains fresh Windows current-thread/process pseudo handles only inside its reviewed FFI boundary. It queries process priority, thread priority, processor groups and actual affinity before applying the reached normal-priority or affinity request. The current policy requires normal process priority, unsaturated increments, a single processor group zero and masks representable in 32 bits; affinity bit n denotes Windows logical processor n. Unsupported policies reject explicitly. Set operations verify the host result and attempt rollback on disagreement. A non-transferable guard restores captured priority and affinity at scope exit, including unwinding, and offers checked restoration. Tests mutate only dedicated test threads. No console scheduler, other host thread, process-wide affinity or synthetic success is supplied.

The title runtime binds the verified thread-object data import to an opaque native type identity, rather than manufacturing an unobserved console object-type structure. References are owned separately from handles and must balance; pointer services require a live reference, the actual initial title thread and exclusive execution on the bound Rust thread. This does not establish thread creation, concurrent title execution or Linux/Android scheduling support.

The reached event-creation service owns manual-reset or auto-reset state behind an opaque title handle. It validates the original argument order, unnamed attributes, type, initial signal and output range before publishing the handle. An immediate wait succeeds only for an already-signaled event and consumes an auto-reset signal. Unsignaled waits, blocking, APC delivery, named events and event set/reset services remain unsupported. The original application currently creates two unsignaled auto-reset events and then reaches timer creation; those handles are not substitutes for runnable worker threads.

The read-only title adapter serializes those actual timestamps, allocation size, EOF and attributes into the console's 56-byte, big-endian network-open record, after checking guest outputs and the verified import size. Four-byte guest alignment is independent of native structure alignment. Original size/seek/read wrappers have passed a bounded Windows integration against Training Facility content. Non-Windows builds return `Unsupported` from this native metadata API until a real platform adapter exists; they do not substitute metadata. [Microsoft's API contract](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfileinformationbyhandleex) documents the typed buffer and failure behavior.

Future graphics/OS bindings and native codecs require the same separate unsafe/FFI inventory and lifetime review. System APIs and GPU drivers remain native dependencies; no emulator runtime or compatibility-runtime dependency is added. Shader languages, the Rust compiler and external analysis tools are not Rust application code. The MIT license on authored tools does not relicense game-derived output or third-party code.

## Gates before scaling

The 2026-10-17 execution order runs three tracks in parallel toward one real Windows Free Skate area. Translation work establishes instruction-family semantics and inventories complete dependency groups. Platform work implements verified title file/resource and execution services. Renderer work recovers actual world resources and the game-level submission boundary. A successful startup checkpoint or independent asset view does not advance the playable acceptance gate by itself.

The first playable integration requires the original area, skater movement, collision, animation and camera driven by translated game code, with working controller input in the native Windows application. Launcher polish, other platforms and multiplayer follow this baseline. Static discovery reports must distinguish function-extent leads, reachable code, unclassified words, unresolved indirect targets, emitted code, compiled code and executed behavior. Do not infer completion percentages from these counts.

1. Extend CPU verification to nontrivial control flow, CR/XER, full FP/FPSCR, VMX128, atomics/reservations and the actual ABI, using stronger reference traces. Recover executed indirect targets rather than assuming synthetic vtables cover them.
2. Recover a real game-level draw workload with camera, geometry, textures, constants and ordered states. Demonstrate output fidelity and measure equivalent passes before committing the renderer architecture.
3. Implement the services reached by a bounded boot path, recording coverage and every missing behavior. A missing service must remain an explicit failure.
4. Prove Free Skate and career, then sustained timing, saves/audio/replay, controller/lifecycle and clean installation on each platform.
5. Validate two-client private sessions, then internet traversal, wider modes, matchmaking and cross-platform sessions.

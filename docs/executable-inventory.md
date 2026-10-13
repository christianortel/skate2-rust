# Executable and runtime inventory

The supplied `default.xex` matched all required revision fields before build work: title `4541087F`, media `6ADB5821`, version `0.0.0.2`, SHA-256 `116ba3ee37fcf0d8db60b7d47c971fdb6d3eb2a7a4d3cfc3611a06704a588ae5`. The import contains 141 executable/data files totaling 6,747,643,866 bytes. Source and destination were hashed; the source was not modified. System-update content and unrelated archive metadata are not part of this import.

## Mapping and discovery

| Item | Observation | Limit |
| --- | --- | --- |
| Container | XEX2, normal encryption, normal LZX compression | Only this supported revision is accepted |
| Image base / entry | `0x82000000` / `0x82C70C00` | These are guest addresses, never host pointers |
| XEX mapped extent | `0x00F10000` bytes | Direct Rust output and historical reference agree on extent |
| PE declared size | `0x010E7C00` bytes | Larger than mapped extent; not silently padded |
| Code section | `.text` at `0x82310000`, 10,459,480 bytes | Not all section bytes are proven instructions |
| Other sections | `.rdata`, `.pdata`, `.data`, `.tls`, `.XBMOVIE`, `.edata`, `.idata`, `.XBLD`, `.reloc` | `.reloc` is only partly present in the mapped image; missing bytes remain unknown |
| Existing discovery leads | 39,089 starts across 175 generated source partitions | Imported leads, not an independently verified complete function inventory |
| Current AOT proof | Six ranges / 33 instruction words | Unsupported semantics and discovery gaps remain explicit |
| Static imports | 119 XAM plus 185 xboxkrnl imports | Presence does not prove an executed boot or multiplayer path |

Private reports retain section hashes, addresses, exact imports and tool/source identities. `scripts/Collect-ReferenceInventory.py <reference-root>` reproduces the static lead/import inventory from the read-only reference metadata and local extraction report. Export names come from the pinned ReXGlue/Xenia tables; none of their runtime implementations is copied into the Rust application.

The normal extraction step now uses the direct Rust loader, not that SDK. Its entire `.text` is identical to the old mapped reference; all 47 byte differences in `.rdata` fall in 12 recorded kernel variable-import slots, with no unexplained changes. The original XEX SHA-256 and 98 compressed-block hashes validate the pinned input/decompression chain. Raw decompressed-page SHA-1 does not match the legacy page-descriptor fields in either image; that format interpretation remains unresolved and is not used as a claimed integrity check.

## Services and subsystems

| Area | Evidence / candidate surface | Rust status |
| --- | --- | --- |
| Guest memory | High 32-bit guest addresses, explicit big-endian scalar/vector data, `NtAllocateVirtualMemory` import | Checked sparse memory for the test slice; allocator/service behavior absent |
| Threads and synchronization | `ExCreateThread`, wait functions, event/mutant/semaphore/timer imports | No guest scheduler, TLS service or synchronization implementation |
| File and streaming I/O | `NtCreateFile`, `NtReadFile`, `NtReadFileScatter` and assets in local data inventory | Import/asset tools only; no game asynchronous I/O implementation |
| CPU calls | Actual direct-call pair and virtual thunk | Bounded static targets and synthesized vtable state; live indirect sets/switch tables unknown |
| CPU status | Exact finite FP data tests and selected vector stores | CR/XER, full FPSCR, inexact/exceptional FP, reservation/atomic and broader VMX128 semantics absent |
| Render submissions | Static ring-buffer/presentation call leads and material/shader metadata | No verified game-level draw recorder, geometry/texture layout or native renderer |
| Assets | BIG4/observed RefPack recovery, shader/material links, scene archive inventory | Mesh/animation/streaming formats still incomplete; no claim that `.abin` is decoded geometry |
| Audio/video | XAudio registration/submission imports and original media file inventory | No mixer, codec, audio output or video playback implementation |
| Sign-in/network/session | NetDll socket imports, user/sign-in/profile and XamSession handle imports | No executed host/join trace, EA service map, replication or multiplayer |
| Saves/settings | Original data paths isolated; importer survives a completed interrupted stage via verified resume | Game save format, persistence adapter and opt-in migration absent |

There are **zero success-returning service stubs** in the current Rust crates. These services are absent, not implemented by returning success. Any future boot work must record each reached service, test its real behavior, and fail explicitly for unresolved calls. There is no CPU/runtime coverage claim for unvisited functions or imports.

## Required next evidence

Capture useful original-game or stronger independent traces for CPU status, atomics, ABI and live object dispatch. Find actual game-level render submission interfaces using strings/material identities, cross-references, and bounded execution captures. Obtain one complete menu font draw and then a warehouse/alley pass before scaling a renderer. Trace a real private host/join attempt independently of static network imports. Each new result must retain input hashes, addresses, versions, mismatch records and its confidence boundary.

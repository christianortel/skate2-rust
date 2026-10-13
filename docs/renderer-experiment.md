# Renderer experiment: measured recovery, unproven rendering

Updated 2026-10-13. Renderer milestone D is **not achieved**. The implemented Rust tool recovers original shader assets and checks candidate workload evidence. It does not open a graphics device, execute a game render pass, or measure a renderer. The dedicated renderer performance hypothesis remains untested. There is no temporary Xenos/C++ renderer in the Rust application.

## What was actually recovered

`render-probe` implements checked BIG4 directory parsing, the observed `10 FB` RefPack variant, SHA-256 inventories, individual asset extraction, a workload bundle integrity check, and frame-record statistics. It is safe Rust with `forbid(unsafe_code)`. It checks directory/payload bounds, duplicate names, overlap, decompression output size, stop codes, trailing data, and overlapping back-references. Unsupported BIG/RefPack variants are not claimed. Reading an unknown payload as stored bytes does not establish its format.

The tool ran against the supported locally supplied game's `data/big/render.big`:

| Observation | Verified result |
| --- | --- |
| Archive size / SHA-256 | 5,193,841 bytes / `5c0511dd79ecf16540c65a3c09416443fecc2e1d4739f1c8b8a46fdfefce832f` |
| Directory entries | 900; 848 decoded RefPack entries and 52 stored/unrecognized entries |
| Material descriptions | 124 XMLs, consisting of debug and final variants of 62 names |
| Shader binaries | 206 `.fpo` pixel programs and 184 `.vpo` vertex programs |
| Shader debug files | 386 `.updb` files; 204 identify `ps_3_0`, 182 identify `vs_3_0` |
| Additional archive | `scene.big`: 112,256,798 bytes, 652 `.abin` and 2 `.bin` entries; formats still unresolved |

All 124 material XMLs and 386 UPDBs were extracted with the Rust tool and parsed with a private analysis helper using a DTD-disabled XML parser. Each extracted file's SHA-256 was checked against the Rust inventory. Every material's referenced shader file and declared decoded byte count was matched to the inventory. This checks archive recovery and material links, not shader behavior.

The UPDB files contain shader debug XML with embedded original HLSL text, entry-point names, constants, and source-location metadata. That materially improves the feasibility of shader reconstruction. Debug source is not automatically the behavior of a shader executed by the game: instruction correspondence, constants, precision, texture formats, and actual output still need verification. All recovered source and assets are in ignored `private/renderer/`; none are public sample content.

Private evidence:

- `private/renderer/render-big-inventory.json`: all compressed/decoded hashes and sizes.
- `private/renderer/material-recovery.json`: material passes, states, samplers, program links and shader metadata.
- `scripts/Recover-RendererAssets.ps1`: tracked clean-input analysis procedure, using the Rust extractor; no proprietary source embedded.
- `private/renderer/recovered/`: 510 private XML/UPDB files.
- `private/renderer/scene-big-inventory.json`: scene archive inventory, without interpreting `.abin` as recovered geometry.
- `private/renderer-hardware.json`: local hardware snapshot from 2026-10-12, not a benchmark.
- `private/renderer/repro-clean/`: successful repeat from the independently imported local `render.big`, including all 900 entries, 124 material header/binding checks and 386 shader entrypoint/source checks.
- `private/renderer/submission-leads.json`: bounded static branch/import evidence, not executed render hooks.

Six Rust tests passed on Windows: BIG4 bounds/name rejection; all three RefPack pointer forms and overlapping copies; malformed/truncated stream rejection; separation of repeated presentation from render and simulation cadence; counter regression rejection; and bundle hash/traversal checks. Synthetic fixtures test the tooling, not game fidelity. The full actual archive passes provide the separate real-data evidence.

## Concrete requirements from recovered materials

| Recovered evidence | Consequence for the first native pass |
| --- | --- |
| `defaultenvironment` uses diffuse, lightmap and chromaticity resources; embedded shader source applies cascaded shadow mapping, fog and tone/bloom-related processing | An unlit diffuse-textured mesh would omit material work. Preserve these resources/constants or explicitly limit the experiment to an isolated subpass. |
| `WorldShadow` disables color writes and uses stencil replacement, masks/reference and culling | Test actual depth/stencil formats, winding, write masks and pass order on Vulkan. A color-only sample cannot validate this. |
| `font` contains six techniques with different depth behavior and separate color/alpha blend settings | UI must preserve depth and alpha semantics; a stretched screenshot is not reconstructed UI. |
| Other material states include alpha tests, depth bias, blend factors, and front/back/none culling | Alpha tests need explicit shader behavior. Depth bias units, viewport origin and winding require measured cross-API mapping. |
| Sampler metadata includes anisotropy, filtering and Xbox-specific trilinear threshold | Map ordinary filtering explicitly; the threshold has no presumed one-to-one portable equivalent. Compare output before accepting an approximation. |

Static references alone do not prove which pass is active in a faulty frame. No verified Skate 2 game-level submission hook, camera layout, mesh layout, texture decoder, skinning palette, or draw-time constant capture has yet been produced by this renderer work. The parallel executable-analysis work must identify addresses before adopting any hook.

The first capture candidate is the **final `font` material**, with XML SHA-256 `63d20b9d257e658e2ebbe42fa3b1aedac3dcc74eb7370022dbe50ea53fd33a6a`, vertex program `font_FontVS.vpo` (580 decoded bytes), and the `font_FontPS.fpo` or `font_Font8PS.fpo` pixel program (356 bytes each). Choose a real menu's observed technique, then preserve the original vertex/index bytes, glyph texture/mips, transform/constants, viewport/scissor, depth attachment and blend state. Capture every draw in that bounded UI pass, not an invented quad/triangle. Identify actual texture format and sampler from draw-time state; do not infer them from the material filename. This pass can prove a narrow native renderer integration, not gameplay speed or scene coverage.

Two exact **static leads** have been checked against the imported mapped image (`a2f8205b345950dc99194bfc45a61c1faf8d3be43e2a6e35d325edff046b5d5c`). The call at `0x823A76E0` is word `0x4896089D`, a linked branch to `0x82D07F7C`, matching extracted `xboxkrnl` ordinal 603 and the existing C++ reference's `VdSwap` declaration. Its containing C++ function lead is `0x823A7420`. The call at `0x82A601F0` is word `0x482A838D`, targeting `0x82D0857C`, matching ordinal 451 and the reference's `VdInitializeRingBuffer` declaration. These are presentation/initialization leads, not verified high-level draw hooks. First use assembly/xrefs and an isolated development trace to relate the swap boundary to font-material binding and submission callers. No executed call chain has yet been observed, and no addresses from Skate 3 may be transplanted.

The standalone game remains Skate 2 throughout. Skate 3 is a source-research reference only; this design does not load Skate 2 into another game's engine or share its game execution path.

## Native Linux first, backend choice still experimental

Use a shared game-level frame description: explicit guest-derived data is resolved into owned meshes, textures, material identities, constants and ordered passes before native rendering. This replaces Xenos command interpretation and EDRAM compatibility work, while simulation and remaining guest layouts stay in the Rust CPU/runtime track. Guest addresses remain 32-bit offsets; no host pointer is serialized into the description.

Vulkan on native Linux is the first rendering lane. Windows should exercise Vulkan as well as any later D3D12 adapter; Android uses the same Vulkan semantics with device-specific limits. A Rust CPU tool running on Linux is not a Linux renderer result.

| Candidate | Why it fits the observed work | Decision gate |
| --- | --- | --- |
| wgpu | Rust API with native Vulkan and D3D12 backends; ordinary sampled textures, explicit material pipelines, blending and stencil are plausible for the recovered passes | Verify actual formats, sampler behavior, limits, timestamp queries, shader precision and resource usage. Measure conversion, submission and synchronization overhead against equivalent inputs. |
| ash / direct Vulkan | Rust Vulkan bindings allow explicit device features, memory, barriers, queues and timestamp scopes; suits native Linux/Android and later Windows Vulkan | Adds substantial unsafe FFI and resource/synchronization responsibility. Use only if a captured required feature or measured wgpu restriction justifies that cost. |

Neither library is selected as a proven game renderer. Begin the first recovered pass in wgpu **only after** the workload bundle is complete; keep the workload description backend-independent. Escalate to ash when a specific verified format/feature or measured overhead requires it. Library support matrices alone do not establish game support. No Android minimum device/API requirement is inferred from this desktop asset work. Vulkan format/feature checks, surface lifecycle, memory pressure and actual Adreno/Mali runs remain required.

Pinned primary research, consulted rather than copied into runtime:

- [wgpu source](https://github.com/gfx-rs/wgpu/tree/c686a357d4921b6dddd313c709072bea4c1640b1), observed HEAD `c686a357d4921b6dddd313c709072bea4c1640b1`; v30.0.0 tag `10239959d28d4283d89fd2fb0b04475881ba3f4f`. MIT/Apache-2.0 project. No wgpu runtime dependency has been added yet.
- [ash source](https://github.com/ash-rs/ash/tree/f4c2ca3e4f6b998d5254ad101a32f024d87cdec2), observed HEAD `f4c2ca3e4f6b998d5254ad101a32f024d87cdec2`. No ash dependency or code copied.
- [Android's native Vulkan engine guidance](https://developer.android.com/games/develop/vulkan/native-engine-support), read 2026-10-12: query device capabilities and choose supported devices; an Android version alone is insufficient. This web document is dated by access, not an immutable revision.
- [RefPack format documentation](https://docs.rs/refpack/5.0.4/refpack/), version 5.0.4, consulted for format context. The bounded parser here is independently authored; the `refpack` crate is not linked and its source was not copied.

## Skate 3 research lead resolved

The relevant repository is [mchughalex/skate3recomp](https://github.com/mchughalex/skate3recomp/tree/f6e0ae87fdfecbadb5c1e36c55d66a744187a3cd), inspected at `f6e0ae87fdfecbadb5c1e36c55d66a744187a3cd`. The v2.0.0 tag resolves to `f810caa9c0d18e5fcb26d74289c2b2084003a13a`; the pinned tree references `mchughalex/rexglue-skate3` submodule `7eb0faf7787f5e01333c228b8e3f03c32f7295ea`.

Source inspection identifies guest function hooks collecting a MeshContext stream, a compact scene with game material and skinning information, and graphics-resource handling through a D3D12/Vulkan abstraction. Its diagnostic structures record per-draw constants, viewport/scissor, render state and buffer payloads. The texture cache comments explicitly describe streaming-related content revalidation and buffer lifetime issues. These are useful investigation patterns, not verified Skate 2 layouts or fixes. Its latest inspected commit declares copy-source usage for readback textures, illustrating that native rendering still requires correct API resource usage.

The project's README reports large performance gains, but no equivalent Skate 2 workload was measured here. Those numbers are author claims for a different game. The local reference folder labelled Skate 3 instead contains [Skate-2-Team/sk82-recomp](https://github.com/Skate-2-Team/sk82-recomp), whose README identifies an abandoned Skate 2 effort. It is not the source of the Skate 3 performance evidence. No source code from either project has been copied into this Rust renderer. No root license file was found in the inspected Skate 3 checkout; reuse would require resolving the applicable license rather than assuming permission from public visibility.

## Workload and performance gate

The bounded experiment currently stops at **asset recovery**. Searches of the existing project's reports/releases found no `.rdc`, `.xtr`, `.pix3`, `.trace`, `.gsnap`, `buffers.bin` or `draws.bin` workload. Final-output screenshots and shader-cache data cannot supply missing draw history. The existing C++ source review describes final-image readback and optional external capture integration; it does not establish an available replayable frame. The existing project and saves were left unchanged, and it was not launched from this renderer task.

Next distinguishing experiment:

1. Verify a Skate 2 submission hook against its PowerPC assembly and actual execution. Capture one real, bounded pass with geometry/index formats, textures/mips, constants, camera, pipeline state, ordering and a reference image. Own every captured payload before streaming arenas are recycled.
2. Reconstruct the material from its private UPDB and binary shader evidence. A font/UI pass can establish import, sampler, blend and viewport handling; it cannot stand in for warehouse/alley gameplay performance. Follow it with default-environment/shadow work, then animated characters, transparency and streaming.
3. Execute identical inputs in the reference compatibility path and a native Vulkan path. Fix camera, output and internal resolution, features and cache state. Capture image differences before measuring speed. Do not count omitted effects as an optimization.
4. Record CPU submission and conversion/copy time, GPU timestamps where supported, synchronization waits, draw/pass counts, pipeline compilation, uploads, resident bytes and unique frame/simulation events. Unsupported GPU timestamps remain missing, never zero.
5. Repeat cold and warmed runs on named hardware, with predeclared image tolerances. Report median, p95/p99, frame-budget misses and end-of-session behavior. Only scale reconstruction after an equal-quality gain or a specific measured route to one.

Predicted bottleneck: compatibility format conversion, emulated render-target work and synchronization may be costly. Measured bottleneck: **unknown**. Implemented renderer change: **none**. Image fidelity: **not measured**. Repeated frame-time result: **not measured**. A source-language change alone does not support a performance claim.

## Running the tooling

From the isolated workspace, after entering its Rust environment:

```text
cargo test -p render-probe --offline
cargo run -p render-probe -- inspect-big <user-owned-render.big>
cargo run -p render-probe -- extract-big <archive> <exact-entry-name> <new-private-output>
cargo run -p render-probe -- validate-workload <private-bundle/manifest.json>
cargo run -p render-probe -- accept-workload <private-bundle/manifest.json>
cargo run -p render-probe -- summarize-timing <private-frame-records.json>
```

To repeat the whole shader recovery after a clean verified import:

```powershell
cargo build -p render-probe --offline
./scripts/Recover-RendererAssets.ps1 -Archive ./private/game/data/big/render.big -OutputDirectory private/renderer/repro
```

The tracked helper accepts a local archive, requires the exact observed archive hash/count, reruns all 900 decode checks, verifies material header counts/program links/lengths, and checks every UPDB entrypoint occurs in its embedded shader source. It writes inventories and recovered content only below this workspace's ignored `private` directory. `-Probe` can select a separately built Rust probe. This is a development analysis helper, not a player-side PowerShell requirement.

`extract-big` refuses to overwrite an existing output. Its explicit output path is supplied by the caller; it never constructs an output path from an archive name. Keep all extracted bytes private. The extractor reads original archives without changing them.

The workload JSON uses schema version 1, the supported XEX SHA-256, a nonempty scene, `source` of `recovered-game-pass` or `captured-game-frame`, width/height, 16 finite view-projection values, frame ID, passes, resources and a reference image. Each resource has a unique ID, kind, portable relative path, SHA-256 and byte length. Required kinds include geometry, texture, shader and constants. A pass has a name, nonzero draw count and known resource IDs. The validator checks bytes and structure; self-declared provenance, resource semantics, sufficient pass coverage, rendering and image parity still require independent verification. It cannot certify that an arbitrary file really contains a captured mesh.

`accept-workload` is the **fail-closed render acceptance gate**: even a structurally valid hash-matched bundle exits unsuccessfully while a verified Skate 2 capture adapter, semantic resource decoder, native replay and reference-image comparison are missing. Unit tests prove a fabricated fixture cannot pass this gate. This deliberately does not turn self-declared real content, omitted effects, simplified geometry or a shader source file into milestone D evidence. Open the gate only with captured provenance, semantically validated data, complete bounded-pass coverage and an executed parity comparison; do not remove it just to make a benchmark command succeed.

Frame-record input is an array with `present_ns`, monotonic `unique_frame_id`, `simulation_tick`, `cpu_submission_ns`, and nullable `gpu_ns`. The analyzer distinguishes presentation frequency, unique-frame transitions and simulation cadence, uses nearest-rank percentiles, and rejects backwards counters. Counter identity must come from instrumented events; arbitrary counters or pixel differences are insufficient. Warmup exclusion, timer validity, hardware equivalence, input latency and repeated runs remain external checks. Synthetic timing tests are not published benchmarks.

Quality controls remain planned: independently measure internal resolution, shadows, reflections, post effects, anti-aliasing, texture residency and permitted visual detail. Keep simulation, collision, missions, trick recognition and replay timing invariant. Dynamic resolution remains experimental until pacing, UI stability and image correctness are tested.

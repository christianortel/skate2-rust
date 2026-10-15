# Renderer experiment: native UI asset pass, game parity unproven

Updated 2026-10-13. Renderer milestone D is **not achieved**. The Rust tool now decodes original UI geometry, textures and authored placement and renders a bounded asset pass through native Vulkan and Direct3D 12. It has not reproduced an original full frame, booted the game, or measured sustained renderer performance. There is no temporary Xenos/C++ renderer in the Rust application.

## Executed native UI asset pass

The locally supplied `screens.big` contains the matching `pressstart_legal.apt`, `.const`, `.geo` and `.rx2` bundle. The new Rust `ui_assets` module reads the APT character/frame/display-list structure, composes its placement matrices and multiplicative color transforms, reads the real GEO triangle lists and UV matrices, resolves GEO bitmap character IDs to named RX2 textures, and decodes the tiled Xbox base mip. Counts, byte ranges, finite floats, graph recursion, duplicate IDs, format kinds and total resource budgets are checked. Unsupported primitive kinds, clipping/filter operations, additive color transforms and formats fail explicitly.

For authored root frame **2**, the bundle gives a 1280×720 stage and 16 ms authored frame interval. Recovery produces **5 draws / 10 triangles / 3 textures**. These are the original EA/HD marks, separators and their original placement data; no substitute triangle or screenshot texture was authored. Three dynamic text characters and two ActionScript controls remain unresolved and are recorded in every output report. Selecting an authored frame does not prove that the live game selected this state.

On 2026-10-13, `render-ui` executed this same asset description on the **NVIDIA GeForce RTX 3060 Laptop GPU** through Vulkan (driver 617.42) and Direct3D 12 (driver 32.0.16.1742). Both outputs were byte-identical: RGBA SHA-256 `6fa1aa3fb81975df38d68a2e5af0cc68a8da88c207accf2b386bce498c4017f7`, PNG SHA-256 `b451bf6861a908372c831f7c4b2409e1739cd8ca06733f05a15c951dbe2a7b93`; 1,098 pixels differ from the authored stage background. This establishes backend agreement for this implemented asset pass, not original-game parity. All three Rust-decoded textures also match the separately executed pinned Python research decoder byte for byte.

The generic WGSL shader and alpha/sampling pipeline are experimental. They have not been tied to the original APT draw shader, captured blend state, gamma convention, viewport/scissor or framebuffer composition. The recovered `font` material is not automatically the APT material. No visual or performance gate is relaxed because these APIs agree. Dynamic localization/text, ActionScript state, a live submission hook and a matching original reference image remain necessary for a complete bounded original pass.

Private evidence is under `private/renderer/draw-recovery/`: input bundle, `native-scene-frame2.json`, `texture-decoder-comparison.json`, native output PNGs and backend reports. Reports include actual adapter/vendor/device/backend/driver, source hashes, per-draw geometry/provenance hashes and APT/GEO offsets, omitted controls, texture hashes, output hashes and explicit timing scope. One-shot wall time includes initialization/compilation/upload/readback/PNG encoding and is **not a frame-time benchmark**. `private/renderer/ui-repro/` repeats the process from the imported archive via the tracked script.

```powershell
. ./scripts/Enter-RustEnvironment.ps1
cargo build -p render-probe --features gpu --offline
./scripts/Recover-UiPass.ps1 -ScreensBig private/game/data/fe/screens.big -OutputDirectory private/renderer/ui-pass
```

Use a fresh private output directory; original archive bytes are never changed. The Rust commands run on Linux too: `recover-ui APT CONST GEO RX2 private/SCENE.json FRAME`, then `render-ui SCENE.json private/OUTPUT.png vulkan private/REPORT.json`. The PowerShell helper is development convenience, not a game runtime dependency. All output commands require the workspace root and confine derived artifacts to its ignored `private` subtree, rejecting path redirects/traversal. Default builds remain CPU-only; `gpu` explicitly enables wgpu 30.0.0, pollster 0.4.0 and png 0.18.0.

Format layout and decoder research comes from the original MIT-licensed UI toolkit in [SK8-Engine-sleepen at 29c9c7c](https://github.com/sleepenskates/SK8-Engine-sleepen/tree/29c9c7caf8692eaa2ce20689f9e1de535bd7145c/tools/skate3_ui_extract). Adapted algorithms are attributed in source and `licenses/SK8-Engine-UI-MIT.txt`. This toolkit's Skate 3-specific menu behavior is not used; the runtime inputs here are exclusively the user's Skate 2 bundle. The earlier `sk8-view` lead at `e72f5102e0a55c9c312f8ea13e5396960e946ab4` contained only graphics boilerplate and supplied no working asset decoder.

## What was actually recovered

The next Windows UI checkpoint now has native metadata tooling: `inspect-language LABELS VALUES private/OUTPUT.json` matches the original 32-bit keys and validates bounds/key sets, while `inspect-font BMPFONT RX2 private/OUTPUT.json` checks the font's glyph/character records and atlas rectangles. Actual recovery succeeded for 10,591 global and 33 front-end labels, plus the exact `Helvetica LT Std` family with 376 glyph records, 376 character records and a 512×512 atlas. The repeated 0xffff noncharacter slots are preserved as metadata and never used as guessed fallback glyphs. The reference toolkit's assumption about string-pool counts fails on the supplied Skate 2 front-end language table, so its positional pairing was not adopted.

`inspect-actions APT CONST OFFSET private/OUTPUT.json` performs bounded, big-endian structural inspection of the observed APT action subset, resolves constant dictionaries, preserves function parameters/flags and rejects unknown operations or branches into operand bytes. It does **not** execute actions. Primary opcode research is [LibreSAGE/AptTools at 7b6d499](https://github.com/LibreSAGE/AptTools/tree/7b6d499340181d15e484b58c0fc78b14215a5455); its SAGE little-endian implementation is not linked or copied into this runtime. This public project's Cargo metadata declares MIT, but no standalone license notice was found, so it remains a research reference.

The legal-screen constants identify `Game.IsHighDef`, `PALMode`, visibility, screen registration and text replacement. Its constructor uses `ID_ESRB_LEGAL`, whereas the APT text node initially says `ID_ESRB_TEXT`; initial text therefore cannot be presented as the completed legal screen. The independent initial-text asset pass below deliberately preserves that distinction. Native game text composition remains gated on original constructor/state semantics, exact font selection/scaling/wrapping, and a matching reference. Private metadata and action evidence are under `private/renderer/text-recovery/`. No localized game text, font atlas or action output is committed.

Actual native action inspection completed for root action offset `0x1650`, initializer `0x1688`, and settled-frame action `0x17c0`. The recovered constructor body occupies `0x16c0..0x1739`, stops its screen, registers it, sets the HD component visibility from `Game.IsHighDef`, and selects the ESRB legal label only when PAL mode is false; the other branch hides that text. The initializer also defines registration and destruction callbacks. The prefix now executes in the bounded Rust game-script layer described below; the suffix beyond screen registration remains static evidence. Explicit HD/PAL inputs are research configuration, not detected game state.

```powershell
./scripts/Recover-UiText.ps1 -MiscbootBig private/game/data/big/miscboot.big -OutputDirectory private/renderer/ui-text
./target/debug/render-probe.exe inspect-actions private/renderer/ui-pass/pressstart_legal.apt private/renderer/ui-pass/pressstart_legal.const 0x1688 private/renderer/ui-text/initializer.json
```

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

The original six Rust tests cover BIG4 bounds/name rejection, RefPack pointer forms/overlapping copies, malformed streams, presentation/render/simulation cadence, counter regression and bundle hash/traversal checks. Twenty added UI tests cover binary bounds/nonfinite values, BC/endian conversion, placement composition, keyed language lookup, font counts, action branch/opcode rejection, argument order, parent-constructor type/receiver checks, distinct Array storage, closed wrapper scope proofs and strict script faults. All 26 library tests pass on Windows; GPU-enabled all-target clippy passes with warnings denied. Synthetic fixtures test the tooling, not game fidelity. Actual archive/asset runs provide separate real-data evidence.

## Native script prefix and initial-text asset checkpoint

`execute-ui-constructor APT CONST GEO RX2 hd|sd pal|ntsc private/REPORT.json` reconstructs the original frame-zero display objects and decodes the original action bytes. The bounded Rust APT/AVM1 layer executes the initializer, function/prototype construction, register-bound arguments, class member assignment and `MovieClip.stop`. It is a game-script layer, not a PowerPC interpreter or console emulator. Bounds cover instruction, stack, call, register, property and object counts. Unsupported opcodes, lexical scopes, property coercions, native methods and external state fault explicitly. `SetVariable` is unsupported rather than incorrectly aliased to `DefineLocal`; unsupported `Equals2` type conversions fault rather than return a false comparison.

All four explicit HD/SD × PAL/NTSC configurations reach the same strict boundary: **56 attempted operations, 53 completed**, then `ScreenManager.OnLoaded` at APT offset `0x177c`. The three incomplete operations are the faulting callback, its enclosing registration call and the outer constructor call. The exact original arguments are the root movie and the new class instance. The script writes `mScreen` on its class function object; this is an original static class property, not a misplaced instance binding. The `Game.IsHighDef` query and PAL replacement branch have not run. The command writes its trace and exits nonzero; no dummy return or blocked state is submitted to a renderer. Fresh private evidence: `private/renderer/constructor-repro-v7/`; earlier checkpoints are preserved.

The supplied helper `data\fe\source\helper\screenmanager.apt` is now recovered (SHA-256 `077bfcfb3bddd1f2b1f6bed2ff45e20e87d20440f5f0bb035505a875a6f3b792`, matching CONST `39212f8ab2588ad6b8b7b7a9564888c8f0876d003bca10dfaeeb348f327ce445`). Its actual `OnLoaded(screenClip, screen)` script occupies `0x5d0..0x670`. It derives the clip key from the original parent/path, updates an existing `mScreenArray` record, invokes the screen's `Initialise`, transfers `Id`, invokes an optional callback and the screen's `OnLoaded`, then calls `Game.OnScreenLoaded`. Initializer streams at 316 and 5688 and root actions at 296 decode completely, including nested `DefineFunction` and `DefineFunction2`. The separate helper execution below reaches only a strict initializer prefix. The real `Flow.RegisterTemplates`, `ReadyScreen`/`CreateScreen` registry entries, clip identity and final native Game callback remain required before resolving the constructor binding; no placeholder registry or guessed success value is supplied.

`execute-screenmanager APT CONST private/REPORT.json` recovers this script-only movie without fabricated GEO/RX2 resources; drawable content is rejected by this entry point. Original-code investigation resolved the earlier empty-stack `Pop` boundary: dispatcher **0x82813E90** saves the action entry stack depth at interpreter offset 100 and uses opcode table **0x82D61E98**. Table entry `0x17` points to **0x828157D0**, which removes a value only above that floor. At absolute depth zero, it neither pops nor enters the depth-one deferred-release path. The independently checked raw table, dispatcher, handler and helper bytes are in `private/renderer/registration-v2/pop-native-evidence.json`. This is original static evidence supporting the Rust game-script rule, not a native PPC execution claim.

The bounded layer permits an empty `Pop` only in an isolated top-level action frame with zero entry depth. Other missing operands still fault, and an empty nested-frame `Pop` is rejected until its original absolute caller depth is recovered. The original handler's depth-one path can drain the value-release queue through **0x823C48D0**; Rust object ownership does not claim parity with that original GC machinery. No stack operand or return value is invented to pass the initializer.

The actual helper now completes both initializers, its original zero-argument MovieClip parent call, five empty Array allocations and 15 wrapper definitions: **386 of 388 attempted operations**, then a strict unresolved **`Flow.RegisterTemplates` at 1168 / 0x490**, with the original class constructor at offset 343 on the call stack. The five original array fields reference distinct type-14 instances with length zero. Original actions assign the global ScreenManager instance and wrappers; the wrappers' bodies have not executed. The callback receives no arguments and is not supplied a return value. The following `mBlockScreenOpen` write has not executed, the constructor remains incomplete, and native screen registration has not run. Fresh archive-to-script evidence is in `private/renderer/constructor-repro-v7/`; the tracked script checks these exact boundaries and state relationships. Earlier v2/v4/v5/v6 checkpoints are preserved.

Original Array evidence connects string record 31 and key `0x82E12A6C` to the native class callback. The NewObject factory **0x82812E40** selects the Array allocation branch, allocates 44 bytes, and invokes **0x827FDC00**, which initializes type 14 with a null element buffer, zero capacity and zero length. With zero arguments, the factory skips length/element initialization, attaches the class prototype and invokes the same pure Undefined callback used by MovieClip. The exact `length` property maps through descriptor 1 in **0x827FE290** to a load at instance offset 40. Rust preserves distinct identity and empty element storage, supports that read, and rejects constructor arguments, aliases, array writes, indexing, deletion, flags and other methods/properties. Original reference counting and guest memory layout are not emulated. Raw words, hashes and binding/storage evidence are in `private/renderer/registration-v2/array-native-evidence.json`.

Nested functions are accepted only after a structural proof of independence from omitted lexical captures. Each reached wrapper is anonymous, has flags `0x12a`, and reads only its preloaded global register and unique explicit parameter registers. The validator checks the complete straight-line body, stack effects, explicit receiver and nonempty static method name. Variable/implicit-this access, register writes, branches, nested definitions, unknown instructions and unsupported argument counts reject the definition. Matching flags alone is insufficient; this does not implement general closures. The original type-35 function allocation and context capture remain recorded privately, and later unsupported behavior inside a wrapper still faults on invocation.

The original MovieClip constructor is now established by a complete static binding chain. CRT initializer `0x82CF12F8` copies the original `movieclip` string into record 48; `0x8280DCB8` maps it to the global key at `0x82E12AB0`. Bootstrap `0x828099E8` installs callback `0x824FDF00`, whose three instructions return the type-3 singleton at `[0x82D9BD48]`. The original `PushUndefined` handler uses that same singleton. It does not allocate a clip or read its receiver/arguments. The bounded Rust callback supports the reached zero-argument call on a validated AptPrototype receiver; it makes no guest object/property changes.

Original `Extends` stores the parent constructor on the child prototype. The verified NewObject scope makes the `super` preload resolve to that child prototype; undefined-name `CallMethod` selects its parent constructor and passes the prototype as native receiver. Explicit invocation provenance restricts this preload to direct NewObject calls; a reentrant method cannot use the object's still-constructing flag to bypass that guard. Super preload outside that constructor scope and script-superclass receiver dispatch still fault. Raw words, hashes, name lookup, singleton construction and receiver-chain evidence are in `private/renderer/registration-v2/movieclip-native-evidence.json`; this is static evidence, not original PPC execution. Other MovieClip methods remain unresolved.

Review fixes preserve an existing undefined target property instead of falling through to a global, reject a dictionary reference or function capture when executed pool state differs from its decoded constants, and reject recovered-script `CallFunction` until its receiver binding is known. Regression tests exercise those cases, prototype type checks, parent receiver identity and unknown callbacks that stop before later effects. Structural decoding also covers the original main movie's URL action; decoding does not open URLs or execute that movie.

Static native bridge evidence independently connects the original bindings: `Game.OnScreenLoaded` registers callback **0x824F1608**, which converts argument zero and dispatches through **0x82B46308** using the application singleton plus 2156. The dispatcher uses a keyed listener record, optional output pointer and callback/context, and removes the record after notification; it cannot be replaced by a successful no-op. `Flow.RegisterTemplates` registers callback **0x824EF4E0**, which calls singleton setup **0x8250ADF8**. That setup walks an observed 145-record, 16-byte table, dispatches template registration through **0x824EB928**, invokes additional setup functions and passes 1280×720 to **0x8250F870**. These addresses and relationships are raw/static findings, not executed native registrations. The `IsHighDef` binding points to **0x824F2128**, whose configuration byte is likewise not executed here. Private raw words, hashes, callback chains and initializer bytes are saved in `private/renderer/registration-v1/native-bridge-evidence.json`. The next work is actual native singleton/listener/template state and the reached Flow callback. Successful empty arrays and wrapper definitions do not establish a screen registry or live renderer submission.

The separate **initial-text asset pass** renders the original localizations for the three initial text labels, using only the matching supplied Helvetica bitmap font and atlas. At authored frame 24 it produces **78 draws / 156 triangles / 4 textures** on Windows Vulkan: five GEO draws and 73 nonempty glyph draws. Every glyph records its codepoint, original glyph ID, atlas rectangle, advance/kerning, character bounds, color, placement offsets and world matrix. Empty glyphs advance the pen without creating geometry. Missing glyphs/labels, family mismatches, unsupported wrapping, variable binding or field clipping fail; no fallback font or replacement text is supplied.

The explicit experimental layout uses the original font `Baseline` 30, `Ascent` 39.53 and advances, a height/ascent scale and two-pixel text-field inset. The APT-to-EAText scaling/baseline, localization setter behavior, original font shader and complete frame parity remain unverified. The initial ESRB label differs from the constructor-selected legal label, so this image is not a boot/legal-screen parity claim. The original five-draw checkpoint and first initial-text image remain unchanged in `ui-repro/` and `ui-text-pass/`.

The fresh tracked-script repeat in `private/renderer/ui-text-repro-v2/` produced PNG SHA-256 `aea9180afea18caaa1622991617f81365298887add35a72f27e23cbb531a7729`, RGBA SHA-256 `9c24bd74f0f33e3fa5265e14ea7e97d851275a18e2c0da079e940c98455f27a9`, with 5,052 pixels different from the authored background on the RTX 3060 Laptop Vulkan adapter. This matches the earlier initial-text output byte for byte. Reports distinguish glyph IDs from GEO offsets and include the exact original text/metrics only in private output. No sustained performance measurement or reference-image comparison has been claimed.

```powershell
./scripts/Recover-UiConstructor.ps1 -ScreensBig private/game/data/fe/screens.big -OutputDirectory private/renderer/new-constructor
./scripts/Recover-UiTextPass.ps1 -ScreensBig private/game/data/fe/screens.big -MiscBootBig private/game/data/big/miscboot.big -OutputDirectory private/renderer/new-text-pass
```

Both scripts require a fresh private output directory and a built `render-probe` (`--features gpu` for the text render). The constructor script verifies the supported input hashes, expected strict boundary in all four configurations and the separate helper stop. Action argument/preload/inheritance semantics use Adobe's [SWF specification v19, SWF 5/7 action model](https://open-flash.github.io/mirrors/swf-spec-19.pdf), as a format reference only; no player implementation is linked. EA APT differences still require original-engine evidence.

## Concrete requirements from recovered materials

| Recovered evidence | Consequence for the first native pass |
| --- | --- |
| `defaultenvironment` uses diffuse, lightmap and chromaticity resources; embedded shader source applies cascaded shadow mapping, fog and tone/bloom-related processing | An unlit diffuse-textured mesh would omit material work. Preserve these resources/constants or explicitly limit the experiment to an isolated subpass. |
| `WorldShadow` disables color writes and uses stencil replacement, masks/reference and culling | Test actual depth/stencil formats, winding, write masks and pass order on Vulkan. A color-only sample cannot validate this. |
| `font` contains six techniques with different depth behavior and separate color/alpha blend settings | UI must preserve depth and alpha semantics; a stretched screenshot is not reconstructed UI. |
| Other material states include alpha tests, depth bias, blend factors, and front/back/none culling | Alpha tests need explicit shader behavior. Depth bias units, viewport origin and winding require measured cross-API mapping. |
| Sampler metadata includes anisotropy, filtering and Xbox-specific trilinear threshold | Map ordinary filtering explicitly; the threshold has no presumed one-to-one portable equivalent. Compare output before accepting an approximation. |

Static references alone do not prove which pass is active in a faulty frame. UI GEO/RX2 layout and texture decoding now work for the bounded bundle above. No verified Skate 2 game-level submission hook, gameplay camera/mesh layout, skinning palette or draw-time constant capture has yet been produced by this renderer work. The parallel executable-analysis work must identify addresses before adopting any hook.

The first capture candidate is the **final `font` material**, with XML SHA-256 `63d20b9d257e658e2ebbe42fa3b1aedac3dcc74eb7370022dbe50ea53fd33a6a`, vertex program `font_FontVS.vpo` (580 decoded bytes), and the `font_FontPS.fpo` or `font_Font8PS.fpo` pixel program (356 bytes each). Choose a real menu's observed technique, then preserve the original vertex/index bytes, glyph texture/mips, transform/constants, viewport/scissor, depth attachment and blend state. Capture every draw in that bounded UI pass, not an invented quad/triangle. Identify actual texture format and sampler from draw-time state; do not infer them from the material filename. This pass can prove a narrow native renderer integration, not gameplay speed or scene coverage.

Two exact **static leads** have been checked against the imported mapped image (`a2f8205b345950dc99194bfc45a61c1faf8d3be43e2a6e35d325edff046b5d5c`). The call at `0x823A76E0` is word `0x4896089D`, a linked branch to `0x82D07F7C`, matching extracted `xboxkrnl` ordinal 603 and the existing C++ reference's `VdSwap` declaration. Its containing C++ function lead is `0x823A7420`. The call at `0x82A601F0` is word `0x482A838D`, targeting `0x82D0857C`, matching ordinal 451 and the reference's `VdInitializeRingBuffer` declaration. These are presentation/initialization leads, not verified high-level draw hooks. First use assembly/xrefs and an isolated development trace to relate the swap boundary to font-material binding and submission callers. No executed call chain has yet been observed, and no addresses from Skate 3 may be transplanted.

The standalone game remains Skate 2 throughout. Skate 3 is a source-research reference only; this design does not load Skate 2 into another game's engine or share its game execution path.

## Windows first, backend choice still experimental

Use a shared game-level frame description: explicit guest-derived data is resolved into owned meshes, textures, material identities, constants and ordered passes before native rendering. This replaces Xenos command interpretation and EDRAM compatibility work, while simulation and remaining guest layouts stay in the Rust CPU/runtime track. Guest addresses remain 32-bit offsets; no host pointer is serialized into the description.

The user's latest priority is a working native Rust game on Windows first; Linux, Android and multiplayer follow later. Windows now exercises Vulkan and D3D12 for the bounded asset pass. The Vulkan implementation keeps later Linux/Android work possible, with device-specific limits and platform validation still required. A Rust CPU tool running on Linux is not a Linux renderer result.

| Candidate | Why it fits the observed work | Decision gate |
| --- | --- | --- |
| wgpu | Rust API with native Vulkan and D3D12 backends; ordinary sampled textures, explicit material pipelines, blending and stencil are plausible for the recovered passes | Verify actual formats, sampler behavior, limits, timestamp queries, shader precision and resource usage. Measure conversion, submission and synchronization overhead against equivalent inputs. |
| ash / direct Vulkan | Rust Vulkan bindings allow explicit device features, memory, barriers, queues and timestamp scopes; suits native Linux/Android and later Windows Vulkan | Adds substantial unsafe FFI and resource/synchronization responsibility. Use only if a captured required feature or measured wgpu restriction justifies that cost. |

wgpu is now the experimental asset-pass backend, not a proven game renderer. The incomplete authored UI asset pass remains separate from the accepted original-pass workload gate. Keep the description backend-independent. Escalate to direct Vulkan when a specific verified format/feature or measured overhead requires it. Library support matrices alone do not establish game support. No Android minimum device/API requirement is inferred from this desktop asset work. Vulkan format/feature checks, surface lifecycle, memory pressure and actual Adreno/Mali runs remain required.

Pinned primary research, consulted rather than copied into runtime:

- [wgpu source](https://github.com/gfx-rs/wgpu/tree/c686a357d4921b6dddd313c709072bea4c1640b1), observed HEAD `c686a357d4921b6dddd313c709072bea4c1640b1`; v30.0.0 tag `10239959d28d4283d89fd2fb0b04475881ba3f4f`. MIT/Apache-2.0. Optional runtime dependency pinned to 30.0.0; lockfile also pins wgpu core/HAL/types and naga 30.0.1. Official crate source API/MSRV (Rust 1.87) checked against our Rust 1.99 toolchain. Selected features: std, parking_lot, Vulkan, DX12, WGSL.
- [ash source](https://github.com/ash-rs/ash/tree/f4c2ca3e4f6b998d5254ad101a32f024d87cdec2), observed HEAD `f4c2ca3e4f6b998d5254ad101a32f024d87cdec2`. No separately implemented direct-ash backend; wgpu's Vulkan backend now brings in ash 0.38.0+1.3.281 transitively.
- [Android's native Vulkan engine guidance](https://developer.android.com/games/develop/vulkan/native-engine-support), read 2026-10-12: query device capabilities and choose supported devices; an Android version alone is insufficient. This web document is dated by access, not an immutable revision.
- [RefPack format documentation](https://docs.rs/refpack/5.0.4/refpack/), version 5.0.4, consulted for format context. The bounded parser here is independently authored; the `refpack` crate is not linked and its source was not copied.

## Skate 3 research lead resolved

The relevant repository is [mchughalex/skate3recomp](https://github.com/mchughalex/skate3recomp/tree/f6e0ae87fdfecbadb5c1e36c55d66a744187a3cd), inspected at `f6e0ae87fdfecbadb5c1e36c55d66a744187a3cd`. The v2.0.0 tag resolves to `f810caa9c0d18e5fcb26d74289c2b2084003a13a`; the pinned tree references `mchughalex/rexglue-skate3` submodule `7eb0faf7787f5e01333c228b8e3f03c32f7295ea`.

Source inspection identifies guest function hooks collecting a MeshContext stream, a compact scene with game material and skinning information, and graphics-resource handling through a D3D12/Vulkan abstraction. Its diagnostic structures record per-draw constants, viewport/scissor, render state and buffer payloads. The texture cache comments explicitly describe streaming-related content revalidation and buffer lifetime issues. These are useful investigation patterns, not verified Skate 2 layouts or fixes. Its latest inspected commit declares copy-source usage for readback textures, illustrating that native rendering still requires correct API resource usage.

The project's README reports large performance gains, but no equivalent Skate 2 workload was measured here. Those numbers are author claims for a different game. The local reference folder labelled Skate 3 instead contains [Skate-2-Team/sk82-recomp](https://github.com/Skate-2-Team/sk82-recomp), whose README identifies an abandoned Skate 2 effort. It is not the source of the Skate 3 performance evidence. No source code from either project has been copied into this Rust renderer. No root license file was found in the inspected Skate 3 checkout; reuse would require resolving the applicable license rather than assuming permission from public visibility.

## Workload and performance gate

The bounded experiment now reaches an **experimental native UI asset pass**. It still lacks a complete original-pass reference. Searches of the existing project's reports/releases found no `.rdc`, `.xtr`, `.pix3`, `.trace`, `.gsnap`, `buffers.bin` or `draws.bin` workload. Final-output screenshots and shader-cache data cannot supply missing draw history. The existing C++ source review describes final-image readback and optional external capture integration; it does not establish an available replayable frame. The existing project and saves were left unchanged, and it was not launched from this renderer task.

Next distinguishing experiment:

1. Verify a Skate 2 submission hook against its PowerPC assembly and actual execution. Capture one real, bounded pass with geometry/index formats, textures/mips, constants, camera, pipeline state, ordering and a reference image. Own every captured payload before streaming arenas are recycled.
2. Reconstruct the material from its private UPDB and binary shader evidence. A font/UI pass can establish import, sampler, blend and viewport handling; it cannot stand in for warehouse/alley gameplay performance. Follow it with default-environment/shadow work, then animated characters, transparency and streaming.
3. Execute identical inputs in the reference compatibility path and a native Vulkan path. Fix camera, output and internal resolution, features and cache state. Capture image differences before measuring speed. Do not count omitted effects as an optimization.
4. Record CPU submission and conversion/copy time, GPU timestamps where supported, synchronization waits, draw/pass counts, pipeline compilation, uploads, resident bytes and unique frame/simulation events. Unsupported GPU timestamps remain missing, never zero.
5. Repeat cold and warmed runs on named hardware, with predeclared image tolerances. Report median, p95/p99, frame-budget misses and end-of-session behavior. Only scale reconstruction after an equal-quality gain or a specific measured route to one.

Predicted bottleneck: compatibility format conversion, emulated render-target work and synchronization may be costly. Measured bottleneck: **unknown**. Implemented renderer change: **experimental authored UI asset pass**. Original-game image fidelity: **not measured**. Repeated frame-time result: **not measured**. A source-language change alone does not support a performance claim.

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

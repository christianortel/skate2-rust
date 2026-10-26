# Analysis tools and verified limits

Status checked 2026-10-25; historical installation and CLI attempts below were recorded on 2026-10-13. This is a development toolchain, not part of the final game execution path. The portable installations, caches, projects, original bytes, disassembly and pseudocode remain private. Tool pins and download digests are in `tools/analysis-pins.json`; license texts are retained under `licenses/`.

## REA CLI: installed pin and current review

REA 6.4.0 is installed under `tools/rea-cli` from an exact npm lockfile. Source documentation was inspected at commit `1770f38cfc6cbe87491d0de8b8730c305c5cf8ea`. The source checkout and the npm package are separate artifacts: main documentation can describe features beyond the published package.

`tools/rea.ps1 doctor --provider ghidra --json` passed ten relevant checks: Node 22.20.0, Windows x64, Ghidra 12.1.4, launcher, native decompiler, full 64-bit JDK 21.0.12.1, and REA native filesystem/process controls. Evidence is `private/analysis/rea-doctor-configured.json`. This does not establish support for an arbitrary target.

The actual `rea inspect` attempts against the supplied `default.xex`, before and after provider configuration, returned `target_unavailable`, reason `unsupported binary format`. The configured response is `private/analysis/rea-xex-configured-attempt.json`. The pinned [Windows provider boundary](https://github.com/morluto/rea/blob/1770f38cfc6cbe87491d0de8b8730c305c5cf8ea/docs/windows-ghidra-p0.md) admits x86/x64 PE. The [raw import documentation](https://github.com/morluto/rea/blob/1770f38cfc6cbe87491d0de8b8730c305c5cf8ea/docs/raw-binary.md) lists little-endian x86, x64, ARM and AArch64 and explicitly excludes big-endian variants. Neither path admits Xbox 360 PowerPC/XEX. Selecting a PowerPC language override does not waive these target-admission limits.

Those historical CLI attempts established a capability boundary and verified the provider installation. The project adapter below now reuses REA's analysis code on the correctly configured PowerPC program. No global `rea setup`, MCP/agent registration, or shared configuration was performed. Broad doctor output reports missing registrations because this installation deliberately uses its CLI; those are not missing prerequisites for the CLI itself.

The 2026-10-25 review found upstream source and published npm version **6.8.0**, at [commit `1173c0a9dc1b352a60943a491462294db8f353ae`](https://github.com/morluto/rea/tree/1173c0a9dc1b352a60943a491462294db8f353ae). Its [PowerPC ELF support](https://github.com/morluto/rea/blob/1173c0a9dc1b352a60943a491462294db8f353ae/docs/ghidra-ppc.md) covers big-endian ELF32 executables on Linux/macOS, excluding PPC64; its [DOL support](https://github.com/morluto/rea/blob/1173c0a9dc1b352a60943a491462294db8f353ae/docs/ghidra-dol.md) covers bounded GameCube/Wii PowerPC32 layouts. Raw PowerPC and Windows XEX admission, and existing `.gpr` attachment, remain unavailable. The review is preserved in `private/analysis/rea-upstream-reassessment-20261025-v1/review.json`. Nothing was upgraded: installed source/CLI remain the separate 6.4.0 pin. Upstream 6.8.0 also requires a newer Node than the installed 22.20.0.

## Reusable REA PowerPC project adapter

`tools/analysis-rea-project.ps1` runs selected read-only handlers from the pinned MIT `ReaGhidraBridge.java` against an **existing, correctly configured PowerPC64 Ghidra project**. It uses `tools/analysis-ghidra.ps1` with `-process -readOnly -noanalysis`. The authored entry point independently attests Ghidra 12.1.4, `PowerPC:BE:64:64-32addr`, compiler spec `default`, the imported image hash, and the complete static mapped block's range and SHA-256. It neither relabels the target nor forges REA's raw-preparation flag. This is project-local bridge-code reuse, not stock CLI target support or a canonical REA session.

Run from the workspace root, with the existing private request or a new request following the schema below; choose an absent output directory:

```powershell
& tools/analysis-rea-project.ps1 `
  -Request private/analysis/rea-project-current-request.json `
  -OutputDirectory private/analysis/rea-project-next-probe `
  -ProjectDirectory private/analysis/projects `
  -ProjectName skate2-startup61-registration -ProgramName skate2-rust.bin
```

The private JSON request has `schema_version: 1` and these exact fields:

| Field | Contents |
| --- | --- |
| `image` | `{path, sha256, mapped_base, bytes, language_id, compiler_spec}`; private static image path, whole-file identity and exact mapping/profile |
| `functions` | Array of `{address, bytes, sha256}` for explicitly sourced complete function extents |
| `windows` | Array of `{address, bytes, sha256}` for bounded raw ranges, without whole-function claims |
| `queries` | Array of `{method, params}` using the six handlers below |

Addresses use lowercase `0x` plus eight hexadecimal digits; SHA-256 values use 64 lowercase hexadecimal digits. Function/window ranges must be aligned, nonoverlapping and contained in the hashed image. The adapter verifies each range hash. Instruction/reference queries require word alignment; only function queries may request whole-function analysis.

| Read-only handler | Exact `params` |
| --- | --- |
| `read_bytes` | `{document: null, address, length}` within an explicit function/window |
| `read_function_instructions` | `{document: null, procedure}` at an explicit whole-function entry |
| `analyze_function` | `{procedure}` at an explicit whole-function entry; decompiler hypotheses and bounded high p-code/def-use |
| `inspect_native_instruction` | `{document: null, address}` within an explicit scope |
| `resolve_native_call_targets` | `{document: null, address}`; static reference-based resolution, with unknown computed targets retained |
| `xrefs` | `{document: null, address}`; references present in this bounded database |

The batch budget is 64 KiB of request JSON, a 64 MiB maximum image, eight functions of at most 4096 bytes each, eight raw windows of at most 256 bytes each, 16 KiB of selected ranges, 24 queries, 15 seconds per decompile, 4096 examined selected reference edges and 16 MiB of serialized output. Unknown methods, extra parameters, image/scope mismatches, public/redirected paths and existing outputs fail. Source-file hashes pin the upstream bridge, helper and MIT license. The generated bridge copy, helper, license, request, provenance, logs, observations, verification and freeze manifest stay in the fresh private directory; the upstream checkout remains unchanged.

Only selected disassembly and explicitly supplied function metadata are prepared in memory. Ghidra discards those changes on exit; the verifier compares every persistent project file before and after. No whole-image auto-analysis, game RAM read, target execution, server, global setup or package upgrade occurs in this adapter.

For each reached translation batch, use this adapter to collect bounded assembly, pseudocode and value-flow observations. Establish whole-function boundaries, ABI and semantics independently from original bytes and appropriate primary references, freeze that contract, then compile and execute the Rust translation. Keep unknown calls strict. The same workflow has now covered the logger family and 733-word formatter, leading to 14 further whole functions and standard `LWA` support; the current 584-test/848-case verification and later execution scopes are recorded in [project status](project-status.md).

### Verified REA result and native follow-through

The successful `private/analysis/rea-ppc-project-adapter-v3/` probe produced **16 observations**, compared **676 source bytes** and checked **278 instruction positions**. The position count includes overlap between instruction/analysis responses and the inspected caller; it is not 278 distinct instructions. All **nine preserved project files** remained byte-identical. Six golden observations for two previously sourced functions exactly matched the first private probe; the third function and 128-byte raw window cover the reached callback path. All 12 frozen files were reverified. The v3 freeze SHA-256 is `dbca76b1e027bef93b403aae4e318d17379a9cf3a3a143dc5d5f1120500dcad1`; the comparison is `private/analysis/rea-project-adapter-comparison-v1.json`.

REA's window at `829AD508` exposed a load from object offset `0x40` followed by a return. The adapter made no whole-function claim for that window. Subsequent independent raw-word/ISA control-flow proof established the complete reachable eight-byte entry, and the existing Rust AOT compiler translated it. `private/analysis/natural-entry-unified-v16/` executed that getter and next stopped at untranslated target `828AC170`. REA's caller observation at `828DA780` remains an unresolved computed call with no static target references in the bounded project; the executed target comes from separate native evidence. There is still no rendered game frame or playable game.

Decompiler output and high p-code are hypotheses, and generic Ghidra `__stdcall` inference does not validate the Xenon ABI. REA's rendered `mtmsrd` text omits the implicit `,1` mode that Ghidra's `Instruction.toString()` prints; the first-probe verification records all four differences. **Raw machine words remain authoritative.** Empty xrefs/callees do not establish absence of callers or calls outside the selected metadata. REA does not automatically convert, build or validate the complete game in Rust.

Six focused adapter tests pass, covering scope/method/identity limits, source pins and public/existing output rejection. The final test log is `private/evidence/rea-project-adapter-tests-20261025-root-v1.txt`.

## Direct Ghidra fallback

Ghidra 12.1.4 and Temurin 21.0.12.1+1 were downloaded from official releases into `tools/providers`. Both archive SHA-256 values matched publisher metadata. `tools/analysis-ghidra.ps1` gives Ghidra its own home, settings, cache, temporary files and projects under `private/analysis`; it does not change the existing C++ project or shared tools.

The selected installed language is `PowerPC:BE:64:64-32addr`, compiler spec `default`. Its definition declares 64-bit PowerPC registers, big-endian memory, 32-bit addresses and Altivec. It is a generic analysis model: the compiler spec is not a verified Xbox ABI, and generic Altivec support does not establish VMX128 support.

The default extraction path is now the Rust `skate-import extract-image` command. It reads the SHA-256-pinned original XEX, decrypts AES-128-CBC, verifies all 98 compressed-block SHA-1 hashes and decompresses 482 LZX chunks into `private/images/skate2-rust.bin`. It invokes no emulator, C++ loader or external extraction process and applies no import fixups. Its output SHA-256 is `de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11`. The one supported input contains a 2048-byte physical zero suffix, recognized only after finding the verified compressed-chain boundary.

Page-descriptor digest semantics remain unresolved: naive raw-page SHA-1 checks match zero of 241 stored descriptors. The extractor exposes every mismatch and `page_digest_semantics_verified=false`; it does not claim those hashes validate. Whole-file revision identity, compressed-chain integrity, mapped PE checks and independent image comparison provide the current evidence. Support is deliberately restricted to this one pinned executable.

The earlier SDK extraction, `private/images/skate2-mapped.bin`, remains an immutable optional comparison baseline; normal extraction and Rust execution no longer require that tool. `private/analysis/direct-vs-reference-image.json` finds 47 changed bytes, all within 12 recorded `xboxkrnl` variable-import slots in `.rdata`, and zero unexplained changed bytes. The entire `.text` and every other mapped section agree. Original baseline provenance remains in `private/evidence/reference-extraction.txt`.

For either image, raw loading maps byte zero to guest address `0x82000000`; the physical image covers `0xF10000` bytes and `.text` starts at `0x82310000` (size `0x009F9958`). The `.reloc` section advertises a larger virtual extent than the extracted bytes; that unresolved extent is reported by image inspection rather than fabricated.

`tools/BoundedPpcEvidence.java` accepts a private TSV of addresses and sizes, restricts disassembly to those byte ranges, records SHA-256 per range and attempts bounded decompilation. The selected six function boundaries came from the existing C++ analysis and therefore remain discovery leads; the mapped machine words provide the independent basis for instruction validation. Pseudocode is a hypothesis, especially where ABI types, imports or vector extensions are unresolved.

Run from the project root after extraction:

```powershell
& tools/analysis-ghidra.ps1 private/analysis/projects skate2-rust-bounded `
  -import private/images/skate2-rust.bin -loader BinaryLoader `
  -loader-baseAddr 0x82000000 -processor PowerPC:BE:64:64-32addr `
  -cspec default -noanalysis -scriptPath tools `
  -postScript BoundedPpcEvidence.java private/analysis/bounded-targets.tsv private/analysis/direct-rust-bounded-evidence.txt `
  -log private/analysis/ghidra-direct-rust.log -scriptlog private/analysis/ghidra-direct-rust-script.log
```

Use a fresh project name for a new comparison, or `-process` for an existing database. Do not overwrite a preserved baseline. No full-image auto-analysis or claim of complete function discovery follows from this bounded command.

The authored evidence exporters require new output files under this workspace's ignored `private/` directory. The Node exporters and REA adapter use `tools/analysis-private-output.mjs`, reject path traversal, alternate streams and redirected parent directories, and create files exclusively without replacement. The Java exporter applies equivalent private-path checks and `CREATE_NEW`. The general Ghidra wrapper validates private project, log and bounded-export destinations and refuses project overwrite/delete options; `-process` without `-readOnly` can deliberately update an existing private database. The REA adapter always adds `-readOnly`. These checks govern the authored workflow; they do not sandbox arbitrary third-party Ghidra scripts or shell redirection of REA stdout.

### Observed bounded result

The raw memory block starts at `0x82000000`; Ghidra's separate program `image_base` property remains zero for `BinaryLoader`. Six selected ranges (132 bytes, 33 instructions) were read at the intended guest addresses. The scalar, floating-point, direct-call and virtual-dispatch ranges decoded. Of the vector range's eight words, seven decoded; the VMX128 store at `0x82D044E8` did not. Generic Ghidra therefore decoded 32 of 33 selected words. Its vector pseudocode contains `halt_baddata()` despite `decompile_completed=true`; the result must not be accepted as recovered vector semantics.

`private/analysis/bounded-evidence.txt` preserves the historical Ghidra disassembly, six byte-range hashes and decompiler hypotheses without modification. `tools/analysis-verify.mjs` compares every recorded word with both an image's bytes and the Rust generator's source annotations. The historical result is `private/analysis/bounded-validation.json`; the repeat against the direct Rust image is `private/analysis/direct-rust-bounded-validation.json`. Both have 33 matching words, six matching range hashes and zero mismatches. The direct-image command above uses fresh output names and does not overwrite that baseline. This establishes static byte/address correspondence, not equivalence to console execution. VMX128 semantics require another independently validated model or execution oracle. No claim of full Xenon or Xbox ABI coverage is made.

A subsequent direct-image Ghidra run validated the protected Java export path, writing `private/analysis/direct-rust-guarded-evidence.txt` and `direct-rust-guarded-validation.json`: the same 33 words match, with 32 decoded and one unresolved VMX128 word. Six output-guard checks passed, including a real Windows junction fixture; the Ghidra wrapper also rejected outside-private project/log paths and an existing project. Those immutable guard reports are under `private/analysis/` alongside the new evidence. Earlier reports and images were not regenerated or replaced.

## Reproduce installation

On a Windows x64 development host with a supported Node/npm installed, run `tools/analysis-setup.ps1`. It installs REA with the committed exact npm lockfile and ignored lifecycle scripts, verifies the official Ghidra/JDK archive digests, and extracts only under this project. It does not install Node, replace Java globally or register an MCP server. `-SkipDownloads` requires the archives to be present already; npm may still need its pinned packages in cache.

These tools are not included in player packages. Linux-host and Android-device analysis have not been validated by this Windows provider setup. Rust's Linux/Android execution proofs are separate project evidence.

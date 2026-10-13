# Analysis tools and verified limits

Status checked 2026-10-13. This is a development toolchain, not part of the final game execution path. The portable installations, caches, projects, original bytes, disassembly and pseudocode remain private. Tool pins and download digests are in `tools/analysis-pins.json`; license texts are retained under `licenses/`.

## REA result

REA 6.4.0 is installed under `tools/rea-cli` from an exact npm lockfile. Source documentation was inspected at commit `1770f38cfc6cbe87491d0de8b8730c305c5cf8ea`. The source checkout and the npm package are separate artifacts: main documentation can describe features beyond the published package.

`tools/rea.ps1 doctor --provider ghidra --json` passed ten relevant checks: Node 22.20.0, Windows x64, Ghidra 12.1.4, launcher, native decompiler, full 64-bit JDK 21.0.12.1, and REA native filesystem/process controls. Evidence is `private/analysis/rea-doctor-configured.json`. This does not establish support for an arbitrary target.

The actual `rea inspect` attempts against the supplied `default.xex`, before and after provider configuration, returned `target_unavailable`, reason `unsupported binary format`. The configured response is `private/analysis/rea-xex-configured-attempt.json`. The pinned [Windows provider boundary](https://github.com/morluto/rea/blob/1770f38cfc6cbe87491d0de8b8730c305c5cf8ea/docs/windows-ghidra-p0.md) admits x86/x64 PE. The [raw import documentation](https://github.com/morluto/rea/blob/1770f38cfc6cbe87491d0de8b8730c305c5cf8ea/docs/raw-binary.md) lists little-endian x86, x64, ARM and AArch64 and explicitly excludes big-endian variants. Neither path admits Xbox 360 PowerPC/XEX. Selecting a PowerPC language override does not waive these target-admission limits.

REA helped establish a reproducible capability boundary and verify the external provider installation. It has not decompiled Skate 2 in this study. No global `rea setup`, agent registration, or shared configuration was performed. Broad doctor output reports missing registrations because this installation deliberately uses its CLI; those are not missing prerequisites for the CLI itself.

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

The authored evidence exporters now require new output files under this workspace's ignored `private/` directory. Both Node exporters share `tools/analysis-private-output.mjs`, reject path traversal, alternate streams and redirected parent directories, and create files exclusively without replacement. The Java exporter applies equivalent private-path checks and `CREATE_NEW`. The Ghidra wrapper validates private project, log and bounded-export destinations and refuses project overwrite/delete options. Its `-process` mode can still update an existing private analysis database deliberately. These checks govern the authored workflow; they do not sandbox arbitrary third-party Ghidra scripts or shell redirection of REA stdout.

### Observed bounded result

The raw memory block starts at `0x82000000`; Ghidra's separate program `image_base` property remains zero for `BinaryLoader`. Six selected ranges (132 bytes, 33 instructions) were read at the intended guest addresses. The scalar, floating-point, direct-call and virtual-dispatch ranges decoded. Of the vector range's eight words, seven decoded; the VMX128 store at `0x82D044E8` did not. Generic Ghidra therefore decoded 32 of 33 selected words. Its vector pseudocode contains `halt_baddata()` despite `decompile_completed=true`; the result must not be accepted as recovered vector semantics.

`private/analysis/bounded-evidence.txt` preserves the historical Ghidra disassembly, six byte-range hashes and decompiler hypotheses without modification. `tools/analysis-verify.mjs` compares every recorded word with both an image's bytes and the Rust generator's source annotations. The historical result is `private/analysis/bounded-validation.json`; the repeat against the direct Rust image is `private/analysis/direct-rust-bounded-validation.json`. Both have 33 matching words, six matching range hashes and zero mismatches. The direct-image command above uses fresh output names and does not overwrite that baseline. This establishes static byte/address correspondence, not equivalence to console execution. VMX128 semantics require another independently validated model or execution oracle. No claim of full Xenon or Xbox ABI coverage is made.

A subsequent direct-image Ghidra run validated the protected Java export path, writing `private/analysis/direct-rust-guarded-evidence.txt` and `direct-rust-guarded-validation.json`: the same 33 words match, with 32 decoded and one unresolved VMX128 word. Six output-guard checks passed, including a real Windows junction fixture; the Ghidra wrapper also rejected outside-private project/log paths and an existing project. Those immutable guard reports are under `private/analysis/` alongside the new evidence. Earlier reports and images were not regenerated or replaced.

## Reproduce installation

On a Windows x64 development host with a supported Node/npm installed, run `tools/analysis-setup.ps1`. It installs REA with the committed exact npm lockfile and ignored lifecycle scripts, verifies the official Ghidra/JDK archive digests, and extracts only under this project. It does not install Node, replace Java globally or register an MCP server. `-SkipDownloads` requires the archives to be present already; npm may still need its pinned packages in cache.

These tools are not included in player packages. Linux-host and Android-device analysis have not been validated by this Windows provider setup. Rust's Linux/Android execution proofs are separate project evidence.

# Direct Rust executable extraction

`skate-import extract-image` now extracts the supported user-owned XEX directly using Rust. The normal import/extraction/AOT/native execution path does not invoke or link Xenia, ReXGlue, another emulator, the existing game executable, or a C++ loader. Those projects remain technical research references and optional historical comparison evidence. This removes an extraction dependency; it does not implement guest operating-system imports or make the game playable.

## Implementation and integrity checks

The command first requires the exact supported whole-file SHA-256, title ID, media ID, version, base address, and entry point. It supports only this revision's AES-128-CBC encrypted normal-LZX format, 32 KiB compression window, and 64 KiB XEX pages. Other revisions/formats are rejected. The source remains unchanged, and output must be a new `.bin` file under `private/`; an existing output is never replaced.

The Rust parser checks security-header bounds, load address, page descriptor types/counts, agreement between descriptor extent and security image size, 32-bit guest address limits, and a 64 MiB output cap. It decrypts the embedded image key and payload with AES-CBC, verifies each compressed block's SHA-1 chain **before reading its chunk lengths**, then decompresses exactly 482 LZX chunks with one persistent decoder. All 98 compressed blocks pass their recorded hashes. The output is exactly 15,794,176 bytes. The resulting PE passes the separate mapped-image checks, including complete executable sections and consistent entry/base addresses.

The supported input has 2,048 trailing **unencrypted zero bytes** outside the authenticated compressed chain. The reader recognizes those only at the chain's verified boundary, with exact length and original-file zero checks. It does not blindly trim ciphertext. It also validates 101,606 zero padding bytes inside compressed blocks. Whole-file SHA-256 covers the original file and its padding.

An additional diagnostic comparing raw decompressed page SHA-1 to descriptor digest fields matches **0 of 241 descriptors**. The historical SDK image exhibits the same unresolved relationship. The construction of those descriptor digests has not been established, so `page_digest_semantics_verified` remains false and every mismatching index is retained. No page-digest authentication claim is made. The integrity gate used here is the pinned whole-file SHA-256, verified compressed block chain, bounded decompression, and PE/layout checks. SHA-1 is used to interpret this legacy format; it is not a recommendation for new authentication designs. The XEX RSA signature is not independently validated.

## Exact comparison with historical extraction

The direct Rust image SHA-256 is `de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11`. It differs from the historical development SDK image in exactly **47 bytes across 12 words**, all in `.rdata`. Parsing the original XEX import-library records identifies every changed word as a type-zero `xboxkrnl.exe` variable import. The SDK's export table identifies all twelve as variables, and its loader rewrites those slots to allocated variable addresses. The Rust image preserves the original records and applies no import fixups.

The entire `.text` section is byte-for-byte identical, SHA-256 `d63235cd97108fc01c4e1b2e7e0834a31407eb838fbb9927ffb74469128e63eb`. Every other mapped section except `.rdata` is also identical. All six CPU-slice function ranges match their earlier words/hashes, and regenerated native Rust retains the 848-case reference result. No differing bytes were masked or discarded. A second agent independently repeated the word/range and full-image comparison.

Private evidence: `private/evidence/direct-rust-extraction.json`, `direct-image-comparison.json`, `private/analysis/direct-vs-reference-image.json`, and `direct-rust-bounded-validation.json`. The detailed comparison retains original/direct/SDK words, import record addresses, ordinals, and variable names. Game-derived images and generated Rust stay private.

## Dependencies and provenance

The newly authored extractor uses pinned Rust crates `aes 0.8.4`, `cipher 0.4.4`/`inout 0.1.4` (transitive), `sha1 0.10.6`, and `lzxd 0.2.7`, plus the existing Rust hashing/serialization dependencies. The public retail-format constant is a format input; derived per-image keys are never logged. No account credentials are used. Newly authored code forbids unsafe Rust; dependencies may use architecture intrinsics and unsafe code internally and are inventoried separately. This does not imply the operating system or compiler is written in Rust.

The format interpretation was checked against the pinned read-only [ReXGlue XEX loader](https://github.com/rexglue/rexglue-sdk) and its Xenia-derived structures; no C++ source or runtime library is linked into the extractor. LZX chunk behavior follows the [lzxd API and crate source](https://docs.rs/lzxd/0.2.7/lzxd/struct.Lzxd.html). Existing project provenance/license records retain exact source revisions. Dependency licenses are included in the dependency inventory.

## Reproduction and remaining scope

After building the importer, run `skate-import extract-image <supported-default.xex> private/images/<new-name>.bin`. It writes the image only after validation and prints a structured extraction report. `scripts/Verify-CpuSlice.ps1` now defaults to `private/images/skate2-rust.bin`, regenerates Rust AOT source from those bytes, and runs the bounded native comparison. Native Linux extraction and Android build evidence are recorded separately in the platform matrix.

The CLI must run from the research repository root. Its output guard checks the workspace and ignore markers, anchors output to that root's `private/` subtree, and rejects redirected ancestors, traversal and platform-dependent filename aliases before writing. A directory named `private` elsewhere in the source tree does not qualify.

Five extractor tests cover an independent two-block NIST AES-CBC vector, incomplete AES blocks, corrupted compressed-block hashes, authenticated but invalid chunk sizes, output overruns, missing chunks, unexpected payload bytes, and the precise physical-padding rule. The real input's full-image comparison supplements those synthetic tests. Remaining work includes page-digest interpretation, import/service implementation, broader executable discovery/translation, and gameplay systems; none is implied by successful extraction.

# Constructor selection audit

The development inventory helps select coherent batches from the original C++ initializer table. It is not execution coverage or a game-completion estimate. It reads only the exact pinned mapped image and writes new reports under ignored `private/`.

```text
node tools/inventory-constructors.mjs private/analysis/new-constructor-inventory.json
cargo run -p ppc-aot --example audit --locked --offline -- private/images/skate2-rust.bin 82000000 private/analysis/new-constructor-inventory.spec private/analysis/new-emission-audit.tsv
```

The inventory prefers an exact unwind-table entry. Without one, it accepts only a straight-line range ending at its first return or unconditional tail branch. Calls, conditional branches and other indirect control flow leave the extent unresolved. The initial inventory found 2,449 table entries, 2,187 distinct resolved ranges and 262 unresolved entries. Unknown extents need separate disassembly and control-flow verification.

The audit emits each selected body independently and discards the generated text. It records the first rejected instruction or whether source emission succeeded. Accepted bodies may still contain untranslated call or branch targets. It neither compiles nor executes the result and does not opt into native atomic reconstructions. It cannot establish correctness of a function, its dependencies or its initial state.

Each audit writes a separate `.sources.tsv` with hashes of its input image, specification, output, compiled emitter/runtime sources and lockfile. Reports refuse replacement. The LVX128-era audit accepted 1,564 bodies for source emission only. An earlier private file named `constructor-emission-before-lvx.tsv` was produced after that implementation had landed and has no source-identity sidecar; its name does not establish a pre-change baseline. The versioned correction and authoritative source hashes remain private.

Actual startup progress is established by native execution, frozen artifacts and independent state comparisons in [project-status.md](project-status.md), not these counts.

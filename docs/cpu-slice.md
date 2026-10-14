# Bounded CPU translation experiment

The implemented path reads PowerPC machine words from the verified game's mapped image, emits Rust source before execution, and compiles that source into a native binary. It does not use a runtime instruction interpreter, the existing game executable, or a C++ compatibility library. This document records the original six-function regression experiment. Subsequent native startup work is described in [boot-translation.md](boot-translation.md); neither milestone is a bootable game.

The newly authored `ppc-aot` and `ppc-runtime` crates contain no unsafe Rust and use only the standard library. Generated game-derived code, machine-word inventories, original file paths, snapshots, and the reference oracle stay under ignored `private/cpu/`.

## Evidence obtained

On Windows x64, 848 deterministic cases produced 16,150,336 bytes of canonical complete GPR/FPR/vector state, LR/CTR, tracked status fields, mapped memory, and call traces. Every byte matched an isolated oracle executing the **unchanged existing generated C++ function bodies**. Both snapshot files have SHA-256 `6c0cc8ad8084e9aeed15a2d3650c8d3be1d7c8348ea38249755360f928a2a3a7`.

| Coverage | Real instructions | Cases | Verified boundary |
| --- | --- | ---: | --- |
| Scalar update | `lwz`, `add`, `stw`, `blr` | 512 | 64-bit wrapping addition, low-word store, big-endian memory |
| Floating data | `lfs`, `fadds`, `stfs`, `blr` | 64 | Exact finite single-precision operands/results only |
| Vector bytes | `vspltisb`, `lvsl`, `vsububm`, `stvx128` | 16 | Guest byte order, modular subtraction, vector address alignment |
| Direct call pair | stack save/update, `bl`, `lis`, loads, `clrldi`, LR restore | 128 | Actual call target, stack bytes, restored SP/LR, returned word |
| Virtual dispatch | object/vtable loads, `mtctr`, `bctr` | 128 | Real vtable-dispatch instructions with a synthesized supported target |

The six function ranges contain 33 instructions. Independent Ghidra disassembly agrees on 32 words and all corresponding function-range hashes. Generic PowerPC Ghidra cannot decode the Xbox-specific `stvx128` word; its vector decompilation contains `halt_baddata`. A successful decompiler return flag is not proof of that instruction's support. The Rust decoder's VMX128 store layout was checked against the read-only ReXGlue instruction format and the C++ data result.

Generic tests additionally cover high guest addresses, mapping overlap/wraparound rejection, scalar alignment, failed stores without partial writes, 32-bit effective-address wrap, call budgets, unsupported FP values/modes, unknown opcodes, malformed function inventories, and unresolved direct/indirect targets. Build-time generated synthetic native fixtures execute regressions for changed LR, a linked call without LR restoration, changed-LR tail calls, and standalone floating loads/stores. They require no compiler on the execution target. No success-returning service stubs are involved.

## Interpretation and limits

This is useful evidence for the AOT/memory design, with a deliberately limited oracle. The C++ bodies use isolated memory, trace, and SSE adapters. They are a separate implementation/code-generation reference, **not original-console execution**. Synthetic input states are not captured gameplay states. The indirect case proves a realistic existing dispatch pattern; it does not prove the game's live object/vtable selection. Initial stack pointers fit the game's 32-bit address model; upper-half ABI behavior is not established.

Floating-point status/classification (including FPSCR FPRF), rounding modes, exceptions, NaN payloads, denormals, and inexact results are not validated. Checked load, store, and arithmetic helpers reject nondefault FPSCR, nonnormal nonzero values, and conversions/results outside the exact finite f32 subset. Invalid standalone loads preserve the destination register; invalid stores preserve memory. This remains an arithmetic-data prototype rather than full PowerPC FP semantics. Native returns require the effective LR to match the captured caller return; a computed alternate LR transfer faults. Ordinary tail calls check that contract before transfer. A narrowly recognized stack-restore helper carries the original expected LR through the tail and validates the restored value at its return. Later startup work adds bounded CR, carry, conditional branch, and update-addressing semantics with native synthetic tests; the six-function comparison does not independently validate those additions. Full scalar modes/exceptions, reservations/atomics, VMX128 arithmetic, general ABI/control flow, asynchronous services, scheduling, audio, and networking remain incomplete. The emitter rejects unsupported instructions and cannot translate the entire executable.

The current mapped image comes directly from the Rust importer (`extract-image`), which verifies the pinned XEX, decrypts AES-CBC, verifies the compressed SHA-1 chain, and decompresses LZX. The earlier isolated ReXGlue extraction is retained only as historical comparison evidence. All executable-section bytes and the six selected ranges are identical between images. The 47 changed bytes are twelve SDK variable-import address fixups in `.rdata`; the Rust image preserves the original import records. Each local range's raw words and SHA-256 are recorded in `private/cpu/function-evidence.json`. See [direct-loader.md](direct-loader.md) for integrity checks and the explicitly unresolved page-descriptor digest semantics.

## Reproduction

Run `scripts/Verify-CpuSlice.ps1` after preparing the private Rust-extracted image, function inventory, and harness. It tests the generic crates, regenerates private Rust from words, compiles the native Windows harness, runs the cases, and compares its snapshot hash with locally retained C++ evidence if present. The private `build_oracle.py` records source/body hashes and prepares an isolated C++ comparison binary; these game-derived files are deliberately absent from public source.

For another target, compile `crates/ppc-runtime/src/lib.rs` as an rlib with the selected Rust target, then compile `private/cpu/slice_harness.rs` with the same target and `--extern ppc_runtime=<target rlib>`. Run the native binary with an output snapshot path. Compare the **full snapshot bytes**, with hashes retained as evidence. Cross-compilation alone is not execution, and execution of this slice is not gameplay support. The project platform matrix records independently what was actually run on Linux and Android.

## Decision

Continue bounded machine-word AOT development with explicit 64-bit registers and checked 32-bit guest addresses. Keep function discovery separate from proven translation coverage. Use reconstruction only after subsystem behavior is characterized. Before broad translation, obtain original-console or independently pinned CPU-oracle traces for FP status/rounding, CR/XER, VMX128 arithmetic and atomics; recover live indirect target sets; add genuine service implementations. Renderer feasibility and gameplay acceptance remain separate gates.

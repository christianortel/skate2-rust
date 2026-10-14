# Native startup path

Status: 2026-10-13. The original executable's entry and immediate startup chain have been analyzed from the direct Rust image. This document records static findings and bounded implementation contracts; it does not claim a full boot, menu or gameplay result. Public slice specifications contain address/count metadata for reproducible selection. Executable words, generated bodies, disassembly, decompiler output and detailed analysis reports remain under ignored `private/`.

## Evidence and method

The initial function leads came from the read-only earlier analysis. Their bytes were independently loaded into the pinned Ghidra PowerPC big-endian model. Fifteen successful bounded runs cover 62 ranges, including overlapping register-save helpers, allocation paths, initializer callbacks, the first interlocked initializer's lifecycle and the following callback registration helpers. All 2,866 unique instruction words decoded and matched the direct image exactly; all recorded range hashes matched. These analysis ranges differ from the native slice's function selections. This confirms byte and address correspondence, not architectural correctness of every decoded instruction or inferred prototype. One earlier attempt failed when creating an overlapping Ghidra function; its error log is retained and the successful retry omitted the already-covered save-helper range.

`tools/analysis-range-verify.mjs` reproduces these checks without depending on an AOT implementation. It also derives direct branch targets from their encoded words. It uses the same private-only, exclusive output writer as the other analysis exporters. Function-boundary leads are not assumed complete: one heap routine contains an omitted block in the earlier generated C++ output, so counting C++ instruction comments alone would produce an incorrect extent.

| Private artifact | Evidence |
| --- | --- |
| `private/analysis/boot-initial-leads.json` | Read-only initial function leads, including their provenance |
| `private/analysis/boot-initial-ghidra.txt` | Entry, save helper, startup wrappers and initializer walkers |
| `private/analysis/boot-heap-boundaries.json` | Exact heap/copy boundaries, discovered blocks and image hashes |
| `private/analysis/boot-heap-ghidra.txt` | First header lookup, heap construction and immediate copy wrapper |
| `private/analysis/boot-copy-ghidra.txt` | The copy routine reached by the stack options copy |
| `private/analysis/boot-complete-static-validation.json` | Thirteen ranges, 1,202 unique matching words and encoded branch edges |
| `private/analysis/boot-layout.json` | Original stack/TLS metadata, import words, initial data and initializer tables |
| `private/analysis/boot-segment-validation.json` | Five additional heap/restore ranges, 364 matching words |
| `private/analysis/boot-crt-validation.json` | Eleven additional CRT ranges, 118 matching words |
| `private/analysis/boot-checkpoint07-static-validation.json` | Combined 29-range, 1,684-word validation |
| `private/analysis/boot-calloc-helpers-static-validation.json` | Six allocation/helper ranges, 673 matching words |
| `private/analysis/boot-calloc-combined-static-validation.json` | Combined 35-range, 2,357-word validation |
| `private/analysis/first-calloc-state-and-prediction.json` | Verified native memory snapshot and independently recorded first-allocation prediction |
| `private/analysis/first-calloc-execution-comparison.json` | Entire resulting heap matches the independently predicted allocation mutations |
| `private/analysis/boot-post-calloc-combined-static-validation.json` | Combined 37-range, 2,387-word validation |
| `private/analysis/post-calloc-execution-comparison.json` | Whole-region verification of TLS storage, CRT object fields and callback registration |
| `private/analysis/boot-pre-crt-static-validation.json` | Two pre-CRT callbacks, 70 matching instruction words |
| `private/analysis/pre-crt-execution-comparison.json` | Whole-region verification of the next two allocations and 32 CRT records |
| `private/analysis/pointer-init-execution-comparison.json` | Whole-image verification of ten stored callback pointers |
| `private/analysis/boot-pointer-init-static-validation.json` | Pointer hook and initializer, 38 matching instruction words |
| `private/analysis/boot-checkpoint11-static-validation.json` | Combined 41-range, 2,495-word validation |
| `private/analysis/first-c-init-execution-comparison.json` | Complete heap/image comparison for the first C initializer's pointer table |
| `private/analysis/clock-init-execution-comparison.json` | Complete image comparison of once initialization and the exact recorded wall-clock output |
| `private/analysis/boot-clock-atomic-static-validation.json` | Combined 53-range, 2,688-word validation |
| `private/analysis/atomic-lifecycle-prestate.json` | Actual counter/critical-section bytes and all direct constructor/destructor branches |
| `private/analysis/atomic-block-contract.json` | Exact seven-word block and separately bounded native reconstruction contract |
| `private/analysis/boot-atexit-combined-static-validation.json` | Combined 62-range, 2,866-word validation |
| `private/analysis/atexit-registration-state-and-prediction.json` | Actual existing buffer/lock state, verified save/restore suffixes and next registration predictions |
| `private/analysis/two-constructors-execution-comparison.json` | Complete heap/image comparison, two reconstructed counter updates, eight additional services and explicit unknown-register evidence |

## Startup sequence and first boundaries

The entry preserves nonvolatile registers and its incoming link register, creates a stack frame, and writes two startup pointer sentinels. It calls the process-heap initializer before the critical-section callback list, platform checks, TLS-backed CRT setup and initializer walkers. A later application entry call occurs only after this startup work.

The first external dependency is a variable import for `XexExecutableModuleHandle`. The raw image contains an import descriptor word at that slot; it is not a usable guest pointer. Correct linking requires a guest export cell containing the module descriptor address. The reached module field holds a pointer to the original XEX header. An unlinked run should fault at the descriptor dereference; filling unrelated memory with zeros would hide the missing dependency.

The first function import reached after valid linking is `RtlImageXexHeaderField`. The caller requests the default heap-size header, which is absent from the supplied executable. Returning NULL follows an actual lookup of the original header. The translated caller then retains its compiled default heap reserve size. This is a genuine absent-field result, not a success stub.

The guest-return contract distinguishes the optional-header key's low byte:

| Key low byte | Return when found |
| --- | --- |
| `0` | Inline header value |
| `1` | Guest pointer to the inline value cell |
| Other values | Guest header base plus the stored data offset |

The caller's load through the returned pointer confirms the second form. Missing keys return zero. The primary reference is the guest-facing overload of `UserModule::GetOptHeader`, reached by `RtlImageXexHeaderField`, in the pinned read-only SDK; it must not be confused with the host-facing overload. The Rust implementation validates the supplied header and bounds before using this contract.

The heap initializer zeros a small options structure using a six-iteration CTR loop and copies it into a deeper stack frame. With aligned startup stack addresses, the reached copy path uses six eight-byte loads/stores. Its CTR value stays within the bounded CPU contract; this evidence does not establish behavior for counter underflow or an unknown guest processor mode.

The next two calls to `NtAllocateVirtualMemory` request large-page heap reservation and then commitment. Reservation is distinct from readable memory. The committed portion is used to construct heap metadata. The next statically identified service is `KeGetCurrentProcessType`, followed later by critical-section initialization and additional heap work. These are separate implementation gates, not implicit consequences of an allocator returning success.

## Initial state and initializer scope

The original XEX declares a 256 KiB default stack, 64 TLS slots and an eight-byte TLS data template, which is all zero in this revision. Startup stack frames and saved register slots must fit mapped guest memory with the required alignment. The initial header-lookup path does not access the thread pointer; it therefore cannot validate a complete thread/PCR/TEB model. A zero thread pointer must not be silently treated as a complete TLS implementation.

The initial callback list inspected after heap setup is self-linked and empty, and its critical section is already initialized in the image. Its enter/leave calls still require real ownership and recursion semantics. This observation does not authorize skipping synchronization.

The later initializer walks contain two pre-CRT targets, three C initializer targets, and 2,449 nonzero/non-sentinel targets in the C++ initializer interval. All these stored targets fall inside the mapped code section, but their behavior has not been established by this scan. The early table initializers allocate storage and update global pointers. No complete static-constructor coverage follows from the small native slice.

## Bounded native virtual memory

`crates/skate-runtime/src/virtual_memory.rs` implements a narrow native-owned reservation/commit service through `NativeVirtualMemory::allocate`. It supports the observed `MEM_HEAP | MEM_LARGE_PAGES | MEM_RESERVE` and corresponding `COMMIT` forms, with read/write protection, zero debug-memory flag, positive sizes, zero-base reservation and page-aligned commitment into its own reservation. Other forms return an explicit unavailable-service fault.

The allocator rounds sizes to 64 KiB, selects unused guest intervals independently of host pointers, and keeps reserve-only intervals absent from `GuestMemory`. Commit allocates zeroed Rust-owned pages. Repeated or overlapping commits preserve existing committed bytes. It validates output cells and all page conflicts before mutation, reserves vector capacity fallibly, and installs new pages through the CPU memory layer's atomic mapping operation. Null output cells or zero sizes produce invalid-parameter status; resource exhaustion and allocation conflicts produce no-memory status. Aliased output cells and unverified forms are rejected explicitly.

The current development limits are 256 MiB reserved, 128 MiB committed, and 4,096 reservation records. These are research resource caps, not console limits or a final game memory budget. The current guest-memory model is read/write; the service supports only that protection and does not claim read-only/no-access/execute permission handling. Free, query, protect, fixed-address reservation and broader allocation flags remain unimplemented.

Five generic native tests verify inaccessible reservation, zeroed initial commitment, preservation on repeat/overlap, partial commitment, conflicts, pointer faults, unsupported forms and resource limits. The standalone test binary compiled with warnings denied and all five tests passed. Full-title allocation progress must be established separately by the native boot runner's trace.

## Bounded process and synchronization services

`crates/skate-runtime/src/synchronization.rs` reads the process type from sparse, explicitly initialized guest processor/thread fields. Its contract follows the pinned [guest process query](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/src/kernel/xboxkrnl/xboxkrnl_threading.cpp) and [thread layout](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/include/rex/system/xthread.h). The [thread initializer](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/src/system/xthread.cpp) associates title threads with a user process and initializes non-DPC execution. This justifies a bounded startup context, not an entire scheduler, kernel thread object or processor model. The older pinned Xenia implementation reads a kernel-level process value instead; that shortcut is not the contract used here.

The current query requires a mapped current-thread pointer and process-type byte, and an inactive DPC field. Zero/missing thread identity, invalid process types, address overflow and DPC execution fault. Changes to the supported guest process-type field are observable on the next query; the result is not an unconditional constant.

The [critical-section reference](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/src/kernel/xboxkrnl/xboxkrnl_rtl.cpp) establishes a 28-byte object, a guest thread pointer as owner, and recursion/lock counts. The Rust implementation preserves unestablished dispatcher/list bytes during initialization and writes only the established fields. Enter and leave implement uncontended recursive ownership, with big-endian guest scalar fields. A whole-object checked write keeps rejected transitions from partially changing memory. The reference's host atomic storage is not transplanted into guest memory.

| Service | Kernel ordinal | Result |
| --- | --- | --- |
| `KeGetCurrentProcessType` | 102 | Process-type value |
| `RtlInitializeCriticalSection` | 302 | Void |
| `RtlEnterCriticalSection` | 293 | Void |
| `RtlLeaveCriticalSection` | 304 | Void |

Void service calls do not synthesize a success status in the return register. Contention, waiter counts, wrong-owner release, recursion overflow, uninitialized objects and unresolved thread state produce explicit faults. The exclusive mutable machine reference serializes this startup lane; it does not implement guest multithreading, blocking waits or wakeups. Six generic native tests passed with warnings denied, covering sparse process reads, field preservation, recursive ownership, failed transitions and pointer faults. Thread creation, DPC execution, spin-count initialization and try-enter remain separate work.

## Privilege and declared TLS

The next startup privilege query is answered from the original XEX system-flags field, using the requested bit position. Its requested bit is absent in this revision. The caller therefore returns from the platform-check routine before entering its locale/configuration/dialog path. Those unexecuted APIs need no invented responses to reach the next instruction.

`crates/skate-runtime/src/tls.rs` maintains a process allocation bitmap for the declared dynamic slots and keeps each value in checked guest memory. This revision has eight static-template bytes followed by 64 four-byte dynamic slots. The processor's static TLS pointer and the thread's dynamic TLS pointer identify different positions in that buffer. This follows the pinned [thread allocation/layout](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/src/system/xthread.cpp) and [process bitmap initialization](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/src/system/kernel_state.cpp), without transplanting their implementation or loose value-buffer bounds.

The native module configures one explicit guest thread, its dynamic-value base and the declared rounded slot count. Every operation validates the current-thread identity, inactive DPC state, guest dynamic pointer and complete mapped value range before changing state. Allocation chooses the first free slot, zeroes its value, and returns the all-ones exhaustion sentinel after every declared slot is allocated. Set/get operate on big-endian guest values. Free clears the value and releases its slot; the all-ones invalid index returns false. Unallocated/out-of-range accesses, repeated free and different thread contexts remain explicit faults rather than claims about unverified cases.

Kernel ordinals 338/339/340/341 correspond to allocate/free/get/set. Six focused native tests passed with warnings denied, including exhaustion, static-template preservation, guest value visibility, clear/reuse, rejected context changes and mapping failures. The bitmap represents the one configured process; guest process-structure access, additional thread creation, cross-thread clearing and concurrent allocation remain unimplemented. Full-title progress is recorded separately in the native execution traces.

The next CRT helpers reset callback pointers, initialize the selected critical-section table entries, and obtain another TLS slot. The reached critical-section wrapper calls the ordinary initialization import and returns true; its extra spin-count argument is unused on this target. The wrapper's skipped exception block contains real instructions and remains an explicit untranslated range. An import-tail thunk decodes exactly, although Ghidra warns that its decompiler cannot resolve the external target; the resulting pseudocode is not treated as execution evidence.

## First CRT allocation and callback registration

The retained 31-function Windows checkpoint stops immediately before a request for one zeroed 196-byte object. It has executed 2,342 original instructions and completed 25 native service calls. An independent native replay using the checkpoint's saved generated source reproduced its outcome, all general registers, calls, services and every memory-region hash. A separate generic dump from the boot runner captures all 12 mapped regions. Its complete file hash, region headers, lengths, offsets and hashes were checked before reading allocator state.

That state contains one large free block with 3,992 sixteen-byte units. All four small-bin bitmaps are zero; the requested small-bin list is empty. The heap's critical section is initialized and unowned. The allocator reads these actual initialized fields, rather than zero-filled assumptions from the original image. The process-type check is skipped by the heap flags. The allocation-size multiplication fits, and the allocator rounds the request and header space to 224 bytes.

Before executing the newly selected code, static inspection predicted that the allocator would unlink the existing block, allocate 14 units, return its payload, and insert a remainder of 3,978 units. It would update the total-free count and the segment's last-free pointer, release the critical section, clear 196 payload bytes, and avoid another reservation or commitment. The subsequent Windows execution matched these expectations: all 64 KiB of the resulting heap equaled a separately constructed expected buffer. The critical-section bytes returned to their original state. Only the heap and stack regions changed; the two appended services were completed enter/leave calls. That checkpoint reached 2,727 instructions and 27 completed services, stopping immediately after the allocation's return.

The three larger function extents were independently verified against the executable's big-endian exception-directory entries; the PE directory itself uses its encoded little-endian fields. The full allocator extent includes genuine failure-path instructions. Unreached paths for size overflow, allocation failure, new-handler callbacks, other bins, list corruption and additional memory remain outside this checkpoint's execution evidence. A zero payload alone would not prove the complete zero-fill loop executed, since the initial committed page was already zeroed. Separate native sentinel-buffer tests cover 12,336 combinations of lengths 0–256, alignments 0–15 and fill bytes zero/A5/FF, comparing the full surrounding buffer, return pointer and link register.

The next helper directly reads the current guest thread's identifier. The pinned [thread layout](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/include/rex/system/xthread.h) defines this as a big-endian field, and the [thread constructor/initializer](https://github.com/rexglue/rexglue-sdk/blob/f5337cdc947ff6d4c4196737e2c807a48f2a1fc2/src/system/xthread.cpp) assigns an independent guest identity. The native boot layout explicitly assigns opaque guest ID 1 to its one initial thread and maps only that established field. The ID is distinct from the guest object address and host thread ID. This does not establish a guest scheduler or additional-thread lifecycle.

The following Windows checkpoint reaches 2,801 instructions and 30 completed services before the pre-CRT walker. Independent comparison of complete regions confirms the expected four writes to the allocated CRT object, the new pointer in TLS slot 1, and five callback-list/node writes in the image. The callback critical section is restored. Other mapped regions remain unchanged apart from the stack and the newly initialized sparse thread-ID field. The actual next stop is the untranslated pre-CRT walker target.

The pre-CRT walker then invokes its two nonzero callbacks. They allocate zeroed blocks of 128 and 2,048 bytes from the existing heap. The second initializes 32 CRT I/O records, including three special initial handle sentinels. Independent comparison of the complete heap and loaded image confirms both allocation layouts, all record bytes and the four expected global-pointer/count writes. Only image, heap and stack regions change; no new memory mapping is required. Two additional enter/leave pairs complete. These record initializers do not establish functional file I/O or operating-system standard streams.

The next hook installs ten callback pointers and returns. A whole-image comparison matches exactly those ten writes; only the image and stack change, with no new service call. The retained 46-range native Windows checkpoint reaches 4,805 original instructions and 34 completed services, then stops at the first untranslated C initializer. Installing callback addresses does not validate or execute their targets.

## C initializers and actual wall clock

The first C initializer selects its compiled default of 512 pointer entries and allocates 2,048 bytes. Independent comparison of the complete heap and image matches the allocation, twenty initialized pointers, 492 remaining zero entries, two global writes and three handle-sentinel writes. The remaining large free block contains 3,711 sixteen-byte units. Only heap, image and stack change; the additional services are the allocator's enter/leave pair. This 47-range checkpoint reaches 6,075 original instructions and 36 completed services. It does not establish file or stream I/O.

The next callback sets a once flag and a sentinel, then the last C callback queries actual host UTC time through `KeQuerySystemTime`, kernel ordinal 132. The native service writes a big-endian 64-bit count of 100 ns intervals since 1601-01-01 UTC and preserves the return register because the API is void. The epoch and units follow the [Windows FILETIME definition](https://learn.microsoft.com/en-us/windows/win32/api/minwinbase/ns-minwinbase-filetime); the native service uses Rust `SystemTime`, not a fixed startup constant. It does not provide a simulation clock or monotonic timing guarantee.

The 50-range Windows checkpoint reaches 6,138 original instructions and 37 completed services, stopping before the first C++ constructor. Independent complete-image comparison finds exactly the two once-initializer writes and the timestamp copied by the original instructions. The service's exact recorded integer, its guest stack output and the game's stored big-endian value agree. The checker parses that integer without JavaScript floating-point rounding. Heap and all other regions remain unchanged apart from the stack. All three C initializer callbacks have run; the broad C++ initializer table remains incomplete.

## First interlocked constructor boundary

The first two C++ constructors call the same helper and then register distinct destructors. A scan of every encoded direct branch in the pinned executable text finds exactly these two constructor calls and two destructor tail calls. Indirect callers are not ruled out. The actual counter is initially all ones; four consecutive 28-byte critical-section objects are zeroed. The helper increments the counter and invokes the real critical-section initialization import four times only when the new low word is zero. The second call should increment zero to one without reinitializing those objects. Its matching destructor decrements the counter and conditionally calls a cleanup helper that is genuinely a one-instruction return in this binary; no OS delete operation may be inferred from its name or purpose.

The helper contains a seven-instruction sequence that reads and changes machine state around load-reserve/store-conditional. Generic [PowerPC Book III](https://powerpc.dev/general/PPC_Vers202_Book3_public.pdf), pages 22–23, defines the limited machine-state write through EE/RI bits. It does not establish the initial Xenon machine-state value or title interrupt behavior. The pinned SDK substitutes host locks and uses a different bit mask from the generic architecture and Ghidra model; that substitution is not adopted as processor evidence.

The selected native reconstruction boundary covers only those seven words, retaining the original prologue, conditional initialization loop, four service-call paths and epilogue. Its contract requires exclusive one-thread execution and the exact checked counter and instruction sequence. It records the reconstruction separately from AOT instruction counts. The saved machine-state value in `r9` must remain explicitly unknown, and subsequent register consumers must fault until an actual overwrite establishes a value. No fabricated machine-state bits or general reservation implementation are implied.

The full-width arithmetic matters: an initial counter of `FFFFFFFF` produces `0000000100000000` in `r10`, while the stored low word becomes zero. A second call starting at zero produces one in both places. On successful completion, CR0 has cleared less/greater bits, a set equality bit and the original XER summary-overflow bit; other CR fields remain unchanged. These ordinary load/store result rules follow [PowerPC Book II](https://powerpc.dev/general/PPC_Vers202_Book2_public.pdf), pages 24–25. The original subsequent comparison still decides whether to initialize the objects. Multithreaded, interrupt and full-register CPU equivalence remain unverified; [Microsoft's Xbox 360 synchronization guidance](https://learn.microsoft.com/en-us/windows/win32/dxtecharts/lockless-programming) also distinguishes interlocked atomicity from CPU memory barriers.

The following callback registration group has nine additional independently verified ranges. Before execution, the existing callback buffer's start and end were equal, and its actual allocation header yielded 128 usable bytes. Its table-selected critical section was already initialized and unowned. Static analysis predicted that the first two registrations would append their destructor pointers using the existing allocation, advance the end pointer, and perform one enter/leave pair each. The required register-save and restore entry points are suffixes whose every word was already independently verified.

The subsequent 65-range Windows run reaches 6,555 individually translated original instructions, two separately recorded native block reconstructions and 45 completed services. It stops before the third C++ constructor. Independent comparison against the previously recorded predictions verifies the entire heap and loaded image: exactly two destructor pointers are appended, the callback end advances by eight bytes, the counter finishes at one, and all four critical sections have their expected initialized bytes. The registration critical section returns to its original unowned state. The changing timestamp is compared against the exact new service output; its earlier stack cell has been reused, so the retained game global is the relevant final value. No new mapping appears, and all other regions remain unchanged apart from the stack.

The two audited block records preserve the expected full-width arithmetic results. The final report represents `r9` as null with its reconstruction origin, while every other GPR is known. All memory-dump and region hashes, the executable, generated source, input executable and nine recorded runtime-source hashes matched during verification. The stack dump was validated, but its complete contents were not independently predicted. These results establish the bounded native counter and registration effects; they do not establish Xenon machine-state, reservation or interrupt equivalence. Reallocation, lock creation, invalid-pointer, registration-failure and destructor-execution paths remain separate work, as does the rest of the C++ initializer table.

No emulator process or emulator library is invoked by this path. Reference code supplies format and API behavior evidence; native services, checked memory and translated execution are Rust implementations. A meaningful next result must retain the exact stop/fault, calls, initialized state and remaining dependency rather than describe an incomplete startup run as a booted game.

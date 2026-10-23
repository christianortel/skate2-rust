#![forbid(unsafe_code)]
#![recursion_limit = "256"]
#[path = "../generated.rs"]
mod game;
#[path = "../../../crates/private_output.rs"]
mod private_output;
use std::{fs, io::Write, path::Path};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if !(args.len() == 3 || (args.len() == 4 && args[3] == "--dump-memory")) {
        return Err(
            "usage: skate-native-boot supported-default.xex private/report.json [--dump-memory]"
                .into(),
        );
    }
    let output = private_output::prepare(&std::env::current_dir()?, Path::new(&args[2]), "json")?;
    if output.exists() {
        return Err("refusing to replace an existing boot report".into());
    }
    let dump_path = if args.len() == 4 {
        let path = private_output::prepare(
            &std::env::current_dir()?,
            &output.with_extension("memory.bin"),
            "bin",
        )?;
        if path.exists() {
            return Err("refusing to replace an existing memory snapshot".into());
        }
        Some(path)
    } else {
        None
    };
    let input = fs::read(&args[1])?;
    let mut boot = skate_runtime::BootState::from_xex(&input)?;
    boot.kernel.mount_game_content(
        Path::new(&args[1])
            .parent()
            .ok_or("missing imported game root")?,
    )?;
    // Registration alone crosses 1,000 calls; retain a finite diagnostic limit.
    boot.machine.call_budget = 100_000;
    // Frozen checkpoint52 reaches one million steps while traversing the
    // constructor table after pool/static initialization. Retain a finite limit.
    let instruction_budget = 2_000_000;
    boot.machine.instruction_budget = instruction_budget;
    let outcome =
        game::dispatch_with_services(&mut boot.machine, boot.loader.entry_point, &mut boot.kernel);
    let mut memory: Vec<_> = boot.machine.memory.regions().map(|(address, bytes)| {
        serde_json::json!({"address":address.0,"bytes":bytes.len(),"sha256":skate_import::digest(bytes)})
    }).collect();
    memory.sort_by_key(|region| region["address"].as_u64());
    let memory_dump = if let Some(path) = dump_path {
        let mut regions: Vec<_> = boot.machine.memory.regions().collect();
        regions.sort_by_key(|(address, _)| address.0);
        let mut dump = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        dump.write_all(b"SK2MEM01")?;
        dump.write_all(&u32::try_from(regions.len())?.to_be_bytes())?;
        let mut entries = Vec::new();
        let mut offset = 12_u64;
        for (address, bytes) in regions {
            dump.write_all(&address.0.to_be_bytes())?;
            dump.write_all(&u64::try_from(bytes.len())?.to_be_bytes())?;
            offset += 12;
            entries.push(serde_json::json!({"address":address.0,"offset":offset,"bytes":bytes.len(),"sha256":skate_import::digest(bytes)}));
            dump.write_all(bytes)?;
            offset += bytes.len() as u64;
        }
        dump.sync_all()?;
        Some(
            serde_json::json!({"format":"SK2MEM01: big-endian count, then base:u32/length:u64/raw bytes per region","path":path,"sha256":skate_import::file_digest(&path)?,"regions":entries}),
        )
    } else {
        None
    };
    let report = serde_json::json!({
        "schema_version": 6,
        "scope": "Native Rust AOT startup with explicitly recorded native block reconstruction; unresolved execution is a fault, not a successful game boot",
        "input_sha256": skate_import::digest(&input),
        "compiled_generated_source_sha256": skate_import::digest(include_bytes!("../generated.rs")),
        "compiled_harness_source_sha256": skate_import::digest(include_bytes!("main.rs")),
        "compiled_lockfile_sha256": skate_import::digest(include_bytes!("../Cargo.lock")),
        "compiled_private_output_sha256": skate_import::digest(include_bytes!("../../../crates/private_output.rs")),
        "runtime_source_sha256": {
            "native-platform/lib.rs": skate_import::digest(include_bytes!("../../../crates/native-platform/src/lib.rs")),
            "native-platform/thread.rs": skate_import::digest(include_bytes!("../../../crates/native-platform/src/thread.rs")),
            "native-platform/display.rs": skate_import::digest(include_bytes!("../../../crates/native-platform/src/display.rs")),
            "ppc-runtime/lib.rs": skate_import::digest(include_bytes!("../../../crates/ppc-runtime/src/lib.rs")),
            "ppc-runtime/vector_fp.rs": skate_import::digest(include_bytes!("../../../crates/ppc-runtime/src/vector_fp.rs")),
            "ppc-runtime/process.rs": skate_import::digest(include_bytes!("../../../crates/ppc-runtime/src/process.rs")),
            "skate-runtime/lib.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/lib.rs")),
            "skate-runtime/counted_strings.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/counted_strings.rs")),
            "skate-runtime/content_files.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/content_files.rs")),
            "skate-runtime/content_cache.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/content_cache.rs")),
            "skate-runtime/event_signal.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/event_signal.rs")),
            "skate-runtime/named_objects.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/named_objects.rs")),
            "skate-runtime/virtual_memory.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/virtual_memory.rs")),
            "skate-runtime/synchronization.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/synchronization.rs")),
            "skate-runtime/tls.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/tls.rs")),
            "skate-runtime/time.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/time.rs")),
            "skate-runtime/timebase.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/timebase.rs")),
            "skate-runtime/timer.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/timer.rs")),
            "skate-runtime/timer_wait.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/timer_wait.rs")),
            "skate-runtime/thread_objects.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/thread_objects.rs")),
            "skate-runtime/thread_runtime.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/thread_runtime.rs")),
            "skate-runtime/host_thread.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/host_thread.rs")),
            "skate-runtime/event_wait.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/event_wait.rs")),
            "skate-runtime/video.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/video.rs")),
            "skate-import/lib.rs": skate_import::digest(include_bytes!("../../../crates/skate-import/src/lib.rs")),
            "skate-import/loader.rs": skate_import::digest(include_bytes!("../../../crates/skate-import/src/loader.rs")),
            "skate-import/xex_image.rs": skate_import::digest(include_bytes!("../../../crates/skate-import/src/xex_image.rs")),
        },
        "runtime_manifest_sha256": {
            "native-platform": skate_import::digest(include_bytes!("../../../crates/native-platform/Cargo.toml")),
            "ppc-runtime": skate_import::digest(include_bytes!("../../../crates/ppc-runtime/Cargo.toml")),
            "skate-runtime": skate_import::digest(include_bytes!("../../../crates/skate-runtime/Cargo.toml")),
            "skate-import": skate_import::digest(include_bytes!("../../../crates/skate-import/Cargo.toml")),
        },
        "host_os": std::env::consts::OS,
        "host_arch": std::env::consts::ARCH,
        "native_executable_sha256": skate_import::file_digest(&std::env::current_exe()?)?,
        "native_execution": true,
        "system_time_policy": "actual host UTC wall clock, 100 ns ticks since 1601; exact writes recorded in service outputs; not a simulation or monotonic clock",
        "emulator_runtime": false,
        "gameplay_boot_complete": false,
        "outcome": match &outcome { Ok(())=>"returned".to_owned(), Err(error)=>format!("{error}") },
        "last_pc": boot.machine.last_pc,
        "instructions_executed": instruction_budget - boot.machine.instruction_budget,
        "instruction_count_policy": "Entered individually translated original statements, including a faulting attempt if present; reconstructed blocks are recorded separately and do not add original instruction counts",
        "untranslated_instruction_boundaries": game::UNTRANSLATED_INSTRUCTIONS.iter().map(|(pc,word)| serde_json::json!({"pc":pc,"word":word})).collect::<Vec<_>>(),
        "instruction_fault_policy": "Listed original instructions are compiled unconditional faults with no operand reads or effects; they are unsupported boundaries, not translated coverage. Original supported branches may bypass a boundary. No runtime opcode fetch or decode occurs.",
        "exclusive_single_thread": boot.machine.exclusive_single_thread,
        "reconstructed_blocks": boot.machine.reconstructed_blocks.iter().map(|block| serde_json::json!({
            "pc": block.pc, "kind": block.kind, "address": block.address.0,
            "previous": block.previous, "result": block.result, "stored": block.stored
        })).collect::<Vec<_>>(),
        "calls": boot.machine.calls,
        "services": boot.kernel.calls,
        "named_objects": boot.kernel.named_objects_snapshot(),
        "content_files": boot.kernel.content_files_snapshot(),
        "timebase": boot.kernel.timebase_snapshot(),
        "content_file_policy": "Manifest-listed read-only imported files; explicit synchronous operations, owned handles and positions. Unsupported writes, directories, async I/O, APCs and events fault. A mounted root does not establish original game resource loading.",
        "gpr": (0..32).map(|i| boot.machine.gpr_known(i).then_some(boot.machine.ctx.gpr[i])).collect::<Vec<_>>(),
        "gpr_unknown_origins": (0..32).map(|i| boot.machine.gpr_unknown_origin(i)).collect::<Vec<_>>(),
        "fpr_bits": boot.machine.ctx.fpr.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "vr": boot.machine.ctx.vr.to_vec(),
        "fpscr": boot.machine.ctx.fpscr,
        "fpscr_unknown_mask": boot.machine.ctx.fpscr_unknown_mask,
        "fpr_integer_mask": boot.machine.ctx.fpr_integer_mask,
        "floating_provenance_policy": "Masked FPSCR bits are undefined, with zero only as storage; integer-origin FPR bits identify the supported FCTIDZ lineage for STFIWX",
        "signed_word_division_policy": "DIVW uses signed low-word division, canonical sign extension and word CR0 classification for Rc; upper-word and 64-bit-mode CR choices are native reconstruction, not original-console MSR evidence; undefined divisions and OE fault",
        "physical_memory_policy": "Native-owned Rust storage with logical offsets separate from A0000000 CPU addresses; sign-extended pointer returns, one mapping per allocation, exact owned free, shared mapped-page budget and explicit allocation identities; no host physical address or hardware alias fidelity claim",
        "memory": memory,
        "memory_dump": memory_dump,
        "lr": boot.machine.ctx.lr,
        "ctr": boot.machine.ctx.ctr,
        "cr": boot.machine.ctx.cr,
        "cr_unknown_mask": boot.machine.ctx.cr_unknown_mask,
        "integer_condition_provenance_policy": "CR bits whose 32-bit and 64-bit result classifications disagree remain unknown until overwritten; a condition consumer must establish knowledge of every consumed bit. Stored masked bits are not original-console values. Arithmetic carry still requires agreement between modes.",
        "xer": boot.machine.ctx.xer,
        "layout": boot.layout,
        "loader": boot.loader,
    });
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output)?;
    file.write_all(&serde_json::to_vec_pretty(&report)?)?;
    file.sync_all()?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "outcome": report["outcome"], "last_pc": report["last_pc"],
            "instructions_executed": report["instructions_executed"],
            "reconstructed_blocks": report["reconstructed_blocks"].as_array().map(Vec::len),
            "services_reached": report["services"].as_array().map(Vec::len),
            "gameplay_boot_complete": false
        }))?
    );
    if outcome.is_err() {
        std::process::exit(2);
    }
    Ok(())
}

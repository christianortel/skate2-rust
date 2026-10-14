#![forbid(unsafe_code)]
#[path = "../generated.rs"]
mod game;
#[path = "../../../crates/private_output.rs"]
mod private_output;
use std::{fs, io::Write, path::Path};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 3 {
        return Err("usage: skate-native-boot supported-default.xex private/report.json".into());
    }
    let output = private_output::prepare(&std::env::current_dir()?, Path::new(&args[2]), "json")?;
    if output.exists() {
        return Err("refusing to replace an existing boot report".into());
    }
    let input = fs::read(&args[1])?;
    let mut boot = skate_runtime::BootState::from_xex(&input)?;
    boot.machine.call_budget = 1000;
    boot.machine.instruction_budget = 100000;
    let outcome =
        game::dispatch_with_services(&mut boot.machine, boot.loader.entry_point, &mut boot.kernel);
    let mut memory: Vec<_> = boot.machine.memory.regions().map(|(address, bytes)| {
        serde_json::json!({"address":address.0,"bytes":bytes.len(),"sha256":skate_import::digest(bytes)})
    }).collect();
    memory.sort_by_key(|region| region["address"].as_u64());
    let report = serde_json::json!({
        "schema_version": 2,
        "scope": "Native Rust AOT startup attempt; unresolved execution is a fault, not a successful game boot",
        "input_sha256": skate_import::digest(&input),
        "compiled_generated_source_sha256": skate_import::digest(include_bytes!("../generated.rs")),
        "runtime_source_sha256": {
            "ppc-runtime/lib.rs": skate_import::digest(include_bytes!("../../../crates/ppc-runtime/src/lib.rs")),
            "skate-runtime/lib.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/lib.rs")),
            "skate-runtime/virtual_memory.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/virtual_memory.rs")),
            "skate-runtime/synchronization.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/synchronization.rs")),
            "skate-runtime/tls.rs": skate_import::digest(include_bytes!("../../../crates/skate-runtime/src/tls.rs")),
        },
        "host_os": std::env::consts::OS,
        "host_arch": std::env::consts::ARCH,
        "native_executable_sha256": skate_import::file_digest(&std::env::current_exe()?)?,
        "native_execution": true,
        "emulator_runtime": false,
        "gameplay_boot_complete": false,
        "outcome": match &outcome { Ok(())=>"returned".to_owned(), Err(error)=>format!("{error}") },
        "last_pc": boot.machine.last_pc,
        "instructions_executed": 100000 - boot.machine.instruction_budget,
        "calls": boot.machine.calls,
        "services": boot.kernel.calls,
        "gpr": boot.machine.ctx.gpr.to_vec(),
        "fpr_bits": boot.machine.ctx.fpr.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "vr": boot.machine.ctx.vr.to_vec(),
        "fpscr": boot.machine.ctx.fpscr,
        "memory": memory,
        "lr": boot.machine.ctx.lr,
        "ctr": boot.machine.ctx.ctr,
        "cr": boot.machine.ctx.cr,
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
            "services_reached": report["services"].as_array().map(Vec::len),
            "gameplay_boot_complete": false
        }))?
    );
    if outcome.is_err() {
        std::process::exit(2);
    }
    Ok(())
}

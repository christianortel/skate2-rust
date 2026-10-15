//! Development-only static source-emission audit. Never executes generated code.
//! Accepted bodies may contain unresolved edges; this is not semantic coverage.
use ppc_aot::{EmitOptions, Function, emit_with_options};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};
#[path = "../../private_output.rs"]
mod private_output;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 5 {
        return Err(
            "usage: audit MAPPED_IMAGE BASE_HEX FUNCTION_SPEC private/new-audit.tsv".into(),
        );
    }
    let output = private_output::prepare(&std::env::current_dir()?, Path::new(&args[4]), "tsv")?;
    let metadata = private_output::prepare(
        &std::env::current_dir()?,
        &Path::new(&args[4]).with_extension("sources.tsv"),
        "tsv",
    )?;
    if output.exists() || metadata.exists() {
        return Err("refusing to replace an existing audit".into());
    }
    let image = fs::read(&args[1])?;
    let spec = fs::read_to_string(&args[3])?;
    let base = u32::from_str_radix(args[2].trim_start_matches("0x"), 16)?;
    let mut report = String::from("address\tinstructions\tsource_emitted\tdiagnostic\n");
    let mut accepted = 0;
    let mut total = 0;
    for line in spec.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 2 {
            return Err("malformed function specification".into());
        }
        let function = Function {
            address: u32::from_str_radix(fields[0].trim_start_matches("0x"), 16)?,
            instructions: fields[1].parse()?,
        };
        let options = EmitOptions {
            allow_untranslated_edges: true,
            ..EmitOptions::default()
        };
        let result = emit_with_options(&image, base, &[function], &options);
        let emitted = result.is_ok();
        accepted += usize::from(emitted);
        total += 1;
        let diagnostic = match result {
            Ok(_) => "body emitted only; unresolved call/branch targets still fault".into(),
            Err(error) => error.replace(['\t', '\r', '\n'], " "),
        };
        report.push_str(&format!(
            "{:08x}\t{}\t{emitted}\t{diagnostic}\n",
            function.address, function.instructions
        ));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    file.write_all(report.as_bytes())?;
    file.sync_all()?;
    let mut identities = String::from("kind\tpath\tsha256\n");
    for (kind, path, bytes) in [
        ("input", args[1].as_str(), image.as_slice()),
        ("input", args[3].as_str(), spec.as_bytes()),
        ("output", args[4].as_str(), report.as_bytes()),
        (
            "compiled-source",
            "ppc-aot/lib.rs",
            include_bytes!("../src/lib.rs").as_slice(),
        ),
        (
            "compiled-source",
            "ppc-aot/effects.rs",
            include_bytes!("../src/effects.rs").as_slice(),
        ),
        (
            "compiled-source",
            "ppc-aot/control.rs",
            include_bytes!("../src/control.rs").as_slice(),
        ),
        (
            "compiled-source",
            "ppc-aot/native_block.rs",
            include_bytes!("../src/native_block.rs").as_slice(),
        ),
        (
            "compiled-source",
            "ppc-aot/examples/audit.rs",
            include_bytes!("audit.rs").as_slice(),
        ),
        (
            "compiled-source",
            "ppc-runtime/lib.rs",
            include_bytes!("../../ppc-runtime/src/lib.rs").as_slice(),
        ),
        (
            "compiled-source",
            "private_output.rs",
            include_bytes!("../../private_output.rs").as_slice(),
        ),
        (
            "compiled-lockfile",
            "Cargo.lock",
            include_bytes!("../../../Cargo.lock").as_slice(),
        ),
    ] {
        identities.push_str(&format!(
            "{kind}\t{}\t{:x}\n",
            path.replace(['\t', '\r', '\n'], " "),
            Sha256::digest(bytes)
        ));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(metadata)?;
    file.write_all(identities.as_bytes())?;
    file.sync_all()?;
    println!(
        "Static emission only: {accepted}/{total} bodies accepted; no compilation or execution checked."
    );
    Ok(())
}

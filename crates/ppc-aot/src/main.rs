use ppc_aot::{EmitOptions, Function, emit_with_options};
use std::path::Path;
#[path = "../../private_output.rs"]
mod private_output;
fn hex(value: &str) -> Result<u32, Box<dyn std::error::Error>> {
    Ok(u32::from_str_radix(value.trim_start_matches("0x"), 16)?)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() < 5 {
        return Err("usage: ppc-aot MAPPED_IMAGE BASE_HEX FUNCTION_SPEC PRIVATE_OUTPUT.rs [--bounded] [--fault-unsupported-instructions] [--extern=ADDRESS_HEX] [--word-record=ADD_PC_HEX:EXPECTED_WORD_HEX]\nSpec lines: ADDRESS_HEX INSTRUCTION_COUNT; # comments allowed".into());
    }
    let mut options = EmitOptions::default();
    let mut external = Vec::new();
    let mut excluded = Vec::new();
    let mut native_atomic = Vec::new();
    let mut native_decrement = Vec::new();
    let mut native_exchange = Vec::new();
    let mut native_exchange64 = Vec::new();
    let mut native_add = Vec::new();
    let mut native_compare_exchange = Vec::new();
    let mut local_indirect = Vec::new();
    let mut word_record_adds = Vec::new();
    for arg in &args[5..] {
        if arg == "--bounded" {
            options.allow_untranslated_edges = true;
        } else if arg == "--fault-unsupported-instructions" {
            options.fault_unsupported_instructions = true;
        } else if let Some(value) = arg.strip_prefix("--extern=") {
            external.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--exclude=") {
            let (a, b) = value.split_once(':').ok_or("exclude must be START:END")?;
            excluded.push((hex(a)?, hex(b)?));
        } else if let Some(value) = arg.strip_prefix("--native-atomic=") {
            native_atomic.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--native-decrement=") {
            native_decrement.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--native-exchange=") {
            native_exchange.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--native-exchange64=") {
            native_exchange64.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--native-add=") {
            native_add.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--native-compare-exchange=") {
            native_compare_exchange.push(hex(value)?);
        } else if let Some(value) = arg.strip_prefix("--local-target=") {
            let (site, target) = value
                .split_once(':')
                .ok_or("local target must be SITE:TARGET")?;
            local_indirect.push((hex(site)?, hex(target)?));
        } else if let Some(value) = arg.strip_prefix("--word-record=") {
            let (pc, word) = value
                .split_once(':')
                .ok_or("word record must be PC:EXPECTED_WORD")?;
            word_record_adds.push((hex(pc)?, hex(word)?));
        } else {
            return Err(format!("unknown option {arg}").into());
        }
    }
    options.external_targets = &external;
    options.excluded_ranges = &excluded;
    options.native_atomic_blocks = &native_atomic;
    options.native_decrement_blocks = &native_decrement;
    options.native_exchange_blocks = &native_exchange;
    options.native_exchange64_blocks = &native_exchange64;
    options.native_add_blocks = &native_add;
    options.native_compare_exchange_blocks = &native_compare_exchange;
    options.local_indirect_edges = &local_indirect;
    options.word_record_adds = &word_record_adds;
    let output = private_output::prepare(&std::env::current_dir()?, Path::new(&args[4]), "rs")?;
    let image = std::fs::read(&args[1])?;
    let base = hex(&args[2])?;
    let mut functions = Vec::new();
    for line in std::fs::read_to_string(&args[3])?.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 2 {
            return Err("malformed function spec".into());
        }
        functions.push(Function {
            address: hex(fields[0])?,
            instructions: fields[1].parse()?,
        });
    }
    let source = emit_with_options(&image, base, &functions, &options)?;
    private_output::replace_atomically(&output, source.as_bytes())?;
    println!(
        "Emitted {} bounded functions; compile generated source separately. No game execution performed.",
        functions.len()
    );
    if options.fault_unsupported_instructions {
        println!(
            "Unsupported instructions are explicit fault boundaries; inspect UNTRANSLATED_INSTRUCTIONS in private generated source. Emitted bodies do not imply complete translation."
        );
    }
    Ok(())
}

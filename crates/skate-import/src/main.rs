use skate_import::{Result, import, inspect_mapped_image, inventory, resume_import, verify_xex};
use std::{fs, io::Write, path::Path};
#[path = "../../private_output.rs"]
mod private_output;
fn extract_file(input: &Path, output: &Path) -> Result<serde_json::Value> {
    let output = private_output::prepare(&std::env::current_dir()?, output, "bin")?;
    let (image, report) = skate_import::xex_image::extract_image(&fs::read(input)?)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output)
        .map_err(|e| format!("create new extracted image '{}': {e}", output.display()))?;
    file.write_all(&image)?;
    file.sync_all()?;
    Ok(serde_json::to_value(report)?)
}
fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let report = match args.get(1).map(String::as_str) {
        Some("verify-xex") if args.len()==3 => serde_json::to_value(verify_xex(&fs::read(&args[2])?)?)?,
        Some("inventory") if args.len()==3 => serde_json::to_value(inventory(Path::new(&args[2]))?)?,
        Some("import") if args.len()==4 => serde_json::to_value(import(Path::new(&args[2]),Path::new(&args[3]))?)?,
        Some("resume-import") if args.len()==4 => serde_json::to_value(resume_import(Path::new(&args[2]),Path::new(&args[3]))?)?,
        Some("inspect-image") if args.len()==3 => serde_json::to_value(inspect_mapped_image(&fs::read(&args[2])?)?)?,
        Some("loader-info") if args.len()==3 => {
            let xex = fs::read(&args[2])?;
            let (image, _) = skate_import::xex_image::extract_image(&xex)?;
            serde_json::to_value(skate_import::loader::inspect_loader(&xex, &image)?)?
        },
        Some("extract-image") if args.len()==4 => extract_file(Path::new(&args[2]),Path::new(&args[3]))?,
        _ => return Err("usage: skate-import verify-xex <default.xex> | inventory <extracted-folder> | import <extracted-folder> <new-folder> | resume-import <extracted-folder> <new-folder> | inspect-image <mapped-image> | loader-info <default.xex> | extract-image <default.xex> <private/new-image.bin>".into()),
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("skate-import: {error}");
        std::process::exit(1);
    }
}

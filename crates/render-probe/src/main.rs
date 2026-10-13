#![forbid(unsafe_code)]
use render_probe::*;
use std::path::Path;

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("inspect-big") if args.len() == 2 => {
            let report = inspect_big4(&read_bounded(Path::new(&args[1]), MAX_ARCHIVE)?)?;
            println!("{}",serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
        }
        Some("extract-big") if args.len() == 4 => {
            use std::io::Write;
            let bytes = read_bounded(Path::new(&args[1]), MAX_ARCHIVE)?;
            let entries = big4_entries(&bytes)?;
            let entry = entries.iter().find(|e| e.name == args[2]).ok_or("entry not found")?;
            let decoded = payload(&bytes[entry.offset..entry.offset + entry.stored_bytes])?;
            let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&args[3]).map_err(|e| e.to_string())?;
            output.write_all(&decoded).map_err(|e| e.to_string())?;
            output.sync_all().map_err(|e| e.to_string())?;
            println!("{}",serde_json::json!({"status":"private-asset-extraction-only","bytes":decoded.len(),"sha256":sha256(&decoded)}));
        }
        Some("validate-workload") if args.len() == 2 => {
            let path = Path::new(&args[1]);
            let workload: Workload = serde_json::from_slice(&read_bounded(path, 4*1024*1024)?).map_err(|e| e.to_string())?;
            validate_workload(&workload,path.parent().unwrap_or(Path::new(".")))?;
            println!("{}",serde_json::json!({"status":"structurally-complete-and-hash-checked","frame_id":workload.frame_id,"limitation":"No renderer execution, resource semantic recovery, image parity or performance is proven."}));
        }
        Some("accept-workload") if args.len() == 2 => {
            let path = Path::new(&args[1]);
            let workload: Workload = serde_json::from_slice(&read_bounded(path, 4*1024*1024)?).map_err(|e| e.to_string())?;
            accept_render_workload(&workload,path.parent().unwrap_or(Path::new(".")))?;
        }
        Some("summarize-timing") if args.len() == 2 => {
            let frames: Vec<FrameSample> = serde_json::from_slice(&read_bounded(Path::new(&args[1]),64*1024*1024)?).map_err(|e| e.to_string())?;
            println!("{}",serde_json::to_string_pretty(&summarize_timing(&frames)?).map_err(|e| e.to_string())?);
        }
        _ => return Err("usage: render-probe inspect-big ARCHIVE | extract-big ARCHIVE ENTRY OUTPUT | validate-workload MANIFEST.json | accept-workload MANIFEST.json | summarize-timing SAMPLES.json".into()),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("render-probe: {error}");
        std::process::exit(1);
    }
}

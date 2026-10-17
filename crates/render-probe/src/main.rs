#![forbid(unsafe_code)]
use render_probe::*;
use std::path::Path;
#[path = "../../private_output.rs"]
mod private_output;

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        #[cfg(feature="gpu")]
        Some("render-world-diagnostic") if args.len()==5 => {
            let input=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let resources=world_stream::recover_sfil(&input)?;
            let mut geometry=Vec::new();
            for resource in &resources {
                if world_stream::summarize(resource)?.dictionary_types.contains(&0xeb0023) {
                    geometry.push(world_mesh::decode(resource)?);
                }
            }
            let (png,mut report)=world_gpu::render_diagnostic(&geometry,&args[3],1280,720)?;
            report["source_sha256"]=serde_json::json!(sha256(&input));
            let root=std::env::current_dir().map_err(|e|e.to_string())?;
            let output=private_output::prepare(&root,Path::new(&args[2]),"png").map_err(|e|e.to_string())?;
            let evidence=private_output::prepare(&root,Path::new(&args[4]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&png).map_err(|e|e.to_string())?;
            private_output::replace_atomically(&evidence,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":report["status"],"adapter":report["adapter"],"backend":report["backend"],"meshes":report["meshes"],"triangles":report["triangles"],"pixels_different_from_background":report["pixels_different_from_background"],"png_sha256":report["png_sha256"]}));
        }
        Some("inspect-world-meshes") if args.len()==3 => {
            let input=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let resources=world_stream::recover_sfil(&input)?;
            let mut geometry=Vec::new();
            for resource in &resources {
                if world_stream::summarize(resource)?.dictionary_types.contains(&0xeb0023) {
                    geometry.push(world_mesh::decode(resource)?);
                }
            }
            if geometry.is_empty(){return Err("stream contains no world meshes".into());}
            let report=serde_json::json!({"schema_version":1,"status":"owned-static-world-geometry","source_sha256":sha256(&input),"arenas":geometry,"live_game_submission":false,"material_semantics_complete":false});
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[2]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":report["status"],"arenas":geometry.len(),"meshes":geometry.iter().map(|g|g.meshes.len()).sum::<usize>()}));
        }
        Some("inspect-world-stream") if args.len()==3 => {
            let input=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let resources=world_stream::recover_sfil(&input)?;
            let summaries=resources.iter().map(world_stream::summarize).collect::<Result<Vec<_>>>()?;
            let report=serde_json::json!({"schema_version":1,"status":"owned-world-resources-no-draw-submission","source_sha256":sha256(&input),"source_bytes":input.len(),"resources":summaries,"decoded_bytes":resources.iter().map(|r|r.arena.len()).sum::<usize>(),"geometry_semantics_verified":false,"live_game_submission":false});
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[2]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":report["status"],"resources":resources.len(),"decoded_bytes":report["decoded_bytes"]}));
        }
        Some("extract-world-resource") if args.len()==4 => {
            let input=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let id=u64::from_str_radix(args[2].trim_start_matches("0x"),16).map_err(|_|"invalid resource identity")?;
            let resources=world_stream::recover_sfil(&input)?;
            let resource=resources.iter().find(|r|r.id==id).ok_or("resource identity not present")?;
            let summary=world_stream::summarize(resource)?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[3]),"rx2").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&resource.arena).map_err(|e|e.to_string())?;
            println!("{}",serde_json::to_string_pretty(&summary).map_err(|e|e.to_string())?);
        }
        Some("inspect-native-flow") if args.len()==3=>{
            let input=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let report=ui_native::inspect_flow(&input)?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[2]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":"static-native-flow-contract-only","templates":report["templates"].as_array().map(Vec::len),"input_enums":report["input_enums"].as_array().map(Vec::len),"executed":false}));
        }
        Some("probe-template-registration") if args.len()==5=>{
            let inputs:Vec<_>=args[1..4].iter().map(|p|read_bounded(Path::new(p),MAX_DECODED)).collect::<Result<_>>()?;
            let report=ui_script::probe_template_registration(&inputs[0],&inputs[1],&inputs[2])?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[4]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":report["status"],"callback_cases":report["callback_cases"].as_array().map(Vec::len),"omitted_cases":report["omitted_cases"].as_array().map(Vec::len),"native_flow_complete":false,"renderer_submission":false}));
        }
        Some("execute-screenmanager") if args.len()==4=>{
            let apt=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let constants=read_bounded(Path::new(&args[2]),MAX_DECODED)?;
            let report=ui_script::execute_screenmanager(&apt,&constants)?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[3]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":report["status"],"instructions_attempted":report["instructions_attempted"],"instructions_completed":report["instructions_completed"],"fault":report["fault"],"renderer_submission":false}));
            if !report["constructor_complete"].as_bool().unwrap_or(false){return Err("screen-manager execution stopped; diagnostic report saved without renderer submission".into());}
        }
        Some("execute-ui-constructor") if args.len()==8 => {
            let inputs:Vec<_>=args[1..5].iter().map(|p|read_bounded(Path::new(p),MAX_DECODED)).collect::<Result<_>>()?;
            let high_def=match args[5].as_str(){"hd"=>true,"sd"=>false,_=>return Err("explicit hd or sd input required".into())};
            let pal=match args[6].as_str(){"pal"=>true,"ntsc"=>false,_=>return Err("explicit pal or ntsc input required".into())};
            let scene=ui_assets::recover_ui(&inputs[0],&inputs[1],&inputs[2],&inputs[3],0)?;
            let report=ui_script::execute_constructor(&inputs[0],&inputs[1],&scene,high_def,pal)?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[7]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":report["status"],"instructions_attempted":report["instructions_attempted"],"instructions_completed":report["instructions_completed"],"fault":report["fault"],"renderer_submission":false}));
            if !report["constructor_complete"].as_bool().unwrap_or(false){return Err("constructor stopped; diagnostic report saved without renderer submission".into());}
        }
        Some("add-ui-text") if args.len()==7 => {
            let inputs:Vec<_>=args[1..6].iter().map(|p|read_bounded(Path::new(p),MAX_DECODED)).collect::<Result<_>>()?;
            let mut scene:ui_assets::UiScene=serde_json::from_slice(&inputs[0]).map_err(|e|e.to_string())?;
            ui_text::add_initial_text(&mut scene,&inputs[1],&inputs[2],&inputs[3],&inputs[4])?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[6]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&scene).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":"independent-initial-text-asset-pass","fields":scene.text_layout.len(),"draws":scene.draws.len(),"runtime_submission":false}));
        }
        Some("inspect-actions") if args.len()==5 => {
            let apt=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let constants=read_bounded(Path::new(&args[2]),MAX_DECODED)?;
            let start=if let Some(hex)=args[3].strip_prefix("0x"){usize::from_str_radix(hex,16)}else{args[3].parse()}.map_err(|_|"invalid action offset")?;
            let report=ui_actions::inspect_actions(&apt,&constants,start)?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[4]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":"private-action-inspection-only","executed":false}));
        }
        Some(command @ ("inspect-language"|"inspect-font")) if args.len()==4 => {
            let a=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let b=read_bounded(Path::new(&args[2]),MAX_DECODED)?;
            let report=if command=="inspect-language" {ui_text::inspect_language(&a,&b)?}else{ui_text::inspect_font(&a,&b)?};
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[3]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":"private-text-metadata-only","format":report["format"],"runtime_text_behavior_proven":false}));
        }
        Some("recover-ui") if args.len() == 7 => {
            let inputs: Vec<_> = args[1..5].iter().map(|p|read_bounded(Path::new(p),MAX_DECODED)).collect::<Result<_>>()?;
            let scene=ui_assets::recover_ui(&inputs[0],&inputs[1],&inputs[2],&inputs[3],args[6].parse().map_err(|_|"invalid frame")?)?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[5]),"json").map_err(|e|e.to_string())?;
            private_output::replace_atomically(&output,&serde_json::to_vec_pretty(&scene).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            println!("{}",serde_json::json!({"status":"authored-ui-asset-pass-only","draws":scene.draws.len(),"textures":scene.textures.len(),"unresolved":scene.unresolved,"original_frame_parity":false}));
        }
        #[cfg(feature="gpu")]
        Some("render-ui") if args.len() == 4 || args.len() == 5 => {
            let input=read_bounded(Path::new(&args[1]),MAX_DECODED)?;
            let scene:ui_assets::UiScene=serde_json::from_slice(&input).map_err(|e|e.to_string())?;
            let output=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[2]),"png").map_err(|e|e.to_string())?;
            let (png,report)=ui_gpu::render(&scene,&args[3])?;
            private_output::replace_atomically(&output,&png).map_err(|e|e.to_string())?;
            if args.len()==5 {
                let report_path=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,Path::new(&args[4]),"json").map_err(|e|e.to_string())?;
                private_output::replace_atomically(&report_path,&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            }
            println!("{}",serde_json::to_string_pretty(&report).map_err(|e|e.to_string())?);
        }
        Some("inspect-big") if args.len() == 2 => {
            let report = inspect_big4(&read_bounded(Path::new(&args[1]), MAX_ARCHIVE)?)?;
            println!("{}",serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
        }
        Some("extract-big") if args.len() == 4 => {
            use std::io::Write;
            let bytes = read_bounded(Path::new(&args[1]), MAX_ARCHIVE)?;
            let entries = big4_entries(&bytes)?;
            let entry = entries.iter().find(|e| e.name == args[2]).ok_or("entry not found")?;
            if entry.is_directory_marker(){return Err("archive directory marker has no extractable payload".into());}
            let decoded = payload(&bytes[entry.offset..entry.offset + entry.stored_bytes])?;
            let requested=Path::new(&args[3]);
            let extension=requested.extension().and_then(|s|s.to_str()).ok_or("asset output requires an extension")?;
            let target=private_output::prepare(&std::env::current_dir().map_err(|e|e.to_string())?,requested,extension).map_err(|e|e.to_string())?;
            let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(target).map_err(|e| e.to_string())?;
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
        _ => return Err("usage: render-probe inspect-world-stream SFIL private/REPORT.json | extract-world-resource SFIL GUID private/RESOURCE.rx2 | inspect-native-flow IMAGE private/REPORT.json | probe-template-registration APT CONST IMAGE private/REPORT.json | execute-screenmanager APT CONST private/REPORT.json | execute-ui-constructor APT CONST GEO RX2 hd|sd pal|ntsc private/REPORT.json | add-ui-text SCENE LABELS VALUES BMPFONT RX2 private/SCENE.json | inspect-actions APT CONST OFFSET private/REPORT.json | inspect-language LABELS VALUES private/REPORT.json | inspect-font BMPFONT RX2 private/REPORT.json | inspect-big ARCHIVE | extract-big ARCHIVE ENTRY OUTPUT | recover-ui APT CONST GEO RX2 private/SCENE.json FRAME | render-ui SCENE.json private/OUTPUT.png vulkan|dx12 (gpu feature) | validate-workload MANIFEST.json | accept-workload MANIFEST.json | summarize-timing SAMPLES.json".into()),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("render-probe: {error}");
        std::process::exit(1);
    }
}

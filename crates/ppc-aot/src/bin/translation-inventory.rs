//! Static discovery and translation triage. Never executes original instructions.
#![forbid(unsafe_code)]
use ppc_aot::{EmitOptions, Function, emit_with_options};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
#[path = "../../../private_output.rs"]
mod private_output;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn read32(image: &[u8], offset: usize, little: bool) -> Result<u32> {
    let bytes = image
        .get(offset..offset.checked_add(4).ok_or("offset overflow")?)
        .ok_or("truncated image")?
        .try_into()?;
    Ok(if little {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}
fn read16(image: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        image
            .get(offset..offset.checked_add(2).ok_or("offset overflow")?)
            .ok_or("truncated image")?
            .try_into()?,
    ))
}
fn hex(value: &str) -> Result<u32> {
    Ok(u32::from_str_radix(value.trim_start_matches("0x"), 16)?)
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The mapped image contains little-endian PE headers and big-endian PPC pdata.
/// Extents are leads, not proof that every enclosed word is executable code.
fn pdata(image: &[u8], base: u32) -> Result<BTreeMap<u32, usize>> {
    if image.get(..2) != Some(b"MZ") {
        return Err("missing DOS header".into());
    }
    let pe = read32(image, 0x3c, true)? as usize;
    if read32(image, pe, true)? != 0x4550
        || read16(image, pe + 24)? != 0x10b
        || read16(image, pe + 4)? != 0x1f2
    {
        return Err("requires mapped PowerPC big-endian PE32 headers".into());
    }
    let optional_size = read16(image, pe + 20)? as usize;
    if optional_size < 128 || read32(image, pe + 24 + 92, true)? < 4 {
        return Err("missing exception directory".into());
    }
    let mut code = Vec::new();
    for i in 0..read16(image, pe + 6)? as usize {
        let s = pe + 24 + optional_size + i * 40;
        let rva = read32(image, s + 12, true)? as usize;
        let size = read32(image, s + 8, true)? as usize;
        if read32(image, s + 36, true)? & 0x2000_0000 != 0 {
            let end = rva.checked_add(size).ok_or("section overflow")?;
            if size == 0 || end > image.len() || u64::from(base) + end as u64 > (1u64 << 32) {
                return Err("invalid executable section".into());
            }
            code.push((u64::from(base) + rva as u64, u64::from(base) + end as u64));
        }
    }
    if code.is_empty() {
        return Err("no executable sections".into());
    }
    let start = read32(image, pe + 24 + 120, true)? as usize;
    let size = read32(image, pe + 24 + 124, true)? as usize;
    let end = start.checked_add(size).ok_or("directory overflow")?;
    if size == 0 || !size.is_multiple_of(8) || end > image.len() {
        return Err("invalid exception directory".into());
    }
    let mut functions = BTreeMap::new();
    for p in (start..end).step_by(8) {
        let address = read32(image, p, false)?;
        let words = ((read32(image, p + 4, false)? >> 8) & 0x3fffff) as usize;
        let end = u64::from(address) + words as u64 * 4;
        if !address.is_multiple_of(4)
            || words == 0
            || !code
                .iter()
                .any(|&(a, b)| u64::from(address) >= a && end <= b)
        {
            return Err(format!("invalid exception extent at {p:x}").into());
        }
        if let Some(previous) = functions.insert(address, words)
            && previous != words
        {
            return Err("conflicting exception extents".into());
        }
    }
    Ok(functions)
}

fn branch_target(pc: u32, word: u32) -> u32 {
    let displacement = if word >> 26 == 18 {
        (((word & 0x03ff_fffc) as i32) << 6) >> 6
    } else {
        (word as u16 as i16 as i32) & !3
    };
    if word & 2 != 0 {
        displacement as u32
    } else {
        pc.wrapping_add(displacement as u32)
    }
}

#[derive(Serialize, Debug)]
struct DirectEdge {
    pc: u32,
    target: u32,
    link: bool,
    local: bool,
}
#[derive(Serialize, Debug)]
struct IndirectEdge {
    pc: u32,
    word: u32,
    register: &'static str,
    link: bool,
}
#[derive(Default)]
struct Flow {
    code: BTreeSet<u32>,
    direct: Vec<DirectEdge>,
    indirect: Vec<IndirectEdge>,
    falls_out: bool,
}
fn flow(image: &[u8], base: u32, function: Function) -> Result<Flow> {
    let start = function.address;
    let end = u64::from(start)
        .checked_add(
            (function.instructions as u64)
                .checked_mul(4)
                .ok_or("discovery length overflow")?,
        )
        .ok_or("discovery extent overflow")?;
    if start < base
        || !start.is_multiple_of(4)
        || function.instructions == 0
        || end > u64::from(base) + image.len() as u64
        || end > u64::from(u32::MAX)
    {
        return Err("invalid discovery range".into());
    }
    let mut result = Flow::default();
    let mut pending = vec![start];
    while let Some(pc) = pending.pop() {
        if !result.code.insert(pc) {
            continue;
        }
        let word = read32(image, (pc - base) as usize, false)?;
        let op = word >> 26;
        let xo = (word >> 1) & 1023;
        let link = word & 1 != 0;
        let unconditional = (word >> 21) & 0x14 == 0x14;
        let mut next = true;
        if matches!(op, 16 | 18) {
            let target = branch_target(pc, word);
            let local = target >= start && u64::from(target) < end;
            if local {
                pending.push(target);
            }
            result.direct.push(DirectEdge {
                pc,
                target,
                link,
                local,
            });
            next = link || (op == 16 && !unconditional);
        } else if op == 19 && matches!(xo, 16 | 528) {
            result.indirect.push(IndirectEdge {
                pc,
                word,
                register: if xo == 16 { "LR" } else { "CTR" },
                link,
            });
            next = link || !unconditional;
        }
        if next {
            if u64::from(pc) + 4 < end {
                pending.push(pc + 4);
            } else {
                result.falls_out = true;
            }
        }
    }
    result.direct.sort_by_key(|e| e.pc);
    result.indirect.sort_by_key(|e| e.pc);
    Ok(result)
}

fn holes(function: Function, reached: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut result = Vec::new();
    let mut begin = None;
    for i in 0..function.instructions {
        let pc = function.address + (i * 4) as u32;
        if reached.contains(&pc) {
            if let Some(start) = begin.take() {
                result.push((start, pc));
            }
        } else if begin.is_none() {
            begin = Some(pc);
        }
    }
    if let Some(start) = begin {
        result.push((start, function.address + (function.instructions * 4) as u32));
    }
    result
}

#[derive(Serialize)]
struct Row {
    address: u32,
    extent_words: usize,
    extent_sha256: String,
    statically_reachable_words: usize,
    unclassified_words: usize,
    triage_excluded_ranges: Vec<(u32, u32)>,
    direct_edges: Vec<DirectEdge>,
    indirect_edges: Vec<IndirectEdge>,
    fallthrough_outside_extent: bool,
    emission_error: Option<String>,
    unsupported_instructions: Vec<(u32, u32)>,
}

/// Reads the emitter's explicit public fault inventory, never generated code.
fn fault_inventory(source: &str) -> Result<Vec<(u32, u32)>> {
    let start = "pub const UNTRANSLATED_INSTRUCTIONS: &[(u32,u32)] = &[\n";
    let (_, rest) = source
        .split_once(start)
        .ok_or("emitter missing fault inventory")?;
    let (body, _) = rest.split_once("];\n").ok_or("truncated fault inventory")?;
    body.lines()
        .filter(|s| !s.trim().is_empty())
        .map(|line| {
            let line = line
                .trim()
                .strip_prefix('(')
                .and_then(|s| s.strip_suffix("),"))
                .ok_or("invalid fault inventory row")?;
            let (pc, word) = line.split_once(',').ok_or("invalid fault pair")?;
            Ok((hex(pc.trim())?, hex(word.trim())?))
        })
        .collect()
}

fn row(image: &[u8], base: u32, function: Function) -> Result<Row> {
    let flow = flow(image, base, function)?;
    let excluded = holes(function, &flow.code);
    let options = EmitOptions {
        allow_untranslated_edges: true,
        fault_unsupported_instructions: true,
        excluded_ranges: &excluded,
        ..Default::default()
    };
    let (emission_error, unsupported_instructions) =
        match emit_with_options(image, base, &[function], &options) {
            Ok(source) => (None, fault_inventory(&source)?),
            Err(error) => (Some(error), Vec::new()),
        };
    let offset = (function.address - base) as usize;
    Ok(Row {
        address: function.address,
        extent_words: function.instructions,
        extent_sha256: digest(&image[offset..offset + function.instructions * 4]),
        statically_reachable_words: flow.code.len(),
        unclassified_words: function.instructions - flow.code.len(),
        triage_excluded_ranges: excluded,
        direct_edges: flow.direct,
        indirect_edges: flow.indirect,
        fallthrough_outside_extent: flow.falls_out,
        emission_error,
        unsupported_instructions,
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 5 && args.len() != 6 {
        return Err("usage: translation-inventory MAPPED_IMAGE BASE_HEX PRIVATE_REPORT.json ROOT_HEX_OR_all [PRIVATE_CANDIDATE.spec]".into());
    }
    let root = std::env::current_dir()?;
    let output = private_output::prepare(&root, Path::new(&args[3]), "json")?;
    if output.exists() {
        return Err("inventory report already exists".into());
    }
    let spec = args
        .get(5)
        .map(|s| private_output::prepare(&root, Path::new(s), "spec"))
        .transpose()?;
    if spec.as_ref().is_some_and(|s| s.exists()) {
        return Err("candidate spec already exists".into());
    }
    let image = std::fs::read(&args[1])?;
    let base = hex(&args[2])?;
    let functions = pdata(&image, base)?;
    let mut pending: BTreeSet<u32> = if args[4] == "all" {
        functions.keys().copied().collect()
    } else {
        BTreeSet::from([hex(&args[4])?])
    };
    let mut visited = BTreeSet::new();
    let mut rows = Vec::new();
    let mut unresolved = BTreeSet::new();
    while let Some(address) = pending.pop_first() {
        if !visited.insert(address) {
            continue;
        }
        let Some(&instructions) = functions.get(&address) else {
            unresolved.insert(address);
            continue;
        };
        let row = row(
            &image,
            base,
            Function {
                address,
                instructions,
            },
        )?;
        for edge in &row.direct_edges {
            if !edge.local {
                pending.insert(edge.target);
            }
        }
        rows.push(row);
    }
    rows.sort_by_key(|r| r.address);
    let mut families: BTreeMap<String, usize> = BTreeMap::new();
    for r in &rows {
        for &(_, word) in &r.unsupported_instructions {
            *families
                .entry(format!("op={};xo={}", word >> 26, (word >> 1) & 1023))
                .or_default() += 1;
        }
    }
    let summary = serde_json::json!({ "pdata_leads":functions.len(), "analyzed_functions":rows.len(),
        "statically_reachable_words":rows.iter().map(|r|r.statically_reachable_words).sum::<usize>(),
        "unclassified_words":rows.iter().map(|r|r.unclassified_words).sum::<usize>(),
        "emission_errors":rows.iter().filter(|r|r.emission_error.is_some()).count(),
        "functions_without_static_emission_faults":rows.iter().filter(|r|r.emission_error.is_none() && r.unsupported_instructions.is_empty()).count(),
        "unsupported_sites":rows.iter().map(|r|r.unsupported_instructions.len()).sum::<usize>(),
        "unresolved_direct_targets":unresolved.len(),
        "indirect_sites":rows.iter().map(|r|r.indirect_edges.len()).sum::<usize>() });
    let report = serde_json::json!({ "schema_version":1,
        "scope":"Static discovery and emitter triage only. Not compiled, executed, verified function boundaries or gameplay coverage.",
        "image":args[1], "image_sha256":digest(&image), "base":base, "requested_root":args[4],
        "policy":"Follow static branches from each entry. Unreached words stay unclassified, not assumed data. Indirect destinations, import identities, native atomic replacements and cross-function overlapping extents require separate evidence. Candidate spec must be reviewed before boot selection.",
        "candidate_spec_policy":"The optional spec contains complete extent leads. Emitter triage excluded each row's triage_excluded_ranges; the spec alone does not reproduce those options and cannot be promoted unchanged to verified code.",
        "unsupported_site_policy":"Counts cover only successfully triaged rows; structural emission errors have no complete opcode inventory. Counts are a lower bound when such errors are present.",
        "inventory_source_sha256":digest(include_bytes!("translation-inventory.rs")),
        "emitter_source_sha256":digest(include_bytes!("../lib.rs")),
        "emitter_control_sha256":digest(include_bytes!("../control.rs")),
        "emitter_effects_sha256":digest(include_bytes!("../effects.rs")),
        "emitter_native_block_sha256":digest(include_bytes!("../native_block.rs")),
        "summary":summary, "unsupported_encoding_groups":families,
        "unresolved_direct_targets":unresolved, "functions":rows });
    if let Some(path) = spec {
        let text: String = rows
            .iter()
            .map(|r| format!("{:08X} {}\n", r.address, r.extent_words))
            .collect();
        private_output::replace_atomically(&path, text.as_bytes())?;
    }
    private_output::replace_atomically(&output, &serde_json::to_vec_pretty(&report)?)?;
    println!("{summary}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }
    #[test]
    fn follows_both_condition_paths_but_does_not_decode_skipped_literals() {
        let bytes = image(&[
            0x4182000c, 0x48000010, 0xdeadbeef, 0x38600001, 0x48000008, 0x38600002, 0x4e800020,
            0xffffffff,
        ]);
        let f = Function {
            address: 0x1000,
            instructions: 8,
        };
        let got = flow(&bytes, 0x1000, f).unwrap();
        assert_eq!(
            got.code,
            BTreeSet::from([0x1000, 0x1004, 0x100c, 0x1010, 0x1014, 0x1018])
        );
        assert_eq!(holes(f, &got.code), [(0x1008, 0x100c), (0x101c, 0x1020)]);
        assert!(!got.falls_out);
    }
    #[test]
    fn distinguishes_indirect_calls_returns_and_conditional_returns() {
        let bytes = image(&[0x4e800421, 0x4d820020, 0x4e800420, 0xdeadbeef]);
        let got = flow(
            &bytes,
            0x1000,
            Function {
                address: 0x1000,
                instructions: 4,
            },
        )
        .unwrap();
        assert_eq!(got.code, BTreeSet::from([0x1000, 0x1004, 0x1008]));
        assert_eq!(got.indirect.len(), 3);
        assert!(got.indirect[0].link);
        assert_eq!(got.indirect[1].register, "LR");
        assert!(!got.indirect[2].link);
    }
    #[test]
    fn resolves_absolute_and_negative_branches_and_records_missing_edges() {
        assert_eq!(branch_target(0x1004, 0x4bfffffc), 0x1000);
        assert_eq!(branch_target(0x1004, 0x48002002), 0x2000);
        assert_eq!(branch_target(0x1004, 0x4182fffc), 0x1000);
        let bytes = image(&[0x48001001, 0x48001ffc]);
        let got = flow(
            &bytes,
            0x1000,
            Function {
                address: 0x1000,
                instructions: 2,
            },
        )
        .unwrap();
        assert_eq!(
            got.direct.iter().map(|e| e.target).collect::<Vec<_>>(),
            [0x2000, 0x3000]
        );
        assert!(got.direct.iter().all(|e| !e.local));
    }
    #[test]
    fn integrates_emitter_faults_and_never_counts_unclassified_data() {
        let bytes = image(&[0x44000002, 0x48000008, 0xffffffff, 0x4e800020]);
        let got = row(
            &bytes,
            0x1000,
            Function {
                address: 0x1000,
                instructions: 4,
            },
        )
        .unwrap();
        assert!(got.emission_error.is_none());
        assert_eq!(got.unsupported_instructions, [(0x1000, 0x44000002)]);
        assert_eq!(got.unclassified_words, 1);
        assert_eq!(got.triage_excluded_ranges, [(0x1008, 0x100c)]);
    }
    #[test]
    fn rejects_truncated_malformed_or_out_of_image_metadata() {
        assert!(pdata(&[], 0x82000000).is_err());
        let mut image = vec![0u8; 0x400];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        image[0x40..0x44].copy_from_slice(&0x4550u32.to_le_bytes());
        image[0x44..0x46].copy_from_slice(&0x1f2u16.to_le_bytes());
        image[0x46..0x48].copy_from_slice(&1u16.to_le_bytes());
        image[0x54..0x56].copy_from_slice(&0xe0u16.to_le_bytes());
        image[0x58..0x5a].copy_from_slice(&0x10bu16.to_le_bytes());
        image[0xb4..0xb8].copy_from_slice(&16u32.to_le_bytes());
        image[0xd0..0xd4].copy_from_slice(&0x200u32.to_le_bytes());
        image[0xd4..0xd8].copy_from_slice(&8u32.to_le_bytes());
        image[0x140..0x144].copy_from_slice(&0x40u32.to_le_bytes());
        image[0x144..0x148].copy_from_slice(&0x300u32.to_le_bytes());
        image[0x15c..0x160].copy_from_slice(&0x20000000u32.to_le_bytes());
        image[0x200..0x204].copy_from_slice(&0x82000300u32.to_be_bytes());
        image[0x204..0x208].copy_from_slice(&0x100u32.to_be_bytes());
        assert_eq!(
            pdata(&image, 0x82000000).unwrap(),
            BTreeMap::from([(0x82000300, 1)])
        );
        image[0x200..0x204].copy_from_slice(&0x82000400u32.to_be_bytes());
        assert!(pdata(&image, 0x82000000).is_err());
        image.truncate(0x205);
        assert!(pdata(&image, 0x82000000).is_err());
    }
}

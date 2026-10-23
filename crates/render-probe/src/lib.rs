//! Read-only asset inspection and measurement checks. No guest GPU emulation.
#![forbid(unsafe_code)]

pub mod ui_actions;
pub mod ui_assets;
#[cfg(feature = "gpu")]
pub mod ui_gpu;
pub mod ui_hash;
pub mod ui_native;
pub mod ui_script;
pub mod ui_text;
pub mod world_collision;
#[cfg(feature = "gpu")]
pub mod world_gpu;
pub mod world_material;
pub mod world_mesh;
#[cfg(feature = "gpu")]
pub mod world_program;
pub mod world_stream;
pub mod world_submission;
pub mod world_texture;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

pub type Result<T> = std::result::Result<T, String>;
pub const MAX_ARCHIVE: usize = 512 * 1024 * 1024;
pub const MAX_DECODED: usize = 64 * 1024 * 1024;

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub offset: usize,
    pub stored_bytes: usize,
}
impl Entry {
    pub fn is_directory_marker(&self) -> bool {
        self.offset == 0 && self.stored_bytes == 0 && self.name.contains('*')
    }
}

fn be32(bytes: &[u8], at: usize) -> Result<usize> {
    let slice = bytes.get(at..at + 4).ok_or("truncated 32-bit field")?;
    Ok(u32::from_be_bytes(slice.try_into().unwrap()) as usize)
}

/// The observed retail BIG4 and BIGF use LE total length and BE directory fields.
/// Unknown variants fail closed; entries are never treated as output paths.
pub fn big4_entries(bytes: &[u8]) -> Result<Vec<Entry>> {
    if bytes.len() > MAX_ARCHIVE || bytes.len() < 16 || !matches!(&bytes[..4], b"BIG4" | b"BIGF") {
        return Err("expected bounded retail BIG4/BIGF archive".into());
    }
    let total = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if total != bytes.len() {
        return Err(format!(
            "BIG4 declared size {total} differs from {}",
            bytes.len()
        ));
    }
    let count = be32(bytes, 8)?;
    let end = be32(bytes, 12)?;
    if end < 16 || end > bytes.len() || count > 1_000_000 || count > (end - 16) / 9 {
        return Err("invalid BIG4 directory bounds/count".into());
    }
    let mut cursor = 16;
    let mut entries = Vec::with_capacity(count);
    let mut names = BTreeSet::new();
    for _ in 0..count {
        if cursor + 8 >= end {
            return Err("truncated BIG4 record".into());
        }
        let offset = be32(bytes, cursor)?;
        let size = be32(bytes, cursor + 4)?;
        cursor += 8;
        let name_end = bytes[cursor..end]
            .iter()
            .position(|b| *b == 0)
            .ok_or("unterminated BIG4 name")?
            + cursor;
        if name_end - cursor > 4096 {
            return Err("overlong BIG4 name".into());
        }
        let name = std::str::from_utf8(&bytes[cursor..name_end])
            .map_err(|_| "non-UTF8 name")?
            .to_string();
        if name.is_empty()
            || name.split(['/', '\\']).any(|p| p == ".." || p.is_empty())
            || name.contains(':')
        {
            return Err("unsafe/empty archive name".into());
        }
        if !names.insert(name.clone()) {
            return Err("duplicate archive name".into());
        }
        let marker = &bytes[..4] == b"BIGF" && offset == 0 && size == 0 && name.contains('*');
        if !marker && (offset < end || offset.checked_add(size).is_none_or(|v| v > bytes.len())) {
            return Err(format!("payload out of bounds: {name}"));
        }
        entries.push(Entry {
            name,
            offset,
            stored_bytes: size,
        });
        cursor = name_end + 1;
    }
    let mut extents: Vec<_> = entries.iter().filter(|e| e.stored_bytes != 0).collect();
    extents.sort_by_key(|e| e.offset);
    for pair in extents.windows(2) {
        if pair[0].offset + pair[0].stored_bytes > pair[1].offset {
            return Err("overlapping BIG4 payloads".into());
        }
    }
    Ok(entries)
}

/// Strict decoder for the observed 0x10FB, 24-bit-size RefPack variant.
/// Other variants remain unsupported. Back-references may overlap themselves.
pub fn decode_refpack(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() < 5 || bytes[..2] != [0x10, 0xfb] {
        return Err("unsupported RefPack header (expected 10 FB)".into());
    }
    let expected = ((bytes[2] as usize) << 16) | ((bytes[3] as usize) << 8) | bytes[4] as usize;
    if expected > MAX_DECODED {
        return Err("RefPack decompression limit".into());
    }
    let mut output = Vec::with_capacity(expected);
    let mut cursor = 5usize;
    loop {
        let control = *bytes.get(cursor).ok_or("RefPack missing stop code")? as usize;
        cursor += 1;
        let (literals, length, distance, stop) = match control {
            0x00..=0x7f => {
                let b = *bytes.get(cursor).ok_or("short RefPack pointer")? as usize;
                cursor += 1;
                (
                    control & 3,
                    ((control >> 2) & 7) + 3,
                    ((control & 0x60) << 3) + b + 1,
                    false,
                )
            }
            0x80..=0xbf => {
                let b = bytes
                    .get(cursor..cursor + 2)
                    .ok_or("short RefPack pointer")?;
                cursor += 2;
                (
                    (b[0] as usize) >> 6,
                    (control & 0x3f) + 4,
                    ((b[0] as usize & 0x3f) << 8) + b[1] as usize + 1,
                    false,
                )
            }
            0xc0..=0xdf => {
                let b = bytes
                    .get(cursor..cursor + 3)
                    .ok_or("short RefPack pointer")?;
                cursor += 3;
                (
                    control & 3,
                    ((control & 0x0c) << 6) + b[2] as usize + 5,
                    ((control & 0x10) << 12) + ((b[0] as usize) << 8) + b[1] as usize + 1,
                    false,
                )
            }
            0xe0..=0xfb => (((control & 0x1f) << 2) + 4, 0, 0, false),
            _ => (control & 3, 0, 0, true),
        };
        if output.len() + literals + length > expected {
            return Err("RefPack expands beyond declared size".into());
        }
        output.extend_from_slice(
            bytes
                .get(cursor..cursor + literals)
                .ok_or("truncated RefPack literals")?,
        );
        cursor += literals;
        if length != 0 {
            if distance == 0 || distance > output.len() {
                return Err("RefPack lookback outside decoded data".into());
            }
            for _ in 0..length {
                output.push(output[output.len() - distance]);
            }
        }
        if stop {
            if output.len() != expected {
                return Err("RefPack size mismatch".into());
            }
            if cursor != bytes.len() {
                return Err("RefPack trailing bytes".into());
            }
            return Ok(output);
        }
    }
}

#[derive(Serialize)]
pub struct InspectedEntry {
    #[serde(flatten)]
    pub entry: Entry,
    pub stored_sha256: String,
    pub encoding: &'static str,
    pub decoded_bytes: usize,
    pub decoded_sha256: String,
    pub first_16_bytes_hex: String,
}

#[derive(Serialize)]
pub struct ArchiveReport {
    pub schema_version: u32,
    pub status: &'static str,
    pub archive_sha256: String,
    pub archive_bytes: usize,
    pub extension_counts: BTreeMap<String, usize>,
    pub entries: Vec<InspectedEntry>,
}

pub fn payload(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.starts_with(&[0x10, 0xfb]) {
        decode_refpack(bytes)
    } else {
        Ok(bytes.to_vec())
    }
}

pub fn inspect_big4(bytes: &[u8]) -> Result<ArchiveReport> {
    let mut entries = Vec::new();
    let mut extension_counts = BTreeMap::new();
    for entry in big4_entries(bytes)? {
        let directory_marker = entry.is_directory_marker();
        let data = &bytes[entry.offset..entry.offset + entry.stored_bytes];
        let decoded = payload(data).map_err(|e| format!("{}: {e}", entry.name))?;
        let ext = entry
            .name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        *extension_counts.entry(ext).or_insert(0) += 1;
        entries.push(InspectedEntry {
            entry,
            stored_sha256: sha256(data),
            encoding: if directory_marker {
                "directory-marker-no-payload"
            } else if data.starts_with(&[0x10, 0xfb]) {
                "refpack-10fb"
            } else {
                "stored-or-unrecognized"
            },
            decoded_bytes: decoded.len(),
            decoded_sha256: sha256(&decoded),
            first_16_bytes_hex: decoded
                .iter()
                .take(16)
                .map(|v| format!("{v:02x}"))
                .collect(),
        });
    }
    Ok(ArchiveReport {
        schema_version: 1,
        status: "asset-inspection-only-no-rendering",
        archive_sha256: sha256(bytes),
        archive_bytes: bytes.len(),
        extension_counts,
        entries,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub game_xex_sha256: String,
    pub scene: String,
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub view_projection: Vec<f32>,
    pub frame_id: u64,
    pub passes: Vec<Pass>,
    pub resources: Vec<Resource>,
    pub reference_image: Resource,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub name: String,
    pub draw_count: u64,
    pub resource_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub id: String,
    pub kind: String,
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

pub fn validate_workload(workload: &Workload, root: &Path) -> Result<()> {
    if workload.schema_version != 1
        || workload.game_xex_sha256
            != "116ba3ee37fcf0d8db60b7d47c971fdb6d3eb2a7a4d3cfc3611a06704a588ae5"
    {
        return Err("unsupported workload/game revision".into());
    }
    if !["recovered-game-pass", "captured-game-frame"].contains(&workload.source.as_str())
        || workload.scene.trim().is_empty()
    {
        return Err("must identify recovered or captured game content".into());
    }
    if workload.width == 0
        || workload.height == 0
        || workload.width > 16384
        || workload.height > 16384
        || workload.view_projection.len() != 16
        || workload.view_projection.iter().any(|v| !v.is_finite())
    {
        return Err("invalid resolution/camera".into());
    }
    let mut ids = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    for resource in workload
        .resources
        .iter()
        .chain(std::iter::once(&workload.reference_image))
    {
        if resource.id.is_empty()
            || !ids.insert(resource.id.as_str())
            || resource.bytes == 0
            || resource.bytes > MAX_ARCHIVE as u64
        {
            return Err("invalid/duplicate resource identity or size".into());
        }
        kinds.insert(resource.kind.as_str());
        let path = Path::new(&resource.path);
        if path.is_absolute()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            || resource.path.contains('\\')
            || resource.path.contains(':')
        {
            return Err("resource must use portable relative path without traversal".into());
        }
        let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
        let canonical_path = root.join(path).canonicalize().map_err(|e| e.to_string())?;
        if !canonical_path.starts_with(&canonical_root) {
            return Err("resource escapes bundle".into());
        }
        let bytes = read_bounded(&canonical_path, MAX_ARCHIVE)?;
        if bytes.len() as u64 != resource.bytes || sha256(&bytes) != resource.sha256 {
            return Err(format!("resource hash/size mismatch: {}", resource.id));
        }
    }
    for kind in ["geometry", "texture", "shader", "constants"] {
        if !kinds.contains(kind) {
            return Err(format!("missing resource kind: {kind}"));
        }
    }
    if workload.reference_image.kind != "reference-image" || workload.passes.is_empty() {
        return Err("missing reference image or passes".into());
    }
    for pass in &workload.passes {
        if pass.name.is_empty()
            || pass.draw_count == 0
            || pass.resource_ids.is_empty()
            || pass
                .resource_ids
                .iter()
                .any(|id| !ids.contains(id.as_str()))
        {
            return Err("incomplete pass/resource binding".into());
        }
    }
    Ok(())
}

/// Release/benchmark acceptance is deliberately closed until actual Skate 2
/// capture semantics and replay are implemented. Hashes cannot prove provenance.
/// This is an evidence gate, never a success-returning graphics/runtime stub.
pub fn accept_render_workload(workload: &Workload, root: &Path) -> Result<()> {
    validate_workload(workload, root)?;
    Err("render acceptance blocked: no verified Skate 2 capture adapter, resource semantic decoder, native replay, or reference-image comparison exists; structural metadata cannot establish real or equivalent game content".into())
}

pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > limit as u64 {
        return Err("file exceeds bounded input limit".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("input grew beyond limit".into());
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameSample {
    pub present_ns: u64,
    pub unique_frame_id: u64,
    pub simulation_tick: u64,
    pub cpu_submission_ns: u64,
    pub gpu_ns: Option<u64>,
}

/// These metrics describe supplied records, not the provenance of a benchmark.
pub fn summarize_timing(samples: &[FrameSample]) -> Result<serde_json::Value> {
    if samples.len() < 3 {
        return Err("at least three timestamped samples required".into());
    }
    let mut intervals = Vec::new();
    let mut unique = 0u64;
    for pair in samples.windows(2) {
        if pair[1].present_ns <= pair[0].present_ns
            || pair[1].simulation_tick < pair[0].simulation_tick
            || pair[1].unique_frame_id < pair[0].unique_frame_id
        {
            return Err("non-monotonic frame evidence".into());
        }
        intervals.push(pair[1].present_ns - pair[0].present_ns);
        unique += u64::from(pair[1].unique_frame_id != pair[0].unique_frame_id);
    }
    intervals.sort_unstable();
    let percentile = |values: &[u64], percent: usize| -> f64 {
        values[(values.len() * percent).div_ceil(100).saturating_sub(1)] as f64 / 1_000_000.0
    };
    let duration = (samples.last().unwrap().present_ns - samples[0].present_ns) as f64 / 1e9;
    let mut cpu: Vec<_> = samples.iter().map(|s| s.cpu_submission_ns).collect();
    cpu.sort_unstable();
    let mut gpu: Vec<_> = samples.iter().filter_map(|s| s.gpu_ns).collect();
    gpu.sort_unstable();
    let gpu_summary = if gpu.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::json!({"samples":gpu.len(),"median_ms":percentile(&gpu,50),"p95_ms":percentile(&gpu,95),"p99_ms":percentile(&gpu,99)})
    };
    Ok(serde_json::json!({
        "status":"supplied-record-summary-not-performance-validation", "duration_seconds":duration,
        "presentations":samples.len(), "presentation_hz":(samples.len()-1) as f64/duration,
        "unique_frame_transitions":unique, "useful_rendered_hz":unique as f64/duration,
        "simulation_hz":(samples.last().unwrap().simulation_tick-samples[0].simulation_tick) as f64/duration,
        "frame_interval_ms":{"median":percentile(&intervals,50),"p95":percentile(&intervals,95),"p99":percentile(&intervals,99)},
        "missed_60fps_intervals":intervals.iter().filter(|v| **v > 16_666_667).count(),
        "missed_30fps_intervals":intervals.iter().filter(|v| **v > 33_333_333).count(),
        "cpu_submission_ms":{"median":percentile(&cpu,50),"p95":percentile(&cpu,95),"p99":percentile(&cpu,99)},
        "gpu":gpu_summary, "sustained_20_minutes_after_warmup":duration >= 1200.0,
        "limitations":["Warmup exclusion and timer validity are caller responsibilities.","IDs must come from measured simulation/render events; changing pixels alone is not a simulation counter.","No image fidelity, input latency, hardware equivalence or repeated-run validation is implied."]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refpack_overlap_and_all_pointer_forms() {
        assert_eq!(
            decode_refpack(&[
                0x10, 0xfb, 0, 0, 8, 0xe0, b'a', b'b', b'c', b'd', 4, 3, 0xfc
            ])
            .unwrap(),
            b"abcdabcd"
        );
        assert_eq!(
            decode_refpack(&[
                0x10, 0xfb, 0, 0, 8, 0xe0, b'a', b'b', b'c', b'd', 0x80, 0, 3, 0xfc
            ])
            .unwrap(),
            b"abcdabcd"
        );
        assert_eq!(
            decode_refpack(&[
                0x10, 0xfb, 0, 0, 9, 0xe0, b'a', b'b', b'c', b'd', 0xc0, 0, 3, 0, 0xfc
            ])
            .unwrap(),
            b"abcdabcda"
        );
        assert_eq!(
            decode_refpack(&[
                0x10, 0xfb, 0, 0, 6, 0xe0, b'a', b'b', b'c', b'd', 0xfe, b'e', b'f'
            ])
            .unwrap(),
            b"abcdef"
        );
    }
    #[test]
    fn reject_truncation_lookback_size_and_trailing_bytes() {
        for data in [
            vec![0x10, 0xfb, 0, 0, 3, 0, 0, 0xfc],
            vec![0x10, 0xfb, 0, 0, 4, 0xe0, b'a'],
            vec![0x10, 0xfb, 0, 0, 1, 0xfc],
            vec![0x10, 0xfb, 0, 0, 0, 0xfc, 0],
        ] {
            assert!(decode_refpack(&data).is_err());
        }
    }
    #[test]
    fn big4_rejects_payload_range_and_names() {
        let mut archive = b"BIG4".to_vec();
        archive.extend_from_slice(&32u32.to_le_bytes());
        archive.extend_from_slice(&1u32.to_be_bytes());
        archive.extend_from_slice(&28u32.to_be_bytes());
        archive.extend_from_slice(&28u32.to_be_bytes());
        archive.extend_from_slice(&4u32.to_be_bytes());
        archive.extend_from_slice(b"a\0\0\0data");
        assert_eq!(big4_entries(&archive).unwrap().len(), 1);
        archive[..4].copy_from_slice(b"BIGF");
        assert_eq!(big4_entries(&archive).unwrap().len(), 1);
        archive[20..24].copy_from_slice(&5u32.to_be_bytes());
        assert!(big4_entries(&archive).is_err());
        archive[20..24].copy_from_slice(&4u32.to_be_bytes());
        archive[24..28].copy_from_slice(b"../\0");
        assert!(big4_entries(&archive).is_err());
    }
    #[test]
    fn retail_bigf_directory_marker_retains_identity_without_payload() {
        let mut archive = b"BIGF".to_vec();
        archive.extend_from_slice(&28u32.to_le_bytes());
        archive.extend_from_slice(&1u32.to_be_bytes());
        archive.extend_from_slice(&28u32.to_be_bytes());
        archive.extend_from_slice(&[0; 8]);
        archive.extend_from_slice(b"*.*\0");
        let entries = big4_entries(&archive).unwrap();
        assert!(entries[0].is_directory_marker());
        assert_eq!(
            inspect_big4(&archive).unwrap().entries[0].encoding,
            "directory-marker-no-payload"
        );
        archive[..4].copy_from_slice(b"BIG4");
        assert!(big4_entries(&archive).is_err());
        archive[..4].copy_from_slice(b"BIGF");
        archive[20..24].copy_from_slice(&1u32.to_be_bytes());
        assert!(big4_entries(&archive).is_err());
    }
    #[test]
    fn timing_separates_repeat_presentations() {
        let frames: Vec<_> = (0..121)
            .map(|i| FrameSample {
                present_ns: i * 10_000_000,
                unique_frame_id: i / 2,
                simulation_tick: i / 4,
                cpu_submission_ns: 1_000_000,
                gpu_ns: None,
            })
            .collect();
        let summary = summarize_timing(&frames).unwrap();
        assert_eq!(summary["presentation_hz"], 100.0);
        assert_eq!(summary["useful_rendered_hz"], 50.0);
        assert_eq!(summary["simulation_hz"], 25.0);
        assert_eq!(summary["gpu"], serde_json::Value::Null);
    }

    #[test]
    fn timing_rejects_counter_regression() {
        let frames = vec![
            FrameSample {
                present_ns: 1,
                unique_frame_id: 4,
                simulation_tick: 1,
                cpu_submission_ns: 1,
                gpu_ns: None,
            },
            FrameSample {
                present_ns: 2,
                unique_frame_id: 3,
                simulation_tick: 2,
                cpu_submission_ns: 1,
                gpu_ns: None,
            },
            FrameSample {
                present_ns: 3,
                unique_frame_id: 5,
                simulation_tick: 3,
                cpu_submission_ns: 1,
                gpu_ns: None,
            },
        ];
        assert!(summarize_timing(&frames).is_err());
    }

    #[test]
    fn workload_gate_checks_real_bytes_and_rejects_traversal() {
        let root = std::env::temp_dir().join(format!(
            "render-probe-fixture-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("synthetic-fixture.bin"), b"fixture-only").unwrap();
        let resource = |kind: &str| Resource {
            id: kind.into(),
            kind: kind.into(),
            path: "synthetic-fixture.bin".into(),
            bytes: 12,
            sha256: sha256(b"fixture-only"),
        };
        let mut workload = Workload {
            schema_version: 1,
            game_xex_sha256: "116ba3ee37fcf0d8db60b7d47c971fdb6d3eb2a7a4d3cfc3611a06704a588ae5"
                .into(),
            scene: "synthetic-structural-test-not-a-game-pass".into(),
            source: "recovered-game-pass".into(),
            width: 1,
            height: 1,
            view_projection: vec![0.0; 16],
            frame_id: 0,
            passes: vec![Pass {
                name: "fixture".into(),
                draw_count: 1,
                resource_ids: vec!["geometry".into()],
            }],
            resources: ["geometry", "texture", "shader", "constants"]
                .map(resource)
                .into(),
            reference_image: resource("reference-image"),
        };
        // Passing only means structurally complete. Provenance/semantics are separate checks.
        assert!(validate_workload(&workload, &root).is_ok());
        assert!(accept_render_workload(&workload, &root).is_err());
        workload.resources[0].sha256 = sha256(b"different");
        assert!(validate_workload(&workload, &root).is_err());
        workload.resources[0].sha256 = sha256(b"fixture-only");
        workload.resources[0].path = "../synthetic-fixture.bin".into();
        assert!(validate_workload(&workload, &root).is_err());
        std::fs::remove_file(root.join("synthetic-fixture.bin")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}

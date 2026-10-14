#![forbid(unsafe_code)]
//! Read-only revision inspection and verified, separate game-data import.
//! Direct extraction supports only the SHA-256-pinned retail executable.
pub mod loader;
pub mod xex_image;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const SUPPORTED_SHA256: &str =
    "116ba3ee37fcf0d8db60b7d47c971fdb6d3eb2a7a4d3cfc3611a06704a588ae5";

fn io_at<T>(operation: &str, path: &Path, result: std::io::Result<T>) -> Result<T> {
    result.map_err(|error| format!("{operation} '{}': {error}", path.display()).into())
}

fn range(bytes: &[u8], offset: usize, size: usize) -> Result<&[u8]> {
    let end = offset.checked_add(size).ok_or("offset overflow")?;
    bytes
        .get(offset..end)
        .ok_or_else(|| "truncated binary field".into())
}
fn be32(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(range(bytes, offset, 4)?.try_into()?))
}
fn le32(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(range(bytes, offset, 4)?.try_into()?))
}
fn be16(bytes: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(range(bytes, offset, 2)?.try_into()?))
}
fn le16(bytes: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(range(bytes, offset, 2)?.try_into()?))
}
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn file_digest(path: &Path) -> Result<String> {
    let mut f = io_at("open for hashing", path, fs::File::open(path))?;
    let mut h = Sha256::new();
    let mut buffer = [0u8; 1024 * 128];
    loop {
        let count = io_at("read for hashing", path, f.read(&mut buffer))?;
        if count == 0 {
            break;
        }
        h.update(&buffer[..count]);
    }
    Ok(format!("{:x}", h.finalize()))
}

#[derive(Debug, Serialize)]
pub struct OptionalHeader {
    pub key: String,
    pub value: String,
}
#[derive(Debug, Serialize)]
pub struct XexInfo {
    pub sha256: String,
    pub title_id: String,
    pub media_id: String,
    pub version: String,
    pub image_base: u32,
    pub entry_point: u32,
    pub payload_offset: u32,
    pub encryption: u16,
    pub compression: u16,
    pub optional_headers: Vec<OptionalHeader>,
}
pub fn inspect_xex(bytes: &[u8]) -> Result<XexInfo> {
    if range(bytes, 0, 4)? != b"XEX2" {
        return Err("expected XEX2".into());
    }
    let payload_offset = be32(bytes, 8)?;
    let header = range(bytes, 0, payload_offset as usize)?;
    let count = be32(header, 20)? as usize;
    if count > 4096 {
        return Err("excessive optional-header count".into());
    }
    range(header, 24, count * 8)?;
    let mut fields = std::collections::BTreeMap::new();
    let mut optional_headers = Vec::new();
    for i in 0..count {
        let key = be32(header, 24 + i * 8)?;
        let value = be32(header, 28 + i * 8)?;
        if fields.insert(key, value).is_some() {
            return Err("duplicate optional header".into());
        }
        let words = key & 0xff;
        // Zero and one encode inline values (one is returned by pointer in the SDK).
        // Larger counts are offsets, with FF variable length.
        if words > 1 {
            let size = if words == 0xff {
                be32(header, value as usize)? as usize
            } else {
                words as usize * 4
            };
            if size == 0 {
                return Err("empty optional header".into());
            }
            range(header, value as usize, size)?;
        }
        optional_headers.push(OptionalHeader {
            key: format!("{key:08x}"),
            value: format!("{value:08x}"),
        });
    }
    let field = |key| {
        fields
            .get(&key)
            .copied()
            .ok_or("required XEX header missing")
    };
    let execution = field(0x00040006)? as usize;
    let format = field(0x000003ff)? as usize;
    if be32(header, format)? < 8 {
        return Err("short file-format header".into());
    }
    let version = be32(header, execution + 4)?;
    Ok(XexInfo {
        sha256: digest(bytes),
        title_id: format!("{:08X}", be32(header, execution + 12)?),
        media_id: format!("{:08X}", be32(header, execution)?),
        version: format!(
            "{}.{}.{}.{}",
            version >> 28,
            (version >> 24) & 15,
            (version >> 8) & 65535,
            version & 255
        ),
        image_base: field(0x00010201)?,
        entry_point: field(0x00010100)?,
        payload_offset,
        encryption: be16(header, format + 4)?,
        compression: be16(header, format + 6)?,
        optional_headers,
    })
}
pub fn verify_xex(bytes: &[u8]) -> Result<XexInfo> {
    let info = inspect_xex(bytes)?;
    if info.sha256 != SUPPORTED_SHA256
        || info.title_id != "4541087F"
        || info.media_id != "6ADB5821"
        || info.version != "0.0.0.2"
    {
        return Err("unsupported game revision: hash/title/media/version must all match".into());
    }
    if info.image_base != 0x82000000 || info.entry_point != 0x82c70c00 {
        return Err("unexpected image mapping".into());
    }
    Ok(info)
}

#[derive(Debug, Serialize)]
pub struct PeSection {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub mapped_size: u32,
    pub fully_mapped: bool,
    pub characteristics: u32,
    pub sha256: String,
}
#[derive(Debug, Serialize)]
pub struct MappedImageInfo {
    pub sha256: String,
    pub machine: u16,
    pub image_base: u32,
    pub entry_point: u32,
    pub pe_declared_image_size: u32,
    pub mapped_size: u32,
    pub sections: Vec<PeSection>,
}
/// Accepts a development-only already mapped PE image. RVA indexes this byte buffer.
pub fn inspect_mapped_image(bytes: &[u8]) -> Result<MappedImageInfo> {
    if range(bytes, 0, 2)? != b"MZ" {
        return Err("missing DOS header".into());
    }
    let pe = le32(bytes, 0x3c)? as usize;
    if range(bytes, pe, 4)? != b"PE\0\0" {
        return Err("missing PE signature".into());
    }
    let machine = le16(bytes, pe + 4)?;
    if machine != 0x1f2 {
        return Err("expected Xbox PowerPC machine 0x1f2".into());
    }
    let count = le16(bytes, pe + 6)? as usize;
    let opt_size = le16(bytes, pe + 20)? as usize;
    let opt = pe + 24;
    if opt_size < 96 || le16(bytes, opt)? != 0x10b {
        return Err("expected PE32 optional header".into());
    }
    range(bytes, opt, opt_size)?;
    let image_base = le32(bytes, opt + 28)?;
    let image_size = le32(bytes, opt + 56)?;
    if bytes.len() > 512 * 1024 * 1024
        || u64::from(image_base) + bytes.len() as u64 > 0x1_0000_0000
        || u64::from(image_base) + u64::from(image_size) > 0x1_0000_0000
    {
        return Err("mapped-image address overflow".into());
    }
    let entry_point = image_base
        .checked_add(le32(bytes, opt + 16)?)
        .ok_or("entry overflow")?;
    let mut sections: Vec<PeSection> = Vec::new();
    if count == 0 || count > 96 {
        return Err("invalid PE section count".into());
    }
    for i in 0..count {
        let section = opt + opt_size + i * 40;
        let name = range(bytes, section, 8)?;
        let name =
            String::from_utf8_lossy(name.split(|&b| b == 0).next().unwrap_or_default()).to_string();
        let size = le32(bytes, section + 8)?;
        let rva = le32(bytes, section + 12)?;
        let address = image_base
            .checked_add(rva)
            .ok_or("section address overflow")?;
        if u64::from(address) + u64::from(size) > 0x1_0000_0000 {
            return Err("section extent overflows guest address space".into());
        }
        let characteristics = le32(bytes, section + 36)?;
        // XEX page descriptors determine the loaded extent. This game's PE metadata
        // advertises a larger image and a partly unmapped .reloc section. Report
        // missing data explicitly; never invent zero bytes or allow missing code.
        let mapped_size = bytes.len().saturating_sub(rva as usize).min(size as usize) as u32;
        if mapped_size != size && characteristics & 0x20000000 != 0 {
            return Err("executable section is not fully mapped".into());
        }
        let contents = if mapped_size == 0 {
            &[]
        } else {
            range(bytes, rva as usize, mapped_size as usize)?
        };
        if sections.iter().any(|s| {
            u64::from(address) < u64::from(s.address) + u64::from(s.size)
                && u64::from(s.address) < u64::from(address) + u64::from(size)
        }) {
            return Err("overlapping mapped sections".into());
        }
        sections.push(PeSection {
            name,
            address,
            size,
            mapped_size,
            fully_mapped: mapped_size == size,
            characteristics,
            sha256: digest(contents),
        });
    }
    if !sections.iter().any(|s| {
        s.characteristics & 0x20000000 != 0
            && entry_point >= s.address
            && u64::from(entry_point) < u64::from(s.address) + u64::from(s.size)
    }) {
        return Err("entry point outside executable sections".into());
    }
    Ok(MappedImageInfo {
        sha256: digest(bytes),
        machine,
        image_base,
        entry_point,
        pe_declared_image_size: image_size,
        mapped_size: bytes.len() as u32,
        sections,
    })
}

#[derive(Serialize)]
pub struct FileRecord {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}
#[derive(Serialize)]
pub struct Inventory {
    pub schema: u32,
    pub xex: XexInfo,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: Vec<FileRecord>,
}
fn ordinary(path: &Path) -> Result<fs::Metadata> {
    let meta = io_at("inspect filesystem entry", path, fs::symlink_metadata(path))?;
    if meta.file_type().is_symlink() {
        return Err("symbolic links are not accepted in game inputs".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("reparse points are not accepted in game inputs".into());
        }
    }
    Ok(meta)
}

fn asset_component(name: &str) -> Result<()> {
    // Manifest separators are always '/'. A literal POSIX backslash must never
    // become a separator when the manifest is later consumed on another host.
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '\0'))
        || name.ends_with(['.', ' '])
    {
        return Err(format!("unsafe or nonportable asset path component: {name:?}").into());
    }
    Ok(())
}

fn serialized_asset_path(relative: &Path) -> Result<String> {
    let mut names = Vec::new();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err("asset path must contain only relative normal components".into());
        };
        let name = name.to_str().ok_or("non UTF-8 asset path")?;
        asset_component(name)?;
        names.push(name);
    }
    if names.is_empty() {
        return Err("empty relative asset path".into());
    }
    Ok(names.join("/"))
}

fn asset_path_from_manifest(serialized: &str) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    for name in serialized.split('/') {
        asset_component(name)?;
        path.push(name);
    }
    // Validate OS interpretation too, not just the serialized spelling.
    if serialized_asset_path(&path)? != serialized {
        return Err("manifest asset path changed during host interpretation".into());
    }
    if serialized != "default.xex" && !serialized.starts_with("data/") {
        return Err("manifest asset must be default.xex or a descendant of data/".into());
    }
    Ok(path)
}

fn validate_saved_manifest_paths(saved: &serde_json::Value) -> Result<()> {
    let files = saved
        .get("files")
        .and_then(serde_json::Value::as_array)
        .ok_or("manifest files must be an array")?;
    let mut seen = std::collections::BTreeSet::new();
    for file in files {
        let path = file
            .get("path")
            .and_then(serde_json::Value::as_str)
            .ok_or("manifest file path must be a string")?;
        asset_path_from_manifest(path)?;
        if !seen.insert(path) {
            return Err("duplicate manifest file path".into());
        }
    }
    Ok(())
}

fn walk(root: &Path, path: &Path, files: &mut Vec<FileRecord>) -> Result<()> {
    let relative = serialized_asset_path(path.strip_prefix(root)?)?;
    let meta = ordinary(path)?;
    if meta.is_dir() {
        let mut entries = fs::read_dir(path)?
            .map(|e| e.map(|v| v.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            walk(root, &entry, files)?;
        }
    } else if meta.is_file() {
        asset_path_from_manifest(&relative)?;
        files.push(FileRecord {
            path: relative,
            bytes: meta.len(),
            sha256: file_digest(path)?,
        });
    } else {
        return Err("non-regular input".into());
    }
    Ok(())
}
pub fn inventory(root: &Path) -> Result<Inventory> {
    ordinary(root)?;
    ordinary(&root.join("default.xex"))?;
    if !ordinary(&root.join("data"))?.is_dir() {
        return Err("choose folder containing default.xex and data".into());
    }
    let xex = verify_xex(&fs::read(root.join("default.xex"))?)?;
    let mut files = Vec::new();
    walk(root, &root.join("default.xex"), &mut files)?;
    walk(root, &root.join("data"), &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let total_bytes = files
        .iter()
        .try_fold(0u64, |sum, f| sum.checked_add(f.bytes))
        .ok_or("total size overflow")?;
    Ok(Inventory {
        schema: 1,
        xex,
        file_count: files.len(),
        total_bytes,
        files,
    })
}
/// Fresh-directory import: refuses replacement, hashes both ends, commits by rename.
/// An interrupted staging folder is retained as evidence and never accepted as an import.
pub fn import(root: &Path, destination: &Path) -> Result<Inventory> {
    // Check before canonicalizing: otherwise a root symlink disappears from inspection.
    ordinary(root)?;
    let root = io_at("resolve source directory", root, fs::canonicalize(root))?;
    let parent_path = destination.parent().ok_or("destination needs parent")?;
    let parent = io_at(
        "resolve destination parent",
        parent_path,
        fs::canonicalize(parent_path),
    )?;
    if parent.starts_with(&root) {
        return Err("destination must be outside the input tree".into());
    }
    let name = destination.file_name().ok_or("destination needs name")?;
    let destination = parent.join(name);
    if destination.exists() {
        return Err("destination exists; import never replaces files".into());
    }
    let report = inventory(&root)?;
    let stage = PathBuf::from(format!("{}.partial", destination.display()));
    io_at(
        "create fresh import staging directory",
        &stage,
        fs::create_dir(&stage),
    )?;
    for item in &report.files {
        let relative = asset_path_from_manifest(&item.path)?;
        let source = root.join(&relative);
        ordinary(&source)?;
        let target = stage.join(&relative);
        let target_parent = target.parent().ok_or("missing target parent")?;
        io_at(
            "create asset directory",
            target_parent,
            fs::create_dir_all(target_parent),
        )?;
        let mut input = io_at("open source asset", &source, fs::File::open(&source))?;
        let mut output = io_at(
            "create imported asset",
            &target,
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target),
        )?;
        let copied = io_at(
            "copy asset",
            &target,
            std::io::copy(&mut input, &mut output),
        )?;
        io_at("flush asset", &target, output.flush())?;
        io_at("sync asset", &target, output.sync_all())?;
        drop(output);
        drop(input);
        if copied != item.bytes
            || file_digest(&target)? != item.sha256
            || file_digest(&source)? != item.sha256
        {
            return Err(format!("copy/source changed or mismatch: {}", item.path).into());
        }
    }
    let manifest = serde_json::to_vec_pretty(&report)?;
    let manifest_path = stage.join("import-manifest.json");
    let mut out = io_at(
        "create import manifest",
        &manifest_path,
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&manifest_path),
    )?;
    io_at(
        "write import manifest",
        &manifest_path,
        out.write_all(&manifest),
    )?;
    io_at("sync import manifest", &manifest_path, out.sync_all())?;
    drop(out);
    io_at(
        &format!(
            "publish verified staging directory as '{}' (staging retained on failure)",
            destination.display()
        ),
        &stage,
        fs::rename(&stage, &destination),
    )?;
    Ok(report)
}

fn destination_absent(destination: &Path) -> Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => Err("destination exists; import never replaces files or links".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(format!("inspect destination '{}': {error}", destination.display()).into())
        }
    }
}

fn validate_stage_top_level(stage: &Path) -> Result<()> {
    ordinary(stage)?;
    let entries = io_at("enumerate staging directory", stage, fs::read_dir(stage))?;
    let mut names = std::collections::BTreeSet::new();
    for entry in entries {
        let entry = io_at("read staging directory entry", stage, entry)?;
        ordinary(&entry.path())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "non UTF-8 staging entry")?;
        if !["default.xex", "data", "import-manifest.json"].contains(&name.as_str()) {
            return Err(format!("unexpected staging entry '{name}'; staging preserved").into());
        }
        names.insert(name);
    }
    if names.len() != 3 {
        return Err(
            "staging directory lacks executable, data, or manifest; staging preserved".into(),
        );
    }
    if !ordinary(&stage.join("default.xex"))?.is_file()
        || !ordinary(&stage.join("import-manifest.json"))?.is_file()
        || !ordinary(&stage.join("data"))?.is_dir()
    {
        return Err("invalid staging entry types; staging preserved".into());
    }
    Ok(())
}

/// Finalize only a complete prior import. Rehashes source and staging separately,
/// compares exact inventory paths/lengths/digests and saved metadata, and publishes
/// after all read handles have closed. Incomplete/mismatching stages are retained.
pub fn resume_import(root: &Path, destination: &Path) -> Result<Inventory> {
    ordinary(root)?;
    let root = io_at("resolve source directory", root, fs::canonicalize(root))?;
    let parent_path = destination.parent().ok_or("destination needs parent")?;
    ordinary(parent_path)?;
    let parent = io_at(
        "resolve destination parent",
        parent_path,
        fs::canonicalize(parent_path),
    )?;
    if parent.starts_with(&root) {
        return Err("destination must be outside the input tree".into());
    }
    let name = destination.file_name().ok_or("destination needs name")?;
    let destination = parent.join(name);
    destination_absent(&destination)?;
    let stage = PathBuf::from(format!("{}.partial", destination.display()));
    validate_stage_top_level(&stage)?;
    let manifest_path = stage.join("import-manifest.json");
    let saved: serde_json::Value = serde_json::from_slice(&io_at(
        "read saved import manifest",
        &manifest_path,
        fs::read(&manifest_path),
    )?)?;
    validate_saved_manifest_paths(&saved)?;
    let source = inventory(&root)?;
    let source_value = serde_json::to_value(&source)?;
    if saved != source_value {
        return Err(
            "saved manifest differs from current source inventory; staging preserved".into(),
        );
    }
    let staged = inventory(&stage)?;
    if serde_json::to_value(&staged)? != source_value {
        return Err(
            "staged file set/content differs from verified source inventory; staging preserved"
                .into(),
        );
    }
    // Recheck the publish boundary after hashing. No streams remain open here.
    validate_stage_top_level(&stage)?;
    destination_absent(&destination)?;
    io_at(
        &format!(
            "publish reverified staging directory as '{}' (staging retained on failure)",
            destination.display()
        ),
        &stage,
        fs::rename(&stage, &destination),
    )?;
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<u8> {
        let mut b = vec![0u8; 256];
        b[..4].copy_from_slice(b"XEX2");
        let put = |b: &mut Vec<u8>, off: usize, value: u32| {
            b[off..off + 4].copy_from_slice(&value.to_be_bytes())
        };
        put(&mut b, 8, 256);
        put(&mut b, 20, 4);
        for (i, (k, v)) in [
            (0x40006, 128),
            (0x3ff, 152),
            (0x10201, 0x82000000),
            (0x10100, 0x82c70c00),
        ]
        .iter()
        .enumerate()
        {
            put(&mut b, 24 + i * 8, *k);
            put(&mut b, 28 + i * 8, *v);
        }
        put(&mut b, 128, 0x6adb5821);
        put(&mut b, 132, 2);
        put(&mut b, 140, 0x4541087f);
        put(&mut b, 152, 8);
        put(&mut b, 156, 0x10002);
        put(&mut b, 160, 0x82000000);
        b
    }
    #[test]
    fn reads_big_endian_revision_and_inline_entry() {
        let i = inspect_xex(&fixture()).unwrap();
        assert_eq!(i.version, "0.0.0.2");
        assert_eq!(i.title_id, "4541087F");
        assert_eq!(i.image_base, 0x82000000);
        assert_eq!(i.entry_point, 0x82c70c00);
    }
    #[test]
    fn rejects_correct_labels_with_wrong_hash() {
        assert!(verify_xex(&fixture()).is_err());
    }
    #[test]
    fn rejects_every_truncated_prefix() {
        let b = fixture();
        for n in 0..b.len() {
            assert!(inspect_xex(&b[..n]).is_err(), "prefix {n}");
        }
    }
    #[test]
    fn rejects_out_of_bounds_and_duplicate_headers() {
        let mut b = fixture();
        b[28..32].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(inspect_xex(&b).is_err());
        let mut b = fixture();
        b[32..36].copy_from_slice(&0x40006u32.to_be_bytes());
        assert!(inspect_xex(&b).is_err());
    }
    #[test]
    fn rejects_invalid_pe() {
        for b in [&b""[..], &b"MZ"[..], &fixture()[..]] {
            assert!(inspect_mapped_image(b).is_err());
        }
    }
    #[test]
    fn standard_sha_vector() {
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn io_errors_identify_operation_and_path() {
        let error = io_at::<()>(
            "publish staging",
            Path::new("private/example.partial"),
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("publish staging"));
        assert!(error.contains("example.partial"));
    }
    fn mapped_fixture() -> Vec<u8> {
        let mut b = vec![0_u8; 0x1000];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&0x1f2_u16.to_le_bytes());
        b[0x86..0x88].copy_from_slice(&1_u16.to_le_bytes());
        b[0x94..0x96].copy_from_slice(&96_u16.to_le_bytes());
        let opt = 0x98;
        b[opt..opt + 2].copy_from_slice(&0x10b_u16.to_le_bytes());
        b[opt + 16..opt + 20].copy_from_slice(&0x200_u32.to_le_bytes());
        b[opt + 28..opt + 32].copy_from_slice(&0x82000000_u32.to_le_bytes());
        b[opt + 56..opt + 60].copy_from_slice(&0x2000_u32.to_le_bytes());
        let sec = opt + 96;
        b[sec..sec + 5].copy_from_slice(b".text");
        b[sec + 8..sec + 12].copy_from_slice(&0x100_u32.to_le_bytes());
        b[sec + 12..sec + 16].copy_from_slice(&0x200_u32.to_le_bytes());
        b[sec + 36..sec + 40].copy_from_slice(&0x20000000_u32.to_le_bytes());
        b
    }
    #[test]
    fn permits_declared_pe_size_difference_but_not_missing_code() {
        let mut b = mapped_fixture();
        let parsed = inspect_mapped_image(&b).unwrap();
        assert_eq!(parsed.pe_declared_image_size, 0x2000);
        assert_eq!(parsed.mapped_size, 0x1000);
        assert!(parsed.sections[0].fully_mapped);
        let sec = 0x98 + 96;
        b[sec + 8..sec + 12].copy_from_slice(&0x1000_u32.to_le_bytes());
        assert!(
            inspect_mapped_image(&b)
                .unwrap_err()
                .to_string()
                .contains("not fully mapped")
        );
    }
    #[test]
    fn rejects_section_guest_extent_overflow() {
        let mut b = mapped_fixture();
        let sec = 0x98 + 96;
        b[sec + 12..sec + 16].copy_from_slice(&0x7dffff00_u32.to_le_bytes());
        b[sec + 8..sec + 12].copy_from_slice(&0x1000_u32.to_le_bytes());
        assert!(
            inspect_mapped_image(&b)
                .unwrap_err()
                .to_string()
                .contains("extent overflows")
        );
    }

    #[test]
    fn rejects_unsafe_serialized_asset_paths_on_every_host() {
        for path in [
            "",
            ".",
            "..",
            "../escape",
            "/absolute",
            "C:/escape",
            r"C:\escape",
            "//server/share",
            "data/../escape",
            "data/./asset",
            "data//asset",
            "data/asset/",
            r"data/..\..\escape",
            "data/.. /escape",
            "data/name.",
            "data/x\0y",
            "other/file",
        ] {
            assert!(asset_path_from_manifest(path).is_err(), "accepted {path:?}");
            let saved = serde_json::json!({"files":[{"path":path}]});
            assert!(
                validate_saved_manifest_paths(&saved).is_err(),
                "resumable {path:?}"
            );
        }
        for path in ["default.xex", "data/file.bin", "data/nested/safe file.bin"] {
            assert_eq!(
                serialized_asset_path(&asset_path_from_manifest(path).unwrap()).unwrap(),
                path
            );
        }
        assert!(
            validate_saved_manifest_paths(
                &serde_json::json!({"files":[{"path":"data/file"},{"path":"data/file"}]})
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn posix_backslash_filename_is_rejected_before_manifest_creation() {
        let token = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let fixture = std::env::temp_dir().join(format!(
            "skate-import-path-test-{}-{token}",
            std::process::id()
        ));
        fs::create_dir(&fixture).unwrap();
        let source = fixture.join("source");
        let data = source.join("data");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&data).unwrap();
        let misleading = data.join(r"..\..\escape");
        let escape = fixture.join("escape");
        fs::write(&misleading, b"literal POSIX filename").unwrap();
        fs::write(&escape, b"outside source sentinel").unwrap();
        let mut files = Vec::new();
        let error = walk(&source, &data, &mut files).err().unwrap().to_string();
        assert!(error.contains("unsafe or nonportable asset path component"));
        assert!(files.is_empty());
        assert_eq!(fs::read(&misleading).unwrap(), b"literal POSIX filename");
        assert_eq!(fs::read(&escape).unwrap(), b"outside source sentinel");
        fs::remove_file(misleading).unwrap();
        fs::remove_file(escape).unwrap();
        fs::remove_dir(data).unwrap();
        fs::remove_dir(source).unwrap();
        fs::remove_dir(fixture).unwrap();
    }

    #[test]
    fn resume_preserves_incomplete_stage_and_refuses_existing_destination() {
        let token = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "skate-import-resume-test-{}-{token}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        let destination = root.join("game");
        let stage = root.join("game.partial");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        let existing_error = resume_import(&source, &destination)
            .err()
            .unwrap()
            .to_string();
        assert!(existing_error.contains("destination exists"));
        assert!(destination.is_dir());
        fs::remove_dir(&destination).unwrap();
        fs::create_dir(&stage).unwrap();
        let sentinel = stage.join("unexpected.txt");
        fs::write(&sentinel, b"preserve this incomplete copy").unwrap();
        let stage_error = resume_import(&source, &destination)
            .err()
            .unwrap()
            .to_string();
        assert!(stage_error.contains("unexpected staging entry"));
        assert_eq!(
            fs::read(&sentinel).unwrap(),
            b"preserve this incomplete copy"
        );
        assert!(!destination.exists());
        fs::remove_file(sentinel).unwrap();
        // A syntactically complete stage still cannot resume a traversing path.
        let stage_data = stage.join("data");
        let stage_xex = stage.join("default.xex");
        let manifest = stage.join("import-manifest.json");
        fs::create_dir(&stage_data).unwrap();
        fs::write(&stage_xex, b"synthetic executable").unwrap();
        let manifest_bytes =
            serde_json::to_vec(&serde_json::json!({"files":[{"path":r"data/..\..\escape"}]}))
                .unwrap();
        fs::write(&manifest, &manifest_bytes).unwrap();
        let path_error = resume_import(&source, &destination)
            .err()
            .unwrap()
            .to_string();
        assert!(path_error.contains("unsafe or nonportable asset path component"));
        assert_eq!(fs::read(&manifest).unwrap(), manifest_bytes);
        assert!(!destination.exists());
        fs::remove_file(manifest).unwrap();
        fs::remove_file(stage_xex).unwrap();
        fs::remove_dir(stage_data).unwrap();
        fs::remove_dir(stage).unwrap();
        fs::remove_dir(source).unwrap();
        fs::remove_dir(root).unwrap();
    }
}

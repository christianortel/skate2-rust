//! Checked startup metadata from the supported original XEX and direct image.
//! This describes imports; it never patches them or pretends to implement them.
use crate::{Result, be16, be32, digest, range, verify_xex};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const DIRECT_IMAGE_SHA256: &str =
    "de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11";

#[derive(Debug, Serialize)]
pub struct TlsInfo {
    pub slot_count: u32,
    pub raw_data_address: u32,
    pub data_size: u32,
    pub raw_data_size: u32,
}

#[derive(Debug, Serialize)]
pub struct Import {
    pub ordinal: u16,
    pub value_address: u32,
    pub thunk_address: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct ImportLibrary {
    pub name: String,
    pub id: u32,
    pub version: u32,
    pub minimum_version: u32,
    pub imports: Vec<Import>,
}

#[derive(Debug, Serialize)]
pub struct LoaderInfo {
    pub schema_version: u32,
    pub image_base: u32,
    pub entry_point: u32,
    pub default_stack_size: u32,
    pub tls: TlsInfo,
    pub libraries: Vec<ImportLibrary>,
    pub import_fixups_applied: bool,
}

fn mapped(image: &[u8], base: u32, address: u32, length: usize) -> Result<&[u8]> {
    let offset = address
        .checked_sub(base)
        .ok_or("loader address below mapped image")?;
    range(image, offset as usize, length)
}

fn parse_tls(bytes: &[u8], image: &[u8], base: u32) -> Result<TlsInfo> {
    let info = TlsInfo {
        slot_count: be32(bytes, 0)?,
        raw_data_address: be32(bytes, 4)?,
        data_size: be32(bytes, 8)?,
        raw_data_size: be32(bytes, 12)?,
    };
    if info.slot_count > 65536
        || info.data_size > 4 * 1024 * 1024
        || info.raw_data_size > info.data_size
    {
        return Err("unsupported or inconsistent TLS extent".into());
    }
    if info.raw_data_size != 0 {
        mapped(
            image,
            base,
            info.raw_data_address,
            info.raw_data_size as usize,
        )?;
    }
    Ok(info)
}

fn parse_imports(bytes: &[u8], image: &[u8], base: u32) -> Result<Vec<ImportLibrary>> {
    let size = be32(bytes, 0)? as usize;
    if size != bytes.len() {
        return Err("import header size mismatch".into());
    }
    let string_bytes = be32(bytes, 4)? as usize;
    let string_count = be32(bytes, 8)? as usize;
    if string_count == 0 || string_count > 32 {
        return Err("invalid library name count".into());
    }
    let strings = range(bytes, 12, string_bytes)?;
    let mut names = Vec::new();
    let mut cursor = 0;
    for _ in 0..string_count {
        let rest = strings.get(cursor..).ok_or("truncated library names")?;
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or("unterminated library name")?;
        let name = std::str::from_utf8(&rest[..end])?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
        {
            return Err("unsupported library name".into());
        }
        if names.contains(&name) {
            return Err("duplicate import library name".into());
        }
        names.push(name);
        let next = (cursor + end + 1).next_multiple_of(4);
        if range(strings, cursor + end + 1, next - cursor - end - 1)?
            .iter()
            .any(|&b| b != 0)
        {
            return Err("nonzero library-name padding".into());
        }
        cursor = next;
    }
    if strings[cursor..].iter().any(|&b| b != 0) {
        return Err("unexpected library-name tail".into());
    }
    cursor = 12 + string_bytes;
    let mut libraries = Vec::new();
    let mut used_names = BTreeSet::new();
    let mut used_addresses = BTreeSet::new();
    while cursor < bytes.len() {
        let library_size = be32(bytes, cursor)? as usize;
        if library_size < 40 {
            return Err("short import library".into());
        }
        let library = range(bytes, cursor, library_size)?;
        let name_index = be16(library, 36)?;
        // The supported revision uses an unflagged name index. Other encodings
        // need explicit investigation instead of silently masking upper bits.
        let name = *names
            .get(name_index as usize)
            .ok_or("invalid library name index")?;
        if !used_names.insert(name_index) {
            return Err("repeated import library".into());
        }
        let records = be16(library, 38)? as usize;
        if library_size != 40 + records * 4 {
            return Err("import record count/extent mismatch".into());
        }
        let mut entries: BTreeMap<u16, (Option<u32>, Option<u32>)> = BTreeMap::new();
        for record in 0..records {
            let address = be32(library, 40 + record * 4)?;
            if !address.is_multiple_of(4) || !used_addresses.insert(address) {
                return Err("unaligned or duplicate import-record address".into());
            }
            let value = be32(mapped(image, base, address, 4)?, 0)?;
            let kind = value >> 24;
            let ordinal = value as u16;
            let pair = entries.entry(ordinal).or_default();
            let target = match kind {
                0 => &mut pair.0,
                1 => {
                    mapped(image, base, address, 16)?;
                    &mut pair.1
                }
                _ => return Err("unsupported import-record type".into()),
            };
            if target.replace(address).is_some() {
                return Err("duplicate import ordinal record".into());
            }
        }
        let imports = entries
            .into_iter()
            .map(|(ordinal, (value, thunk))| {
                Ok(Import {
                    ordinal,
                    value_address: value.ok_or("import thunk has no value record")?,
                    thunk_address: thunk,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        libraries.push(ImportLibrary {
            name: name.to_owned(),
            id: be32(library, 24)?,
            version: be32(library, 28)?,
            minimum_version: be32(library, 32)?,
            imports,
        });
        cursor += library_size;
    }
    if libraries.len() != names.len() {
        return Err("unused import-library name".into());
    }
    Ok(libraries)
}

pub fn inspect_loader(xex: &[u8], image: &[u8]) -> Result<LoaderInfo> {
    let info = verify_xex(xex)?;
    if digest(image) != DIRECT_IMAGE_SHA256 {
        return Err("loader requires unchanged direct Rust image".into());
    }
    let headers = range(xex, 0, info.payload_offset as usize)?;
    let count = be32(headers, 20)? as usize;
    let fields = (0..count)
        .map(|i| Ok((be32(headers, 24 + i * 8)?, be32(headers, 28 + i * 8)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let field = |key| {
        fields
            .get(&key)
            .copied()
            .ok_or("required startup header missing")
    };
    let stack = field(0x00020200)?;
    if stack == 0 || stack > 64 * 1024 * 1024 || !stack.is_multiple_of(4096) {
        return Err("invalid or unsupported default stack size".into());
    }
    let tls = parse_tls(
        range(headers, field(0x00020104)? as usize, 16)?,
        image,
        info.image_base,
    )?;
    let imports = field(0x000103ff)? as usize;
    let libraries = parse_imports(
        range(headers, imports, be32(headers, imports)? as usize)?,
        image,
        info.image_base,
    )?;
    Ok(LoaderInfo {
        schema_version: 1,
        image_base: info.image_base,
        entry_point: info.entry_point,
        default_stack_size: stack,
        tls,
        libraries,
        import_fixups_applied: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }
    fn fixture() -> (Vec<u8>, Vec<u8>) {
        let mut table = vec![0; 68];
        put32(&mut table, 0, 68);
        put32(&mut table, 4, 8);
        put32(&mut table, 8, 1);
        table[12..19].copy_from_slice(b"xam.xex");
        put32(&mut table, 20, 48);
        table[58..60].copy_from_slice(&2_u16.to_be_bytes());
        put32(&mut table, 60, 0x1000);
        put32(&mut table, 64, 0x1010);
        let mut image = vec![0; 32];
        put32(&mut image, 0, 7);
        put32(&mut image, 16, 0x01000007);
        (table, image)
    }
    #[test]
    fn pairs_imports_by_ordinal_and_preserves_original_addresses() {
        let (table, image) = fixture();
        let libraries = parse_imports(&table, &image, 0x1000).unwrap();
        assert_eq!(libraries[0].name, "xam.xex");
        assert_eq!(libraries[0].imports[0].ordinal, 7);
        assert_eq!(libraries[0].imports[0].value_address, 0x1000);
        assert_eq!(libraries[0].imports[0].thunk_address, Some(0x1010));
        assert_eq!(be32(&image, 0).unwrap(), 7);
    }
    #[test]
    fn rejects_invalid_import_layouts_before_mapping() {
        let (table, image) = fixture();
        for end in 0..table.len() {
            assert!(parse_imports(&table[..end], &image, 0x1000).is_err());
        }
        let mut invalid = table.clone();
        put32(&mut invalid, 64, 0x1000);
        assert!(parse_imports(&invalid, &image, 0x1000).is_err());
        let mut invalid = table.clone();
        put32(&mut invalid, 64, 0x1020);
        assert!(parse_imports(&invalid, &image, 0x1000).is_err());
        assert!(parse_imports(&table, &image[..31], 0x1000).is_err());
        let mut invalid_image = image.clone();
        put32(&mut invalid_image, 16, 0x02000007);
        assert!(parse_imports(&table, &invalid_image, 0x1000).is_err());
        let mut invalid_image = image;
        put32(&mut invalid_image, 16, 0x01000008);
        assert!(parse_imports(&table, &invalid_image, 0x1000).is_err());
    }
    #[test]
    fn tls_initialization_must_fit_declared_and_mapped_memory() {
        let mut tls = [0; 16];
        put32(&mut tls, 0, 8);
        put32(&mut tls, 4, 0x1000);
        put32(&mut tls, 8, 16);
        put32(&mut tls, 12, 8);
        assert_eq!(parse_tls(&tls, &[42; 8], 0x1000).unwrap().data_size, 16);
        assert!(parse_tls(&tls, &[42; 7], 0x1000).is_err());
        put32(&mut tls, 12, 20);
        assert!(parse_tls(&tls, &[42; 32], 0x1000).is_err());
    }
}

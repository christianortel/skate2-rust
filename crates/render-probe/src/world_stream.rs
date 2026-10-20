//! Owned retail world-stream resources. No scene, material or draw is invented.
//!
//! The observed SFIL v3 records carry two independently stored/RefPack blocks:
//! an RW4 arena header and resource storage. Their original sizes and identity
//! remain attached to the reconstructed bytes. Unsupported layouts fail closed.
use crate::{MAX_DECODED, Result, payload, sha256};
use serde::Serialize;
use std::collections::BTreeSet;

fn bytes(input: &[u8], offset: usize, count: usize) -> Result<&[u8]> {
    input
        .get(offset..offset.checked_add(count).ok_or("stream offset overflow")?)
        .ok_or_else(|| format!("truncated stream at {offset:#x}, length {count}"))
}
fn word(input: &[u8], offset: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(bytes(input, offset, 4)?.try_into().unwrap()) as usize)
}
fn zero(input: &[u8], offset: usize, count: usize) -> Result<()> {
    if bytes(input, offset, count)?.iter().any(|b| *b != 0) {
        return Err(format!("unsupported stream fields at {offset:#x}"));
    }
    Ok(())
}

#[derive(Debug)]
pub struct OwnedResource {
    pub id: u64,
    /// Exact observed SFIL word at byte 28; its runtime flag meaning remains
    /// unresolved. Both admitted values use the verified two-block layout.
    pub stream_header_word: u32,
    pub record_offset: usize,
    pub stored_bytes: usize,
    pub header_bytes: usize,
    pub storage_bytes: usize,
    pub arena: Vec<u8>,
}

fn block(input: &[u8], original: usize, compressed: usize, flag: usize) -> Result<Vec<u8>> {
    if original > MAX_DECODED || input.len() != compressed {
        return Err("stream block budget/extent invalid".into());
    }
    let decoded = match flag {
        0 if original == compressed => input.to_vec(),
        1 if input.starts_with(&[0x10, 0xfb]) => payload(input)?,
        _ => return Err("unsupported stream compression or stored length".into()),
    };
    if decoded.len() != original {
        return Err("stream declared/decompressed length mismatch".into());
    }
    Ok(decoded)
}

/// Recover observed SFIL v3 two-block arena records (header words 04000000 and
/// 05000000) into owned buffers. The header word is retained without inferring
/// streaming/simulation policy. No guest pointers or typed objects are created.
pub fn recover_sfil(input: &[u8]) -> Result<Vec<OwnedResource>> {
    if input.len() > MAX_DECODED || bytes(input, 0, 4)? != b"SFIL" {
        return Err("expected bounded SFIL stream".into());
    }
    if word(input, 4)? != 3
        || word(input, 8)? != 0
        || word(input, 16)? != 128
        || word(input, 20)? != 1
        || word(input, 24)? != 2
        || !matches!(word(input, 28)?, 0x0400_0000 | 0x0500_0000)
    {
        return Err("unsupported SFIL header/version/platform layout".into());
    }
    zero(input, 32, 96)?;
    let mut cursor = 128;
    let mut resources = Vec::new();
    let mut ids = BTreeSet::new();
    let mut decoded_total = 0usize;
    while cursor < input.len() {
        if resources.len() >= 65_536 {
            return Err("stream resource count exceeded".into());
        }
        let id = u64::from_be_bytes(bytes(input, cursor, 8)?.try_into().unwrap());
        if !ids.insert(id) {
            return Err("duplicate stream resource identity".into());
        }
        let stored = word(input, cursor + 8)?;
        let offset = word(input, cursor + 12)?;
        let stride = word(input, cursor + 16)?;
        if offset != 128 || stride % 128 != 0 || stride < 128 || stored > stride - 128 {
            return Err("invalid stream resource extent/alignment".into());
        }
        let record = bytes(input, cursor, stride)?;
        zero(record, 20, 108)?;
        zero(record, 128 + stored, stride - 128 - stored)?;
        let packed = bytes(record, 128, stored)?;
        let header_size = word(packed, 0)?;
        let header_stored = word(packed, 4)?;
        let header_flag = word(packed, 8)?;
        zero(packed, 12, 20)?;
        let storage_size = word(packed, 32)?;
        let storage_stored = word(packed, 36)?;
        let storage_flag = word(packed, 40)?;
        zero(packed, 44, 36)?;
        let packed_size = 80usize
            .checked_add(header_stored)
            .and_then(|v| v.checked_add(storage_stored))
            .ok_or("stream packed size overflow")?;
        decoded_total = decoded_total
            .checked_add(header_size)
            .and_then(|v| v.checked_add(storage_size))
            .ok_or("stream decoded size overflow")?;
        if packed_size != stored || decoded_total > MAX_DECODED {
            return Err("stream block extent or aggregate budget mismatch".into());
        }
        let mut arena = block(
            bytes(packed, 80, header_stored)?,
            header_size,
            header_stored,
            header_flag,
        )?;
        if bytes(&arena, 0, 8)? != b"\x89RW4xb2\0" || word(&arena, 68)? != header_size {
            return Err("stream RW4 header/platform/extent mismatch".into());
        }
        let storage = block(
            bytes(packed, 80 + header_stored, storage_stored)?,
            storage_size,
            storage_stored,
            storage_flag,
        )?;
        arena.extend_from_slice(&storage);
        resources.push(OwnedResource {
            id,
            stream_header_word: word(input, 28)? as u32,
            record_offset: cursor,
            stored_bytes: stored,
            header_bytes: header_size,
            storage_bytes: storage_size,
            arena,
        });
        cursor += stride;
    }
    if resources.is_empty() {
        return Err("stream has no owned resources".into());
    }
    Ok(resources)
}

#[derive(Debug, Serialize)]
pub struct ObjectIdentity {
    pub name: String,
    pub guid: String,
    pub encoded_reference: u32,
    pub dictionary_index: Option<usize>,
    pub type_id: Option<u32>,
}
#[derive(Debug, Serialize)]
pub struct ResourceSummary {
    pub id: String,
    pub stream_header_word: u32,
    pub record_offset: usize,
    pub stored_bytes: usize,
    pub header_bytes: usize,
    pub storage_bytes: usize,
    pub arena_sha256: String,
    pub dictionary_types: Vec<u32>,
    pub objects: Vec<ObjectIdentity>,
}

/// Inventory established RW4 identity records without guessing mesh layouts.
pub fn summarize(resource: &OwnedResource) -> Result<ResourceSummary> {
    let arena = &resource.arena;
    if resource.header_bytes.checked_add(resource.storage_bytes) != Some(arena.len())
        || bytes(arena, 0, 8)? != b"\x89RW4xb2\0"
        || word(arena, 68)? != resource.header_bytes
    {
        return Err("owned RW4 arena extent/platform mismatch".into());
    }
    let header = bytes(arena, 0, resource.header_bytes)?;
    let count = word(header, 32)?;
    let table = word(header, 48)?;
    if count == 0 || count > 65_536 {
        return Err("invalid RW4 dictionary count".into());
    }
    bytes(
        header,
        table,
        count.checked_mul(24).ok_or("RW4 dictionary overflow")?,
    )?;
    let mut types = Vec::with_capacity(count);
    let mut toc = None;
    for i in 0..count {
        let at = table + i * 24;
        let pointer = word(header, at)?;
        let size = word(header, at + 8)?;
        let kind = word(header, at + 20)? as u32;
        // This observed resource type points into the separate storage block.
        if kind == 0x10031 {
            bytes(
                bytes(arena, resource.header_bytes, resource.storage_bytes)?,
                pointer,
                size,
            )?;
        } else {
            bytes(header, pointer, size)?;
        }
        if kind == 0xeb000b && toc.replace((pointer, size)).is_some() {
            return Err("duplicate RW4 TOC".into());
        }
        types.push(kind);
    }
    let (toc, size) = toc.ok_or("RW4 missing identity TOC")?;
    let contents = bytes(header, toc, size)?;
    let object_count = word(contents, 0)?;
    let list = word(contents, 4)?;
    if object_count > 65_536 {
        return Err("RW4 object count exceeded".into());
    }
    bytes(
        contents,
        list,
        object_count
            .checked_mul(24)
            .ok_or("RW4 object count overflow")?,
    )?;
    let mut objects = Vec::with_capacity(object_count);
    for i in 0..object_count {
        let item = list + i * 24;
        let name_offset = word(contents, item)?;
        let tail = contents
            .get(name_offset..)
            .ok_or("RW4 name offset invalid")?;
        let length = tail
            .iter()
            .take(4097)
            .position(|b| *b == 0)
            .ok_or("unterminated RW4 name")?;
        let name = std::str::from_utf8(&tail[..length])
            .map_err(|_| "invalid RW4 identity name")?
            .to_string();
        let guid = u64::from_be_bytes(bytes(contents, item + 8, 8)?.try_into().unwrap());
        let index = word(contents, item + 20)?;
        // Texture identities use plain dictionary indices. World collections
        // also contain encoded references; retain their bits unresolved rather
        // than guessing an index or a mesh/material identity.
        let kind = types.get(index).copied();
        objects.push(ObjectIdentity {
            name,
            guid: format!("{guid:016x}"),
            encoded_reference: index as u32,
            dictionary_index: kind.map(|_| index),
            type_id: kind,
        });
    }
    Ok(ResourceSummary {
        id: format!("{:016x}", resource.id),
        stream_header_word: resource.stream_header_word,
        record_offset: resource.record_offset,
        stored_bytes: resource.stored_bytes,
        header_bytes: resource.header_bytes,
        storage_bytes: resource.storage_bytes,
        arena_sha256: sha256(arena),
        dictionary_types: types,
        objects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn set(b: &mut [u8], at: usize, value: u32) {
        b[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    fn literals(b: &[u8]) -> Vec<u8> {
        assert!(b.len().is_multiple_of(4));
        let mut result = vec![0x10, 0xfb, 0, (b.len() >> 8) as u8, b.len() as u8];
        for chunk in b.chunks(112) {
            result.push(0xe0 + (chunk.len() / 4 - 1) as u8);
            result.extend_from_slice(chunk);
        }
        result.push(0xfc);
        result
    }
    fn fixture(compress_header: bool, compress_storage: bool) -> (Vec<u8>, Vec<u8>) {
        let mut header = vec![0; 128];
        header[..8].copy_from_slice(b"\x89RW4xb2\0");
        set(&mut header, 68, 128);
        let storage = [0x13, 0x37, 0xa5, 0x5a];
        let h = if compress_header {
            literals(&header)
        } else {
            header.clone()
        };
        let s = if compress_storage {
            literals(&storage)
        } else {
            storage.to_vec()
        };
        let stored = 80 + h.len() + s.len();
        let stride = (128 + stored).next_multiple_of(128);
        let mut input = vec![0; 128 + stride];
        input[..4].copy_from_slice(b"SFIL");
        for (at, value) in [
            (4, 3),
            (16, 128),
            (20, 1),
            (24, 2),
            (28, 0x05000000),
            (132, 7),
            (136, stored as u32),
            (140, 128),
            (144, stride as u32),
            (256, 128),
            (260, h.len() as u32),
            (264, compress_header as u32),
            (288, 4),
            (292, s.len() as u32),
            (296, compress_storage as u32),
        ] {
            set(&mut input, at, value);
        }
        input[336..336 + h.len()].copy_from_slice(&h);
        input[336 + h.len()..336 + h.len() + s.len()].copy_from_slice(&s);
        header.extend_from_slice(&storage);
        (input, header)
    }
    #[test]
    fn independently_compressed_blocks_restore_owned_exact_bytes() {
        for h in [false, true] {
            for s in [false, true] {
                for header_word in [0x0400_0000, 0x0500_0000] {
                    let (mut input, want) = fixture(h, s);
                    set(&mut input, 28, header_word);
                    let result = recover_sfil(&input).unwrap();
                    assert_eq!(result.len(), 1);
                    assert_eq!(result[0].arena, want);
                    assert_eq!(result[0].id, 7);
                    assert_eq!(result[0].stream_header_word, header_word);
                    input.fill(0);
                    assert_eq!(result[0].arena, want);
                }
            }
        }
    }
    #[test]
    fn corrupt_extents_modes_platform_and_aggregate_sizes_fail_before_resources_escape() {
        let (input, _) = fixture(false, true);
        for (at, value) in [
            (4, 4),
            (16, 64),
            (24, 3),
            (28, 0),
            (28, 0x0600_0000),
            (28, 0x0400_0001),
            (28, 0x0500_0001),
            (140, 64),
            (144, 128),
            (136, 1),
            (256, u32::MAX),
            (264, 2),
            (296, 2),
            (44, 1),
            (148, 1),
            (336 + 68, 127),
        ] {
            let mut altered = input.clone();
            set(&mut altered, at, value);
            assert!(recover_sfil(&altered).is_err(), "offset{at}");
        }
        for end in 0..input.len() {
            assert!(recover_sfil(&input[..end]).is_err(), "truncated{end}");
        }
    }
    #[test]
    fn duplicate_identifiers_and_nonzero_padding_are_rejected() {
        let (mut input, _) = fixture(false, false);
        input.extend_from_within(128..);
        assert!(recover_sfil(&input).is_err());
        let (mut input, _) = fixture(false, false);
        *input.last_mut().unwrap() = 1;
        assert!(recover_sfil(&input).is_err());
    }
    fn catalog_fixture() -> OwnedResource {
        let mut arena = vec![0; 256];
        arena[..8].copy_from_slice(b"\x89RW4xb2\0");
        for (at, value) in [
            (32, 2),
            (48, 80),
            (68, 256),
            (80, 128),
            (88, 52),
            (100, 0x200e8),
            (104, 184),
            (112, 72),
            (124, 0xeb000b),
            (184, 1),
            (188, 20),
            (204, 44),
            (216, 0x1234),
        ] {
            set(&mut arena, at, value);
        }
        arena[228..236].copy_from_slice(b"fixture\0");
        OwnedResource {
            id: 7,
            stream_header_word: 0x0500_0000,
            record_offset: 128,
            stored_bytes: 0,
            header_bytes: 256,
            storage_bytes: 0,
            arena,
        }
    }
    #[test]
    fn catalog_preserves_encoded_references_without_guessing_materials() {
        let mut resource = catalog_fixture();
        let summary = summarize(&resource).unwrap();
        assert_eq!(summary.objects[0].name, "fixture");
        assert_eq!(summary.objects[0].dictionary_index, Some(0));
        assert_eq!(summary.objects[0].type_id, Some(0x200e8));
        set(&mut resource.arena, 224, 0x00800003);
        let summary = summarize(&resource).unwrap();
        assert_eq!(summary.objects[0].encoded_reference, 0x00800003);
        assert_eq!(summary.objects[0].dictionary_index, None);
        assert_eq!(summary.objects[0].type_id, None);
    }
    #[test]
    fn catalog_rejects_out_of_extent_tables_objects_and_names() {
        for (at, value) in [
            (32, 65537),
            (48, 252),
            (68, 255),
            (88, 256),
            (104, 255),
            (184, 3),
            (188, 68),
            (204, 72),
        ] {
            let mut resource = catalog_fixture();
            set(&mut resource.arena, at, value);
            assert!(summarize(&resource).is_err(), "offset{at}");
        }
    }
}

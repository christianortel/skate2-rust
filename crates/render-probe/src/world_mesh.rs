//! Owned static mesh data from the observed retail world arena layout.
//!
//! References follow the original mesh relocator at 0x827e7708 and buffer
//! relocators at 0x829ff770/0x829ff808. Nothing here executes a game frame,
//! selects a texture variant, or interprets a material/shader property.
use crate::{MAX_DECODED, Result, sha256, world_stream::OwnedResource};
use serde::Serialize;

fn slice(b: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    b.get(at..at.checked_add(n).ok_or("mesh extent overflow")?)
        .ok_or_else(|| format!("mesh extent outside resource: {at:#x}+{n}"))
}
fn u32be(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(slice(b, at, 4)?.try_into().unwrap()))
}
fn word(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32be(b, at)? as usize)
}
fn half(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(slice(b, at, 2)?.try_into().unwrap()))
}
fn string(b: &[u8], at: usize) -> Result<String> {
    let tail = b.get(at..).ok_or("material string outside resource")?;
    let n = tail
        .iter()
        .take(4097)
        .position(|v| *v == 0)
        .ok_or("material string missing bounded terminator")?;
    Ok(std::str::from_utf8(&tail[..n])
        .map_err(|_| "invalid material string")?
        .to_owned())
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ResourceReference {
    pub dictionary_index: usize,
    pub byte_offset: usize,
}
#[derive(Debug, Serialize)]
pub struct VertexElement {
    pub stream: u16,
    pub offset: u16,
    pub format: u32,
    pub usage: u8,
    pub usage_index: u8,
}
#[derive(Debug, Serialize)]
pub struct DrawRange {
    pub first_index: u32,
    pub index_count: u32,
}
/// The original words are retained. A tag or GUID does not imply that the
/// eventual renderer knows its shader meaning or texture variant selection.
#[derive(Debug, Serialize)]
pub struct MaterialProperty {
    pub name: String,
    pub raw_tag: u32,
    pub raw_value: u64,
    pub raw_auxiliary: u32,
    pub string: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct MaterialRecord {
    pub reference: ResourceReference,
    pub row: usize,
    pub properties: Vec<MaterialProperty>,
}
#[derive(Debug, Serialize)]
pub struct OwnedMesh {
    pub dictionary_index: usize,
    pub bounds: [[f32; 3]; 2],
    pub vertex_stride: usize,
    pub declaration: Vec<VertexElement>,
    pub vertex_resource: ResourceReference,
    pub index_resource: ResourceReference,
    pub bindings_resource: ResourceReference,
    pub auxiliary_references: Vec<ResourceReference>,
    /// Unconverted attributes stay available for future verified shader inputs.
    #[serde(skip_serializing)]
    pub vertex_bytes: Vec<u8>,
    pub vertex_sha256: String,
    pub index_sha256: String,
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u16>,
    pub draws: Vec<DrawRange>,
    pub material: MaterialRecord,
}
#[derive(Debug, Serialize)]
pub struct OwnedWorldGeometry {
    pub arena_id: String,
    pub arena_sha256: String,
    pub meshes: Vec<OwnedMesh>,
}

struct Entry<'a> {
    kind: u32,
    data: &'a [u8],
}
struct Arena<'a> {
    entries: Vec<Entry<'a>>,
    subreferences: Vec<ResourceReference>,
}
impl<'a> Arena<'a> {
    fn new(resource: &'a OwnedResource) -> Result<Self> {
        let b = &resource.arena;
        if b.len() > MAX_DECODED
            || resource.header_bytes.checked_add(resource.storage_bytes) != Some(b.len())
            || slice(b, 0, 8)? != b"\x89RW4xb2\0"
            || word(b, 68)? != resource.header_bytes
        {
            return Err("unsupported world arena extent/platform".into());
        }
        let h = slice(b, 0, resource.header_bytes)?;
        let storage = slice(b, resource.header_bytes, resource.storage_bytes)?;
        let n = word(h, 32)?;
        let table = word(h, 48)?;
        if n == 0 || n > 65536 {
            return Err("world dictionary count invalid".into());
        }
        slice(h, table, n * 24)?;
        let mut entries = Vec::with_capacity(n);
        for i in 0..n {
            let at = table + i * 24;
            let kind = u32be(h, at + 20)?;
            entries.push(Entry {
                kind,
                data: slice(
                    if kind == 0x10031 { storage } else { h },
                    word(h, at)?,
                    word(h, at + 8)?,
                )?,
            });
        }
        let manifest = word(h, 52)?;
        if word(h, manifest)? != 0x10004 {
            return Err("unsupported RW4 manifest".into());
        }
        let section = manifest
            .checked_add(word(h, manifest + 20)?)
            .ok_or("manifest overflow")?;
        if word(h, section)? != 0x10007 {
            return Err("missing RW4 subreferences".into());
        }
        let count = word(h, section + 4)?;
        let table = word(h, section + 20)?;
        if count > 65536 || word(h, section + 24)? != count {
            return Err("subreference count mismatch".into());
        }
        slice(h, table, count * 8)?;
        let mut subreferences = Vec::with_capacity(count);
        for i in 0..count {
            let r = ResourceReference {
                dictionary_index: word(h, table + i * 8)?,
                byte_offset: word(h, table + i * 8 + 4)?,
            };
            let e = entries
                .get(r.dictionary_index)
                .ok_or("subreference dictionary out of range")?;
            if r.byte_offset >= e.data.len() {
                return Err("subreference outside dictionary entry".into());
            }
            subreferences.push(r);
        }
        Ok(Self {
            entries,
            subreferences,
        })
    }
    fn resolve(&self, encoded: u32) -> Result<ResourceReference> {
        // The original relocator extracts a category and a 22-bit index, then
        // reads a 24-byte loader table entry. Only observed categories 0/2 are
        // represented here; references never become host/guest pointers.
        match encoded >> 22 {
            0 if (encoded as usize) < self.entries.len() => Ok(ResourceReference {
                dictionary_index: encoded as usize,
                byte_offset: 0,
            }),
            2 => self
                .subreferences
                .get((encoded & 0x3fffff) as usize)
                .cloned()
                .ok_or("subreference index out of range".into()),
            _ => Err("unsupported resource reference category/index".into()),
        }
    }
    fn typed(&self, reference: &ResourceReference, kind: u32) -> Result<&'a [u8]> {
        let e = self
            .entries
            .get(reference.dictionary_index)
            .ok_or("dictionary index out of range")?;
        if e.kind != kind || reference.byte_offset != 0 {
            return Err("mesh reference type/offset mismatch".into());
        }
        Ok(e.data)
    }
    fn material(&self, reference: ResourceReference) -> Result<MaterialRecord> {
        let e = self
            .entries
            .get(reference.dictionary_index)
            .ok_or("material index out of range")?;
        if e.kind != 0xeb0005 {
            return Err("mesh material reference type mismatch".into());
        }
        let b = e.data;
        let rows = word(b, 0)?;
        let all_properties = word(b, 4)?;
        let row_start = word(b, 8)?;
        if rows > 65536 || all_properties > 65536 || row_start != 20 {
            return Err("unsupported material table".into());
        }
        slice(b, row_start, rows * 12)?;
        let rel = reference
            .byte_offset
            .checked_sub(row_start)
            .ok_or("material reference precedes rows")?;
        if rel % 12 != 0 || rel / 12 >= rows {
            return Err("material reference is not a row".into());
        }
        let at = reference.byte_offset;
        let n = word(b, at)?;
        let start = word(b, at + 8)?;
        if n > all_properties || word(b, at + 4)? != 0 {
            return Err("unsupported material row".into());
        }
        let property_start = word(b, 12)?;
        let string_start = word(b, 16)?;
        if property_start < row_start + rows * 12
            || string_start != property_start + all_properties * 32
            || start < property_start
            || (start - property_start) % 32 != 0
            || start
                .checked_add(n * 32)
                .is_none_or(|end| end > string_start)
        {
            return Err("material property extents invalid".into());
        }
        slice(b, property_start, all_properties * 32)?;
        let mut properties = Vec::with_capacity(n);
        let mut owned_bytes = n * std::mem::size_of::<MaterialProperty>();
        for i in 0..n {
            let p = start + i * 32;
            let tag = u32be(b, p + 4)?;
            let name = word(b, p)?;
            let auxiliary = u32be(b, p + 24)?;
            if name < string_start
                || word(b, p + 8)? != 0xdeadbeef
                || word(b, p + 12)? != 0xdeadc0de
                || word(b, p + 28)? != 0
            {
                return Err("unsupported material property layout".into());
            }
            let text = if tag == 0xffff {
                if (auxiliary as usize) < string_start {
                    return Err("material value outside string pool".into());
                }
                Some(string(b, auxiliary as usize)?)
            } else {
                None
            };
            let name = string(b, name)?;
            owned_bytes += name.len() + text.as_ref().map_or(0, String::len);
            if owned_bytes > MAX_DECODED {
                return Err("owned material budget exceeded".into());
            }
            properties.push(MaterialProperty {
                name,
                raw_tag: tag,
                raw_value: u64::from_be_bytes(slice(b, p + 16, 8)?.try_into().unwrap()),
                raw_auxiliary: auxiliary,
                string: text,
            });
        }
        Ok(MaterialRecord {
            reference,
            row: rel / 12,
            properties,
        })
    }
}

/// Decode only the observed single-stream FLOAT3-position, u16 triangle-list
/// layout. Every reference, owned extent, index, draw partition and stored
/// bound is checked. This is reusable resource data, not a scene or draw order.
pub fn decode(resource: &OwnedResource) -> Result<OwnedWorldGeometry> {
    let arena = Arena::new(resource)?;
    let mut meshes = Vec::new();
    let mut total_owned = 0usize;
    for (index, entry) in arena.entries.iter().enumerate() {
        if entry.kind != 0xeb0023 {
            continue;
        }
        let m = entry.data;
        if word(m, 32)? != 0
            || word(m, 72)? != 1
            || [80, 84, 88, 92].into_iter().any(|at| word(m, at) != Ok(0))
        {
            return Err("unsupported mesh flags/optional tail".into());
        }
        let material = arena.material(arena.resolve(u32be(m, 36)?)?)?;
        let declaration = arena.typed(&arena.resolve(u32be(m, 40)?)?, 0x200e9)?;
        let bindings_resource = arena.resolve(u32be(m, 44)?)?;
        arena.typed(&bindings_resource, 0x20081)?;
        let ib = arena.typed(&arena.resolve(u32be(m, 48)?)?, 0x200eb)?;
        let vb = arena.typed(&arena.resolve(u32be(m, 52)?)?, 0x200ea)?;
        if vb.len() != 40 || ib.len() != 36 || word(vb, 24)? & 3 != 3 || word(ib, 0)? != 0x20000002
        {
            return Err("unsupported vertex/index descriptor".into());
        }
        // 0x829fff10 explicitly extracts >>2 before the shared resolver;
        // the index relocation at 0x829ffdf8 consumes its word directly.
        let vertex_resource = arena.resolve(u32be(vb, 24)? >> 2)?;
        let index_resource = arena.resolve(u32be(ib, 24)?)?;
        let vertex_data = arena.typed(&vertex_resource, 0x10031)?;
        let index_data = arena.typed(&index_resource, 0x10031)?;
        if word(vb, 32)? != vertex_data.len() || word(ib, 28)? != index_data.len() {
            return Err("buffer declared/owned byte length mismatch".into());
        }
        let elements = half(declaration, 8)? as usize;
        if !(1..=16).contains(&elements) {
            return Err("unsupported vertex element count".into());
        }
        let strides = slice(declaration, (elements + 1) * 16, elements)?;
        let stride = strides[0] as usize;
        if stride < 12
            || strides.iter().any(|v| *v as usize != stride)
            || vertex_data.is_empty()
            || vertex_data.len() % stride != 0
        {
            return Err("invalid single-stream vertex stride/extent".into());
        }
        let mut layout = Vec::with_capacity(elements);
        for i in 0..elements {
            let at = 16 + i * 16;
            let element = VertexElement {
                stream: half(declaration, at)?,
                offset: half(declaration, at + 2)?,
                format: u32be(declaration, at + 4)?,
                usage: slice(declaration, at + 9, 1)?[0],
                usage_index: slice(declaration, at + 10, 1)?[0],
            };
            if element.stream != 0 || element.offset as usize >= stride {
                return Err("unsupported vertex stream/offset".into());
            }
            layout.push(element);
        }
        let p = &layout[0];
        if p.offset != 0 || p.format != 0x002a23b9 || p.usage != 0 || p.usage_index != 0 {
            return Err("unsupported position declaration".into());
        }
        let count = word(ib, 32)?;
        if count == 0 || count % 3 != 0 {
            return Err("invalid triangle index count".into());
        }
        let index_bytes = slice(
            index_data,
            0,
            count.checked_mul(2).ok_or("index extent overflow")?,
        )?;
        total_owned = total_owned
            .checked_add(
                vertex_data.len() * 2
                    + index_bytes.len()
                    + material
                        .properties
                        .iter()
                        .map(|p| {
                            std::mem::size_of::<MaterialProperty>()
                                + p.name.len()
                                + p.string.as_ref().map_or(0, String::len)
                        })
                        .sum::<usize>(),
            )
            .ok_or("owned mesh budget overflow")?;
        if total_owned > MAX_DECODED {
            return Err("owned geometry budget exceeded".into());
        }
        let mut positions = Vec::with_capacity(vertex_data.len() / stride);
        let mut bounds = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
        for v in vertex_data.chunks_exact(stride) {
            let p = [
                f32::from_bits(u32be(v, 0)?),
                f32::from_bits(u32be(v, 4)?),
                f32::from_bits(u32be(v, 8)?),
            ];
            if p.iter().any(|v| !v.is_finite()) {
                return Err("nonfinite world position".into());
            }
            for (axis, value) in p.iter().enumerate() {
                bounds[0][axis] = bounds[0][axis].min(*value);
                bounds[1][axis] = bounds[1][axis].max(*value);
            }
            positions.push(p);
        }
        for (row, bound) in bounds.iter().enumerate() {
            for (axis, value) in bound.iter().enumerate() {
                if f32::from_bits(u32be(m, row * 16 + axis * 4)?) != *value {
                    return Err("computed/stored mesh bounds mismatch".into());
                }
            }
        }
        let indices: Vec<_> = index_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_be_bytes(*v))
            .collect();
        if indices.iter().any(|i| *i as usize >= positions.len()) {
            return Err("world index outside vertex buffer".into());
        }
        let n = word(m, 56)?;
        let start = word(m, 68)?;
        if n == 0
            || n > 65536
            || start != 96
            || word(m, 76)? != start + n * 16
            || m.len() != start + n * 16 + 4
            || word(m, start + n * 16)? != 0
        {
            return Err("unsupported mesh draw/tail extent".into());
        }
        let mut draws = Vec::with_capacity(n);
        let mut cursor = 0usize;
        for i in 0..n {
            let at = start + i * 16;
            let first = word(m, at + 8)?;
            let n = word(m, at + 12)?;
            if word(m, at)? != 4 || word(m, at + 4)? != 0 || first != cursor || n == 0 || n % 3 != 0
            {
                return Err("unsupported primitive/base/triangle partition".into());
            }
            cursor = cursor.checked_add(n).ok_or("draw index overflow")?;
            if cursor > indices.len() {
                return Err("draw exceeds index buffer".into());
            }
            draws.push(DrawRange {
                first_index: first as u32,
                index_count: n as u32,
            });
        }
        if cursor != indices.len() {
            return Err("draw ranges omit indices".into());
        }
        // These reference the containing mesh collection in the retail
        // sector. Preserve them; they are not interpreted as a model matrix.
        let auxiliary_references = [60, 64]
            .into_iter()
            .map(|at| {
                let encoded = u32be(m, at)?;
                if encoded >> 22 != 2 {
                    return Err("unsupported relative mesh auxiliary reference".into());
                }
                arena.resolve(encoded)
            })
            .collect::<Result<Vec<_>>>()?;
        meshes.push(OwnedMesh {
            dictionary_index: index,
            bounds,
            vertex_stride: stride,
            declaration: layout,
            vertex_resource,
            index_resource,
            bindings_resource,
            auxiliary_references,
            vertex_sha256: sha256(vertex_data),
            index_sha256: sha256(index_bytes),
            vertex_bytes: vertex_data.to_vec(),
            positions,
            indices,
            draws,
            material,
        });
    }
    if meshes.is_empty() {
        return Err("arena contains no supported world meshes".into());
    }
    Ok(OwnedWorldGeometry {
        arena_id: format!("{:016x}", resource.id),
        arena_sha256: sha256(&resource.arena),
        meshes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn fixture() -> OwnedResource {
        // Synthetic data only: a triangle, explicit nonadjacent dictionary
        // references and one material string. No retail content in tests.
        let mut b = vec![0; 2048 + 44];
        b[..8].copy_from_slice(b"\x89RW4xb2\0");
        put(&mut b, 32, 9);
        put(&mut b, 48, 128);
        put(&mut b, 52, 352);
        put(&mut b, 68, 2048);
        put(&mut b, 352, 0x10004);
        put(&mut b, 372, 32);
        put(&mut b, 384, 0x10007);
        put(&mut b, 388, 3);
        put(&mut b, 404, 416);
        put(&mut b, 408, 3);
        for (i, (parent, offset)) in [(0, 20), (7, 96), (7, 112)].into_iter().enumerate() {
            put(&mut b, 416 + i * 8, parent);
            put(&mut b, 420 + i * 8, offset);
        }
        let entries = [
            (512, 112, 0xeb0005),
            (0, 36, 0x10031),
            (640, 40, 0x200ea),
            (36, 8, 0x10031),
            (704, 36, 0x200eb),
            (768, 33, 0x200e9),
            (816, 16, 0x20081),
            (896, 116, 0xeb0023),
            (1024, 16, 0xeb0008),
        ];
        for (i, (at, n, kind)) in entries.into_iter().enumerate() {
            put(&mut b, 128 + i * 24, at);
            put(&mut b, 136 + i * 24, n);
            put(&mut b, 148 + i * 24, kind);
        }
        for (at, v) in [
            (0, 1),
            (4, 1),
            (8, 20),
            (12, 32),
            (16, 64),
            (20, 1),
            (28, 32),
            (32, 64),
            (36, 0xffff),
            (40, 0xdeadbeef),
            (44, 0xdeadc0de),
            (56, 70),
        ] {
            put(&mut b, 512 + at, v);
        }
        b[576..582].copy_from_slice(b"class\0");
        b[582..602].copy_from_slice(b"environment.default\0");
        put(&mut b, 640 + 24, 7);
        put(&mut b, 640 + 32, 36);
        put(&mut b, 704, 0x20000002);
        put(&mut b, 704 + 24, 3);
        put(&mut b, 704 + 28, 8);
        put(&mut b, 704 + 32, 3);
        b[776..778].copy_from_slice(&1u16.to_be_bytes());
        put(&mut b, 788, 0x002a23b9);
        b[800] = 12;
        for (at, v) in [
            (16, 1f32.to_bits()),
            (20, 1f32.to_bits()),
            (36, 0x00800000),
            (40, 5),
            (44, 6),
            (48, 4),
            (52, 2),
            (56, 1),
            (60, 0x00800001),
            (64, 0x00800002),
            (68, 96),
            (72, 1),
            (76, 112),
            (96, 4),
            (108, 3),
        ] {
            put(&mut b, 896 + at, v);
        }
        put(&mut b, 2048 + 12, 1f32.to_bits());
        put(&mut b, 2048 + 28, 1f32.to_bits());
        b[2084..2090].copy_from_slice(&[0, 0, 0, 1, 0, 2]);
        OwnedResource {
            id: 1,
            stream_header_word: 0x0500_0000,
            record_offset: 0,
            stored_bytes: 0,
            header_bytes: 2048,
            storage_bytes: 44,
            arena: b,
        }
    }
    #[test]
    fn owns_exact_vertices_indices_and_material_reference() {
        let mut resource = fixture();
        let decoded = decode(&resource).unwrap();
        let m = &decoded.meshes[0];
        assert_eq!(m.positions, vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]);
        assert_eq!(m.indices, vec![0, 1, 2]);
        assert_eq!(m.vertex_resource.dictionary_index, 1);
        assert_eq!(m.index_resource.dictionary_index, 3);
        assert_eq!(m.material.reference.byte_offset, 20);
        assert_eq!(
            m.material.properties[0].string.as_deref(),
            Some("environment.default")
        );
        assert_eq!(m.draws[0].index_count, 3);
        resource.arena.fill(0);
        assert_eq!(m.vertex_bytes[12..16], 1f32.to_be_bytes());
        assert_eq!(m.positions[1], [1., 0., 0.]);
        let mut reordered = fixture();
        let first = reordered.arena[152..176].to_vec();
        let last = reordered.arena[320..344].to_vec();
        reordered.arena[152..176].copy_from_slice(&last);
        reordered.arena[320..344].copy_from_slice(&first);
        put(&mut reordered.arena, 640 + 24, (8 << 2) | 3);
        let moved = decode(&reordered).unwrap();
        assert_eq!(moved.meshes[0].vertex_resource.dictionary_index, 8);
        assert_eq!(moved.meshes[0].positions, m.positions);
    }
    #[test]
    fn rejects_bad_references_types_and_storage_extents() {
        for (at, value) in [
            (896 + 36, 0x00400000),
            (896 + 36, 0x00800003),
            (416, 99),
            (420, 112),
            (896 + 40, 4),
            (640 + 24, 11),
            (704 + 24, 1),
            (640 + 32, 35),
            (704 + 28, 7),
            (136 + 3 * 24, 99999),
        ] {
            let mut r = fixture();
            put(&mut r.arena, at, value);
            assert!(decode(&r).is_err(), "accepted mutation {at:#x}={value:#x}");
        }
    }
    #[test]
    fn rejects_nonfinite_bounds_indices_and_incomplete_draws() {
        for (at, value) in [
            (2048, f32::NAN.to_bits()),
            (896 + 16, 2f32.to_bits()),
            (2084, 0x00000003),
            (896 + 96, 5),
            (896 + 100, 1),
            (896 + 104, 1),
            (896 + 108, 2),
            (896 + 80, 1),
            (704 + 32, 6),
        ] {
            let mut r = fixture();
            put(&mut r.arena, at, value);
            assert!(decode(&r).is_err(), "accepted mutation {at:#x}={value:#x}");
        }
    }
    #[test]
    fn rejects_unsupported_declarations_and_broken_material_rows() {
        for (at, value) in [
            (788, 0x002a23b8),
            (784, 0x00010000),
            (896 + 36, 0),
            (420, 21),
            (512 + 56, 1),
            (512 + 40, 0),
            (512 + 16, 65),
        ] {
            let mut r = fixture();
            put(&mut r.arena, at, value);
            assert!(decode(&r).is_err(), "accepted mutation {at:#x}={value:#x}");
        }
        let mut r = fixture();
        put(&mut r.arena, 512 + 36, 0xdead);
        let d = decode(&r).unwrap();
        assert_eq!(d.meshes[0].material.properties[0].raw_tag, 0xdead);
        assert!(d.meshes[0].material.properties[0].string.is_none());
    }
    #[test]
    fn truncated_inputs_never_panic() {
        let full = fixture();
        for n in 0..full.arena.len() {
            let r = OwnedResource {
                id: 1,
                stream_header_word: 0x0500_0000,
                record_offset: 0,
                stored_bytes: 0,
                header_bytes: 2048,
                storage_bytes: 44,
                arena: full.arena[..n].to_vec(),
            };
            assert!(decode(&r).is_err());
        }
    }
}

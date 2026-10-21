//! Owned triangles from the observed 080006 compressed collision profile.
//!
//! Original relocation 826fcd40 and triangle access 82923038/829221f0 were
//! executed independently over every triangle in nine actual resources. This
//! decoder creates no guest objects, spatial queries or skater simulation.
use crate::{MAX_DECODED, Result, sha256, world_stream::OwnedResource};
use serde::Serialize;

fn bytes(b: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    b.get(at..at.checked_add(n).ok_or("collision extent overflow")?)
        .ok_or_else(|| format!("collision extent outside input: {at:#x}+{n}"))
}
fn word(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(bytes(b, at, 4)?.try_into().unwrap()) as usize)
}
fn half(b: &[u8], at: usize) -> Result<usize> {
    Ok(u16::from_be_bytes(bytes(b, at, 2)?.try_into().unwrap()) as usize)
}
fn align16(n: usize) -> Result<usize> {
    Ok(n.checked_add(15).ok_or("collision alignment overflow")? & !15)
}
fn normal_or_zero(v: f32) -> Result<f32> {
    if v == 0.0 || v.is_normal() {
        Ok(v)
    } else {
        Err("unsupported collision floating value".into())
    }
}

#[derive(Debug, Serialize)]
pub struct CollisionTriangle {
    pub unit_offset: usize,
    /// All four original lanes are retained. Only xyz are position components;
    /// the fourth lane is the original compressed access result, not a weight.
    pub vertices: [[f32; 4]; 3],
    pub edge_parameters: [f32; 3],
    pub group: u32,
    pub surface: u32,
    pub flags: u32,
}
#[derive(Debug, Serialize)]
pub struct CollisionCluster {
    pub record_offset: usize,
    pub vertex_count: usize,
    pub unit_bytes: usize,
    pub triangles: Vec<CollisionTriangle>,
}
#[derive(Debug, Serialize)]
pub struct CollisionShape {
    pub dictionary_index: usize,
    pub granularity: f32,
    pub source_flags: u16,
    pub clusters: Vec<CollisionCluster>,
}
#[derive(Debug, Serialize)]
pub struct OwnedCollisionGeometry {
    pub arena_id: String,
    pub arena_sha256: String,
    pub shapes: Vec<CollisionShape>,
}

fn identifier(b: &[u8], cursor: &mut usize, width: usize) -> Result<u32> {
    if !matches!(width, 1 | 2) {
        return Err("unsupported collision identifier width".into());
    }
    let value = bytes(b, *cursor, width)?;
    *cursor += width;
    Ok(u32::from(value[0])
        | if width == 2 {
            u32::from(value[1]) << 8
        } else {
            0
        })
}

fn shape(b: &[u8], dictionary_index: usize, total: &mut usize) -> Result<CollisionShape> {
    bytes(b, 0, 96)?;
    if word(b, 32)? != 0 {
        return Err("collision input is already relocated or unsupported".into());
    }
    let granularity = f32::from_bits(word(b, 56)? as u32);
    if !granularity.is_normal() || granularity <= 0.0 {
        return Err("unsupported collision granularity".into());
    }
    let source_flags = half(b, 60)? as u16;
    let declared = word(b, 40)?;
    *total = total
        .checked_add(declared)
        .ok_or("collision count overflow")?;
    if *total > MAX_DECODED / std::mem::size_of::<CollisionTriangle>() {
        return Err("owned collision triangle budget exceeded".into());
    }
    let table = word(b, 52)?;
    let first = word(b, table)?;
    if table < 96 || table % 16 != 0 || first % 16 != 0 || first <= table {
        return Err("unsupported collision pointer-table layout".into());
    }
    let slots = bytes(b, table, first - table)?;
    if slots.len() > 65536 * 4 {
        return Err("collision pointer-table budget exceeded".into());
    }
    let mut pointers = Vec::new();
    let mut padding = false;
    for slot in slots.as_chunks::<4>().0 {
        let pointer = u32::from_be_bytes(*slot) as usize;
        if pointer == 0 {
            padding = true;
        } else if padding
            || !pointer.is_multiple_of(16)
            || pointers.last().is_some_and(|&last| pointer <= last)
        {
            return Err("collision pointer order or padding invalid".into());
        } else {
            pointers.push(pointer);
        }
    }
    // This is the observed serialized profile, not a general count/flag claim.
    let n = pointers.len();
    if n == 0
        || n > 65536
        || n != word(b, 64)?
        || n != word(b, 68)?
        || align16(n * 4)? != slots.len()
    {
        return Err("collision pointer-table count/profile mismatch".into());
    }
    let mut clusters = Vec::with_capacity(n);
    let mut actual_count = 0usize;
    for (i, &start) in pointers.iter().enumerate() {
        let end = pointers.get(i + 1).copied().unwrap_or(b.len());
        let c = bytes(
            b,
            start,
            end.checked_sub(start).ok_or("collision cluster order")?,
        )?;
        bytes(c, 0, 28)?;
        if c[12] != 1 || c[11] != 0 || c[13..16] != [0, 0, 0] || half(c, 4)? != half(c, 6)? {
            return Err("unsupported collision cluster compression/header".into());
        }
        let units = (half(c, 4)? + 1) * 16;
        let unit_bytes = half(c, 2)?;
        let used = half(c, 8)?;
        if units.checked_add(unit_bytes) != Some(used)
            || align16(used)? != c.len()
            || bytes(
                c,
                used,
                c.len().checked_sub(used).ok_or("collision used extent")?,
            )?
            .iter()
            .any(|&v| v != 0)
        {
            return Err("collision unit extent or padding mismatch".into());
        }
        let vertex_count = usize::from(c[10]);
        if vertex_count == 0 || 28 + vertex_count * 6 > units {
            return Err("collision vertex storage exceeds unit start".into());
        }
        let base: [i32; 4] = std::array::from_fn(|lane| {
            i32::from_be_bytes(c[16 + lane * 4..20 + lane * 4].try_into().unwrap())
        });
        let stream = bytes(c, units, unit_bytes)?;
        let expected = half(c, 0)?;
        if expected > declared.saturating_sub(actual_count) {
            return Err("collision cluster count exceeds shape total".into());
        }
        let mut triangles = Vec::with_capacity(expected);
        let mut cursor = 0;
        while cursor < stream.len() {
            let unit_offset = cursor;
            let tag = stream[cursor];
            if tag & 15 != 1 || tag & 0x10 != 0 {
                return Err("unsupported collision unit type/flags".into());
            }
            let indices = bytes(stream, cursor + 1, 3)?;
            cursor += 4;
            let mut vertices = [[0.0; 4]; 3];
            for (vertex, &index) in vertices.iter_mut().zip(indices) {
                if usize::from(index) >= vertex_count {
                    return Err("collision vertex index out of range".into());
                }
                for lane in 0..4 {
                    let quantized = half(c, 28 + usize::from(index) * 6 + lane * 2)? as i32;
                    let integer = base[lane]
                        .checked_add(quantized)
                        .ok_or("collision signed word saturation unsupported")?;
                    vertex[lane] = normal_or_zero(integer as f32 * granularity)?;
                }
            }
            let edges = if tag & 32 != 0 {
                let value: [u8; 3] = bytes(stream, cursor, 3)?.try_into().unwrap();
                cursor += 3;
                Some(value)
            } else {
                None
            };
            let group = if tag & 64 != 0 {
                identifier(stream, &mut cursor, usize::from(b[62]))?
            } else {
                0
            };
            let surface = if tag & 128 != 0 {
                identifier(stream, &mut cursor, usize::from(b[63]))?
            } else {
                0
            };
            let mut edge_parameters = [-1.0; 3];
            let mut flags = 0x1e3;
            if let Some(edges) = edges {
                flags = 0x103 | u32::from(source_flags & 0x10);
                for (lane, edge) in edges.into_iter().enumerate() {
                    let denominator = 8u32.wrapping_shl(u32::from(edge & 31)) as i32;
                    // FCFID consumes the original sign-extended 32-bit shift.
                    let divisor = denominator as f32;
                    if divisor == 0.0 {
                        return Err("unsupported zero edge divisor".into());
                    }
                    edge_parameters[lane] =
                        normal_or_zero(1.0 - f32::from_bits(0x411d_e9e7) / divisor)?;
                    flags |= u32::from(edge & 32) << lane;
                    flags |= u32::from(edge & 64) << (lane + 3);
                }
            }
            triangles.push(CollisionTriangle {
                unit_offset,
                vertices,
                edge_parameters,
                group,
                surface,
                flags,
            });
            if triangles.len() > expected {
                return Err("collision unit count exceeds header".into());
            }
        }
        if triangles.len() != expected {
            return Err("collision unit count differs from header".into());
        }
        actual_count += triangles.len();
        clusters.push(CollisionCluster {
            record_offset: start,
            vertex_count,
            unit_bytes,
            triangles,
        });
    }
    if actual_count != declared {
        return Err("collision shape total differs from units".into());
    }
    Ok(CollisionShape {
        dictionary_index,
        granularity,
        source_flags,
        clusters,
    })
}

/// Decode the observed unrelocated 080006 records into independent owned data.
/// Other compression/unit profiles reject; this does not build a query tree.
pub fn decode(resource: &OwnedResource) -> Result<OwnedCollisionGeometry> {
    let b = &resource.arena;
    if b.len() > MAX_DECODED
        || resource.header_bytes.checked_add(resource.storage_bytes) != Some(b.len())
        || bytes(b, 0, 8)? != b"\x89RW4xb2\0"
        || word(b, 68)? != resource.header_bytes
    {
        return Err("unsupported collision arena/platform extent".into());
    }
    let h = bytes(b, 0, resource.header_bytes)?;
    let n = word(h, 32)?;
    let table = word(h, 48)?;
    if n == 0 || n > 65536 {
        return Err("collision dictionary count invalid".into());
    }
    bytes(h, table, n * 24)?;
    let mut shapes = Vec::new();
    let mut total = 0;
    for i in 0..n {
        let at = table + i * 24;
        if word(h, at + 20)? == 0x80006 {
            shapes.push(shape(
                bytes(h, word(h, at)?, word(h, at + 8)?)?,
                i,
                &mut total,
            )?);
        }
    }
    if shapes.is_empty() {
        return Err("no supported collision shapes".into());
    }
    Ok(OwnedCollisionGeometry {
        arena_id: format!("{:016x}", resource.id),
        arena_sha256: sha256(b),
        shapes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn fixture() -> OwnedResource {
        let mut arena = vec![0; 304];
        arena[..8].copy_from_slice(b"\x89RW4xb2\0");
        put(&mut arena, 32, 1);
        put(&mut arena, 48, 96);
        put(&mut arena, 68, 304);
        put(&mut arena, 96, 128);
        put(&mut arena, 104, 176);
        put(&mut arena, 116, 0x80006);
        let b = &mut arena[128..];
        put(b, 40, 1);
        put(b, 48, 80);
        put(b, 52, 96);
        put(b, 56, 1f32.to_bits());
        b[63] = 2;
        put(b, 64, 1);
        put(b, 68, 1);
        put(b, 96, 112);
        let c = &mut b[112..];
        c[0..2].copy_from_slice(&1u16.to_be_bytes());
        c[2..4].copy_from_slice(&9u16.to_be_bytes());
        c[4..6].copy_from_slice(&2u16.to_be_bytes());
        c[6..8].copy_from_slice(&2u16.to_be_bytes());
        c[8..10].copy_from_slice(&57u16.to_be_bytes());
        c[10] = 3;
        c[12] = 1;
        c[34..36].copy_from_slice(&1u16.to_be_bytes());
        c[42..44].copy_from_slice(&1u16.to_be_bytes());
        c[48..57].copy_from_slice(&[0xa1, 0, 1, 2, 0, 0, 0, 0x34, 0x12]);
        OwnedResource {
            id: 1,
            stream_header_word: 0x04000000,
            record_offset: 0,
            stored_bytes: 304,
            header_bytes: 304,
            storage_bytes: 0,
            arena,
        }
    }
    #[test]
    fn owns_original_lanes_identifiers_and_provenance() {
        let mut resource = fixture();
        let decoded = decode(&resource).unwrap();
        resource.arena.fill(0);
        let t = &decoded.shapes[0].clusters[0].triangles[0];
        assert_eq!(
            t.vertices,
            [
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0]
            ]
        );
        assert_eq!(t.surface, 0x1234);
        assert_eq!(t.group, 0);
        assert_eq!(t.flags, 0x103);
        assert_eq!(decoded.arena_id, "0000000000000001");
    }
    #[test]
    fn rejects_unproved_profiles_and_bad_vertex_access() {
        for (at, value) in [
            (128 + 112 + 12, 2),
            (128 + 112 + 48, 0xa2),
            (128 + 112 + 49, 3),
            (128 + 112 + 11, 1),
            (128 + 63, 3),
        ] {
            let mut r = fixture();
            r.arena[at] = value;
            assert!(decode(&r).is_err());
        }
    }
    #[test]
    fn rejects_bad_extents_counts_and_padding() {
        for (at, value) in [
            (104, 177),
            (128 + 40, 2),
            (128 + 64, 2),
            (128 + 100, 112),
            (128 + 52, 97),
            (128 + 56, 0),
            (128 + 32, 1),
        ] {
            let mut r = fixture();
            put(&mut r.arena, at, value);
            assert!(decode(&r).is_err());
        }
        let mut r = fixture();
        r.arena[303] = 1;
        assert!(decode(&r).is_err());
    }
    #[test]
    fn rejects_fourth_lane_saturation_and_unsupported_edge_divisor() {
        let mut r = fixture();
        put(&mut r.arena, 128 + 112 + 28, i32::MAX as u32);
        r.arena[128 + 112 + 34] = 0xff;
        r.arena[128 + 112 + 35] = 0xff;
        assert!(decode(&r).is_err());
        let mut r = fixture();
        r.arena[128 + 112 + 52] = 29;
        assert!(decode(&r).is_err());
    }
}

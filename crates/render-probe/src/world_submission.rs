//! Bounded capture of original mesh-batch selections into owned native draws.
//!
//! The observed consumer layouts come from 0x82363b28/0x823648d8 (selected
//! lists), 0x82364240 (primary list) and 0x82365850 (all primitives). This is
//! a data boundary, not an implementation of their shader/state calls or a
//! claim that the original application has produced a frame. The caller must
//! suspend guest writes throughout capture and register relocated meshes
//! against already validated, owned geometry. No guest address is dereferenced
//! as a host pointer.
use crate::{Result, world_mesh::OwnedWorldGeometry};
use serde::Serialize;
use std::collections::BTreeMap;

/// Native capture limit, not a recovered game constant.
const MAX_PRIMITIVES: u32 = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Selection {
    All,
    Primary,
    Secondary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MeshIdentity {
    pub arena_id: String,
    pub arena_sha256: String,
    pub dictionary_index: usize,
    pub vertex_sha256: String,
    pub index_sha256: String,
}

#[derive(Debug)]
struct Registration {
    identity: MeshIdentity,
    index_buffer: u32,
    vertex_buffer: u32,
    index_count: u32,
}

/// Associations are explicit: matching index counts or bounds is insufficient
/// to identify a mesh. A successful registration must follow loader validation.
#[derive(Debug, Default)]
pub struct MeshCatalog {
    meshes: BTreeMap<u32, Registration>,
}

impl MeshCatalog {
    pub fn register(
        &mut self,
        mesh_address: u32,
        index_buffer: u32,
        vertex_buffer: u32,
        geometry: &OwnedWorldGeometry,
        mesh_index: usize,
    ) -> Result<()> {
        extent(mesh_address, 56)?;
        extent(index_buffer, 4)?;
        extent(vertex_buffer, 4)?;
        if self.meshes.contains_key(&mesh_address) {
            return Err("mesh address already registered".into());
        }
        let mesh = geometry
            .meshes
            .get(mesh_index)
            .ok_or("unknown owned mesh")?;
        let index_count = u32::try_from(mesh.indices.len()).map_err(|_| "index count overflow")?;
        if index_count == 0 || mesh.positions.is_empty() {
            return Err("cannot register empty geometry".into());
        }
        self.meshes.insert(
            mesh_address,
            Registration {
                identity: MeshIdentity {
                    arena_id: geometry.arena_id.clone(),
                    arena_sha256: geometry.arena_sha256.clone(),
                    dictionary_index: mesh.dictionary_index,
                    vertex_sha256: mesh.vertex_sha256.clone(),
                    index_sha256: mesh.index_sha256.clone(),
                },
                index_buffer,
                vertex_buffer,
                index_count,
            },
        );
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SelectedDraw {
    pub source_primitive: u32,
    pub first_index: u32,
    pub index_count: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct OwnedDrawBatch {
    pub source_batch: u32,
    pub source_mesh: u32,
    pub index_buffer: u32,
    pub vertex_buffer: u32,
    pub identity: MeshIdentity,
    pub selection: Selection,
    /// Original order and duplicates are retained.
    pub draws: Vec<SelectedDraw>,
}

fn extent(address: u32, size: usize) -> Result<()> {
    if address == 0 || address & 3 != 0 {
        return Err("null or unaligned submission address".into());
    }
    let size = u32::try_from(size).map_err(|_| "submission size overflow")?;
    // Exclusive end is required to be representable for every reader.
    address
        .checked_add(size)
        .ok_or("submission extent overflow")?;
    Ok(())
}

fn read(
    reader: &mut impl FnMut(u32, usize) -> Result<Vec<u8>>,
    address: u32,
    size: usize,
) -> Result<Vec<u8>> {
    extent(address, size)?;
    let bytes = reader(address, size)?;
    if bytes.len() != size {
        return Err("submission reader returned an incorrect length".into());
    }
    Ok(bytes)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Decode one batch from a stable guest-memory view. All validation finishes
/// before any draw is returned; this function neither mutates memory nor calls
/// graphics APIs. Only the observed triangle-list, zero-base-vertex contract
/// is accepted. Camera, transforms, material/shader state and texture bindings
/// must be established separately before these selections can render a frame.
pub fn capture(
    batch_address: u32,
    selection: Selection,
    catalog: &MeshCatalog,
    mut reader: impl FnMut(u32, usize) -> Result<Vec<u8>>,
) -> Result<OwnedDrawBatch> {
    let batch = read(&mut reader, batch_address, 52)?;
    let reference = read(&mut reader, word(&batch, 0), 4)?;
    let mesh_address = word(&reference, 0);
    let registered = catalog
        .meshes
        .get(&mesh_address)
        .ok_or("submission references an unregistered mesh")?;
    let mesh = read(&mut reader, mesh_address, 56)?;
    let index_buffer = word(&mesh, 48);
    let vertex_buffer = word(&mesh, 52);
    if (index_buffer, vertex_buffer) != (registered.index_buffer, registered.vertex_buffer) {
        return Err("submission buffer identities changed after registration".into());
    }
    let all_count = word(&batch, 24);
    let (count, list_address) = match selection {
        Selection::All => (all_count, None),
        Selection::Primary => (word(&batch, 28), Some(word(&batch, 40))),
        Selection::Secondary => (word(&batch, 32), Some(word(&batch, 44))),
    };
    if all_count > MAX_PRIMITIVES || count > MAX_PRIMITIVES {
        return Err("submission count exceeds native capture limit".into());
    }
    let mut draws = Vec::with_capacity(count as usize);
    if count != 0 {
        if all_count == 0 {
            return Err("selected primitives without a primitive table".into());
        }
        let indices = if let Some(address) = list_address {
            let list = read(&mut reader, address, count as usize * 4)?;
            (0..count as usize)
                .map(|i| word(&list, i * 4))
                .collect::<Vec<_>>()
        } else {
            (0..count).collect()
        };
        if indices.iter().any(|index| *index >= all_count) {
            return Err("selected primitive exceeds table count".into());
        }
        let table = read(&mut reader, word(&batch, 48), all_count as usize * 16)?;
        for source_primitive in indices {
            let offset = source_primitive as usize * 16;
            let primitive = word(&table, offset);
            let base_vertex = word(&table, offset + 4);
            let first_index = word(&table, offset + 8);
            let index_count = word(&table, offset + 12);
            if primitive != 4 || base_vertex != 0 {
                return Err("unsupported primitive type or base vertex".into());
            }
            if index_count == 0
                || !index_count.is_multiple_of(3)
                || first_index
                    .checked_add(index_count)
                    .is_none_or(|end| end > registered.index_count)
            {
                return Err("submission draw exceeds registered triangle indices".into());
            }
            draws.push(SelectedDraw {
                source_primitive,
                first_index,
                index_count,
            });
        }
    }
    Ok(OwnedDrawBatch {
        source_batch: batch_address,
        source_mesh: mesh_address,
        index_buffer,
        vertex_buffer,
        identity: registered.identity.clone(),
        selection,
        draws,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_mesh::{MaterialRecord, OwnedMesh, ResourceReference};

    const BATCH: u32 = 0x100;
    const REFERENCE: u32 = 0x180;
    const MESH: u32 = 0x200;
    const TABLE: u32 = 0x300;
    const PRIMARY: u32 = 0x400;
    const SECONDARY: u32 = 0x420;

    fn put(memory: &mut [u8], at: u32, value: u32) {
        memory[at as usize..at as usize + 4].copy_from_slice(&value.to_be_bytes());
    }
    fn fixture() -> (Vec<u8>, MeshCatalog, OwnedWorldGeometry) {
        let resource = ResourceReference {
            dictionary_index: 1,
            byte_offset: 0,
        };
        let geometry = OwnedWorldGeometry {
            arena_id: "fixture".into(),
            arena_sha256: "arena-identity".into(),
            meshes: vec![OwnedMesh {
                dictionary_index: 7,
                bounds: [[0.0; 3]; 2],
                vertex_stride: 12,
                declaration: vec![],
                vertex_resource: resource.clone(),
                index_resource: resource.clone(),
                bindings_resource: resource.clone(),
                auxiliary_references: vec![],
                vertex_bytes: vec![],
                vertex_sha256: "vertices".into(),
                index_sha256: "indices".into(),
                positions: vec![[0.0; 3]; 3],
                indices: vec![0, 1, 2, 2, 1, 0, 0, 2, 1],
                draws: vec![],
                material: MaterialRecord {
                    reference: resource,
                    row: 0,
                    properties: vec![],
                },
            }],
        };
        let mut catalog = MeshCatalog::default();
        catalog.register(MESH, 0x500, 0x600, &geometry, 0).unwrap();
        let mut memory = vec![0; 0x800];
        for (at, value) in [
            (BATCH, REFERENCE),
            (REFERENCE, MESH),
            (MESH + 48, 0x500),
            (MESH + 52, 0x600),
            (BATCH + 24, 3),
            (BATCH + 28, 3),
            (BATCH + 32, 1),
            (BATCH + 40, PRIMARY),
            (BATCH + 44, SECONDARY),
            (BATCH + 48, TABLE),
            (PRIMARY, 2),
            (PRIMARY + 4, 0),
            (PRIMARY + 8, 2),
            (SECONDARY, 1),
        ] {
            put(&mut memory, at, value);
        }
        for i in 0..3 {
            put(&mut memory, TABLE + i * 16, 4);
            put(&mut memory, TABLE + i * 16 + 8, i * 3);
            put(&mut memory, TABLE + i * 16 + 12, 3);
        }
        (memory, catalog, geometry)
    }
    fn run(memory: &[u8], catalog: &MeshCatalog, selection: Selection) -> Result<OwnedDrawBatch> {
        capture(BATCH, selection, catalog, |at, n| {
            memory
                .get(at as usize..at as usize + n)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| "unmapped fixture memory".into())
        })
    }

    #[test]
    fn selections_keep_game_order_duplicates_and_owned_identity() {
        let (mut memory, catalog, _) = fixture();
        let before = memory.clone();
        for (selection, expected) in [
            (Selection::All, vec![0, 1, 2]),
            (Selection::Primary, vec![2, 0, 2]),
            (Selection::Secondary, vec![1]),
        ] {
            let result = run(&memory, &catalog, selection).unwrap();
            assert_eq!(
                result
                    .draws
                    .iter()
                    .map(|d| d.source_primitive)
                    .collect::<Vec<_>>(),
                expected
            );
            for draw in result.draws {
                assert_eq!(draw.first_index, draw.source_primitive * 3);
                assert_eq!(draw.index_count, 3);
            }
        }
        assert_eq!(memory, before);
        let owned = run(&memory, &catalog, Selection::Primary).unwrap();
        memory.fill(0xff);
        drop(catalog);
        assert_eq!(owned.identity.dictionary_index, 7);
        assert_eq!(owned.draws[0].first_index, 6);
    }

    #[test]
    fn unknown_duplicate_or_changed_mesh_identity_is_rejected() {
        let (mut memory, mut catalog, geometry) = fixture();
        assert!(catalog.register(MESH, 0x500, 0x600, &geometry, 0).is_err());
        assert!(catalog.register(0, 0x500, 0x600, &geometry, 0).is_err());
        assert!(catalog.register(0x700, 0x500, 0x600, &geometry, 1).is_err());
        put(&mut memory, MESH + 48, 0x504);
        assert!(run(&memory, &catalog, Selection::All).is_err());
        put(&mut memory, MESH + 48, 0x500);
        put(&mut memory, MESH + 52, 0x604);
        assert!(run(&memory, &catalog, Selection::All).is_err());
        put(&mut memory, REFERENCE, 0x700);
        assert!(run(&memory, &catalog, Selection::All).is_err());
    }

    #[test]
    fn counts_extents_selectors_and_reader_lengths_fail_closed() {
        let (memory, catalog, _) = fixture();
        for (at, value) in [
            (BATCH + 24, MAX_PRIMITIVES + 1),
            (BATCH + 28, MAX_PRIMITIVES + 1),
            (BATCH + 24, 0),
            (PRIMARY, 3),
            (PRIMARY, u32::MAX),
            (BATCH + 40, 0),
            (BATCH + 40, 0xffff_fffc),
            (BATCH + 48, TABLE + 1),
            (BATCH + 48, 0xffff_fffc),
            (BATCH, 0),
            (BATCH, REFERENCE + 1),
        ] {
            let mut invalid = memory.clone();
            put(&mut invalid, at, value);
            assert!(
                run(&invalid, &catalog, Selection::Primary).is_err(),
                "{at:x}/{value:x}"
            );
        }
        for length in [0, 51, 53] {
            assert!(capture(BATCH, Selection::All, &catalog, |_, _| Ok(vec![0; length])).is_err());
        }
        let mut called = false;
        assert!(
            capture(0xffff_fff0, Selection::All, &catalog, |_, _| {
                called = true;
                Ok(vec![])
            })
            .is_err()
        );
        assert!(!called);
    }

    #[test]
    fn invalid_draw_does_not_return_partial_batch() {
        let (memory, catalog, _) = fixture();
        for (field, value) in [(0, 5), (4, 1), (8, u32::MAX), (8, 9), (12, 0), (12, 4)] {
            let mut invalid = memory.clone();
            put(&mut invalid, TABLE + 16 + field, value);
            assert!(run(&invalid, &catalog, Selection::All).is_err());
        }
    }

    #[test]
    fn empty_selection_does_not_read_unused_tables() {
        let (mut memory, catalog, _) = fixture();
        put(&mut memory, BATCH + 28, 0);
        put(&mut memory, BATCH + 40, 0);
        put(&mut memory, BATCH + 48, 0);
        assert!(
            run(&memory, &catalog, Selection::Primary)
                .unwrap()
                .draws
                .is_empty()
        );
    }
}

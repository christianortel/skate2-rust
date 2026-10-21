//! Checked serialized material identifiers and effect references.
//!
//! The original class/collection constructors (827a4928/827a8920), field
//! accessors (82373960/82373af0), and material consumer (82bcf958) establish
//! this bounded contract. This does not create the live registry or choose a
//! debug/final shader, texture variant, technique, sampler or draw-time value.
use crate::{MAX_DECODED, Result, sha256, world_mesh::MaterialRecord};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const CLASS: u64 = 0x2a78_95ac_4a87_6152;
const COLLECTION: u64 = 0xad30_3b8f_42b3_307e;
const DATABASE: u64 = 0x0b38_8468_45e9_c175;
const EFFECT: u64 = 0x2dd8_d97e_ff11_667e;
const STRING: u64 = 0x4657_a686_d9f1_a95e;

fn bytes(b: &[u8], at: usize, size: usize) -> Result<&[u8]> {
    b.get(at..at.checked_add(size).ok_or("VLT extent overflow")?)
        .ok_or_else(|| format!("VLT extent outside input: {at:#x}+{size}"))
}
fn word(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(bytes(b, at, 4)?.try_into().unwrap()) as usize)
}
fn half(b: &[u8], at: usize) -> Result<usize> {
    Ok(u16::from_be_bytes(bytes(b, at, 2)?.try_into().unwrap()) as usize)
}
fn wide(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(bytes(b, at, 8)?.try_into().unwrap()))
}

/// The original 827a60e0 string wrapper and 827aa840 hash, including its
/// reserved low length byte in the third word of a partial 24-byte block.
pub(crate) fn identifier(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    fn mix(a: &mut u64, b: &mut u64, c: &mut u64) {
        for (right_c, left_a, right_b) in [(43, 9, 8), (38, 23, 5), (35, 49, 11), (12, 18, 22)] {
            *a = a.wrapping_sub(*b).wrapping_sub(*c) ^ (*c >> right_c);
            *b = b.wrapping_sub(*c).wrapping_sub(*a) ^ a.wrapping_shl(left_a);
            *c = c.wrapping_sub(*a).wrapping_sub(*b) ^ (*b >> right_b);
        }
    }
    let (mut a, mut b, mut c) = (
        0xabcd_ef00_1122_3344u64,
        0xabcd_ef00_1122_3344u64,
        0x9e37_79b9_7f4a_7c13u64,
    );
    let (blocks, tail) = bytes.as_chunks::<24>();
    for block in blocks {
        a = a.wrapping_add(u64::from_le_bytes(block[0..8].try_into().unwrap()));
        b = b.wrapping_add(u64::from_le_bytes(block[8..16].try_into().unwrap()));
        c = c.wrapping_add(u64::from_le_bytes(block[16..24].try_into().unwrap()));
        mix(&mut a, &mut b, &mut c);
    }
    c = c.wrapping_add(bytes.len() as u64);
    for (i, &byte) in tail.iter().enumerate() {
        let (target, shift) = match i {
            0..=7 => (&mut a, i * 8),
            8..=15 => (&mut b, (i - 8) * 8),
            _ => (&mut c, (i - 15) * 8),
        };
        *target = target.wrapping_add(u64::from(byte) << shift);
    }
    mix(&mut a, &mut b, &mut c);
    c
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct MaterialIdentity {
    pub class: u64,
    pub instance: u64,
}
impl MaterialIdentity {
    /// Follow the first-dot split of 82bcf870 without its unchecked buffers.
    pub fn from_name(name: &str) -> Result<Self> {
        if name.len() > 127 || !name.bytes().all(|c| (0x21..=0x7e).contains(&c)) {
            return Err("unsupported authored material name".into());
        }
        let (class, instance) = name
            .split_once('.')
            .ok_or("material name lacks class separator")?;
        if class.is_empty() || instance.is_empty() {
            return Err("empty material class or instance".into());
        }
        Ok(Self {
            class: identifier(format!("material_{class}").as_bytes()),
            instance: identifier(instance.as_bytes()),
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub enum EffectFieldSource {
    CollectionOptional,
    ParentOptional,
    CollectionRequired,
}

#[derive(Debug, Serialize)]
pub struct MaterialEffect {
    pub identity: MaterialIdentity,
    pub authored_name: String,
    pub vlt_sha256: String,
    pub bin_sha256: String,
    pub collection_offset: usize,
    pub provider_collection_offset: usize,
    pub parent_chain: Vec<u64>,
    pub field_source: EffectFieldSource,
    pub class_field_offset: usize,
    pub optional_field_offset: Option<usize>,
    pub value_offset: usize,
    pub string_offset: usize,
    pub effect_name: String,
}

#[derive(Clone, Copy)]
struct Record<'a> {
    at: usize,
    data: &'a [u8],
}

/// A borrowed, checked view of the observed absolute-offset VLT/BIN profile.
/// Relocations retain their source and destination section instead of becoming
/// host pointers. Missing/duplicate identities and unsupported effect layouts
/// return errors; no default effect is invented.
pub struct MaterialDatabase<'a> {
    vlt: &'a [u8],
    bin: &'a [u8],
    strings_end: usize,
    vlt_sha256: String,
    bin_sha256: String,
    relocations: BTreeMap<(u16, usize), (u16, usize)>,
    classes: BTreeMap<u64, Record<'a>>,
    collections: BTreeMap<MaterialIdentity, Record<'a>>,
}

impl<'a> MaterialDatabase<'a> {
    pub fn parse(vlt: &'a [u8], bin: &'a [u8]) -> Result<Self> {
        if vlt.len() > MAX_DECODED || bin.len() > MAX_DECODED {
            return Err("material database exceeds bounded input budget".into());
        }
        let mut chunks = BTreeMap::new();
        let mut at = 0;
        while at < vlt.len() {
            let tag: [u8; 4] = bytes(vlt, at, 4)?.try_into().unwrap();
            let size = word(vlt, at + 4)?;
            if size < 8 || chunks.insert(tag, (at, size)).is_some() {
                return Err("duplicate or undersized VLT chunk".into());
            }
            bytes(vlt, at, size)?;
            at += size;
        }
        let &(dat, dat_size) = chunks.get(b"DatN").ok_or("VLT DatN missing")?;
        let &(exp, exp_size) = chunks.get(b"ExpN").ok_or("VLT ExpN missing")?;
        let &(ptr, ptr_size) = chunks.get(b"PtrN").ok_or("VLT PtrN missing")?;
        if bytes(bin, 0, 4)? != b"StrE" {
            return Err("BIN string pool missing".into());
        }
        let strings_end = word(bin, 4)?;
        if strings_end < 8 {
            return Err("undersized BIN string pool".into());
        }
        bytes(bin, 0, strings_end)?;
        if exp_size < 16 {
            return Err("undersized VLT expressions".into());
        }
        let count =
            usize::try_from(wide(vlt, exp + 8)?).map_err(|_| "expression count overflow")?;
        if count > (exp_size - 16) / 24 || count > 200_000 {
            return Err("VLT expression count exceeds bounds".into());
        }
        if bytes(vlt, exp + 16 + count * 24, exp_size - 16 - count * 24)?
            .iter()
            .any(|&v| v != 0)
        {
            return Err("nonzero VLT expression padding".into());
        }
        let mut db = Self {
            vlt,
            bin,
            strings_end,
            vlt_sha256: sha256(vlt),
            bin_sha256: sha256(bin),
            relocations: BTreeMap::new(),
            classes: BTreeMap::new(),
            collections: BTreeMap::new(),
        };
        for i in 0..count {
            let row = exp + 16 + i * 24;
            let kind = wide(vlt, row + 8)?;
            let size = word(vlt, row + 16)?;
            let start = word(vlt, row + 20)?;
            if start < dat + 8
                || start
                    .checked_add(size)
                    .is_none_or(|end| end > dat + dat_size)
            {
                return Err("VLT expression outside DatN absolute extent".into());
            }
            let rec = Record {
                at: start,
                data: bytes(vlt, start, size)?,
            };
            match kind {
                CLASS => {
                    if size != 40 || db.classes.insert(wide(rec.data, 0)?, rec).is_some() {
                        return Err("duplicate or unsupported VLT class".into());
                    }
                }
                COLLECTION => {
                    bytes(rec.data, 0, 48)?;
                    let optional = word(rec.data, 32)?;
                    let start = 48 + 8 * half(rec.data, 38)?;
                    if optional > 65536 {
                        return Err("VLT optional field count exceeds budget".into());
                    }
                    bytes(rec.data, start, optional * 16)?;
                    let key = MaterialIdentity {
                        class: wide(rec.data, 8)?,
                        instance: wide(rec.data, 0)?,
                    };
                    if db.collections.insert(key, rec).is_some() {
                        return Err("duplicate VLT collection identity".into());
                    }
                }
                DATABASE => {}
                _ => return Err("unsupported VLT expression type".into()),
            }
        }
        let count = (ptr_size - 8) / 16;
        if count > 1_000_000 {
            return Err("VLT relocation count exceeds budget".into());
        }
        let mut section = None;
        let mut terminated = false;
        for i in 0..count {
            let row = ptr + 8 + i * 16;
            let source = word(vlt, row)?;
            let kind = half(vlt, row + 4)?;
            let target_section = u16::try_from(half(vlt, row + 6)?).unwrap();
            let destination = usize::try_from(wide(vlt, row + 8)?)
                .map_err(|_| "relocation destination overflow")?;
            if terminated {
                return Err("VLT relocation after terminator".into());
            }
            match kind {
                0 if source == 0 && target_section == 0 && destination == 0 => terminated = true,
                2 if source == 0 && destination == 0 && target_section <= 1 => {
                    section = Some(target_section)
                }
                3 if target_section <= 1 => {
                    let section = section.ok_or("VLT relocation lacks source section")?;
                    bytes(if section == 0 { vlt } else { bin }, source, 4)?;
                    bytes(if target_section == 0 { vlt } else { bin }, destination, 1)?;
                    if db
                        .relocations
                        .insert((section, source), (target_section, destination))
                        .is_some()
                    {
                        return Err("duplicate VLT relocation source".into());
                    }
                }
                _ => return Err("unsupported VLT relocation record".into()),
            }
        }
        if bytes(vlt, ptr + 8 + count * 16, ptr_size - 8 - count * 16)?
            .iter()
            .any(|&v| v != 0)
        {
            return Err("nonzero VLT relocation padding".into());
        }
        Ok(db)
    }

    fn bin_pointer(&self, section: u16, source: usize) -> Result<usize> {
        if word(if section == 0 { self.vlt } else { self.bin }, source)? != 0 {
            return Err("expected unrelocated VLT pointer slot".into());
        }
        match self.relocations.get(&(section, source)) {
            Some(&(1, at)) => Ok(at),
            _ => Err("missing or wrong-section VLT pointer relocation".into()),
        }
    }

    pub fn resolve_material(&self, material: &MaterialRecord) -> Result<MaterialEffect> {
        let property = material
            .properties
            .get(1)
            .ok_or("material identity property missing")?;
        if property.name != "AttribulatorMaterialName" {
            return Err("second material property is not the original identity slot".into());
        }
        self.resolve_name(
            property
                .string
                .as_deref()
                .ok_or("authored material identifier missing")?,
        )
    }

    pub fn resolve_name(&self, name: &str) -> Result<MaterialEffect> {
        let identity = MaterialIdentity::from_name(name)?;
        let class = self
            .classes
            .get(&identity.class)
            .ok_or("material class not in VLT")?;
        let collection = self
            .collections
            .get(&identity)
            .ok_or("material instance not in VLT")?;
        let field_count = word(class.data, 12)?;
        if field_count > 65536 {
            return Err("VLT class field count exceeds budget".into());
        }
        let fields = self.bin_pointer(0, class.at + 16)?;
        bytes(self.bin, fields, field_count * 24)?;
        let mut schema = None;
        for i in 0..field_count {
            let at = fields + i * 24;
            if wide(self.bin, at)? == EFFECT && schema.replace(at).is_some() {
                return Err("duplicate effect field schema".into());
            }
        }
        let schema = schema.ok_or("effect field absent from material class")?;
        if wide(self.bin, schema + 8)? != STRING || half(self.bin, schema + 18)? != 4 {
            return Err("unsupported effect field type or size".into());
        }
        let mut current = *collection;
        let mut visited = BTreeSet::from([identity.instance]);
        let mut parents = Vec::new();
        let (source, provider, optional_field, pointer_section, value_offset) = loop {
            let count = word(current.data, 32)?;
            let table = 48 + half(current.data, 38)? * 8;
            let mut found = None;
            for i in 0..count {
                let off = table + i * 16;
                if wide(current.data, off)? == EFFECT && found.replace(off).is_some() {
                    return Err("duplicate collection effect field".into());
                }
            }
            if let Some(off) = found {
                let type_index = half(current.data, off + 12)?;
                if type_index >= half(current.data, 36)?
                    || wide(current.data, 48 + type_index * 8)? != STRING
                    || bytes(current.data, off + 14, 2)? != [0x40, 0]
                {
                    return Err("unsupported optional effect representation".into());
                }
                let origin = if parents.is_empty() {
                    EffectFieldSource::CollectionOptional
                } else {
                    EffectFieldSource::ParentOptional
                };
                break (
                    origin,
                    current.at,
                    Some(current.at + off),
                    0,
                    current.at + off + 8,
                );
            }
            let parent = wide(current.data, 16)?;
            if parent == 0 {
                let flags = bytes(self.bin, schema + 22, 1)?[0];
                if flags != 6 {
                    return Err("unsupported absent/default effect field".into());
                }
                let required = self.bin_pointer(0, collection.at + 40)?;
                let offset = half(self.bin, schema + 16)?;
                let required_size = word(class.data, 28)?;
                if offset.checked_add(4).is_none_or(|end| end > required_size) {
                    return Err("required effect exceeds class data extent".into());
                }
                bytes(self.bin, required, required_size)?;
                break (
                    EffectFieldSource::CollectionRequired,
                    collection.at,
                    None,
                    1,
                    required + offset,
                );
            }
            if !visited.insert(parent) || parents.len() >= 64 {
                return Err("material inheritance cycle or depth limit".into());
            }
            parents.push(parent);
            current = *self
                .collections
                .get(&MaterialIdentity {
                    class: identity.class,
                    instance: parent,
                })
                .ok_or("material parent collection missing")?;
        };
        let string_offset = self.bin_pointer(pointer_section, value_offset)?;
        if !(8..self.strings_end).contains(&string_offset) {
            return Err("effect name outside BIN string pool".into());
        }
        let tail = bytes(self.bin, string_offset, self.strings_end - string_offset)?;
        let len = tail
            .iter()
            .take(128)
            .position(|&v| v == 0)
            .ok_or("effect name lacks bounded terminator")?;
        let raw = &tail[..len];
        if raw.is_empty() || !raw.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            return Err("unsupported effect resource name".into());
        }
        Ok(MaterialEffect {
            identity,
            authored_name: name.to_owned(),
            vlt_sha256: self.vlt_sha256.clone(),
            bin_sha256: self.bin_sha256.clone(),
            collection_offset: collection.at,
            provider_collection_offset: provider,
            parent_chain: parents,
            field_source: source,
            class_field_offset: schema,
            optional_field_offset: optional_field,
            value_offset,
            string_offset,
            effect_name: std::str::from_utf8(raw).unwrap().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w32(b: &mut [u8], at: usize, value: u32) {
        b[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    fn w64(b: &mut [u8], at: usize, value: u64) {
        b[at..at + 8].copy_from_slice(&value.to_be_bytes());
    }
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(tag);
        out.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(payload);
    }
    fn relocation(out: &mut Vec<u8>, source: u32, kind: u16, section: u16, target: u64) {
        out.extend_from_slice(&source.to_be_bytes());
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&section.to_be_bytes());
        out.extend_from_slice(&target.to_be_bytes());
    }
    fn record(identity: MaterialIdentity, parent: u64, optional: bool) -> Vec<u8> {
        let mut b = vec![0; if optional { 80 } else { 48 }];
        w64(&mut b, 0, identity.instance);
        w64(&mut b, 8, identity.class);
        w64(&mut b, 16, parent);
        if optional {
            w32(&mut b, 32, 1);
            w32(&mut b, 36, 0x0001_0002);
            w64(&mut b, 48, STRING);
            w64(&mut b, 64, EFFECT);
            b[78] = 0x40;
        }
        b
    }
    struct Fixture {
        vlt: Vec<u8>,
        bin: Vec<u8>,
        expression: usize,
        pointer: usize,
    }
    fn fixture(optional: bool, parent_optional: bool) -> Fixture {
        let key = MaterialIdentity::from_name("example.child").unwrap();
        let parent = MaterialIdentity::from_name("example.parent").unwrap();
        let mut class = vec![0; 40];
        w64(&mut class, 0, key.class);
        w32(&mut class, 12, 1);
        w32(&mut class, 28, 4);
        let child = record(
            key,
            if parent_optional { parent.instance } else { 0 },
            optional,
        );
        let parent_record = record(parent, 0, true);
        let parent_at = 48 + child.len();
        let mut data = class;
        data.extend_from_slice(&child);
        if parent_optional {
            data.extend_from_slice(&parent_record);
        }
        let mut vlt = Vec::new();
        chunk(&mut vlt, b"DatN", &data);
        let expression = vlt.len();
        let mut exp = Vec::new();
        exp.extend_from_slice(&(if parent_optional { 3u64 } else { 2u64 }).to_be_bytes());
        let mut records = vec![(CLASS, 40, 8), (COLLECTION, child.len(), 48)];
        if parent_optional {
            records.push((COLLECTION, parent_record.len(), parent_at));
        }
        for (kind, size, at) in records {
            exp.extend_from_slice(&0u64.to_be_bytes());
            exp.extend_from_slice(&kind.to_be_bytes());
            exp.extend_from_slice(&(size as u32).to_be_bytes());
            exp.extend_from_slice(&(at as u32).to_be_bytes());
        }
        chunk(&mut vlt, b"ExpN", &exp);
        let pointer = vlt.len();
        let mut ptr = Vec::new();
        relocation(&mut ptr, 0, 2, 0, 0);
        relocation(&mut ptr, 24, 3, 1, 32);
        relocation(&mut ptr, 88, 3, 1, 56);
        if optional {
            relocation(&mut ptr, 120, 3, 1, 17);
        }
        if parent_optional {
            relocation(&mut ptr, (parent_at + 72) as u32, 3, 1, 17);
        }
        relocation(&mut ptr, 0, 2, 1, 0);
        relocation(&mut ptr, 56, 3, 1, 8);
        relocation(&mut ptr, 0, 0, 0, 0);
        chunk(&mut vlt, b"PtrN", &ptr);
        let mut bin = vec![0; 60];
        bin[..4].copy_from_slice(b"StrE");
        w32(&mut bin, 4, 32);
        bin[8..17].copy_from_slice(b"required\0");
        bin[17..26].copy_from_slice(b"optional\0");
        w64(&mut bin, 32, EFFECT);
        w64(&mut bin, 40, STRING);
        bin[51] = 4;
        bin[54] = 6;
        Fixture {
            vlt,
            bin,
            expression,
            pointer,
        }
    }

    #[test]
    fn actual_identifier_hash_handles_reserved_tail_byte() {
        let key = MaterialIdentity::from_name("environment.default").unwrap();
        assert_eq!(key.class, 0x8824_5ddd_94d5_31c5);
        assert_eq!(key.instance, 0xd7ed_bd36_2d7d_2152);
        assert_eq!(identifier(b"effect"), EFFECT);
        assert!(MaterialIdentity::from_name(".default").is_err());
        assert!(MaterialIdentity::from_name("environment.").is_err());
        assert!(MaterialIdentity::from_name("environment\0.default").is_err());
    }

    #[test]
    fn required_and_optional_effects_use_their_exact_pointer_slots() {
        for optional in [false, true] {
            let f = fixture(optional, false);
            let db = MaterialDatabase::parse(&f.vlt, &f.bin).unwrap();
            let e = db.resolve_name("example.child").unwrap();
            assert_eq!(
                e.effect_name,
                if optional { "optional" } else { "required" }
            );
            assert_eq!(e.value_offset, if optional { 120 } else { 56 });
            assert_eq!(
                e.field_source,
                if optional {
                    EffectFieldSource::CollectionOptional
                } else {
                    EffectFieldSource::CollectionRequired
                }
            );
            assert!(db.resolve_name("example.absent").is_err());
        }
    }

    #[test]
    fn parent_optional_precedes_child_required_without_changing_identity() {
        let f = fixture(false, true);
        let e = MaterialDatabase::parse(&f.vlt, &f.bin)
            .unwrap()
            .resolve_name("example.child")
            .unwrap();
        assert_eq!(e.effect_name, "optional");
        assert_eq!(e.field_source, EffectFieldSource::ParentOptional);
        assert_eq!(
            e.identity,
            MaterialIdentity::from_name("example.child").unwrap()
        );
        assert_eq!(e.parent_chain, vec![identifier(b"parent")]);
        assert_eq!(e.provider_collection_offset, 96);
    }

    #[test]
    fn missing_and_cyclic_parents_fail_closed() {
        for parent in [identifier(b"absent"), identifier(b"child")] {
            let mut f = fixture(false, false);
            w64(&mut f.vlt, 64, parent);
            assert!(
                MaterialDatabase::parse(&f.vlt, &f.bin)
                    .unwrap()
                    .resolve_name("example.child")
                    .is_err()
            );
        }
    }

    #[test]
    fn relocation_section_and_unrelocated_slot_are_enforced() {
        let mut f = fixture(false, false);
        // The class-field pointer must target BIN, never an equal VLT offset.
        f.vlt[f.pointer + 8 + 16 + 7] = 0;
        assert!(
            MaterialDatabase::parse(&f.vlt, &f.bin)
                .unwrap()
                .resolve_name("example.child")
                .is_err()
        );
        let mut f = fixture(false, false);
        w32(&mut f.bin, 56, 8);
        assert!(
            MaterialDatabase::parse(&f.vlt, &f.bin)
                .unwrap()
                .resolve_name("example.child")
                .is_err()
        );
    }

    #[test]
    fn effect_type_flags_and_required_extents_fail_closed() {
        let mut f = fixture(true, false);
        f.vlt[48 + 78] = 2;
        assert!(
            MaterialDatabase::parse(&f.vlt, &f.bin)
                .unwrap()
                .resolve_name("example.child")
                .is_err()
        );
        let mut f = fixture(false, false);
        w32(&mut f.vlt, 8 + 28, 3);
        assert!(
            MaterialDatabase::parse(&f.vlt, &f.bin)
                .unwrap()
                .resolve_name("example.child")
                .is_err()
        );
        let mut f = fixture(false, false);
        w64(&mut f.bin, 40, 0);
        assert!(
            MaterialDatabase::parse(&f.vlt, &f.bin)
                .unwrap()
                .resolve_name("example.child")
                .is_err()
        );
    }

    #[test]
    fn expression_bounds_and_duplicate_identities_are_rejected() {
        let mut f = fixture(false, false);
        w32(&mut f.vlt, f.expression + 16 + 20, u32::MAX);
        assert!(MaterialDatabase::parse(&f.vlt, &f.bin).is_err());
        let mut f = fixture(false, true);
        w64(&mut f.vlt, 96, identifier(b"child"));
        assert!(MaterialDatabase::parse(&f.vlt, &f.bin).is_err());
        let f = fixture(false, false);
        for end in [0, 4, 8, f.expression + 8, f.vlt.len() - 1] {
            assert!(MaterialDatabase::parse(&f.vlt[..end], &f.bin).is_err());
        }
    }
}

//! Bounded retail UI asset recovery. This is not an ActionScript interpreter.
//!
//! GEO/RW4/APT layouts and the tiling/BC decoder were adapted from the MIT
//! Skate 3 Custom Engine Layer UI toolkit, revision 29c9c7caf8692eaa2ce20689f9e1de535bd7145c.
//! See licenses/SK8-Engine-UI-MIT.txt. All emitted bytes are private game data.
use crate::{Result, sha256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_ITEMS: usize = 65_536;
const IDENTITY: [f32; 6] = [1., 0., 0., 1., 0., 0.];
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&self, at: usize, n: usize) -> Result<&'a [u8]> {
        self.0
            .get(at..at.checked_add(n).ok_or("offset overflow")?)
            .ok_or_else(|| format!("truncated UI data at {at:#x}, length {n}"))
    }
    fn u32(&self, at: usize) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(at, 4)?.try_into().unwrap()))
    }
    fn ptr(&self, at: usize) -> Result<usize> {
        Ok(self.u32(at)? as usize)
    }
    fn count(&self, at: usize, stride: usize, table: usize) -> Result<usize> {
        let n = self.ptr(at)?;
        if n > MAX_ITEMS {
            return Err("excessive UI item count".into());
        }
        self.bytes(table, n.checked_mul(stride).ok_or("count overflow")?)?;
        Ok(n)
    }
    fn float(&self, at: usize) -> Result<f32> {
        let f = f32::from_bits(self.u32(at)?);
        if !f.is_finite() {
            return Err("nonfinite UI float".into());
        }
        Ok(f)
    }
    fn floats<const N: usize>(&self, at: usize) -> Result<[f32; N]> {
        let mut result = [0.; N];
        for (i, v) in result.iter_mut().enumerate() {
            *v = self.float(at + i * 4)?;
        }
        Ok(result)
    }
    fn string(&self, at: usize) -> Result<String> {
        let tail = self.0.get(at..).ok_or("string pointer outside data")?;
        let n = tail
            .iter()
            .take(4097)
            .position(|b| *b == 0)
            .ok_or("unbounded UI string")?;
        String::from_utf8(tail[..n].to_vec()).map_err(|_| "non UTF8 UI string".into())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Geometry {
    pub shapes: Vec<Shape>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Shape {
    pub id: u32,
    pub offset: usize,
    pub units: Vec<Unit>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Unit {
    pub offset: usize,
    pub kind: u32,
    pub color: [f32; 4],
    pub texture_character: u32,
    pub uv_matrix: [f32; 6],
    pub triangles: Vec<[[f32; 2]; 3]>,
}
pub fn parse_geo(bytes: &[u8]) -> Result<Geometry> {
    let r = Reader(bytes);
    if r.bytes(0, 4)? != b"Sk8\0" {
        return Err("expected Skate GEO signature".into());
    }
    let n = r.count(4, 4, 8)?;
    let mut shapes = Vec::new();
    let mut ids = BTreeSet::new();
    let mut total = 0usize;
    for i in 0..n {
        let at = r.ptr(8 + i * 4)?;
        if at == 0 {
            continue;
        }
        let id = r.u32(at)?;
        if !ids.insert(id) {
            return Err("duplicate GEO shape id".into());
        }
        let count = r.count(at + 4, 4, at + 8)?;
        let mut units = Vec::new();
        for j in 0..count {
            let unit = r.ptr(at + 8 + j * 4)?;
            let primitive_count = r.count(unit + 48, 24, unit + 52)?;
            total += primitive_count;
            if total > MAX_ITEMS {
                return Err("GEO total primitive budget exceeded".into());
            }
            let kind = r.u32(unit)?;
            if !matches!(kind, 1..=3) {
                return Err(format!("unsupported GEO primitive kind {kind}"));
            }
            let mut triangles = Vec::with_capacity(primitive_count);
            for p in 0..primitive_count {
                triangles.push([
                    r.floats(unit + 52 + p * 24)?,
                    r.floats(unit + 60 + p * 24)?,
                    r.floats(unit + 68 + p * 24)?,
                ]);
            }
            units.push(Unit {
                offset: unit,
                kind,
                color: r.floats(unit + 4)?,
                texture_character: r.u32(unit + 20)?,
                uv_matrix: r.floats(unit + 24)?,
                triangles,
            });
        }
        shapes.push(Shape {
            id,
            offset: at,
            units,
        });
    }
    Ok(Geometry { shapes })
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Texture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub tiled: bool,
    pub endian: u32,
    pub pitch: u32,
    pub fetch_words: [u32; 6],
    pub source_offset: usize,
    pub source_bytes: usize,
    pub source_sha256: String,
    pub rgba_sha256: String,
    pub rgba: Vec<u8>,
}
#[derive(Clone, Copy)]
struct Dict {
    pointer: usize,
    size: usize,
    kind: u32,
}
pub fn parse_rx2(bytes: &[u8]) -> Result<Vec<Texture>> {
    let r = Reader(bytes);
    if r.bytes(0, 8)? != b"\x89RW4xb2\0" {
        return Err("expected Xbox 360 RW4 arena".into());
    }
    let table = r.ptr(48)?;
    let n = r.count(32, 24, table)?;
    let header = r.ptr(68)?;
    let mut dictionary = Vec::with_capacity(n);
    for i in 0..n {
        let at = table + i * 24;
        dictionary.push(Dict {
            pointer: r.ptr(at)?,
            size: r.ptr(at + 8)?,
            kind: r.u32(at + 20)?,
        });
    }
    let toc = dictionary
        .iter()
        .find(|d| d.kind == 0xeb000b)
        .ok_or("RW4 missing TOC")?
        .pointer;
    let items = toc.checked_add(r.ptr(toc + 4)?).ok_or("TOC overflow")?;
    let count = r.count(toc, 24, items)?;
    let mut result = Vec::new();
    let mut names = BTreeSet::new();
    let mut decoded_total = 0usize;
    for i in 0..count {
        let at = items + i * 24;
        let name = r.string(toc.checked_add(r.ptr(at)?).ok_or("name overflow")?)?;
        if !names.insert(name.clone()) {
            return Err("duplicate RW4 name".into());
        }
        let index = r
            .ptr(at + 20)?
            .checked_sub(1)
            .ok_or("invalid RW4 TOC index")?;
        let payload = dictionary
            .get(index)
            .ok_or("TOC payload index out of bounds")?;
        let info = dictionary
            .get(index + 1)
            .ok_or("TOC descriptor index out of bounds")?;
        if payload.kind != 0x10031 || info.kind != 0x200e8 {
            return Err(format!(
                "unrecognized texture resource types {:#x}/{:#x}",
                payload.kind, info.kind
            ));
        }
        let offset = payload
            .pointer
            .checked_add(header)
            .ok_or("payload overflow")?;
        let data = r.bytes(offset, payload.size)?;
        let mut w = [0u32; 6];
        for (j, word) in w.iter_mut().enumerate() {
            *word = r.u32(info.pointer + 28 + j * 4)?;
        }
        let width = (w[2] & 0x1fff) + 1;
        let height = ((w[2] >> 13) & 0x1fff) + 1;
        let format = w[1] & 63;
        let tiled = w[0] >> 31 != 0;
        let endian = (w[1] >> 6) & 3;
        let pitch = ((w[0] >> 22) & 0x1ff) * 32;
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or("texture size overflow")?;
        decoded_total += size;
        if decoded_total > crate::MAX_DECODED {
            return Err("decoded texture budget exceeded".into());
        }
        let rgba = decode_texture(data, width, height, format, tiled, endian, pitch)?;
        result.push(Texture {
            name,
            width,
            height,
            format,
            tiled,
            endian,
            pitch,
            fetch_words: w,
            source_offset: offset,
            source_bytes: payload.size,
            source_sha256: sha256(data),
            rgba_sha256: sha256(&rgba),
            rgba,
        });
    }
    Ok(result)
}

pub(crate) fn tiled_address(x: usize, y: usize, width: usize, log_bytes: usize) -> usize {
    let macro_part = ((x >> 5) + (y >> 5) * width.div_ceil(32)) << (log_bytes + 7);
    let micro = ((x & 7) + ((y & 14) << 2)) << log_bytes;
    let offset = macro_part + ((micro & !15) << 1) + (micro & 15) + ((y & 1) << 4);
    let address = ((offset & !511) << 3)
        + ((y & 16) << 7)
        + ((offset & 448) << 2)
        + (((((y & 8) >> 2) + (x >> 3)) & 3) << 6)
        + (offset & 63);
    address >> log_bytes
}
fn color565(v: u16) -> [u8; 4] {
    let r = ((v >> 11) & 31) as u8;
    let g = ((v >> 5) & 63) as u8;
    let b = (v & 31) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
        255,
    ]
}
/// Base mip only. Endian handling follows the encoded fetch mode, not format guesses.
pub(crate) fn decode_texture(
    data: &[u8],
    width: u32,
    height: u32,
    format: u32,
    tiled: bool,
    endian: u32,
    pitch: u32,
) -> Result<Vec<u8>> {
    let (block, bytes) = match format {
        6 => (1usize, 4usize),
        18 => (4, 8),
        19 | 20 => (4, 16),
        _ => return Err(format!("unsupported texture format {format}")),
    };
    let (w, h) = (width as usize, height as usize);
    let (bw, bh) = (w.div_ceil(block), h.div_ceil(block));
    let tiled_width =
        w.div_ceil(if block == 4 { 128 } else { 32 }) * if block == 4 { 128 } else { 32 } / block;
    let linear_pitch = (pitch as usize).max(w).div_ceil(block);
    let mut rgba = vec![0u8; w * h * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let source = if tiled {
                tiled_address(bx, by, tiled_width, bytes.ilog2() as usize)
            } else {
                by * linear_pitch + bx
            } * bytes;
            let mut b = data
                .get(source..source + bytes)
                .ok_or("texture tile exceeds payload")?
                .to_vec();
            match endian {
                0 => (),
                1 => {
                    for p in b.as_chunks_mut::<2>().0 {
                        p.swap(0, 1);
                    }
                }
                2 => {
                    for p in b.as_chunks_mut::<4>().0 {
                        p.reverse();
                    }
                }
                3 => {
                    for p in b.as_chunks_mut::<4>().0 {
                        p.swap(0, 2);
                        p.swap(1, 3);
                    }
                }
                _ => unreachable!(),
            }
            if block == 1 {
                let at = (by * w + bx) * 4;
                rgba[at..at + 4].copy_from_slice(&[b[2], b[1], b[0], b[3]]);
                continue;
            }
            let co = if format == 18 { 0 } else { 8 };
            let c0 = u16::from_le_bytes([b[co], b[co + 1]]);
            let c1 = u16::from_le_bytes([b[co + 2], b[co + 3]]);
            let mut colors = [color565(c0), color565(c1), [0, 0, 0, 255], [0, 0, 0, 255]];
            for ch in 0..3 {
                if c0 > c1 || format != 18 {
                    colors[2][ch] = ((2 * colors[0][ch] as u16 + colors[1][ch] as u16) / 3) as u8;
                    colors[3][ch] = ((colors[0][ch] as u16 + 2 * colors[1][ch] as u16) / 3) as u8;
                } else {
                    colors[2][ch] = ((colors[0][ch] as u16 + colors[1][ch] as u16) / 2) as u8;
                    colors[3] = [0; 4];
                }
            }
            let bits = u32::from_le_bytes(b[co + 4..co + 8].try_into().unwrap());
            let mut alpha = [0u8; 8];
            alpha[0] = b[0];
            alpha[1] = b[1];
            if format == 20 {
                let count = if b[0] > b[1] { 7 } else { 5 };
                for i in 1..count {
                    alpha[i + 1] =
                        (((count - i) * b[0] as usize + i * b[1] as usize) / count) as u8;
                }
                if count == 5 {
                    alpha[6] = 0;
                    alpha[7] = 255;
                }
            }
            let mut alpha_bits = 0u64;
            for (i, byte) in b[2..8].iter().enumerate() {
                alpha_bits |= (*byte as u64) << (i * 8);
            }
            for py in 0..4 {
                for px in 0..4 {
                    let (x, y) = (bx * 4 + px, by * 4 + py);
                    if x >= w || y >= h {
                        continue;
                    }
                    let p = py * 4 + px;
                    let mut color = colors[((bits >> (p * 2)) & 3) as usize];
                    if format == 19 {
                        color[3] = ((b[p / 2] >> (4 * (p % 2))) & 15) * 17;
                    }
                    if format == 20 {
                        color[3] = alpha[((alpha_bits >> (p * 3)) & 7) as usize];
                    }
                    rgba[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&color);
                }
            }
        }
    }
    Ok(rgba)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Vertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Draw {
    #[serde(default)]
    pub instance_path: String,
    #[serde(default)]
    pub source_kind: String,
    pub character: u32,
    pub shape_offset: usize,
    pub unit_offset: usize,
    pub placement_offsets: Vec<usize>,
    pub world_matrix: [f32; 6],
    pub color: [f32; 4],
    pub texture: Option<usize>,
    pub wrapped: bool,
    pub vertices: Vec<Vertex>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct UiScene {
    pub format: String,
    pub inputs_sha256: BTreeMap<String, String>,
    pub frame: u32,
    pub width: u32,
    pub height: u32,
    pub milliseconds_per_frame: u32,
    pub background_argb: u32,
    pub draws: Vec<Draw>,
    pub textures: Vec<Texture>,
    pub unresolved: Vec<String>,
    pub assumptions: Vec<String>,
    pub original_frame_parity: bool,
    #[serde(default)]
    pub nodes: Vec<DisplayNode>,
    #[serde(default)]
    pub action_blocks: Vec<ActionBlock>,
    #[serde(default)]
    pub text_layout: Vec<serde_json::Value>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ActionBlock {
    pub character: usize,
    pub frame: usize,
    pub kind: u32,
    pub control_offset: usize,
    pub action_offset: usize,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct DisplayNode {
    pub path: String,
    pub parent: String,
    pub name: Option<String>,
    pub character: u32,
    pub character_offset: usize,
    pub kind: u32,
    pub matrix: [f32; 6],
    pub color: [f32; 4],
    pub placement_offsets: Vec<usize>,
    pub text: Option<TextField>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct TextField {
    pub bounds: [f32; 4],
    pub font_character: u32,
    pub font_family: String,
    pub alignment: u32,
    pub color_argb: u32,
    pub height: f32,
    pub read_only: bool,
    pub multiline: bool,
    pub word_wrap: bool,
    pub initial_text: String,
    pub variable: String,
}
#[derive(Clone)]
struct Placement {
    character: u32,
    matrix: [f32; 6],
    color: [f32; 4],
    offsets: Vec<usize>,
    name: Option<String>,
    path: String,
    parent: String,
}
pub(crate) fn transform(m: [f32; 6], p: [f32; 2]) -> [f32; 2] {
    [
        m[0] * p[0] + m[2] * p[1] + m[4],
        m[1] * p[0] + m[3] * p[1] + m[5],
    ]
}
fn compose(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}
struct Apt<'a> {
    r: Reader<'a>,
    characters: Vec<usize>,
    geometry: Geometry,
    visited: usize,
}
impl Apt<'_> {
    fn display(
        &self,
        character: usize,
        through: u32,
        scene: &mut UiScene,
    ) -> Result<BTreeMap<u32, Placement>> {
        let r = &self.r;
        let body = character + 16;
        let table = r.ptr(body + 4)?;
        let frames = r.count(body, 8, table)?;
        if through as usize >= frames {
            return Err("APT frame out of range".into());
        }
        let mut display = BTreeMap::new();
        let mut controls_visited = 0usize;
        for frame in 0..=through as usize {
            let at = table + frame * 8;
            let controls = r.ptr(at + 4)?;
            let count = r.count(at, 4, controls)?;
            controls_visited += count;
            if controls_visited > MAX_ITEMS {
                return Err("APT total control budget exceeded".into());
            }
            for i in 0..count {
                let c = r.ptr(controls + i * 4)?;
                if c == 0 {
                    continue;
                }
                match r.u32(c)? {
                    3 | 9 => {
                        let flags = r.u32(c + 4)?;
                        let depth = r.u32(c + 8)?;
                        if flags & 1 == 0 {
                            display.remove(&depth);
                        }
                        if flags & 1 != 0 && !display.contains_key(&depth) {
                            return Err("APT move to empty depth".into());
                        }
                        let p = display.entry(depth).or_insert(Placement {
                            character: u32::MAX,
                            matrix: IDENTITY,
                            color: [1.; 4],
                            offsets: Vec::new(),
                            name: None,
                            path: format!("@depth{depth}"),
                            parent: String::new(),
                        });
                        if flags & 2 != 0 {
                            p.character = r.u32(c + 12)?;
                        }
                        if flags & 4 != 0 {
                            p.matrix = r.floats(c + 16)?;
                        }
                        if flags & 8 != 0 {
                            let color = r.bytes(c + 40, 8)?;
                            if color[4..].iter().any(|v| *v != 0) {
                                return Err("APT additive color transform unsupported".into());
                            }
                            p.color = [
                                color[1] as f32 / 255.,
                                color[2] as f32 / 255.,
                                color[3] as f32 / 255.,
                                color[0] as f32 / 255.,
                            ];
                        }
                        if flags & 0x20 != 0 {
                            let name = r.string(r.ptr(c + 52)?)?;
                            if name.is_empty() || name.contains('/') {
                                return Err("unsupported empty/slash APT instance name".into());
                            }
                            p.path = name.clone();
                            p.name = Some(name);
                        }
                        if flags & 0xc0 != 0 {
                            return Err("APT clip depth/actions require semantic recovery".into());
                        }
                        if r.u32(c)? == 9 && (r.u32(c + 64)? != 0 || r.u32(c + 68)? != 0) {
                            return Err("APT blend/filter unsupported".into());
                        }
                        p.offsets.push(c);
                    }
                    4 | 11 => {
                        display.remove(&r.u32(c + 4)?);
                    }
                    5 => {
                        scene.background_argb = r.u32(c + 4)?;
                    }
                    2 => (),
                    kind => {
                        if matches!(kind, 1 | 8) {
                            let action_offset = r.ptr(c + if kind == 8 { 8 } else { 4 })?;
                            scene.action_blocks.push(ActionBlock {
                                character,
                                frame,
                                kind,
                                control_offset: c,
                                action_offset,
                            });
                        }
                        scene.unresolved.push(format!("character at {character:#x} frame {frame}: control kind {kind} at {c:#x} is not executed"));
                    }
                }
            }
        }
        Ok(display)
    }
    fn visit(
        &mut self,
        placement: Placement,
        frame: u32,
        stack: &mut Vec<u32>,
        scene: &mut UiScene,
    ) -> Result<()> {
        let Placement {
            character: id,
            matrix,
            color,
            offsets,
            name,
            path,
            parent,
        } = placement;
        self.visited += 1;
        if self.visited > MAX_ITEMS || stack.len() > 64 || stack.contains(&id) {
            return Err("APT graph budget/cycle".into());
        }
        let at = *self
            .characters
            .get(id as usize)
            .ok_or("APT character id out of bounds")?;
        if at == 0 {
            scene
                .unresolved
                .push(format!("imported/absent character {id}"));
            return Ok(());
        }
        let kind = self.r.u32(at)?;
        let text = if kind == 2 {
            let body = at + 16;
            let font_character = self.r.u32(body + 16)?;
            let font_at = *self
                .characters
                .get(font_character as usize)
                .ok_or("font character outside table")?;
            if font_at == 0 || self.r.u32(font_at)? != 3 {
                return Err("text font is not a local font character".into());
            }
            Some(TextField {
                bounds: self.r.floats(body)?,
                font_character,
                font_family: self.r.string(self.r.ptr(font_at + 16)?)?,
                alignment: self.r.u32(body + 20)?,
                color_argb: self.r.u32(body + 24)?,
                height: self.r.float(body + 28)?,
                read_only: self.r.u32(body + 32)? != 0,
                multiline: self.r.u32(body + 36)? != 0,
                word_wrap: self.r.u32(body + 40)? != 0,
                initial_text: self.r.string(self.r.ptr(body + 44)?)?,
                variable: self.r.string(self.r.ptr(body + 48)?)?,
            })
        } else {
            None
        };
        scene.nodes.push(DisplayNode {
            path: path.clone(),
            parent,
            name,
            character: id,
            character_offset: at,
            kind,
            matrix,
            color,
            placement_offsets: offsets.clone(),
            text,
        });
        match kind {
            1 => {
                let shape = self
                    .geometry
                    .shapes
                    .iter()
                    .find(|s| s.id == id)
                    .ok_or("APT shape has no GEO")?;
                for unit in &shape.units {
                    let texture = if unit.kind >= 2 {
                        let bitmap = *self
                            .characters
                            .get(unit.texture_character as usize)
                            .ok_or("bitmap character out of bounds")?;
                        if bitmap == 0 || self.r.u32(bitmap)? != 7 {
                            return Err("GEO texture id is not a local bitmap".into());
                        }
                        let texture_id = self.r.u32(bitmap + 16)?;
                        let expected = format!("{texture_id}.Texture");
                        let matches: Vec<_> = scene
                            .textures
                            .iter()
                            .enumerate()
                            .filter(|(_, t)| {
                                t.name.rsplit(['\\', '/']).next() == Some(expected.as_str())
                            })
                            .collect();
                        if matches.len() != 1 {
                            return Err("bitmap texture mapping is not unique".into());
                        }
                        Some(matches[0].0)
                    } else {
                        None
                    };
                    let mut vertices = Vec::new();
                    for tri in &unit.triangles {
                        for &point in tri {
                            let uv = transform(unit.uv_matrix, point);
                            vertices.push(Vertex {
                                position: transform(matrix, point),
                                uv: if let Some(t) = texture {
                                    [
                                        uv[0] / scene.textures[t].width as f32,
                                        uv[1] / scene.textures[t].height as f32,
                                    ]
                                } else {
                                    [0.; 2]
                                },
                            });
                        }
                    }
                    let mut final_color = unit.color;
                    for i in 0..4 {
                        final_color[i] *= color[i];
                    }
                    scene.draws.push(Draw {
                        instance_path: path.clone(),
                        source_kind: "GEO".into(),
                        character: id,
                        shape_offset: shape.offset,
                        unit_offset: unit.offset,
                        placement_offsets: offsets.clone(),
                        world_matrix: matrix,
                        color: final_color,
                        texture,
                        wrapped: unit.kind == 3,
                        vertices,
                    });
                }
            }
            5 | 9 => {
                let count = self.r.u32(at + 16)?;
                if count == 0 {
                    return Ok(());
                }
                let actual_frame = if stack.is_empty() {
                    frame
                } else if count == 1 {
                    0
                } else {
                    scene.unresolved.push(format!(
                        "multi-frame child {id} has no captured playback state"
                    ));
                    return Ok(());
                };
                let display = self.display(at, actual_frame, scene)?;
                stack.push(id);
                for p in display.into_values() {
                    let mut combined = color;
                    for (value, local) in combined.iter_mut().zip(p.color) {
                        *value *= local;
                    }
                    let mut source = offsets.clone();
                    source.extend(p.offsets);
                    self.visit(
                        Placement {
                            character: p.character,
                            matrix: compose(matrix, p.matrix),
                            color: combined,
                            offsets: source,
                            name: p.name,
                            path: format!("{path}/{}", p.path),
                            parent: path.clone(),
                        },
                        0,
                        stack,
                        scene,
                    )?;
                }
                stack.pop();
            }
            _ => {
                scene.unresolved.push(format!("character {id} kind {kind}: no native semantic implementation (text/localization/scripts are not approximated)"));
            }
        }
        Ok(())
    }
}
pub fn recover_ui(
    apt: &[u8],
    constants: &[u8],
    geo: &[u8],
    rx2: &[u8],
    frame: u32,
) -> Result<UiScene> {
    recover_structure(
        apt,
        constants,
        parse_geo(geo)?,
        parse_rx2(rx2)?,
        frame,
        BTreeMap::from([
            ("apt".into(), sha256(apt)),
            ("const".into(), sha256(constants)),
            ("geo".into(), sha256(geo)),
            ("rx2".into(), sha256(rx2)),
        ]),
    )
}

/// Recover a script-only movie. Any referenced geometry fails instead of using
/// invented assets; this function cannot produce a renderable placeholder pass.
pub fn recover_script_movie(apt: &[u8], constants: &[u8]) -> Result<UiScene> {
    let mut scene = recover_structure(
        apt,
        constants,
        Geometry { shapes: vec![] },
        vec![],
        0,
        BTreeMap::from([
            ("apt".into(), sha256(apt)),
            ("const".into(), sha256(constants)),
        ]),
    )?;
    if !scene.draws.is_empty() || scene.nodes.iter().any(|n| n.text.is_some()) {
        return Err("script-only movie contains drawable content".into());
    }
    scene.format = "skate2-script-only-movie-v1".into();
    scene.assumptions=vec!["Script-only root movie; no graphics resources or native lifecycle callbacks are synthesized.".into()];
    Ok(scene)
}

fn recover_structure(
    apt: &[u8],
    constants: &[u8],
    geometry: Geometry,
    textures: Vec<Texture>,
    frame: u32,
    inputs_sha256: BTreeMap<String, String>,
) -> Result<UiScene> {
    let r = Reader(apt);
    let c = Reader(constants);
    if !r.bytes(0, 16)?.starts_with(b"Apt Data:")
        || !c.bytes(0, 20)?.starts_with(b"Apt constant file")
    {
        return Err("expected APT/CONST signatures".into());
    }
    let root = c.ptr(20)?;
    if r.u32(root)? != 9 {
        return Err("APT root is not animation".into());
    }
    let body = root + 16;
    let table = r.ptr(body + 16)?;
    let count = r.count(body + 12, 4, table)?;
    let mut characters = Vec::with_capacity(count);
    for i in 0..count {
        characters.push(r.ptr(table + i * 4)?);
    }
    if characters.first() != Some(&root) {
        return Err("APT root character table mismatch".into());
    }
    let width = r.u32(body + 20)?;
    let height = r.u32(body + 24)?;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err("invalid APT stage dimensions".into());
    }
    let mut scene=UiScene{format:"skate2-ui-asset-pass-v1".into(),inputs_sha256,frame,width,height,milliseconds_per_frame:r.u32(body+28)?,background_argb:0,draws:Vec::new(),textures,unresolved:Vec::new(),assumptions:vec!["Explicit authored root frame selected by researcher; runtime ActionScript state is not captured.".into(),"Alpha blend/sampling implementation is experimental pending APT native draw capture; recovered material/font states are not assumed to be APT states.".into(),"APT stage background is used for offscreen asset inspection; original game framebuffer composition is unproven.".into()],original_frame_parity:false,nodes:Vec::new(),action_blocks:Vec::new(),text_layout:Vec::new()};
    Apt {
        r,
        characters,
        geometry,
        visited: 0,
    }
    .visit(
        Placement {
            character: 0,
            matrix: IDENTITY,
            color: [1.; 4],
            offsets: Vec::new(),
            name: None,
            path: String::new(),
            parent: String::new(),
        },
        frame,
        &mut Vec::new(),
        &mut scene,
    )?;
    Ok(scene)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_binary_rejects_truncation_nonfinite_and_counts() {
        assert!(parse_geo(b"Sk8\0\xff\xff\xff\xff").is_err());
        assert!(Reader(&f32::NAN.to_bits().to_be_bytes()).float(0).is_err());
        assert!(parse_rx2(b"\x89RW4xb2\0").is_err());
        assert!(parse_geo(b"Sk8\0\0\0\0\0").unwrap().shapes.is_empty());
    }
    #[test]
    fn bc1_transparency_and_endian_modes() {
        let block = [0, 0, 255, 255, 255, 255, 255, 255];
        assert_eq!(
            decode_texture(&block, 4, 4, 18, false, 0, 4).unwrap(),
            vec![0; 64]
        );
        let pixel = [1, 2, 3, 4];
        assert_eq!(
            decode_texture(&pixel, 1, 1, 6, false, 0, 1).unwrap(),
            [3, 2, 1, 4]
        );
        assert_eq!(
            decode_texture(&pixel, 1, 1, 6, false, 2, 1).unwrap(),
            [2, 3, 4, 1]
        );
        assert!(decode_texture(&pixel, 4, 4, 20, true, 1, 128).is_err());
    }
    #[test]
    fn matrix_composition_preserves_authored_order() {
        let a = [2., 0., 0., 3., 10., 20.];
        let b = [1., 0., 0., 1., 4., 5.];
        let p = [6., 7.];
        assert_eq!(transform(compose(a, b), p), transform(a, transform(b, p)));
    }
}

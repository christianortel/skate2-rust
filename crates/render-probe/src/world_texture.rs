//! Owned base-level world texture resources with encoded fetch channel selection.
//!
//! Fetch bitfields and packed-base placement are documented by the Xenia
//! texture-layout research (licenses/Xenia-BSD-3-Clause.txt). No emulator code
//! is linked or executed. Tiling/BC primitives reuse the attributed UI decoder.
//! This establishes resource bytes, not shader sampling or material selection.
use crate::{MAX_DECODED, Result, sha256, ui_assets, world_stream::OwnedResource};
use serde::Serialize;
use std::collections::BTreeSet;

fn slice(b: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    b.get(at..at.checked_add(n).ok_or("texture extent overflow")?)
        .ok_or_else(|| format!("texture extent outside resource: {at:#x}+{n}"))
}
fn word(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(slice(b, at, 4)?.try_into().unwrap()))
}
fn string(b: &[u8], at: usize) -> Result<String> {
    let tail = b.get(at..).ok_or("texture name outside TOC")?;
    let n = tail
        .iter()
        .take(4097)
        .position(|b| *b == 0)
        .ok_or("texture name lacks bounded terminator")?;
    Ok(std::str::from_utf8(&tail[..n])
        .map_err(|_| "texture name is not UTF-8")?
        .to_owned())
}

#[derive(Clone, Debug, Serialize)]
pub struct FetchLayout {
    pub words: [u32; 6],
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub tiled: bool,
    pub endian: u32,
    pub pitch_texels: u32,
    pub swizzle: [u8; 4],
    pub packed_mips: bool,
    /// Base mip location within the packed tile, in texels.
    pub base_origin: [u32; 2],
}

impl FetchLayout {
    /// Bounded unsigned-normalized 2D base levels only. The shader may override
    /// filtering and LOD; those operations are deliberately not represented by
    /// these decoded bytes. Serialized resource addresses have not been fixed up.
    pub fn parse(words: [u32; 6]) -> Result<Self> {
        if words[0] & 3 != 2
            || (words[0] >> 2) & 255 != 0
            || words[1] & (1 << 10) != 0
            || words[1] >> 12 != 0
            || words[2] >> 26 != 0
            || words[3] & 1 != 0
            || (words[3] >> 13) & 63 != 0
            || words[3] >> 31 != 0
            || (words[5] >> 9) & 3 != 1
        {
            return Err("unsupported world texture type/dimension/sign/address/number mode".into());
        }
        let width = (words[2] & 8191) + 1;
        let height = ((words[2] >> 13) & 8191) + 1;
        let format = words[1] & 63;
        if !matches!(format, 4 | 6 | 18..=20) {
            return Err(format!("unsupported world texture format {format}"));
        }
        let pitch_texels = ((words[0] >> 22) & 511) * 32;
        if pitch_texels < width {
            return Err("world texture pitch is smaller than width".into());
        }
        let swizzle = std::array::from_fn(|i| ((words[3] >> (1 + i * 3)) & 7) as u8);
        if swizzle.iter().any(|s| *s > 5) {
            return Err("unsupported world texture channel selector".into());
        }
        let packed_mips = words[5] & (1 << 11) != 0;
        let base_origin = if packed_mips && width.min(height) <= 16 {
            // Base level is the first member of its packed tail. Width/height
            // compare rounded powers of two, matching the encoded tile layout.
            if width.next_power_of_two() > height.next_power_of_two() {
                [0, 16]
            } else {
                [16, 0]
            }
        } else {
            [0, 0]
        };
        Ok(Self {
            words,
            width,
            height,
            format,
            tiled: words[0] >> 31 != 0,
            endian: (words[1] >> 6) & 3,
            pitch_texels,
            swizzle,
            packed_mips,
            base_origin,
        })
    }

    fn block(&self) -> (usize, usize) {
        match self.format {
            4 => (1, 2),
            6 => (1, 4),
            18 => (4, 8),
            19 | 20 => (4, 16),
            _ => unreachable!(),
        }
    }

    /// Return RGBA8 channel codes after fetch swizzle. No gamma conversion,
    /// filtering, mip choice, exposure, lighting or material fallback is applied.
    pub fn decode_base(&self, data: &[u8]) -> Result<Vec<u8>> {
        // Fields are public for evidence; prevent a caller mutating them into a
        // layout inconsistent with the validated descriptor.
        let parsed = Self::parse(self.words)?;
        if self.width != parsed.width
            || self.height != parsed.height
            || self.format != parsed.format
            || self.tiled != parsed.tiled
            || self.endian != parsed.endian
            || self.pitch_texels != parsed.pitch_texels
            || self.swizzle != parsed.swizzle
            || self.packed_mips != parsed.packed_mips
            || self.base_origin != parsed.base_origin
        {
            return Err("world texture layout differs from encoded descriptor".into());
        }
        let (block, bytes) = self.block();
        let width = self.width as usize;
        let height = self.height as usize;
        let size = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or("world texture output overflow")?;
        if size > MAX_DECODED || data.len() > MAX_DECODED {
            return Err("world texture budget exceeded".into());
        }
        let bw = width.div_ceil(block);
        let bh = height.div_ceil(block);
        let stride = (self.pitch_texels as usize).div_ceil(block).div_ceil(32) * 32;
        let ox = self.base_origin[0] as usize / block;
        let oy = self.base_origin[1] as usize / block;
        if ox + bw > stride {
            return Err("packed base exceeds encoded row pitch".into());
        }
        let mut linear = vec![0u8; bw * bh * bytes];
        let swap = [0usize, 1, 3, 2][self.endian as usize];
        for y in 0..bh {
            for x in 0..bw {
                let source = if self.tiled {
                    ui_assets::tiled_address(x + ox, y + oy, stride, bytes.ilog2() as usize)
                } else {
                    (y + oy) * stride + x + ox
                } * bytes;
                for i in 0..bytes {
                    linear[(y * bw + x) * bytes + i] = *data
                        .get((source + i) ^ swap)
                        .ok_or("world texture base exceeds payload")?;
                }
            }
        }
        let mut rgba = if self.format == 4 {
            let mut output = Vec::with_capacity(size);
            for p in linear.as_chunks::<2>().0 {
                let v = u16::from_le_bytes(*p);
                let r = (v & 31) as u8;
                let g = ((v >> 5) & 63) as u8;
                let b = ((v >> 11) & 31) as u8;
                let b = (b << 3) | (b >> 2);
                // Three-component fetches replicate the final source channel.
                output.extend_from_slice(&[(r << 3) | (r >> 2), (g << 2) | (g >> 4), b, b]);
            }
            output
        } else {
            let mut output = ui_assets::decode_texture(
                &linear,
                self.width,
                self.height,
                self.format,
                false,
                0,
                self.width,
            )?;
            if self.format == 6 {
                // The older UI decoder emits BGRA data as canonical RGBA.
                // Here source components must stay XYZW until fetch swizzle.
                for pixel in output.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            output
        };
        for pixel in rgba.as_chunks_mut::<4>().0 {
            if matches!(self.format, 18..=20) && self.words[5] & 4 != 0 {
                pixel[3] = 255;
            }
            let values = [pixel[0], pixel[1], pixel[2], pixel[3], 0, 255];
            *pixel = self.swizzle.map(|s| values[s as usize]);
        }
        Ok(rgba)
    }
}

#[derive(Debug, Serialize)]
pub struct OwnedWorldTexture {
    pub arena_id: String,
    pub arena_sha256: String,
    pub guid: String,
    pub name: String,
    pub dictionary_index: usize,
    pub payload_dictionary_index: usize,
    pub payload_offset: usize,
    pub payload_bytes: usize,
    pub payload_sha256: String,
    pub layout: FetchLayout,
    pub rgba_sha256: String,
    #[serde(skip_serializing)]
    pub rgba: Vec<u8>,
}

/// Decode texture-only RW4 resources. Exact TOC identities and descriptor/payload
/// references remain attached to owned bytes; no name or GUID bit is normalized.
pub fn decode(resource: &OwnedResource) -> Result<Vec<OwnedWorldTexture>> {
    if resource.arena.len() > MAX_DECODED {
        return Err("world texture arena budget exceeded".into());
    }
    let summary = crate::world_stream::summarize(resource)?;
    let h = slice(&resource.arena, 0, resource.header_bytes)?;
    let table = word(h, 48)? as usize;
    let mut output = Vec::new();
    let mut used = BTreeSet::new();
    let mut total = 0usize;
    let toc_index = summary
        .dictionary_types
        .iter()
        .position(|t| *t == 0xeb000b)
        .ok_or("texture TOC missing")?;
    let toc_at = table + toc_index * 24;
    let toc = slice(h, word(h, toc_at)? as usize, word(h, toc_at + 8)? as usize)?;
    let rows = word(toc, 4)? as usize;
    slice(toc, rows, summary.objects.len() * 24)?;
    for (i, object) in summary.objects.iter().enumerate() {
        let index = object
            .dictionary_index
            .ok_or("texture TOC reference unresolved")?;
        if object.type_id != Some(0x200e8)
            || index == 0
            || summary.dictionary_types[index - 1] != 0x10031
        {
            return Err("world texture TOC resource types unsupported".into());
        }
        if !used.insert(index) {
            return Err("duplicate world texture descriptor reference".into());
        }
        let at = table + index * 24;
        let descriptor = slice(h, word(h, at)? as usize, word(h, at + 8)? as usize)?;
        if descriptor.len() != 52 {
            return Err("unsupported world texture descriptor extent".into());
        }
        let mut words = [0u32; 6];
        for (j, value) in words.iter_mut().enumerate() {
            *value = word(descriptor, 28 + j * 4)?;
        }
        let layout = FetchLayout::parse(words)?;
        total = total
            .checked_add(layout.width as usize * layout.height as usize * 4)
            .ok_or("world texture total overflow")?;
        if total > MAX_DECODED {
            return Err("world texture aggregate budget exceeded".into());
        }
        let payload_at = table + (index - 1) * 24;
        let offset = word(h, payload_at)? as usize;
        let size = word(h, payload_at + 8)? as usize;
        let payload = slice(
            slice(
                &resource.arena,
                resource.header_bytes,
                resource.storage_bytes,
            )?,
            offset,
            size,
        )?;
        let row = rows + i * 24;
        if string(toc, word(toc, row)? as usize)? != object.name {
            return Err("world texture TOC identity mismatch".into());
        }
        let rgba = layout.decode_base(payload)?;
        output.push(OwnedWorldTexture {
            arena_id: summary.id.clone(),
            arena_sha256: summary.arena_sha256.clone(),
            guid: object.guid.clone(),
            name: object.name.clone(),
            dictionary_index: index,
            payload_dictionary_index: index - 1,
            payload_offset: resource.header_bytes + offset,
            payload_bytes: size,
            payload_sha256: sha256(payload),
            layout,
            rgba_sha256: sha256(&rgba),
            rgba,
        });
    }
    if output.is_empty() {
        return Err("world texture arena has no textures".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout(
        width: u32,
        height: u32,
        format: u32,
        tiled: bool,
        endian: u32,
        packed: bool,
        swizzle: [u32; 4],
    ) -> FetchLayout {
        let channels = swizzle
            .into_iter()
            .enumerate()
            .fold(0, |v, (i, s)| v | (s << (1 + i * 3)));
        FetchLayout::parse([
            2 | (width.div_ceil(32) << 22) | ((tiled as u32) << 31),
            format | (endian << 6),
            (width - 1) | ((height - 1) << 13),
            channels,
            0,
            0x200 | ((packed as u32) << 11),
        ])
        .unwrap()
    }

    #[test]
    fn rgb565_all_values_follow_encoded_source_channels() {
        let l = layout(256, 256, 4, false, 0, false, [0, 1, 2, 5]);
        let data: Vec<_> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
        let rgba = l.decode_base(&data).unwrap();
        for (value, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
            // Independent channel multiplication/rounding oracle for bit replication.
            let expand = |v: usize, n: usize| ((v * 255 + n / 2) / n) as u8;
            // Bit replication differs by one from nearest normalized conversion
            // for some values; the resource byte convention is exact replication.
            let r = value & 31;
            let g = (value >> 5) & 63;
            let b = value >> 11;
            assert_eq!(
                *pixel,
                [
                    (r * 8 + r / 4) as u8,
                    (g * 4 + g / 16) as u8,
                    (b * 8 + b / 4) as u8,
                    255
                ]
            );
            assert!((i16::from(pixel[0]) - i16::from(expand(r, 31))).abs() <= 1);
        }
    }

    #[test]
    fn endian_swaps_cross_16_bit_pixels_and_fetch_constants() {
        for endian in 0..4 {
            let l = layout(2, 1, 4, false, endian, false, [2, 1, 0, 5]);
            let mut data = vec![0u8; 4];
            for (i, value) in [31u16, 0xf800]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .enumerate()
            {
                data[i ^ [0, 1, 3, 2][endian as usize]] = value;
            }
            assert_eq!(
                l.decode_base(&data).unwrap(),
                [0, 0, 255, 255, 255, 0, 0, 255]
            );
        }
        let l = layout(1, 1, 6, false, 0, false, [2, 1, 0, 3]);
        assert_eq!(l.decode_base(&[1, 2, 3, 4]).unwrap(), [3, 2, 1, 4]);
        let l = layout(1, 1, 6, false, 0, false, [5, 4, 1, 1]);
        assert_eq!(l.decode_base(&[1, 2, 3, 4]).unwrap(), [255, 0, 2, 2]);
    }

    #[test]
    fn packed_base_uses_authored_offset_and_full_pitch() {
        for (width, height, origin) in [(8, 8, [16, 0]), (64, 8, [0, 16]), (8, 64, [16, 0])] {
            let l = layout(width, height, 4, true, 1, true, [0, 1, 2, 5]);
            assert_eq!(l.base_origin, origin);
            let mut data = vec![0u8; 16384];
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let address = ui_assets::tiled_address(
                        x + origin[0] as usize,
                        y + origin[1] as usize,
                        l.pitch_texels as usize,
                        1,
                    ) * 2;
                    let value = ((x + y * width as usize) & 0xffff) as u16;
                    data[address..address + 2].copy_from_slice(&value.to_be_bytes());
                }
            }
            let rgba = l.decode_base(&data).unwrap();
            for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                let value = i as u16;
                assert_eq!(pixel[0], ((value & 31) * 8 + (value & 31) / 4) as u8);
            }
        }
        let mut l = layout(64, 64, 4, true, 0, false, [0, 1, 2, 5]);
        l.words[0] = (l.words[0] & !(511 << 22)) | (4 << 22);
        let l = FetchLayout::parse(l.words).unwrap();
        let mut data = vec![0; 32768];
        let address = ui_assets::tiled_address(0, 32, 128, 1) * 2;
        data[address..address + 2].copy_from_slice(&31u16.to_le_bytes());
        let rgba = l.decode_base(&data).unwrap();
        assert_eq!(&rgba[32 * 64 * 4..32 * 64 * 4 + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn reject_unrepresented_fetch_modes_and_missing_bytes() {
        let base = layout(32, 32, 4, true, 1, false, [0, 1, 2, 5]);
        for (word, mask) in [
            (0, 4),
            (1, 1 << 10),
            (1, 1 << 12),
            (2, 1 << 26),
            (3, 1),
            (3, 1 << 13),
            (3, 1 << 31),
            (5, 1 << 10),
        ] {
            let mut words = base.words;
            words[word] |= mask;
            assert!(FetchLayout::parse(words).is_err(), "{word}:{mask:x}");
        }
        let mut words = base.words;
        words[3] |= 6 << 1;
        assert!(FetchLayout::parse(words).is_err());
        assert!(base.decode_base(&[]).is_err());
        let mut changed = base.clone();
        changed.width = 1;
        assert!(changed.decode_base(&[0; 4096]).is_err());
        let mut words = base.words;
        words[0] &= !(511 << 22);
        assert!(FetchLayout::parse(words).is_err());
    }

    #[test]
    fn compressed_alpha_and_channel_selection_are_kept_separate() {
        // One BC1 transparent block, one BC2 block with alternating alpha,
        // one BC3 block selecting its first alpha endpoint.
        let bc1 = [0, 0, 255, 255, 255, 255, 255, 255];
        let mut l = layout(4, 4, 18, false, 0, false, [0, 1, 2, 3]);
        assert_eq!(l.decode_base(&bc1).unwrap(), vec![0; 64]);
        l.words[5] |= 4;
        assert_eq!(l.decode_base(&bc1).unwrap(), [0, 0, 0, 255].repeat(16));
        let mut block = [0u8; 16];
        block[..8].fill(0xf0);
        block[8..10].copy_from_slice(&0xf800u16.to_le_bytes());
        let l = layout(4, 4, 19, false, 0, false, [2, 1, 0, 3]);
        assert_eq!(
            l.decode_base(&block).unwrap(),
            [0, 0, 255, 0, 0, 0, 255, 255].repeat(8)
        );
        block[..8].fill(0);
        block[0] = 37;
        block[1] = 19;
        let l = layout(4, 4, 20, false, 0, false, [0, 1, 2, 3]);
        assert_eq!(l.decode_base(&block).unwrap(), [255, 0, 0, 37].repeat(16));
    }

    fn resource() -> OwnedResource {
        let mut b = vec![0u8; 640];
        b[..8].copy_from_slice(b"\x89RW4xb2\0");
        let mut set = |at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_be_bytes());
        for (at, v) in [
            (32, 3),
            (48, 128),
            (68, 512),
            (128, 0),
            (136, 128),
            (148, 0x10031),
            (152, 256),
            (160, 52),
            (172, 0x200e8),
            (176, 320),
            (184, 128),
            (196, 0xeb000b),
            (320, 1),
            (324, 8),
            (328, 40),
            (336, 0x11223344),
            (340, 0x55667788),
            (348, 1),
        ] {
            set(at, v);
        }
        let l = layout(2, 1, 4, false, 1, false, [0, 1, 2, 5]);
        for (i, w) in l.words.into_iter().enumerate() {
            set(284 + i * 4, w);
        }
        b[360..378].copy_from_slice(b"synthetic.Texture\0");
        b[512..516].copy_from_slice(&[0, 31, 0xf8, 0]);
        OwnedResource {
            id: 7,
            stream_header_word: 0x0500_0000,
            record_offset: 0,
            stored_bytes: 640,
            header_bytes: 512,
            storage_bytes: 128,
            arena: b,
        }
    }

    #[test]
    fn owns_checked_resource_identity_and_rejects_broken_dictionary() {
        let r = resource();
        let t = decode(&r).unwrap().remove(0);
        assert_eq!(t.guid, "1122334455667788");
        assert_eq!(t.name, "synthetic.Texture");
        assert_eq!(t.dictionary_index, 1);
        assert_eq!(t.payload_offset, 512);
        assert_eq!(t.rgba, [255, 0, 0, 255, 0, 0, 255, 255]);
        for (at, v) in [
            (128, 129),
            (136, 129),
            (160, 51),
            (172, 0xeb0023),
            (328, 128),
            (348, 0x800001),
        ] {
            let mut r = resource();
            r.arena[at..at + 4].copy_from_slice(&u32::to_be_bytes(v));
            assert!(decode(&r).is_err(), "{at}:{v}");
        }
        let mut r = resource();
        r.header_bytes = 511;
        assert!(decode(&r).is_err());
        let mut r = resource();
        r.arena.truncate(513);
        assert!(decode(&r).is_err());
    }
}

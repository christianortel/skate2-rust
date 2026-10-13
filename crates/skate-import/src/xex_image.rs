//! Direct, bounded extraction of the one supported retail XEX revision.
//! No emulator, C++ loader, subprocess, import patching, or fixed host mapping.
use crate::{Result, be16, be32, digest, inspect_mapped_image, range, verify_xex};
use aes::{
    Aes128,
    cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray},
};
use lzxd::{Lzxd, WindowSize};
use serde::Serialize;
use sha1::{Digest, Sha1};

const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const XEX_PAGE_BYTES: usize = 65536;
const LZX_CHUNK_BYTES: usize = 32768;
// Public retail format key documented by the Xenia/ReXGlue XEX loader.
// This is not an account credential. Derived per-image keys are never reported.
const RETAIL_FORMAT_KEY: [u8; 16] = [
    0x20, 0xb1, 0x85, 0xa5, 0x9d, 0x28, 0xfd, 0xc3, 0x40, 0x58, 0x3f, 0xbb, 0x08, 0x96, 0xbf, 0x91,
];

#[derive(Debug, Serialize)]
pub struct ExtractionInfo {
    pub source_sha256: String,
    pub image_sha256: String,
    pub load_address: u32,
    pub image_bytes: usize,
    pub page_descriptors: usize,
    pub raw_page_sha1_matches: usize,
    pub raw_page_sha1_mismatch_indices: Vec<usize>,
    pub page_digest_semantics_verified: bool,
    pub compressed_blocks_verified: usize,
    pub lzx_chunks: usize,
    pub payload_padding_bytes: usize,
    pub block_padding_bytes: usize,
    pub import_fixups_applied: bool,
    pub implementation: &'static str,
}

fn cbc_decrypt(key: &[u8; 16], iv: [u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>> {
    if !ciphertext.len().is_multiple_of(16) {
        return Err("AES-CBC input length is not a multiple of 16".into());
    }
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut previous = iv;
    let mut output = Vec::with_capacity(ciphertext.len());
    for bytes in ciphertext.as_chunks::<16>().0 {
        let mut block = GenericArray::clone_from_slice(bytes);
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            output.push(block[i] ^ previous[i]);
        }
        previous.copy_from_slice(bytes);
    }
    Ok(output)
}

struct Deblocked<'a> {
    chunks: Vec<&'a [u8]>,
    blocks: usize,
    tail_padding: usize,
    block_padding: usize,
}

/// Validate the complete authenticated compressed chain before decompression.
/// SHA-1 is part of the legacy file format, not a modern trust recommendation;
/// the complete input must first match the pinned SHA-256 revision.
fn deblock<'a>(
    payload: &'a [u8],
    first_size: usize,
    first_hash: [u8; 20],
    image_size: usize,
    original_payload: &[u8],
) -> Result<Deblocked<'a>> {
    if original_payload.len() != payload.len() {
        return Err("payload length changed during decryption".into());
    }
    let mut offset = 0usize;
    let mut size = first_size;
    let mut expected = first_hash;
    let mut chunks = Vec::new();
    let mut blocks = 0;
    let mut block_padding = 0;
    while size != 0 {
        if size < 26 {
            return Err("compressed block too small for header and terminator".into());
        }
        let block = range(payload, offset, size)?;
        if Sha1::digest(block).as_slice() != expected {
            return Err(format!("compressed SHA-1 block mismatch at block {blocks}").into());
        }
        let next_size = be32(block, 0)? as usize;
        let next_hash: [u8; 20] = range(block, 4, 20)?.try_into()?;
        let mut cursor = 24usize;
        loop {
            let compressed = be16(block, cursor)? as usize;
            cursor += 2;
            if compressed == 0 {
                break;
            }
            let chunk = range(block, cursor, compressed)?;
            cursor = cursor
                .checked_add(compressed)
                .ok_or("chunk offset overflow")?;
            if chunks.len() >= image_size.div_ceil(LZX_CHUNK_BYTES) {
                return Err("too many LZX chunks for declared output".into());
            }
            chunks.push(chunk);
        }
        let padding = &block[cursor..];
        if padding.iter().any(|&v| v != 0) {
            return Err("nonzero compressed block padding is unsupported".into());
        }
        block_padding += padding.len();
        offset = offset
            .checked_add(size)
            .ok_or("compressed chain overflow")?;
        blocks += 1;
        size = next_size;
        expected = next_hash;
        if size == 0 && expected != [0; 20] {
            return Err("nonzero terminal compressed-block digest".into());
        }
    }
    if chunks.len() != image_size.div_ceil(LZX_CHUNK_BYTES) {
        return Err("LZX chunk count does not cover declared image".into());
    }
    let tail = &payload[offset..];
    // The supported disc XEX ends with exactly 2048 unencrypted zero bytes.
    // Determine this only from the authenticated chain boundary; never trim
    // zero-valued ciphertext before locating the end of the compressed chain.
    let physical_zero_padding =
        tail.len() == 2048 && original_payload[offset..].iter().all(|&v| v == 0);
    let encrypted_zero_padding = tail.len() < 16 && tail.iter().all(|&v| v == 0);
    if !physical_zero_padding && !encrypted_zero_padding {
        return Err(format!(
            "unexpected bytes after compressed block chain: {} bytes, {} nonzero",
            tail.len(),
            tail.iter().filter(|&&v| v != 0).count()
        )
        .into());
    }
    Ok(Deblocked {
        chunks,
        blocks,
        tail_padding: tail.len(),
        block_padding,
    })
}

pub fn extract_image(bytes: &[u8]) -> Result<(Vec<u8>, ExtractionInfo)> {
    let identity = verify_xex(bytes)?;
    if identity.encryption != 1 || identity.compression != 2 {
        return Err("only retail AES/normal-LZX XEX is supported".into());
    }
    let header = range(bytes, 0, identity.payload_offset as usize)?;
    let security = be32(header, 16)? as usize;
    let security_size = be32(header, security)? as usize;
    let sec = range(header, security, security_size)?;
    let image_size = be32(sec, 4)? as usize;
    let load_address = be32(sec, 0x110)?;
    if image_size == 0
        || image_size > MAX_IMAGE_BYTES
        || !image_size.is_multiple_of(XEX_PAGE_BYTES)
        || load_address != identity.image_base
        || u64::from(load_address) + image_size as u64 > 1_u64 << 32
    {
        return Err("invalid or unsupported XEX image extent".into());
    }
    let pages = be32(sec, 0x180)? as usize;
    if pages == 0 || pages > MAX_IMAGE_BYTES / XEX_PAGE_BYTES {
        return Err("invalid page-descriptor count".into());
    }
    let descriptors = range(
        sec,
        0x184,
        pages.checked_mul(24).ok_or("descriptor size overflow")?,
    )?;
    let mut total = 0usize;
    for d in descriptors.as_chunks::<24>().0 {
        let packed = be32(d, 0)?;
        let kind = packed & 15;
        let count = (packed >> 4) as usize;
        if !(1..=3).contains(&kind) || count == 0 {
            return Err("unsupported XEX page descriptor".into());
        }
        total = total
            .checked_add(
                count
                    .checked_mul(XEX_PAGE_BYTES)
                    .ok_or("page size overflow")?,
            )
            .ok_or("page extent overflow")?;
    }
    if total != image_size {
        return Err("security image size differs from page-descriptor extent".into());
    }
    let count = be32(header, 20)? as usize;
    let mut format = None;
    for i in 0..count {
        if be32(header, 24 + i * 8)? == 0x3ff {
            format = Some(be32(header, 28 + i * 8)? as usize);
        }
    }
    let format = format.ok_or("missing file-format info")?;
    if be32(header, format)? != 36 || be32(header, format + 8)? != LZX_CHUNK_BYTES as u32 {
        return Err("unsupported normal-LZX header/window size".into());
    }
    let first_size = be32(header, format + 12)? as usize;
    let first_hash: [u8; 20] = range(header, format + 16, 20)?.try_into()?;
    let encrypted_key = range(sec, 0x150, 16)?;
    let mut key_bytes = cbc_decrypt(&RETAIL_FORMAT_KEY, [0; 16], encrypted_key)?;
    let mut session_key: [u8; 16] = key_bytes.as_slice().try_into()?;
    let payload = cbc_decrypt(
        &session_key,
        [0; 16],
        &bytes[identity.payload_offset as usize..],
    )?;
    session_key.fill(0);
    key_bytes.fill(0);
    let chain = deblock(
        &payload,
        first_size,
        first_hash,
        image_size,
        &bytes[identity.payload_offset as usize..],
    )?;
    let mut decoder = Lzxd::new(WindowSize::KB32);
    let mut image = Vec::with_capacity(image_size);
    for (index, chunk) in chain.chunks.iter().enumerate() {
        let output_size = (image_size - image.len()).min(LZX_CHUNK_BYTES);
        let decoded = decoder
            .decompress_next(chunk, output_size)
            .map_err(|e| format!("LZX chunk {index}: {e}"))?;
        if decoded.len() != output_size {
            return Err("unexpected LZX output length".into());
        }
        image.extend_from_slice(decoded);
    }
    if image.len() != image_size {
        return Err("decompressed image length mismatch".into());
    }
    let mut offset = 0;
    let mut verified = 0;
    let mut page_mismatches = Vec::new();
    for (index, d) in descriptors.as_chunks::<24>().0.iter().enumerate() {
        let length = (be32(d, 0)? >> 4) as usize * XEX_PAGE_BYTES;
        let data = range(&image, offset, length)?;
        // The historical SDK does not establish how these digest fields are
        // constructed; raw-page SHA-1 also differs in its mapped output.
        // Keep this comparison visible, separate from the verified compressed
        // SHA-1 chain and whole-source SHA-256. Never label it authenticated.
        if Sha1::digest(data).as_slice() != &d[4..24] {
            page_mismatches.push(index);
        } else {
            verified += 1;
        }
        offset += length;
    }
    let pe = inspect_mapped_image(&image)?;
    if pe.image_base != load_address || pe.entry_point != identity.entry_point {
        return Err("PE and XEX mapping mismatch".into());
    }
    let report = ExtractionInfo {
        source_sha256: identity.sha256,
        image_sha256: digest(&image),
        load_address,
        image_bytes: image.len(),
        page_descriptors: pages,
        raw_page_sha1_matches: verified,
        raw_page_sha1_mismatch_indices: page_mismatches,
        page_digest_semantics_verified: false,
        compressed_blocks_verified: chain.blocks,
        lzx_chunks: chain.chunks.len(),
        payload_padding_bytes: chain.tail_padding,
        block_padding_bytes: chain.block_padding,
        import_fixups_applied: false,
        implementation: "Rust AES-128-CBC + verified compressed SHA-1 chain + LZX; raw page digest comparison reported separately; no runtime emulator or external loader",
    };
    Ok((image, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect()
    }
    #[test]
    fn aes_cbc_nist_sp800_38a_two_blocks() {
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let encrypted = hex("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2");
        let expected = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
        assert_eq!(cbc_decrypt(&key, iv, &encrypted).unwrap(), expected);
        assert!(cbc_decrypt(&key, iv, &encrypted[..31]).is_err());
    }
    fn synthetic_block() -> (Vec<u8>, [u8; 20]) {
        let mut b = vec![0; 24];
        b.extend([0, 3, 1, 2, 3, 0, 0]);
        let hash = Sha1::digest(&b).into();
        (b, hash)
    }
    #[test]
    fn checks_block_hash_before_trusting_chunk_lengths() {
        let (mut b, hash) = synthetic_block();
        let size = b.len();
        assert_eq!(
            deblock(&b, size, hash, LZX_CHUNK_BYTES, &b).unwrap().chunks[0],
            [1, 2, 3]
        );
        b[24] = 255;
        assert!(
            deblock(&b, size, hash, LZX_CHUNK_BYTES, &b)
                .err()
                .unwrap()
                .to_string()
                .contains("SHA-1 block mismatch")
        );
    }
    #[test]
    fn rejects_hashed_truncated_chunks_and_output_overrun() {
        let (mut b, _) = synthetic_block();
        b[25] = 20;
        let h = Sha1::digest(&b).into();
        assert!(deblock(&b, b.len(), h, LZX_CHUNK_BYTES, &b).is_err());
        let (b, h) = synthetic_block();
        assert!(deblock(&b, b.len(), h, 0, &b).is_err());
        assert!(deblock(&b, b.len() + 1, h, LZX_CHUNK_BYTES, &b).is_err());
    }
    #[test]
    fn rejects_extra_payload_and_missing_chunks() {
        let (mut b, h) = synthetic_block();
        let size = b.len();
        b.push(1);
        assert!(deblock(&b, size, h, LZX_CHUNK_BYTES, &b).is_err());
        let (b, h) = synthetic_block();
        assert!(deblock(&b, b.len(), h, 2 * LZX_CHUNK_BYTES, &b).is_err());
    }

    #[test]
    fn physical_padding_must_be_exactly_bounded_zero_ciphertext() {
        let (mut decrypted, hash) = synthetic_block();
        let size = decrypted.len();
        let mut original = decrypted.clone();
        decrypted.extend([0xa5; 2048]);
        original.extend([0; 2048]);
        assert_eq!(
            deblock(&decrypted, size, hash, LZX_CHUNK_BYTES, &original)
                .unwrap()
                .tail_padding,
            2048
        );
        original[size + 17] = 1;
        assert!(deblock(&decrypted, size, hash, LZX_CHUNK_BYTES, &original).is_err());
        original[size + 17] = 0;
        original.push(0);
        decrypted.push(0);
        assert!(deblock(&decrypted, size, hash, LZX_CHUNK_BYTES, &original).is_err());
    }
}

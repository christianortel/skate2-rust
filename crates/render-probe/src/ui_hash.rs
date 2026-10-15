//! Native reconstruction of the observed UI byte-name hash and its status effects.
//! The caller must preserve callee-saved state and invalidate unmodeled volatile
//! GPRs. This module does not initialize a UI singleton or execute PowerPC.
use crate::Result;
use serde::Serialize;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct NativeNameHash {
    pub result: u64,
    pub cr: u32,
    pub xer: u32,
    pub ctr: u64,
}

fn mix(a: &mut u64, b: &mut u64, c: &mut u64) {
    *a = a.wrapping_sub(*b).wrapping_sub(*c) ^ u64::from((*c as u32) >> 13);
    *b = b.wrapping_sub(*c).wrapping_sub(*a) ^ u64::from((*a as u32).wrapping_shl(8));
    *c = c.wrapping_sub(*a).wrapping_sub(*b) ^ u64::from((*b as u32) >> 13);
    *a = a.wrapping_sub(*b).wrapping_sub(*c) ^ u64::from((*c as u32) >> 12);
    *b = b.wrapping_sub(*c).wrapping_sub(*a) ^ u64::from((*a as u32).wrapping_shl(16));
    *c = c.wrapping_sub(*a).wrapping_sub(*b) ^ u64::from((*b as u32) >> 5);
    *a = a.wrapping_sub(*b).wrapping_sub(*c) ^ u64::from((*c as u32) >> 3);
    *b = b.wrapping_sub(*c).wrapping_sub(*a) ^ u64::from((*a as u32).wrapping_shl(10));
    *c = c.wrapping_sub(*a).wrapping_sub(*b) ^ u64::from((*b as u32) >> 15);
}

/// Reconstruct the verified 827AF300 helper for an already validated byte span.
/// The helper overwrites its apparent seed argument with a fixed value. Preserve
/// its full 64-bit arithmetic return: only the consuming name field truncates it.
pub fn reconstruct_name_hash(
    bytes: &[u8],
    initial_cr: u32,
    initial_xer: u32,
    initial_ctr: u64,
) -> Result<NativeNameHash> {
    reconstruct_name_hash_registers(bytes, initial_cr, initial_xer, initial_ctr)
        .map(|(outcome, _)| outcome)
}

/// Also recover the final r4..r11 intermediates. These become observable when
/// the real enclosing caller saves unused variadic arguments to its stack.
/// r0 and r12 remain outside this contract and must still be invalidated.
pub fn reconstruct_name_hash_registers(
    bytes: &[u8],
    initial_cr: u32,
    initial_xer: u32,
    initial_ctr: u64,
) -> Result<(NativeNameHash, [u64; 8])> {
    if bytes.len() > 65_536 {
        return Err("native UI name hash exceeds the bounded input budget".into());
    }
    let (mut a, mut b, mut c): (u64, u64, u64) = (
        0xffff_ffff_9e37_79b9,
        0xffff_ffff_9e37_79b9,
        0xffff_ffff_abcd_ef00,
    );
    let (blocks, tail) = bytes.as_chunks::<12>();
    for block in blocks {
        a = a.wrapping_add(u64::from(u32::from_le_bytes(
            block[0..4].try_into().unwrap(),
        )));
        b = b.wrapping_add(u64::from(u32::from_le_bytes(
            block[4..8].try_into().unwrap(),
        )));
        c = c.wrapping_add(u64::from(u32::from_le_bytes(
            block[8..12].try_into().unwrap(),
        )));
        mix(&mut a, &mut b, &mut c);
    }
    c = c.wrapping_add(bytes.len() as u64);
    for (index, &byte) in tail.iter().enumerate() {
        let (target, shift) = match index {
            0..=3 => (&mut a, index * 8),
            4..=7 => (&mut b, (index - 4) * 8),
            _ => (&mut c, (index - 7) * 8),
        };
        *target = target.wrapping_add(u64::from(byte) << shift);
    }
    a = a.wrapping_sub(b).wrapping_sub(c) ^ u64::from((c as u32) >> 13);
    b = b.wrapping_sub(c).wrapping_sub(a) ^ u64::from((a as u32).wrapping_shl(8));
    c = c.wrapping_sub(a).wrapping_sub(b) ^ u64::from((b as u32) >> 13);
    a = a.wrapping_sub(b).wrapping_sub(c) ^ u64::from((c as u32) >> 12);
    b = b.wrapping_sub(c).wrapping_sub(a) ^ u64::from((a as u32).wrapping_shl(16));
    c = c.wrapping_sub(a).wrapping_sub(b) ^ u64::from((b as u32) >> 5);
    // The last three mix steps leave these exact intermediates in r4..r11.
    let r9 = b.wrapping_sub(c);
    let r10 = a.wrapping_sub(c).wrapping_sub(b);
    a = r10 ^ u64::from((c as u32) >> 3);
    let r7 = r9.wrapping_sub(a);
    let r6 = u64::from((a as u32).wrapping_shl(10));
    b = r7 ^ r6;
    let r4 = c.wrapping_sub(b);
    let r11 = r4.wrapping_sub(a);
    c = r11 ^ u64::from((b as u32) >> 15);
    let registers = [r4, b, r6, r7, a, r9, r10, r11];
    let so = initial_xer >> 31;
    let tail_index = (tail.len() as u32).wrapping_sub(1);
    let field = match tail_index.cmp(&10) {
        std::cmp::Ordering::Less => 8,
        std::cmp::Ordering::Equal => 2,
        std::cmp::Ordering::Greater => 4,
    } | so;
    let mut cr = (initial_cr & !0xf0) | (field << 4);
    let mut xer = initial_xer;
    if bytes.len() >= 12 {
        // The final counted-loop decrement is 1 -> 0. Its carry is set;
        // compare updates CR0 while the other XER bits remain unchanged.
        cr = (cr & 0x0fff_ffff) | ((2 | so) << 28);
        xer |= 0x2000_0000;
    }
    let ctr = if tail.is_empty() {
        initial_ctr
    } else {
        // Verified targets of the original eleven-entry local jump table.
        [
            0x827a_f51c,
            0x827a_f510,
            0x827a_f504,
            0x827a_f4f8,
            0x827a_f4f0,
            0x827a_f4e4,
            0x827a_f4d8,
            0x827a_f4cc,
            0x827a_f4c0,
            0x827a_f4b4,
            0x827a_f4a8,
        ][tail.len() - 1]
    };
    Ok((
        NativeNameHash {
            result: c,
            cr,
            xer,
            ctr,
        },
        registers,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hash_preserves_unmodified_fields_and_limits_inputs() {
        let value = reconstruct_name_hash(b"", 0xa5a5_a5a5, 0xe000_0000, 0x1234).unwrap();
        assert_eq!(value.cr, 0xa5a5_a555);
        assert_eq!(value.xer, 0xe000_0000);
        assert_eq!(value.ctr, 0x1234);
        let value = reconstruct_name_hash(&[0; 12], 0x5a5a_5a5a, 0, 0x1234).unwrap();
        assert_eq!(value.cr, 0x2a5a_5a4a);
        assert_eq!(value.xer, 0x2000_0000);
        assert_eq!(value.ctr, 0x1234);
        assert!(reconstruct_name_hash(&vec![0; 65_537], 0, 0, 0).is_err());
    }
    #[test]
    fn hash_return_matches_original_helper_across_block_boundaries() {
        // Independently obtained from the unchanged original helper body.
        // Synthetic bytes include values >=128; preserve the upper result bits.
        for (length, expected) in [
            (0, 0x82fc1624),
            (1, 0x254615135),
            (8, 0xfffffffa74062c7a),
            (11, 0xfffffff999bf985b),
            (12, 0xffffffb16879253e),
            (13, 0x339a16addc),
            (24, 0xfffffc6c74b5ea9e),
            (256, 0x1c23ebdf55d2965d),
        ] {
            let bytes: Vec<_> = (0..length)
                .map(|i| ((i * 73 + length * 19) ^ 0xa5) as u8)
                .collect();
            assert_eq!(
                reconstruct_name_hash(&bytes, 0, 0, 0).unwrap().result,
                expected
            );
        }
    }
    #[test]
    fn final_volatile_intermediates_match_original_helper() {
        let bytes: Vec<_> = (0..8).map(|i| ((i * 73 + 8 * 19) ^ 0xa5) as u8).collect();
        let (outcome, registers) = reconstruct_name_hash_registers(&bytes, 0, 0, 0).unwrap();
        assert_eq!(outcome.result, 0xffff_fffa_7406_2c7a);
        assert_eq!(
            registers,
            [
                0x4d04_b52d,
                0xffff_fffc_fb6f_0cf0,
                0xf36a_2400,
                0xffff_fffc_0805_28f0,
                0x0000_0005_d8fc_da89,
                0x0000_0001_e102_0379,
                0x0000_0005_d1f2_a2ca,
                0xffff_fffa_7407_daa4,
            ]
        );
    }
}

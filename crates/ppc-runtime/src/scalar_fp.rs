//! Finite default-RN scalar arithmetic with exact integer intermediates.
//! Unsupported exceptional values or exact alignments fail before publication.
use super::{
    FPSCR_FPRF, Fault, bounded_fmadds, finite_parts, result_fpscr, rounded_result, supported_fpscr,
};

fn normalize(magnitude: u128, scale: i32) -> (u128, i32) {
    if magnitude == 0 {
        (0, 0)
    } else {
        let zeros = magnitude.trailing_zeros();
        (magnitude >> zeros, scale + zeros as i32)
    }
}

fn align(magnitude: u128, shift: i32) -> Result<u128, Fault> {
    let shift = u32::try_from(shift).map_err(|_| Fault::UnsupportedFloatingPoint)?;
    if shift >= 128 || magnitude > u128::MAX >> shift {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(magnitude << shift)
}

/// Normal/zero double product, rounded once to normal/zero double.
pub fn bounded_fmul(a: f64, c: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let (a_sign, a_magnitude, a_scale) = finite_parts(a)?;
    let (c_sign, c_magnitude, c_scale) = finite_parts(c)?;
    rounded_result(
        a_sign ^ c_sign,
        u128::from(a_magnitude) * u128::from(c_magnitude),
        a_scale + c_scale,
        false,
        fpscr,
    )
}

/// Exact double product-plus-sum with one final nearest/even rounding.
/// Canonical trailing-zero removal admits exact powers of two without wasting
/// alignment capacity. Oversized exact intermediates remain unsupported.
pub fn bounded_fmadd(a: f64, c: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let (a_sign, a_magnitude, a_scale) = finite_parts(a)?;
    let (c_sign, c_magnitude, c_scale) = finite_parts(c)?;
    let (b_sign, b_magnitude, b_scale) = finite_parts(b)?;
    let product_sign = a_sign ^ c_sign;
    let product = u128::from(a_magnitude) * u128::from(c_magnitude);
    if product == 0 && b_magnitude == 0 {
        return rounded_result(product_sign && b_sign, 0, 0, false, fpscr);
    }
    if product == 0 {
        return rounded_result(b_sign, u128::from(b_magnitude), b_scale, false, fpscr);
    }
    if b_magnitude == 0 {
        return rounded_result(product_sign, product, a_scale + c_scale, false, fpscr);
    }
    let (product, product_scale) = normalize(product, a_scale + c_scale);
    let (addend, addend_scale) = normalize(u128::from(b_magnitude), b_scale);
    let scale = product_scale.min(addend_scale);
    let product = align(product, product_scale - scale)?;
    let addend = align(addend, addend_scale - scale)?;
    let (sign, magnitude) = if product_sign == b_sign {
        (
            product_sign,
            product
                .checked_add(addend)
                .ok_or(Fault::UnsupportedFloatingPoint)?,
        )
    } else if product >= addend {
        // Exact cancellation is +0 for the admitted nearest/even mode.
        (product_sign && product != addend, product - addend)
    } else {
        (b_sign, addend - product)
    };
    rounded_result(sign, magnitude, scale, false, fpscr)
}

/// Single multiply-subtract shares the existing exact single fused machinery.
pub fn bounded_fmsubs(a: f64, c: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    bounded_fmadds(a, c, f64::from_bits(b.to_bits() ^ (1 << 63)), fpscr)
}

/// Double multiply-subtract; negation changes only the addend's sign bit.
pub fn bounded_fmsub(a: f64, c: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    bounded_fmadd(a, c, f64::from_bits(b.to_bits() ^ (1 << 63)), fpscr)
}

/// PowerPC rounds the subtraction before final negation. Preserve its rounding
/// flags but classify the final sign, including a negated exact zero.
pub fn bounded_fnmsub(a: f64, c: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    let (value, status) = bounded_fmsub(a, c, b, fpscr)?;
    let value = f64::from_bits(value.to_bits() ^ (1 << 63));
    let sign = (value.to_bits() >> 63) as u32;
    let class_bits = (sign << 31) | if value == 0.0 { 0 } else { 0x0080_0000 };
    let class = result_fpscr(0, class_bits, false, false) & FPSCR_FPRF;
    Ok((value, (status & !FPSCR_FPRF) | class))
}

/// Normal/zero numerator over nonzero normal denominator, rounded from an
/// exact integer ratio to normal/zero double. Tiny/overflowing results fault.
pub fn bounded_fdiv(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let (a_sign, a_magnitude, a_scale) = finite_parts(a)?;
    let (b_sign, b_magnitude, b_scale) = finite_parts(b)?;
    if b_magnitude == 0 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let sign = a_sign ^ b_sign;
    if a_magnitude == 0 {
        return rounded_result(sign, 0, 0, false, fpscr);
    }
    let normalize = u32::from(a_magnitude < b_magnitude);
    let mut exponent = a_scale - b_scale - normalize as i32;
    if !(-1022..=1023).contains(&exponent) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let numerator = u128::from(a_magnitude) << (52 + normalize);
    let denominator = u128::from(b_magnitude);
    let mut quotient = numerator / denominator;
    let remainder = numerator % denominator;
    let incremented =
        remainder * 2 > denominator || remainder * 2 == denominator && quotient & 1 != 0;
    quotient += u128::from(incremented);
    if quotient == 1 << 53 {
        quotient >>= 1;
        exponent += 1;
    }
    if exponent > 1023 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let bits = (u64::from(sign) << 63)
        | ((exponent + 1023) as u64) << 52
        | (quotient as u64 & 0x000f_ffff_ffff_ffff);
    Ok((
        f64::from_bits(bits),
        result_fpscr(
            fpscr,
            (u32::from(sign) << 31) | 0x0080_0000,
            incremented,
            remainder != 0,
        ),
    ))
}

/// Nearest/even finite normal/zero double to in-range signed64 integer bits.
/// The caller must mark FPRF unknown, as for FCTIDZ; it is not known zero.
pub fn bounded_fctid(value: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let (sign, magnitude, scale) = finite_parts(value)?;
    let (integer, incremented, inexact) = if magnitude == 0 {
        (0, false, false)
    } else if scale >= 0 {
        if scale > 11 {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        (magnitude << scale, false, false)
    } else {
        let shift = scale.unsigned_abs();
        if shift >= 64 {
            (0, false, true)
        } else {
            let retained = magnitude >> shift;
            let remainder = magnitude & ((1_u64 << shift) - 1);
            let half = 1_u64 << (shift - 1);
            let incremented = remainder > half || remainder == half && retained & 1 != 0;
            (
                retained + u64::from(incremented),
                incremented,
                remainder != 0,
            )
        }
    };
    let limit = if sign { 1_u64 << 63 } else { i64::MAX as u64 };
    if integer > limit {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let bits = if sign {
        integer.wrapping_neg()
    } else {
        integer
    };
    let status = result_fpscr(fpscr, 0, incremented, inexact) & !FPSCR_FPRF;
    Ok((f64::from_bits(bits), status))
}

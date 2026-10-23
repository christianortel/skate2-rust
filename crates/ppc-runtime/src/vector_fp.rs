//! Mode-independent vector floating-point subset.
//!
//! IBM Vector/SIMD PEM 2.07c pp.49-50,162,184,222,244 defines nearest/even,
//! single-round multiply-add and implementation-varying reciprocal estimates.
//! Normal/zero operands and normal/zero results avoid dependence on VSCR[NJ].
//! NaNs, infinities, denormals, overflow and oversized exact alignments fault.
use super::{Fault, round_binary};

#[derive(Clone, Copy)]
struct Parts {
    negative: bool,
    magnitude: u128,
    scale: i32,
}

fn parts(bits: u32) -> Result<Parts, Fault> {
    let exponent = (bits >> 23) & 255;
    let fraction = bits & 0x007f_ffff;
    if exponent == 255 || (exponent == 0 && fraction != 0) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(Parts {
        negative: bits >> 31 != 0,
        magnitude: if exponent == 0 {
            0
        } else {
            u128::from(fraction | 0x0080_0000)
        },
        scale: if exponent == 0 {
            0
        } else {
            exponent as i32 - 150
        },
    })
}

fn result(value: Parts) -> Result<u32, Fault> {
    let sign = u32::from(value.negative) << 31;
    if value.magnitude == 0 {
        return Ok(sign);
    }
    // Reject even tiny exact values that round upward to MIN_POSITIVE:
    // no admitted operation depends on the unmodelled NJ underflow mode.
    let exact_exponent = (127 - value.magnitude.leading_zeros()) as i32 + value.scale;
    if exact_exponent < -126 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let rounded = round_binary(value.magnitude, value.scale, 24);
    if !(-126..=127).contains(&rounded.exponent) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(sign
        | (((rounded.exponent + 127) as u32) << 23)
        | (rounded.significand as u32 & 0x007f_ffff))
}

fn product(a: Parts, b: Parts) -> Parts {
    Parts {
        negative: a.negative ^ b.negative,
        magnitude: a.magnitude * b.magnitude,
        scale: a.scale + b.scale,
    }
}

fn sum(a: Parts, b: Parts) -> Result<Parts, Fault> {
    if a.magnitude == 0 && b.magnitude == 0 {
        return Ok(Parts {
            negative: a.negative && b.negative,
            magnitude: 0,
            scale: 0,
        });
    }
    if a.magnitude == 0 {
        return Ok(b);
    }
    if b.magnitude == 0 {
        return Ok(a);
    }
    let scale = a.scale.min(b.scale);
    let align = |x: Parts| -> Result<u128, Fault> {
        let shift = (x.scale - scale) as u32;
        // Leave one bit for addition. checked_shl alone does not detect
        // significant bits shifted out of the integer.
        if shift >= 128 || x.magnitude > (u128::MAX >> 1) >> shift {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        Ok(x.magnitude << shift)
    };
    let a_magnitude = align(a)?;
    let b_magnitude = align(b)?;
    let (negative, magnitude) = if a.negative == b.negative {
        (a.negative, a_magnitude + b_magnitude)
    } else if a_magnitude >= b_magnitude {
        (
            a.negative && a_magnitude != b_magnitude,
            a_magnitude - b_magnitude,
        )
    } else {
        (b.negative, b_magnitude - a_magnitude)
    };
    Ok(Parts {
        negative,
        magnitude,
        scale,
    })
}

fn word(vector: &[u8; 16], lane: usize) -> u32 {
    u32::from_be_bytes(vector[lane * 4..lane * 4 + 4].try_into().unwrap())
}

fn lanes(mut operation: impl FnMut(usize) -> Result<u32, Fault>) -> Result<[u8; 16], Fault> {
    let mut output = [0; 16];
    for lane in 0..4 {
        output[lane * 4..lane * 4 + 4].copy_from_slice(&operation(lane)?.to_be_bytes());
    }
    Ok(output)
}

/// Signed word conversion, all 32 scale immediates, rounded once to nearest/even.
pub fn signed_fixed(source: [u8; 16], scale: u8) -> Result<[u8; 16], Fault> {
    if scale > 31 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    lanes(|lane| {
        let integer = word(&source, lane) as i32;
        result(Parts {
            negative: integer < 0,
            magnitude: u128::from(integer.unsigned_abs()),
            scale: -i32::from(scale),
        })
    })
}

/// Single rounded product of normal/zero lanes, preserving signed zeros.
pub fn multiply(a: [u8; 16], b: [u8; 16]) -> Result<[u8; 16], Fault> {
    lanes(|lane| result(product(parts(word(&a, lane))?, parts(word(&b, lane))?)))
}

/// Per-lane min/max of normal or signed-zero operands. Integer ordering keeps
/// -0 below +0, as required by the vector ISA, without host floating modes.
/// Nonfinite/subnormal operands reject before any destination is returned.
pub fn min_max(a: [u8; 16], b: [u8; 16], maximum: bool) -> Result<[u8; 16], Fault> {
    lanes(|lane| {
        let a = word(&a, lane);
        let b = word(&b, lane);
        parts(a)?;
        parts(b)?;
        let order = |bits: u32| {
            if bits >> 31 != 0 {
                !bits
            } else {
                bits ^ 0x8000_0000
            }
        };
        Ok(if (order(a) > order(b)) == maximum {
            a
        } else {
            b
        })
    })
}

/// Exact finite product-plus-sum parts, before any scalar result rounding.
pub(super) fn single_fused_parts(a: u32, c: u32, b: u32) -> Result<(bool, u128, i32), Fault> {
    // Scalar FMADDS shares the exact finite arithmetic, but applies its own
    // FPSCR controls and final result/status update instead of vector policy.
    let exact = sum(product(parts(a)?, parts(c)?), parts(b)?)?;
    Ok((exact.negative, exact.magnitude, exact.scale))
}

/// One fused rounding: a*c+b, or -(a*c-b) for negative multiply-subtract.
pub fn fused(
    a: [u8; 16],
    c: [u8; 16],
    b: [u8; 16],
    negative_subtract: bool,
) -> Result<[u8; 16], Fault> {
    lanes(|lane| {
        let product = product(parts(word(&a, lane))?, parts(word(&c, lane))?);
        let mut addend = parts(word(&b, lane))?;
        addend.negative ^= negative_subtract;
        let exact = sum(product, addend)?;
        Ok(result(exact)? ^ (u32::from(negative_subtract) << 31))
    })
}

/// VMSUM4FP128 subset independent of undocumented dot-product association:
/// at most one nonzero product, exactly representable, all other products +0.
/// No multi-product rounding order or negative-zero convention is invented.
pub fn sparse_dot(a: [u8; 16], b: [u8; 16]) -> Result<[u8; 16], Fault> {
    let mut active = None;
    for lane in 0..4 {
        let p = product(parts(word(&a, lane))?, parts(word(&b, lane))?);
        if p.magnitude == 0 {
            if p.negative {
                return Err(Fault::UnsupportedFloatingPoint);
            }
        } else {
            if active.is_some() || round_binary(p.magnitude, p.scale, 24).inexact {
                return Err(Fault::UnsupportedFloatingPoint);
            }
            active = Some(result(p)?);
        }
    }
    let bits = active.unwrap_or(0).to_be_bytes();
    Ok(std::array::from_fn(|i| bits[i % 4]))
}

/// Deterministic ISA-permitted reciprocal-square-root estimate, all positive
/// normal inputs. This is not the original console's implementation-specific
/// bit pattern. An exact integer comparison chooses the lower adjacent f32;
/// its relative error is <2^-23, within the ISA's <=1/4096 requirement.
pub fn reciprocal_sqrt_estimate(source: [u8; 16]) -> Result<[u8; 16], Fault> {
    lanes(|lane| {
        let bits = word(&source, lane);
        let p = parts(bits)?;
        if p.negative || p.magnitude == 0 {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        let exponent = p.scale + 23;
        let result_exponent = if exponent % 2 == 0 && p.magnitude == 1 << 23 {
            -exponent / 2
        } else {
            -exponent.div_euclid(2) - 1
        };
        // q^2*M <= 2^(69 - 2*E - e) is exactly equivalent to
        // (q*2^(E-23)) <= 1/sqrt(M*2^(e-23)).
        let bound = 1_u128 << (69 - 2 * result_exponent - exponent);
        let mut lower = 1_u128 << 23;
        let mut upper = 1_u128 << 24;
        while upper - lower > 1 {
            let candidate = (lower + upper) / 2;
            if candidate * candidate * p.magnitude <= bound {
                lower = candidate;
            } else {
                upper = candidate;
            }
        }
        Ok((((result_exponent + 127) as u32) << 23) | (lower as u32 & 0x007f_ffff))
    })
}

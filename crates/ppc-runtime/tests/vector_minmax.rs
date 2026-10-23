use ppc_runtime::{Fault, vector_fp::min_max};

fn vector(words: [u32; 4]) -> [u8; 16] {
    std::array::from_fn(|i| words[i / 4].to_be_bytes()[i % 4])
}

fn expected(a: u32, b: u32, maximum: bool) -> u32 {
    let av = f32::from_bits(a);
    let bv = f32::from_bits(b);
    if av == 0.0 && bv == 0.0 {
        if maximum { a & b } else { a | b }
    } else if if maximum { av >= bv } else { av <= bv } {
        a
    } else {
        b
    }
}

#[test]
fn normal_extrema_order_signs_exponents_and_signed_zeros() {
    let mut values = vec![0, 0x8000_0000];
    for exponent in 1..255 {
        for fraction in [0, 1, 0x003f_ffff, 0x007f_ffff] {
            values.push((exponent << 23) | fraction);
            values.push(0x8000_0000 | (exponent << 23) | fraction);
        }
    }
    // Full boundary cross-product catches reversed negative magnitudes,
    // distant exponents, ties and both operand orders of signed zero.
    for &a in &values {
        for &b in &values {
            for maximum in [false, true] {
                assert_eq!(
                    min_max(vector([a, b, a, b]), vector([b, a, a, b]), maximum),
                    Ok(vector([
                        expected(a, b, maximum),
                        expected(b, a, maximum),
                        a,
                        b
                    ]))
                );
            }
        }
    }
}

#[test]
fn extrema_reject_each_nonfinite_or_subnormal_operand_lane() {
    for bad in [
        1,
        0x007f_ffff,
        0x8000_0001,
        0x807f_ffff,
        0x7f80_0000,
        0xff80_0000,
        0x7f80_0001,
        0xffc0_1234,
    ] {
        for lane in 0..4 {
            let mut invalid = [0x3f80_0000; 4];
            invalid[lane] = bad;
            for maximum in [false, true] {
                for (a, b) in [
                    (vector(invalid), vector([0; 4])),
                    (vector([0; 4]), vector(invalid)),
                ] {
                    assert_eq!(min_max(a, b, maximum), Err(Fault::UnsupportedFloatingPoint));
                }
            }
        }
    }
}

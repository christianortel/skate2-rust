use ppc_runtime::{
    Fault, bounded_fctid, bounded_fdiv, bounded_fmadd, bounded_fmsub, bounded_fmsubs, bounded_fmul,
    bounded_fnmsub,
};

fn bits(result: Result<(f64, u32), Fault>) -> (u64, u32) {
    let (value, status) = result.unwrap();
    (value.to_bits(), status)
}

#[test]
fn fused_double_operations_preserve_cancellation_and_final_negative_sign() {
    let a = 1.0 + 2_f64.powi(-27);
    let c = 1.0 - 2_f64.powi(-27);
    // The exact product is halfway between1 and its lower neighbor. Rounding
    // the product first would erase the subsequent nonzero fused difference.
    assert_eq!(bits(bounded_fmul(a, c, 0)), (1_f64.to_bits(), 0x8206_4000));
    assert_eq!(
        bits(bounded_fmsub(a, c, 1.0, 0)),
        ((-2_f64.powi(-54)).to_bits(), 0x8000)
    );
    assert_eq!(
        bits(bounded_fnmsub(a, c, 1.0, 0)),
        (2_f64.powi(-54).to_bits(), 0x4000)
    );
    assert_eq!(
        bits(bounded_fnmsub(1.0, 1.0, 1.0, 0)),
        ((-0_f64).to_bits(), 0x12000)
    );
    assert_eq!(
        bits(bounded_fnmsub(-0.0, 1.0, 0.0, 0)),
        (0_f64.to_bits(), 0x2000)
    );
    assert_eq!(
        bits(bounded_fmadd(-0.0, 1.0, -0.0, 0)),
        ((-0_f64).to_bits(), 0x12000)
    );
    assert_eq!(
        bits(bounded_fmadd(1.0 + f64::EPSILON, 1.0, 2_f64.powi(-53), 0)),
        (1_f64.to_bits() + 2, 0x8206_4000)
    );
    assert_eq!(
        bits(bounded_fmadd(
            1.0 + f64::EPSILON,
            1.0,
            2_f64.powi(-53),
            0x0200_0000
        )),
        (1_f64.to_bits() + 2, 0x0206_4000)
    );
}

#[test]
fn single_subtract_has_one_rounding_and_cancellation_zero_rules() {
    let a = 1.0 + 2_f64.powi(-13);
    let c = 1.0 - 2_f64.powi(-13);
    assert_eq!(
        bits(bounded_fmsubs(a, c, 1.0, 0)),
        ((-2_f64.powi(-26)).to_bits(), 0x8000)
    );
    assert_eq!(
        bits(bounded_fmsubs(-0.0, 1.0, 0.0, 0)),
        ((-0_f64).to_bits(), 0x12000)
    );
    assert_eq!(
        bits(bounded_fmsubs(1.0, 1.0, 1.0, 0x8207_f000)),
        (0_f64.to_bits(), 0x8200_2000)
    );
    // A single instruction cannot silently accept double-only operands.
    assert_eq!(
        bounded_fmsubs(1.0 + f64::EPSILON, 1.0, 0.0, 0),
        Err(Fault::UnsupportedFloatingPoint)
    );
}

// Independent nearest-neighbor search over ordered binary64 encodings. Every
// candidate in[0.5,2] has exact integer units of2^-54; neither host division nor
// the production significand rounding algorithm chooses the expected answer.
fn ratio_neighbor_oracle(numerator: u64, denominator: u64) -> (u64, bool, bool) {
    fn units(bits: u64) -> u128 {
        u128::from((bits & 0x000f_ffff_ffff_ffff) | 1 << 52) << (((bits >> 52) & 2047) - 1021)
    }
    let exact = u128::from(numerator) << 54;
    let denominator = u128::from(denominator);
    let (mut low, mut high) = (0x3fe0_0000_0000_0000_u64, 0x4000_0000_0000_0000_u64);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if units(mid) * denominator <= exact {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let down = exact - units(low) * denominator;
    if down == 0 {
        return (low, false, false);
    }
    let up = units(low + 1) * denominator - exact;
    let incremented = down > up || down == up && low & 1 != 0;
    (low + u64::from(incremented), incremented, true)
}

#[test]
fn double_division_matches_independent_neighbors_across_signs_and_exponents() {
    let mantissas = [
        1_u64 << 52,
        (1 << 52) + 1,
        (1 << 52) + 2,
        (1 << 53) - 2,
        (1 << 53) - 1,
    ];
    for a in mantissas {
        for b in mantissas {
            let (expected, incremented, inexact) = ratio_neighbor_oracle(a, b);
            for exponent in [-1000, 0, 1000] {
                for sign_a in [0, 1_u64 << 63] {
                    for sign_b in [0, 1_u64 << 63] {
                        let a = f64::from_bits(
                            sign_a | ((1023 + exponent) as u64) << 52 | a & 0x000f_ffff_ffff_ffff,
                        );
                        let b = f64::from_bits(
                            sign_b | 0x3ff0_0000_0000_0000 | b & 0x000f_ffff_ffff_ffff,
                        );
                        let expected_bits = (expected as i128 + (i128::from(exponent) << 52))
                            as u64
                            | sign_a ^ sign_b;
                        let expected_status = if sign_a == sign_b { 0x4000 } else { 0x8000 }
                            | if inexact { 0x8202_0000 } else { 0 }
                            | if incremented { 0x40000 } else { 0 };
                        assert_eq!(
                            bits(bounded_fdiv(a, b, 0)),
                            (expected_bits, expected_status)
                        );
                    }
                }
            }
        }
    }
    assert_eq!(
        bits(bounded_fdiv(-0.0, -1.0, 0x8207_f000)),
        (0_f64.to_bits(), 0x8200_2000)
    );
    assert_eq!(
        bits(bounded_fdiv(-0.0, 1.0, 0)),
        ((-0_f64).to_bits(), 0x12000)
    );
}

#[test]
fn nearest_integer_conversion_distinguishes_ties_from_truncation_and_preserves_payloads() {
    for (value, integer, incremented, inexact) in [
        (0.0, 0_i64, false, false),
        (-0.0, 0, false, false),
        (0.5, 0, false, true),
        (1.5, 2, true, true),
        (2.5, 2, false, true),
        (-0.5, 0, false, true),
        (-1.5, -2, true, true),
        (-2.5, -2, false, true),
        (-2_f64.powi(63), i64::MIN, false, false),
        (2_f64.powi(63) - 1024.0, i64::MAX - 1023, false, false),
    ] {
        let expected =
            if incremented { 0x40000 } else { 0 } | if inexact { 0x8202_0000 } else { 0 };
        assert_eq!(bits(bounded_fctid(value, 0)), (integer as u64, expected));
    }
    assert_eq!(bits(bounded_fctid(1.5, 0x0207_f000)), (2, 0x0206_0000));
    assert_eq!(
        bounded_fctid(2_f64.powi(63), 0),
        Err(Fault::UnsupportedFloatingPoint)
    );
}

#[test]
fn unsupported_controls_values_and_oversized_intermediates_remain_faults() {
    for mode in [1, 2, 3, 4, 8, 0x80, 0x800, 0x4000_0000, 0x2000_0000] {
        assert_eq!(
            bounded_fmul(1.0, 2.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fmadd(1.0, 2.0, 3.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fmsub(1.0, 2.0, 3.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fnmsub(1.0, 2.0, 3.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fmsubs(1.0, 2.0, 3.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fdiv(1.0, 2.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fctid(1.0, mode),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
    for value in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
    ] {
        assert_eq!(
            bounded_fmul(value, 1.0, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fmadd(1.0, 1.0, value, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fdiv(value, 1.0, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fctid(value, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
    for result in [
        bounded_fmul(f64::MAX, 2.0, 0),
        bounded_fmul(f64::MIN_POSITIVE, 0.5, 0),
        bounded_fmadd(1.0, 1.0, 2_f64.powi(-200), 0),
        bounded_fdiv(1.0, 0.0, 0),
        bounded_fdiv(f64::MIN_POSITIVE, 2.0, 0),
        bounded_fdiv(f64::MAX, 0.5, 0),
    ] {
        assert_eq!(result, Err(Fault::UnsupportedFloatingPoint));
    }
}

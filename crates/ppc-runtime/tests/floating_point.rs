use ppc_runtime::{Fault, bounded_fdivs, exact_fadds, exact_lfs, exact_stfs};

fn widen(bits: u32) -> f64 {
    f64::from(f32::from_bits(bits))
}

// Independent oracle: binary-search the ordered float encodings for the two
// neighbors of an exact rational. All candidates in [0.5,2] have an integer
// representation in units of 2^-25. No host division or production rounding
// helper participates in the search or nearest-neighbor distance comparison.
fn ratio_oracle(numerator: u32, denominator: u32) -> (u32, bool, bool) {
    fn units(bits: u32) -> u128 {
        u128::from((bits & 0x7f_ffff) | 0x80_0000) << (((bits >> 23) & 255) - 125)
    }
    let exact_numerator = u128::from(numerator) << 25;
    let denominator = u128::from(denominator);
    let (mut low, mut high) = (0x3f00_0000_u32, 0x4000_0000_u32);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if units(middle) * denominator <= exact_numerator {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    let distance_down = exact_numerator - units(low) * denominator;
    if distance_down == 0 {
        return (low, false, false);
    }
    let distance_up = units(low + 1) * denominator - exact_numerator;
    let increment = distance_down > distance_up || (distance_down == distance_up && low & 1 != 0);
    (low + u32::from(increment), increment, true)
}

#[test]
fn division_matches_independent_integer_neighbor_oracle_across_signs_and_exponents() {
    let mut pairs = Vec::new();
    let boundaries = [
        0x80_0000, 0x80_0001, 0x80_0002, 0x9f_ffff, 0xc0_0000, 0xff_fffe, 0xff_ffff,
    ];
    for a in boundaries {
        for b in boundaries {
            pairs.push((a, b));
        }
    }
    let mut seed = 0x91b4_2947_u32;
    for _ in 0..2048 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let a = 0x80_0000 | (seed & 0x7f_ffff);
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let b = 0x80_0000 | (seed & 0x7f_ffff);
        pairs.push((a, b));
    }
    let mut exact_count = 0;
    let mut upward_count = 0;
    let mut downward_count = 0;
    for (a, b) in pairs {
        let (oracle, increment, inexact) = ratio_oracle(a, b);
        if !inexact {
            exact_count += 1;
        } else if increment {
            upward_count += 1;
        } else {
            downward_count += 1;
        }
        for exponent_delta in [-120, -50, -1, 0, 1, 50, 120] {
            for sign_a in [0, 0x8000_0000] {
                for sign_b in [0, 0x8000_0000] {
                    let a_bits = sign_a | (((127 + exponent_delta) as u32) << 23) | (a & 0x7f_ffff);
                    let b_bits = sign_b | 0x3f80_0000 | (b & 0x7f_ffff);
                    let expected_bits = (i64::from(oracle) + (i64::from(exponent_delta) << 23))
                        as u32
                        | (sign_a ^ sign_b);
                    let class = if sign_a == sign_b { 0x4000 } else { 0x8000 };
                    let expected_status = class
                        | if inexact { 0x8202_0000 } else { 0 }
                        | if increment { 0x0004_0000 } else { 0 };
                    let (actual, status) = bounded_fdivs(widen(a_bits), widen(b_bits), 0).unwrap();
                    assert_eq!(
                        actual.to_bits(),
                        widen(expected_bits).to_bits(),
                        "{a_bits:08x}/{b_bits:08x}"
                    );
                    assert_eq!(status, expected_status, "{a_bits:08x}/{b_bits:08x}");
                }
            }
        }
    }
    assert!(exact_count > 0 && upward_count > 500 && downward_count > 500);
}

#[test]
fn division_records_actual_one_over_fifty_and_preserves_sticky_exception_state() {
    let (value, status) = bounded_fdivs(1.0, 50.0, 0).unwrap();
    assert_eq!(value.to_bits(), 0x3f94_7ae1_4000_0000);
    assert_eq!(status, 0x8202_4000); // rounded down, inexact positive normal
    assert_eq!(exact_stfs(value, status), Ok(0x3ca3_d70a));
    assert_eq!(
        exact_lfs(0x3ca3_d70a, status).unwrap().to_bits(),
        value.to_bits()
    );
    for (old_status, expected) in [
        (0x0200_0000, 0x0202_4000), // XX already set: explicitly cleared FX stays clear
        (0x8200_0000, 0x8202_4000),
        (0x9c00_0000, 0x9e02_4000), // previous overflow/underflow/zero divide preserved
        (0x2108_0000, 0xa30a_4000), // consistent VX, VXSNAN and VXVC preserved
        (0x0007_f000, 0x8202_4000), // old FR/FI/classification replaced
    ] {
        let (v, f) = bounded_fdivs(1.0, 50.0, old_status).unwrap();
        assert_eq!(v.to_bits(), value.to_bits());
        assert_eq!(f, expected);
    }
    assert_eq!(bounded_fdivs(1.0, 3.0, 0).unwrap().1, 0x8206_4000); // rounds up
    let (exact, status) = bounded_fdivs(-4.0, 2.0, 0x8207_f000).unwrap();
    assert_eq!((exact, status), (-2.0, 0x8200_8000));
}

#[test]
fn finite_zero_classification_and_exact_add_status_follow_architecture() {
    for (a, b, bits, status) in [
        (1.0, -1.0, 0, 0x2000),
        (-0.0, -0.0, 0x8000_0000, 0x12000),
        (1.5, -0.5, 0x3f80_0000, 0x4000),
        (-1.5, 0.5, 0xbf80_0000, 0x8000),
    ] {
        let (value, actual) = exact_fadds(a, b, 0x8207_f000).unwrap();
        assert_eq!(value.to_bits(), widen(bits).to_bits());
        assert_eq!(actual, 0x8200_0000 | status);
    }
    for (a, b, bits, class) in [
        (0.0, 1.0, 0, 0x2000),
        (-0.0, 1.0, 0x8000_0000, 0x12000),
        (0.0, -1.0, 0x8000_0000, 0x12000),
        (-0.0, -1.0, 0, 0x2000),
    ] {
        let (value, status) = bounded_fdivs(a, b, 0x8207_f000).unwrap();
        assert_eq!(value.to_bits(), widen(bits).to_bits());
        assert_eq!(status, 0x8200_0000 | class);
    }
    assert_eq!(
        bounded_fdivs(widen(0x0080_0000), 1.0, 0),
        Ok((widen(0x0080_0000), 0x4000))
    );
    assert_eq!(
        bounded_fdivs(widen(0x7f7f_ffff), 1.0, 0),
        Ok((widen(0x7f7f_ffff), 0x4000))
    );
}

#[test]
fn unsupported_modes_classes_and_derived_summaries_fail_closed() {
    for fpscr in [
        1,
        2,
        3,
        4,
        8,
        0x10,
        0x20,
        0x40,
        0x80,
        0x800,
        0x4000_0000,
        0x2000_0000,
        0x0100_0000,
    ] {
        assert_eq!(
            bounded_fdivs(1.0, 2.0, fpscr),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            exact_fadds(1.0, 2.0, fpscr),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            exact_lfs(0x3f80_0000, fpscr),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(exact_stfs(1.0, fpscr), Err(Fault::UnsupportedFloatingPoint));
    }
    for (a, b) in [
        (1.0, 0.0),
        (0.0, 0.0),
        (1.0, -0.0),
        (f64::INFINITY, 1.0),
        (1.0, f64::NEG_INFINITY),
        (f64::NAN, 1.0),
        (1.0, f64::NAN),
        (widen(1), 1.0),
        (1.0, widen(1)),
        (1.0 + f64::EPSILON, 1.0),
        (1.0, 1.0 + f64::EPSILON),
        (widen(0x0080_0000), 2.0),
        (widen(0x7f7f_ffff), 0.5),
    ] {
        assert_eq!(bounded_fdivs(a, b, 0), Err(Fault::UnsupportedFloatingPoint));
    }
}

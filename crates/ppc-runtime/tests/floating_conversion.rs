use ppc_runtime::{
    Fault, GuestAddr, Machine, bounded_fadd, bounded_fcfid, bounded_fcmpu, bounded_fctidz,
    bounded_fmuls, bounded_frsp, bounded_fsub, bounded_fsubs, fsel_nonnegative,
};

fn normal_or_zero(value: f64) -> bool {
    value == 0.0 || value.is_normal()
}

// Independent status expectation from numerical order, not significand shifts.
fn status(value: f64, rounded_up: bool, inexact: bool) -> u32 {
    let class = if value == 0.0 {
        if value.is_sign_negative() { 18 } else { 2 }
    } else if value.is_sign_negative() {
        8
    } else {
        4
    };
    (class << 12) | if rounded_up { 0x40000 } else { 0 } | if inexact { 0x8202_0000 } else { 0 }
}

fn random(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed
}

#[test]
fn integer_to_double_matches_native_conversion_and_wide_integer_error() {
    let mut inputs = vec![0, 1, -1, i64::MAX, i64::MIN];
    for exponent in 1..63 {
        for offset in -3_i64..=3 {
            let value = (1_i64 << exponent).saturating_add(offset);
            inputs.extend([value, -value]);
        }
    }
    let mut seed = 0x7341_8962_b7d0_c135;
    inputs.extend((0..4096).map(|_| random(&mut seed) as i64));
    for input in inputs {
        let expected = input as f64;
        // Every rounded result fits i128, including rounded i64::MAX -> 2^63.
        let actual_integer = expected as i128;
        let expected_status = status(
            expected,
            actual_integer.abs() > i128::from(input).abs(),
            actual_integer != i128::from(input),
        );
        let (result, flags) = bounded_fcfid(f64::from_bits(input as u64), 0).unwrap();
        assert_eq!(result.to_bits(), expected.to_bits(), "input={input}");
        assert_eq!(flags, expected_status, "input={input}");
    }
}

#[test]
fn double_to_single_covers_both_ties_carry_signs_and_exponents() {
    let mut inputs = Vec::new();
    for exponent in -125..=126 {
        for fraction in [
            0_u64,
            1,
            (1 << 28) - 1,
            1 << 28,
            (1 << 28) + 1,
            (1 << 29) + (1 << 28),
            (1_u64 << 52) - 1,
        ] {
            let bits = ((exponent + 1023) as u64) << 52 | fraction;
            inputs.extend([f64::from_bits(bits), -f64::from_bits(bits)]);
        }
    }
    inputs.extend([0.0, -0.0, f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX)]);
    for value in inputs {
        let expected = f64::from(value as f32);
        let expected_status = status(expected, expected.abs() > value.abs(), expected != value);
        let (result, flags) = bounded_frsp(value, 0).unwrap();
        assert_eq!(result.to_bits(), expected.to_bits(), "input={value:?}");
        assert_eq!(flags, expected_status, "input={value:?}");
    }
}

#[test]
fn single_products_match_exact_double_products_and_rounding_direction() {
    let mut seed = 0x73ae_591d_142b_ac06;
    for _ in 0..8192 {
        let a_bits = random(&mut seed) as u32;
        let b_bits = random(&mut seed) as u32;
        let a = f64::from(f32::from_bits(
            (a_bits & 0x807f_ffff) | ((100 + a_bits % 54) << 23),
        ));
        let b = f64::from(f32::from_bits(
            (b_bits & 0x807f_ffff) | ((100 + b_bits % 54) << 23),
        ));
        // 24-by-24 significand multiplication is exact in binary64.
        let exact = a * b;
        let expected = f64::from(exact as f32);
        let (result, flags) = bounded_fmuls(a, b, 0).unwrap();
        assert_eq!(result.to_bits(), expected.to_bits());
        assert_eq!(
            flags,
            status(expected, expected.abs() > exact.abs(), expected != exact)
        );
    }
    for (a, b) in [(0.0, -3.0), (-0.0, -2.0), (-0.0, 0.0)] {
        let expected = a * b;
        let (result, flags) = bounded_fmuls(a, b, 0).unwrap();
        assert_eq!(result.to_bits(), expected.to_bits());
        assert_eq!(flags, status(expected, false, false));
    }
}

#[test]
fn double_addition_matches_host_results_and_error_free_residue() {
    let mut seed = 0x1597_5d92_38b6_ef01;
    let mut cases = vec![
        (1e18, -61.0),
        (1e18, -20000.0),
        (-1e18, 61.0),
        (61.0, -61.0),
        (0.0, -0.0),
        (-0.0, -0.0),
        (1.0, 2_f64.powi(-53)),
        (1.0, 2_f64.powi(-74)),
    ];
    for _ in 0..8192 {
        let a_bits = random(&mut seed);
        let b_bits = random(&mut seed);
        let a = f64::from_bits((a_bits & 0x800f_ffff_ffff_ffff) | ((980 + a_bits % 60) << 52));
        let b = f64::from_bits((b_bits & 0x800f_ffff_ffff_ffff) | ((980 + b_bits % 60) << 52));
        cases.push((a, b));
    }
    for (a, b) in cases {
        let sum = a + b;
        let b_virtual = sum - a;
        let residue = (a - (sum - b_virtual)) + (b - b_virtual);
        let rounded_up = residue != 0.0 && residue.is_sign_negative() != sum.is_sign_negative();
        let (result, flags) = bounded_fadd(a, b, 0).unwrap();
        assert_eq!(result.to_bits(), sum.to_bits(), "{a:?} + {b:?}");
        assert_eq!(
            flags,
            status(sum, rounded_up, residue != 0.0),
            "{a:?} + {b:?}"
        );
        let (sub_result, sub_flags) = bounded_fsub(a, -b, 0).unwrap();
        assert_eq!((sub_result.to_bits(), sub_flags), (result.to_bits(), flags));
    }
}

#[test]
fn truncation_returns_integer_bits_and_explicitly_unclassified_status() {
    let mut values = vec![
        0.0,
        -0.0,
        0.25,
        -0.25,
        61.0,
        20000.0,
        61.75,
        -61.75,
        -2_f64.powi(63),
        f64::from_bits(2_f64.powi(63).to_bits() - 1),
    ];
    let mut seed = 0x7351_3c60_1432_f806;
    for _ in 0..4096 {
        let bits = random(&mut seed);
        values.push(f64::from_bits(
            (bits & 0x800f_ffff_ffff_ffff) | ((970 + bits % 115) << 52),
        ));
    }
    for value in values {
        let (result, flags) = bounded_fctidz(value, 0).unwrap();
        assert_eq!(result.to_bits(), (value as i64) as u64, "{value:?}");
        assert_eq!(
            flags,
            if value.trunc() != value {
                0x8202_0000
            } else {
                0
            }
        );
        assert_eq!(flags & 0x1f000, 0); // storage only; caller sets unknown mask
    }
    for value in [2_f64.powi(63), -2_f64.powi(64), f64::MAX] {
        assert_eq!(
            bounded_fctidz(value, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
}

#[test]
fn status_controls_sticky_flags_and_unsupported_ranges_are_explicit() {
    assert_eq!(
        bounded_fsub(1e18, 61.0, 0x8202_4000).unwrap().1,
        0x8206_4000
    );
    assert_eq!(
        bounded_fsub(1e18, 20000.0, 0x8202_4000).unwrap().1,
        0x8206_4000
    );
    assert_eq!(
        bounded_fsub(61.0, 61.0, 0x8206_4000).unwrap().1,
        0x8200_2000
    );
    // Already-sticky XX does not re-set software-cleared FX.
    assert_eq!(
        bounded_frsp(1.0 + 2_f64.powi(-24), 0x0200_0000).unwrap().1,
        0x0202_4000
    );
    assert_eq!(bounded_fctidz(1.5, 0x0200_0000).unwrap().1, 0x0202_0000);
    for fpscr in [1, 2, 3, 4, 8, 0x40, 0x0800, 0x4000_0000, 0x2000_0000] {
        for result in [
            bounded_fcfid(0.0, fpscr),
            bounded_frsp(1.0, fpscr),
            bounded_fmuls(1.0, 2.0, fpscr),
            bounded_fadd(1.0, 2.0, fpscr),
            bounded_fsub(1.0, 2.0, fpscr),
            bounded_fctidz(1.0, fpscr),
        ] {
            assert_eq!(result, Err(Fault::UnsupportedFloatingPoint));
        }
    }
    for value in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
    ] {
        for result in [
            bounded_frsp(value, 0),
            bounded_fadd(value, 1.0, 0),
            bounded_fctidz(value, 0),
        ] {
            assert_eq!(result, Err(Fault::UnsupportedFloatingPoint));
        }
    }
    for (a, b) in [
        (1.0, 2_f64.powi(-75)),
        (f64::MAX, f64::MAX),
        (
            f64::MIN_POSITIVE,
            -f64::from_bits(f64::MIN_POSITIVE.to_bits() + 1),
        ),
    ] {
        assert_eq!(bounded_fadd(a, b, 0), Err(Fault::UnsupportedFloatingPoint));
    }
    for value in [f64::MIN_POSITIVE, f64::MAX] {
        assert_eq!(bounded_frsp(value, 0), Err(Fault::UnsupportedFloatingPoint));
    }
    // Tininess is tested before rounding, even if the rounded value is normal.
    let tiny = 2_f64.powi(-126) - 2_f64.powi(-151);
    assert_eq!(tiny as f32, f32::MIN_POSITIVE);
    assert_eq!(bounded_frsp(tiny, 0), Err(Fault::UnsupportedFloatingPoint));
    assert_eq!(
        bounded_fmuls(f64::from(f32::MIN_POSITIVE), 1.0 - 2_f64.powi(-24), 0),
        Err(Fault::UnsupportedFloatingPoint)
    );
    assert_eq!(
        bounded_fmuls(1.0 + 2_f64.powi(-30), 1.0, 0),
        Err(Fault::UnsupportedFloatingPoint)
    );
    assert!(normal_or_zero(
        bounded_frsp(f64::from(f32::MIN_POSITIVE), 0).unwrap().0
    ));
}

#[test]
fn selection_uses_raw_classes_and_integer_store_requires_provenance() {
    for bits in [
        0_u64,
        0x8000_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x7ff0_0000_0000_0000,
    ] {
        assert!(fsel_nonnegative(f64::from_bits(bits)));
    }
    for bits in [
        0xbff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0x7ff8_0000_0000_0001,
        0xfff8_0000_0000_0001,
    ] {
        assert!(!fsel_nonnegative(f64::from_bits(bits)));
    }
    let mut m = Machine::default();
    m.memory.map(GuestAddr(0x1000), vec![0xa5; 12]).unwrap();
    m.ctx.fpr[7] = f64::from_bits(0x1234_5678_89ab_cdef);
    assert_eq!(
        m.store_fpr_word(7, GuestAddr(0x1004)),
        Err(Fault::UnsupportedFloatingPoint)
    );
    assert_eq!(
        m.memory.read::<12>(GuestAddr(0x1000), 1).unwrap(),
        [0xa5; 12]
    );
    m.set_fpr_integer_origin(7, true);
    m.store_fpr_word(7, GuestAddr(0x1004)).unwrap();
    assert_eq!(
        m.memory.read::<12>(GuestAddr(0x1000), 1).unwrap(),
        [
            0xa5, 0xa5, 0xa5, 0xa5, 0x89, 0xab, 0xcd, 0xef, 0xa5, 0xa5, 0xa5, 0xa5
        ]
    );
    assert!(matches!(
        m.store_fpr_word(7, GuestAddr(0x1001)),
        Err(Fault::Misaligned { .. })
    ));
    assert!(matches!(
        m.store_fpr_word(7, GuestAddr(0x2000)),
        Err(Fault::Unmapped { .. })
    ));
    m.set_fpr_integer_origin(7, false);
    assert!(!m.fpr_has_integer_origin(7));
}

#[test]
fn single_subtraction_rounds_exact_difference_without_double_rounding() {
    let mut seed = 0xa319_170c_7ab0_e341;
    for _ in 0..8192 {
        let a_bits = random(&mut seed) as u32;
        let b_bits = random(&mut seed) as u32;
        let a = f64::from(f32::from_bits(
            (a_bits & 0x807f_ffff) | ((110 + a_bits % 28) << 23),
        ));
        let b = f64::from(f32::from_bits(
            (b_bits & 0x807f_ffff) | ((110 + b_bits % 28) << 23),
        ));
        // Both 24-bit operands fit in 51 aligned bits: exact binary64 difference.
        let exact = a - b;
        let expected = f64::from(exact as f32);
        let (result, flags) = bounded_fsubs(a, b, 0).unwrap();
        assert_eq!(result.to_bits(), expected.to_bits());
        assert_eq!(
            flags,
            status(expected, expected.abs() > exact.abs(), expected != exact)
        );
    }
    for (a, b) in [(0.0, 0.0), (-0.0, 0.0), (-0.0, -0.0), (1.0, 1.0)] {
        let expected = a - b;
        assert_eq!(
            bounded_fsubs(a, b, 0).unwrap().0.to_bits(),
            expected.to_bits()
        );
    }
    for (a, b) in [
        (1.0 + 2_f64.powi(-30), 1.0),
        (1.0, 2_f64.powi(-75)),
        (f64::from(f32::MAX), -f64::from(f32::MAX)),
        (
            f64::from(f32::MIN_POSITIVE),
            f64::from(f32::from_bits(0x0080_0001)),
        ),
    ] {
        assert_eq!(bounded_fsubs(a, b, 0), Err(Fault::UnsupportedFloatingPoint));
    }
}

#[test]
fn finite_comparison_preserves_classification_c_rounding_and_sticky_flags() {
    let ordered = [
        -f64::MAX,
        -61.0,
        -f64::MIN_POSITIVE,
        -0.0,
        0.0,
        f64::MIN_POSITIVE,
        61.0,
        f64::MAX,
    ];
    for (a_index, &a) in ordered.iter().enumerate() {
        for (b_index, &b) in ordered.iter().enumerate() {
            let expected = if a_index == b_index || (a == 0.0 && b == 0.0) {
                2
            } else if a_index < b_index {
                8
            } else {
                4
            };
            for prior in [0, 0x0001_0000, 0x8207_f000, 0x0207_1000] {
                let (comparison, flags) = bounded_fcmpu(a, b, prior).unwrap();
                assert_eq!(comparison, expected);
                assert_eq!(flags & !0xf000, prior & !0xf000);
                assert_eq!(flags & 0xf000, u32::from(expected) << 12);
            }
        }
    }
    for value in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
    ] {
        assert_eq!(
            bounded_fcmpu(value, 1.0, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fcmpu(1.0, value, 0),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
    for prior in [1, 4, 0x40, 0x800, 0x4000_0000, 0x2000_0000] {
        assert_eq!(
            bounded_fcmpu(1.0, 2.0, prior),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            bounded_fsubs(1.0, 2.0, prior),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
}

#[cfg(test)]
mod vector_fp_checks {
    use ppc_runtime::{Fault, vector_fp as v};
    fn vector(bits: [u32; 4]) -> [u8; 16] {
        std::array::from_fn(|i| bits[i / 4].to_be_bytes()[i % 4])
    }
    fn splat(bits: u32) -> [u8; 16] {
        vector([bits; 4])
    }
    fn bits(v: [u8; 16]) -> u32 {
        u32::from_be_bytes(v[..4].try_into().unwrap())
    }
    fn next(state: &mut u32) -> u32 {
        *state ^= *state << 13;
        *state ^= *state >> 17;
        *state ^= *state << 5;
        *state
    }
    #[test]
    fn vector_fp_signed_fixed_all_scales_edges_and_random() {
        for scale in 0..32 {
            let mut state = 0x1234_789a;
            for value in [
                0,
                1,
                -1,
                i32::MIN,
                i32::MAX,
                16777217,
                16777219,
                -16777217,
                -16777219,
            ]
            .into_iter()
            .chain((0..4096).map(|_| next(&mut state) as i32))
            {
                // Power-of-two scaling is exact in this normal range.
                let expected = ((value as f32) * 2_f32.powi(-i32::from(scale))).to_bits();
                assert_eq!(
                    v::signed_fixed(splat(value as u32), scale),
                    Ok(splat(expected))
                );
            }
        }
    }
    #[test]
    fn vector_fp_fused_arithmetic_matches_independent_native_fma() {
        let mut state = 0x4156_9876;
        for _ in 0..120_000 {
            // Nearby normal exponents keep exact alignments in the admitted range.
            let mut value = || {
                let r = next(&mut state);
                f32::from_bits((r & 0x807f_ffff) | ((120 + ((r >> 23) % 16)) << 23))
            };
            let a = value();
            let c = value();
            let b = value();
            for subtract in [false, true] {
                let expected = if subtract {
                    -a.mul_add(c, -b)
                } else {
                    a.mul_add(c, b)
                };
                assert_eq!(
                    v::fused(
                        splat(a.to_bits()),
                        splat(c.to_bits()),
                        splat(b.to_bits()),
                        subtract
                    ),
                    Ok(splat(expected.to_bits()))
                );
            }
            assert_eq!(
                v::multiply(splat(a.to_bits()), splat(c.to_bits())),
                Ok(splat((a * c).to_bits()))
            );
        }
        // Exact cancellation distinguishes fused from separate rounded operations.
        let a = 1.0_f32 + 2_f32.powi(-23);
        let c = 1.0_f32 - 2_f32.powi(-23);
        assert_eq!((a * c) - 1.0, 0.0);
        assert_eq!(
            bits(
                v::fused(
                    splat(a.to_bits()),
                    splat(c.to_bits()),
                    splat((-1_f32).to_bits()),
                    false
                )
                .unwrap()
            ),
            (-2_f32.powi(-46)).to_bits()
        );
    }
    #[test]
    fn vector_fp_signed_zero_and_rejections() {
        for a in [0, 0x8000_0000] {
            for b in [0, 0x8000_0000] {
                let x = f32::from_bits(a);
                let y = f32::from_bits(b);
                assert_eq!(
                    v::multiply(splat(a), splat(b)),
                    Ok(splat((x * y).to_bits()))
                );
                for c in [0, 0x8000_0000] {
                    let z = f32::from_bits(c);
                    assert_eq!(
                        v::fused(splat(a), splat(b), splat(c), false),
                        Ok(splat(x.mul_add(y, z).to_bits()))
                    );
                    assert_eq!(
                        v::fused(splat(a), splat(b), splat(c), true),
                        Ok(splat((-x.mul_add(y, -z)).to_bits()))
                    );
                }
            }
        }
        assert_eq!(
            v::fused(
                splat(0x3f800000),
                splat(0x3f800000),
                splat(0x3f800000),
                true
            ),
            Ok(splat(0x80000000))
        );
        for bad in [
            1, 0x007fffff, 0x80000001, 0x7f800000, 0xff800000, 0x7fc01234, 0x7f801234,
        ] {
            for lane in 0..4 {
                let mut data = [0x3f800000; 4];
                data[lane] = bad;
                let input = vector(data);
                assert_eq!(
                    v::multiply(input, splat(0x3f800000)),
                    Err(Fault::UnsupportedFloatingPoint)
                );
                assert_eq!(
                    v::fused(splat(0x3f800000), input, splat(0), false),
                    Err(Fault::UnsupportedFloatingPoint)
                );
                assert_eq!(
                    v::reciprocal_sqrt_estimate(input),
                    Err(Fault::UnsupportedFloatingPoint)
                );
            }
        }
        for (a, b) in [(0x00800000, 0x3f000000), (0x7f7fffff, 0x40000000)] {
            assert_eq!(
                v::multiply(splat(a), splat(b)),
                Err(Fault::UnsupportedFloatingPoint)
            );
        }
        assert_eq!(
            v::fused(
                splat(0x7f000000),
                splat(0x3f800000),
                splat(0x00800000),
                false
            ),
            Err(Fault::UnsupportedFloatingPoint)
        );
        for bad in [0, 0x80000000, 0xbf800000] {
            assert_eq!(
                v::reciprocal_sqrt_estimate(splat(bad)),
                Err(Fault::UnsupportedFloatingPoint)
            );
        }
        assert_eq!(
            v::signed_fixed(splat(1), 32),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
    #[test]
    fn vector_fp_estimates_meet_isa_error_bound_across_all_exponents() {
        let mut state = 0xa1457391;
        for exponent in 1..255 {
            for fraction in [0, 1, 0x3fffff, 0x400000, 0x7ffffe, 0x7fffff]
                .into_iter()
                .chain((0..1024).map(|_| next(&mut state) & 0x7fffff))
            {
                let input = (exponent << 23) | fraction;
                let result = bits(v::reciprocal_sqrt_estimate(splat(input)).unwrap());
                let exact = 1.0 / f64::from(f32::from_bits(input)).sqrt();
                let estimate = f64::from(f32::from_bits(result));
                assert!(estimate <= exact * (1.0 + f64::EPSILON));
                assert!((estimate - exact).abs() / exact < 2_f64.powi(-23));
                assert!(f32::from_bits(result).is_normal());
            }
        }
    }
    #[test]
    fn vector_fp_sparse_dot_accepts_each_lane_and_rejects_order_dependent_cases() {
        for lane in 0..4 {
            for x in [0x3f800000, 0xc0000000, 0x40000000, 0x3f000000] {
                let mut a = [0; 4];
                a[lane] = x;
                assert_eq!(
                    v::sparse_dot(vector(a), vector(a)),
                    Ok(splat((f32::from_bits(x).powi(2)).to_bits()))
                );
            }
        }
        assert_eq!(v::sparse_dot(splat(0), splat(0)), Ok(splat(0)));
        assert_eq!(
            v::sparse_dot(splat(0x3f800000), splat(0x3f800000)),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            v::sparse_dot(vector([0x3f800001, 0, 0, 0]), vector([0x3f800001, 0, 0, 0])),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(
            v::sparse_dot(splat(0x80000000), splat(0)),
            Err(Fault::UnsupportedFloatingPoint)
        );
    }
}

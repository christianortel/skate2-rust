use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, Machine, bounded_fmadds};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/floating_fused.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x1234;
    m.ctx.cr = 0x12345678;
    m.ctx.xer = 0xa0000000;
    m.ctx.fpr = std::array::from_fn(|i| i as f64 + 0.25);
    m.ctx.fpscr = 0x02064000;
    m.ctx.fpscr_unknown_mask = 0x1f000;
    m.ctx.fpr_integer_mask = u32::MAX;
    m
}

// For these binary fractions the exact product and sum fit in f64. This is
// an independent numeric oracle, not a call to the runtime's integer helpers.
fn expected_status(before: u32, value: f32, exact: f64) -> u32 {
    let bits = value.to_bits();
    let class = match (bits >> 31 != 0, bits & 0x7fffffff == 0) {
        (false, false) => 4,
        (true, false) => 8,
        (false, true) => 2,
        (true, true) => 18,
    };
    let mut status = (before & !0x7f000) | class << 12;
    if f64::from(value) != exact {
        status |= 0x02020000;
        if before & 0x02000000 == 0 {
            status |= 0x80000000;
        }
        if f64::from(value).abs() > exact.abs() {
            status |= 0x40000;
        }
    }
    status
}

#[test]
fn compiled_fused_operands_aliases_and_final_status_match_independent_arithmetic() {
    for &(entry, d, a, c, b) in compiled::CASES {
        for seed in 0..64_i32 {
            for initial in [0, 0x02064000] {
                let mut m = machine();
                m.ctx.fpscr = initial;
                m.ctx.fpr[a] = f64::from((seed * 977 - 19001) as f32 / 256.0);
                m.ctx.fpr[c] = f64::from((seed * 463 - 7001) as f32 / 4096.0);
                m.ctx.fpr[b] = f64::from((seed * 257 - 8191) as f32 / 16384.0);
                let before = m.ctx.clone();
                let exact = before.fpr[a] * before.fpr[c] + before.fpr[b];
                let value =
                    (before.fpr[a] as f32).mul_add(before.fpr[c] as f32, before.fpr[b] as f32);
                compiled::dispatch(&mut m, entry).unwrap();
                let mut expected = before.fpr.map(f64::to_bits);
                expected[d] = f64::from(value).to_bits();
                assert_eq!(m.ctx.fpr.map(f64::to_bits), expected);
                assert_eq!(m.ctx.fpscr, expected_status(initial, value, exact));
                assert_eq!(m.ctx.fpscr_unknown_mask, 0);
                assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask & !(1 << d));
                assert_eq!(m.ctx.gpr, before.gpr);
                assert_eq!(m.ctx.vr, before.vr);
                assert_eq!(
                    (m.ctx.lr, m.ctx.ctr, m.ctx.cr, m.ctx.xer),
                    (before.lr, before.ctr, before.cr, before.xer)
                );
            }
        }
    }
}

#[test]
fn fused_cancellation_intermediate_range_and_ties_use_one_final_rounding() {
    let eps = 2_f64.powi(-23);
    let (value, status) = bounded_fmadds(1.0 + eps, 1.0 - eps, -1.0, 0).unwrap();
    assert_eq!(value, -2_f64.powi(-46));
    assert_eq!(status, 0x8000);
    assert_eq!(
        ((1.0_f32 + eps as f32) * (1.0_f32 - eps as f32) - 1.0).to_bits(),
        0
    );
    assert_eq!(
        bounded_fmadds(f64::from(f32::MAX), 2.0, -f64::from(f32::MAX), 0).unwrap(),
        (f64::from(f32::MAX), 0x4000)
    );
    for (a, c, b, expected, status) in [
        (1.0, 1.0, 2_f64.powi(-24), 1.0, 0x82024000),
        (1.0 + eps, 1.0, 2_f64.powi(-24), 1.0 + 2.0 * eps, 0x82064000),
        (-0.0, 1.0, -0.0, -0.0, 0x12000),
        (-0.0, 1.0, 0.0, 0.0, 0x2000),
        (1.0, -1.0, 1.0, 0.0, 0x2000),
    ] {
        let result = bounded_fmadds(a, c, b, 0).unwrap();
        assert_eq!(result.0.to_bits(), expected.to_bits());
        assert_eq!(result.1, status);
    }
}

#[test]
fn unsupported_inputs_controls_and_results_preserve_the_entire_destination_state() {
    let entry = compiled::CASES[0].0;
    let (_, _, a, c, b) = compiled::CASES[0];
    for (av, cv, bv, status) in [
        (f64::NAN, 1.0, 0.0, 0),
        (1.0, f64::INFINITY, 0.0, 0),
        (1.0, 1.0, f64::from(f32::from_bits(1)), 0),
        (1.0 + 2_f64.powi(-40), 1.0, 0.0, 0),
        (f64::from(f32::MAX), 2.0, 0.0, 0),
        (f64::from(f32::MIN_POSITIVE), 0.5, 0.0, 0),
        (f64::from(f32::MAX), 1.0, f64::from(f32::MIN_POSITIVE), 0),
        (1.0, 1.0, 1.0, 1),
        (1.0, 1.0, 1.0, 4),
        (1.0, 1.0, 1.0, 8),
    ] {
        let mut m = machine();
        m.ctx.fpr[a] = av;
        m.ctx.fpr[c] = cv;
        m.ctx.fpr[b] = bv;
        m.ctx.fpscr = status;
        let before = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
        assert_eq!(m.ctx.fpscr, before.fpscr);
        assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
        assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
        assert_eq!((m.ctx.cr, m.ctx.xer), (before.cr, before.xer));
    }
}

#[test]
fn neighboring_fused_forms_and_record_bit_are_not_admitted() {
    for word in [
        0xec2218fa_u32 | 1,
        0xec2218f8,
        0xec2218fc,
        0xec2218fe,
        0xfc2218fa,
    ] {
        let image = [word.to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat();
        assert!(
            emit(
                &image,
                0x1000,
                &[Function {
                    address: 0x1000,
                    instructions: 2
                }]
            )
            .is_err()
        );
    }
}

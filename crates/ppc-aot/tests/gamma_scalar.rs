use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/gamma_scalar.rs"));
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0000000000001 + r as u64));
    m.ctx.fpscr_unknown_mask = 0x1f000;
    m.ctx.fpr_integer_mask = 0xa5a5a5a5;
    for r in 0..32 {
        m.invalidate_gpr(r, 0x1110)
    }
    m
}
fn status(before: u32, value: f64, exact: f64, integer: bool) -> u32 {
    let class = if integer {
        0
    } else {
        match (value.is_sign_negative(), value == 0.0) {
            (false, false) => 4,
            (true, false) => 8,
            (false, true) => 2,
            (true, true) => 18,
        }
    };
    let mut out = (before & !0x7f000) | (class << 12);
    if value != exact {
        out |= 0x02020000;
        if before & 0x02000000 == 0 {
            out |= 0x80000000;
        }
        if value.abs() > exact.abs() {
            out |= 0x40000;
        }
    }
    out
}
#[test]
fn canonical_gamma_classes_aliases_and_status_follow_independent_small_dyadics() {
    for &(entry, class, d, a, c, b) in compiled::CASES {
        for seed in 0..16i32 {
            for initial in [0, 0x02064000] {
                let mut m = machine();
                m.ctx.fpscr = initial;
                if class == 6 {
                    m.ctx.fpr[b] = f64::from(seed * 19 - 127) / 4.0;
                } else {
                    m.ctx.fpr[a] = f64::from(seed * 977 - 19001) / 256.0;
                    if class <= 4 {
                        m.ctx.fpr[c] = f64::from(seed * 463 - 7001) / 4096.0;
                    }
                    if class != 1 {
                        m.ctx.fpr[b] = if class == 5 {
                            2.0f64.powi(seed % 7 - 3)
                        } else {
                            f64::from(seed * 257 - 8191) / 16384.0
                        };
                    }
                }
                let before = m.ctx.clone();
                // Products and sums of these short binary fractions fit in53bits,
                // so ordinary host expressions are exact independent real oracles.
                let exact = match class {
                    0 | 3 => before.fpr[a] * before.fpr[c] - before.fpr[b],
                    1 => before.fpr[a] * before.fpr[c],
                    2 => before.fpr[a] * before.fpr[c] + before.fpr[b],
                    4 => -(before.fpr[a] * before.fpr[c] - before.fpr[b]),
                    5 => before.fpr[a] / before.fpr[b],
                    _ => before.fpr[b],
                };
                let value = if class == 0 {
                    f64::from(exact as f32)
                } else if class == 6 {
                    exact.round_ties_even()
                } else {
                    exact
                };
                let mut fprs = before.fpr.map(f64::to_bits);
                fprs[d] = if class == 6 {
                    (value as i64) as u64
                } else {
                    value.to_bits()
                };
                compiled::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.fpr.map(f64::to_bits), fprs, "class{class} seed{seed}");
                assert_eq!(m.ctx.fpscr, status(initial, value, exact, class == 6));
                assert_eq!(
                    m.ctx.fpscr_unknown_mask,
                    if class == 6 { 0x1f000 } else { 0 }
                );
                assert_eq!(
                    m.ctx.fpr_integer_mask,
                    if class == 6 {
                        before.fpr_integer_mask | (1 << d)
                    } else {
                        before.fpr_integer_mask & !(1 << d)
                    }
                );
                assert_eq!(m.ctx.gpr, before.gpr);
                assert_eq!(m.ctx.vr, before.vr);
                assert_eq!(
                    (
                        m.ctx.cr,
                        m.ctx.cr_unknown_mask,
                        m.ctx.lr,
                        m.ctx.ctr,
                        m.ctx.xer
                    ),
                    (
                        before.cr,
                        before.cr_unknown_mask,
                        before.lr,
                        before.ctr,
                        before.xer
                    )
                );
                for r in 0..32 {
                    assert_eq!(m.gpr_unknown_origin(r), Some(0x1110));
                }
            }
        }
    }
}
#[test]
fn canonical_fused_precision_integer_ties_and_division_rounding_use_source_roles() {
    for (class, a, c, b, bits, expected_status) in [
        (
            0,
            1.0 + 2f64.powi(-23),
            1.0 - 2f64.powi(-23),
            1.0,
            (-2f64.powi(-46)).to_bits(),
            0x8000,
        ),
        (
            1,
            1.0 + 2f64.powi(-27),
            1.0 - 2f64.powi(-27),
            0.0,
            1f64.to_bits(),
            0x82064000,
        ),
        (
            2,
            1.0 + 2f64.powi(-27),
            1.0 - 2f64.powi(-27),
            -1.0,
            (-2f64.powi(-54)).to_bits(),
            0x8000,
        ),
        (
            3,
            1.0 + 2f64.powi(-27),
            1.0 - 2f64.powi(-27),
            1.0,
            (-2f64.powi(-54)).to_bits(),
            0x8000,
        ),
        (4, 1.0, 1.0, 1.0, (-0f64).to_bits(), 0x12000),
        (5, 1.0, 0.0, 10.0, 0x3fb999999999999a, 0x82064000),
        (6, 0.0, 0.0, 2.5, 2, 0x82020000),
        (6, 0.0, 0.0, 3.5, 4, 0x82060000),
        (6, 0.0, 0.0, -2.5, (-2i64) as u64, 0x82020000),
    ] {
        let &(entry, _, d, ra, rc, rb) = compiled::CASES.iter().find(|x| x.1 == class).unwrap();
        let mut m = machine();
        m.ctx.fpr[ra] = a;
        m.ctx.fpr[rc] = c;
        m.ctx.fpr[rb] = b;
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.fpr[d].to_bits(), bits);
        assert_eq!(m.ctx.fpscr, expected_status);
        assert_eq!(m.fpr_has_integer_origin(d), class == 6);
    }
}
#[test]
fn canonical_gamma_faults_publish_neither_destination_status_nor_provenance() {
    for class in 0..7 {
        for mode in 0..3 {
            let &(entry, _, _, a, c, b) = compiled::CASES.iter().find(|x| x.1 == class).unwrap();
            let mut m = machine();
            m.ctx.fpr[a] = 1.0;
            m.ctx.fpr[c] = 1.0;
            m.ctx.fpr[b] = 1.0;
            if mode == 0 {
                m.ctx.fpscr = 1;
            } else if class == 6 {
                m.ctx.fpr[b] = if mode == 1 { f64::NAN } else { 2f64.powi(63) };
            } else if class == 5 {
                m.ctx.fpr[b] = if mode == 1 { 0.0 } else { f64::INFINITY };
            } else {
                m.ctx.fpr[a] = if mode == 1 { f64::NAN } else { f64::INFINITY };
            }
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, entry).unwrap_err(),
                Fault::UnsupportedFloatingPoint
            );
            assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
            assert_eq!(
                (
                    m.ctx.fpscr,
                    m.ctx.fpscr_unknown_mask,
                    m.ctx.fpr_integer_mask
                ),
                (
                    before.fpscr,
                    before.fpscr_unknown_mask,
                    before.fpr_integer_mask
                )
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!(
                (
                    m.ctx.cr,
                    m.ctx.cr_unknown_mask,
                    m.ctx.xer,
                    m.ctx.lr,
                    m.ctx.ctr
                ),
                (
                    before.cr,
                    before.cr_unknown_mask,
                    before.xer,
                    before.lr,
                    before.ctr
                )
            );
        }
    }
}
#[test]
fn canonical_gamma_reserved_record_and_unselected_neighbors_stay_strict() {
    let aform = |xo: u32, a: u32, b: u32, c: u32| {
        (63 << 26) | (7 << 21) | (a << 16) | (b << 11) | (c << 6) | (xo << 1)
    };
    for word in [
        aform(25, 1, 3, 2),
        aform(18, 1, 3, 2),
        (63 << 26) | (7 << 21) | (1 << 16) | (3 << 11) | (814 << 1),
        aform(29, 1, 3, 2) | 1,
        aform(31, 1, 3, 2),
        ((59 << 26) | (7 << 21) | (1 << 16) | (3 << 11) | (2 << 6) | (28 << 1)) | 1,
    ] {
        let mut bytes = word.to_be_bytes().to_vec();
        bytes.extend_from_slice(&0x4e800020u32.to_be_bytes());
        assert!(
            emit(
                &bytes,
                0x1000,
                &[Function {
                    address: 0x1000,
                    instructions: 2
                }]
            )
            .unwrap_err()
            .contains("unsupported instruction")
        );
    }
}

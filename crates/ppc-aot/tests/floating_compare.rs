use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/floating_compare.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = 0xffff_ffff;
    m.ctx.xer = 0xa000_0000;
    m.ctx.ctr = 0x1122_3344;
    m.ctx.fpscr = 0x8207_f000;
    m.ctx.fpscr_unknown_mask = 0x1f000;
    m.ctx.fpr_integer_mask = 0xa5a5_a5a5;
    for r in 0..32 {
        m.ctx.gpr[r] = r as u64 * 0x0101_0101;
        m.ctx.fpr[r] = f64::from_bits(0x7ff8_1234_0000_0000 | r as u64);
        m.invalidate_gpr(r, 0x1234);
    }
    m
}

#[test]
fn compare_updates_each_cr_field_and_only_defined_fpcc_bits() {
    let pairs = [
        (-7.0, 3.0, 8),
        (7.0, -3.0, 4),
        (-7.0, -7.0, 2),
        (0.0, -0.0, 2),
        (-0.0, 0.0, 2),
        (f64::MIN_POSITIVE, 0.0, 4),
        (-f64::MIN_POSITIVE, -0.0, 8),
        (f64::MAX, -f64::MAX, 4),
        (-f64::MAX, f64::MAX, 8),
    ];
    for field in 0..8 {
        for (base, a, b) in [(0x60000, 1, 2), (0x60200, 31, 0)] {
            for (left, right, code) in pairs {
                for c_bit in [0, 0x10000] {
                    let mut m = machine();
                    m.ctx.fpr[a] = left;
                    m.ctx.fpr[b] = right;
                    m.ctx.fpscr = 0x8206_f000 | c_bit;
                    let before = m.ctx.clone();
                    compiled::dispatch(&mut m, base + field * 0x20).unwrap();
                    let shift = 28 - 4 * field;
                    assert_eq!(m.ctx.cr, (before.cr & !(15 << shift)) | (code << shift));
                    assert_eq!(
                        m.ctx.cr_unknown_mask,
                        before.cr_unknown_mask & !(15 << shift)
                    );
                    assert_eq!(m.ctx.fpscr, (before.fpscr & !0xf000) | (code << 12));
                    assert_eq!(m.ctx.fpscr_unknown_mask, 0x10000);
                    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
                    assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
                    assert_eq!(m.ctx.gpr, before.gpr);
                    assert_eq!(m.ctx.vr, before.vr);
                    assert_eq!(
                        (m.ctx.xer, m.ctx.ctr, m.ctx.lr),
                        (before.xer, before.ctr, before.lr)
                    );
                    for r in 0..32 {
                        assert!(!m.gpr_known(r));
                    }
                }
            }
        }
        let mut m = machine();
        m.ctx.fpr[1] = -61.0;
        m.ctx.fpscr_unknown_mask = 0;
        compiled::dispatch(&mut m, 0x60400 + field * 0x20).unwrap();
        assert_eq!((m.ctx.cr >> (28 - 4 * field)) & 15, 2);
        assert_eq!(m.ctx.fpscr_unknown_mask, 0);
    }
}

#[test]
fn actual_compare_word_uses_f0_f13_and_preserves_rounding_flags_and_integer_origins() {
    let mut m = machine();
    m.ctx.fpr[0] = f64::from(f32::from_bits(0x38d1_b717));
    m.ctx.fpr[13] = 61.0;
    compiled::dispatch(&mut m, 0x60700).unwrap();
    assert_eq!(m.ctx.cr, 0x1234_5688);
    assert_eq!(m.ctx.fpscr, 0x8207_8000);
    assert_eq!(m.ctx.fpscr_unknown_mask, 0x10000);
    assert_eq!(m.ctx.fpr_integer_mask, 0xa5a5_a5a5);
}

#[test]
fn unsupported_compare_inputs_fault_before_any_architectural_effect() {
    for bits in [
        1,
        0x8000_0000_0000_0001,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff8_0000_0000_0123,
        0x7ff0_0000_0000_0123,
    ] {
        for source in [1, 2] {
            let mut m = machine();
            m.ctx.fpr[1] = 1.0;
            m.ctx.fpr[2] = 2.0;
            m.ctx.fpr[source] = f64::from_bits(bits);
            assert_compare_fault(&mut m);
        }
    }
    for control in [1, 2, 3, 4, 8, 0x800, 0x4000_0000] {
        let mut m = machine();
        m.ctx.fpr[1] = 1.0;
        m.ctx.fpr[2] = 2.0;
        m.ctx.fpscr |= control;
        assert_compare_fault(&mut m);
    }
}

fn assert_compare_fault(m: &mut Machine) {
    m.memory.map(GuestAddr(0x2000), vec![0xa5; 16]).unwrap();
    let before = m.ctx.clone();
    assert_eq!(
        compiled::dispatch(m, 0x60000),
        Err(Fault::UnsupportedFloatingPoint)
    );
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(
        (m.ctx.xer, m.ctx.ctr, m.ctx.lr),
        (before.xer, before.ctr, before.lr)
    );
    assert_eq!(
        m.memory.read::<16>(GuestAddr(0x2000), 1).unwrap(),
        [0xa5; 16]
    );
}

#[test]
fn single_subtract_rounds_once_and_clears_destination_integer_origin_after_success() {
    // The four large-integer cases straddle halfway points in a 2-unit binade.
    // Expected bits and increment/inexact status come from integer distances.
    let cases = [
        (7.0, 3.0, 0x4080_0000, 0x4000),
        (3.0, 7.0, 0xc080_0000, 0x8000),
        (0.0, -0.0, 0, 0x2000),
        (-0.0, 0.0, 0x8000_0000, 0x12000),
        (3.0, 3.0, 0, 0x2000),
        (16_777_216.0, -1.0, 0x4b80_0000, 0x8202_4000),
        (16_777_216.0, -3.0, 0x4b80_0002, 0x8206_4000),
        (-16_777_216.0, 1.0, 0xcb80_0000, 0x8202_8000),
        (-16_777_216.0, 3.0, 0xcb80_0002, 0x8206_8000),
    ];
    for destination in 0..3 {
        for (a, b, bits, status) in cases {
            let mut m = machine();
            m.ctx.fpscr = 0;
            m.ctx.fpr[1] = a;
            m.ctx.fpr[2] = b;
            m.set_fpr_integer_origin(destination, true);
            let before = m.ctx.clone();
            compiled::dispatch(&mut m, 0x60600 + destination as u32 * 0x20).unwrap();
            assert_eq!(
                m.ctx.fpr[destination].to_bits(),
                f64::from(f32::from_bits(bits)).to_bits()
            );
            assert_eq!(m.ctx.fpscr, status);
            assert_eq!(m.ctx.fpscr_unknown_mask, 0);
            assert_eq!(
                m.ctx.fpr_integer_mask,
                before.fpr_integer_mask & !(1 << destination)
            );
            for r in 0..32 {
                if r != destination {
                    assert_eq!(m.ctx.fpr[r].to_bits(), before.fpr[r].to_bits());
                }
            }
            assert_eq!(m.ctx.cr, before.cr);
            assert_eq!(
                (m.ctx.xer, m.ctx.ctr, m.ctx.lr),
                (before.xer, before.ctr, before.lr)
            );
        }
    }
}

#[test]
fn single_subtract_failures_preserve_status_and_destination_metadata() {
    for (a, b, control) in [
        (1.0, 2.0, 1),
        (1.0, f64::NAN, 0),
        (f64::INFINITY, 1.0, 0),
        (1.0 + f64::EPSILON, 0.0, 0),
        (
            f64::from(f32::MIN_POSITIVE),
            f64::from(f32::from_bits(0x0080_0001)),
            0,
        ),
        (f64::from(f32::MAX), -f64::from(f32::MAX), 0),
    ] {
        for destination in 0..3 {
            let mut m = machine();
            m.ctx.fpscr |= control;
            m.ctx.fpr[1] = a;
            m.ctx.fpr[2] = b;
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, 0x60600 + destination * 0x20),
                Err(Fault::UnsupportedFloatingPoint)
            );
            assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
            assert_eq!(m.ctx.fpscr, before.fpscr);
            assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
            assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
            assert_eq!(m.ctx.cr, before.cr);
        }
    }
}

#[test]
fn compare_and_single_subtract_reject_reserved_and_neighbor_forms() {
    let compare = 0xff00_6800;
    let subtract = 0xed20_5028;
    for word in [
        compare | 1,
        compare | (1 << 21),
        compare | (1 << 22),
        compare | (32 << 1), // FCMPO is a distinct unimplemented contract.
        subtract | 1,
        subtract | (1 << 6),
        subtract | (16 << 6),
    ] {
        let bytes: Vec<_> = [word, 0x4e800020_u32]
            .iter()
            .flat_map(|w| w.to_be_bytes())
            .collect();
        assert!(
            emit(
                &bytes,
                0,
                &[Function {
                    address: 0,
                    instructions: 2
                }]
            )
            .is_err(),
            "{word:08x}"
        );
    }
}

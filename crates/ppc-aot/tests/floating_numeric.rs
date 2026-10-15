use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/floating_numeric.rs"));
}

const CLASS: u32 = 0x1f000;
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xa000_0000;
    m.ctx.fpscr = 0x8202_4000;
    m.ctx.fpscr_unknown_mask = CLASS;
    m.ctx.fpr_integer_mask = 0xa5a5_a5a5;
    m
}

#[test]
fn conversions_preserve_integer_bits_and_separate_undefined_classification() {
    for n in [-20_000_i64, -61, -1, 0, 1, 61, 20_000, 16_777_216] {
        for (base, destination) in [(0x50000, 0), (0x50200, 1)] {
            let mut m = machine();
            m.ctx.fpr[1] = f64::from_bits(n as u64);
            let origins = m.ctx.fpr_integer_mask;
            compiled::dispatch(&mut m, base).unwrap();
            assert_eq!(m.ctx.fpr[destination], n as f64);
            assert_eq!(m.ctx.fpscr_unknown_mask, 0);
            assert_eq!(m.ctx.fpr_integer_mask, origins & !(1 << destination));
            let class = if n < 0 {
                8
            } else if n == 0 {
                2
            } else {
                4
            };
            assert_eq!(m.ctx.fpscr, 0x8200_0000 | (class << 12));

            m.ctx.fpr[1] = n as f64;
            compiled::dispatch(&mut m, base + 0x20).unwrap();
            assert_eq!(m.ctx.fpr[destination], n as f64);
            assert_eq!(m.ctx.fpscr_unknown_mask, 0);
            assert!(!m.fpr_has_integer_origin(destination));

            m.ctx.fpr[1] = n as f64;
            compiled::dispatch(&mut m, base + 0x60).unwrap();
            assert_eq!(m.ctx.fpr[destination].to_bits(), n as u64);
            assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
            assert_eq!(m.ctx.fpscr, 0x8200_0000);
            assert!(m.fpr_has_integer_origin(destination));
            assert_eq!(
                (m.ctx.lr, m.ctx.cr, m.ctx.xer),
                (0x8000, 0x1234_5678, 0xa000_0000)
            );
        }
    }
}

#[test]
fn arithmetic_uses_distinct_a_b_c_operands_and_clears_old_integer_provenance() {
    for (offset, expected) in [(0x40, 21.0), (0xe0, -4.0), (0x100, 10.0)] {
        for (base, destination) in [(0x50000, 0), (0x50200, 1)] {
            let mut m = machine();
            m.ctx.fpr[0] = 1234.0;
            m.ctx.fpr[1] = 3.0;
            m.ctx.fpr[2] = 7.0;
            m.set_fpr_integer_origin(destination, true);
            let origins = m.ctx.fpr_integer_mask;
            compiled::dispatch(&mut m, base + offset).unwrap();
            assert_eq!(m.ctx.fpr[destination], expected);
            assert_eq!(m.ctx.fpscr_unknown_mask, 0);
            assert_eq!(m.ctx.fpr_integer_mask, origins & !(1 << destination));
            assert_eq!(
                m.ctx.fpscr,
                if expected < 0.0 {
                    0x8200_8000
                } else {
                    0x8200_4000
                }
            );
            assert_eq!(m.ctx.cr, 0x1234_5678);
            assert_eq!(m.ctx.xer, 0xa000_0000);
        }
    }
}

#[test]
fn numeric_failures_preserve_destination_status_unknown_bits_and_provenance() {
    for offset in [0, 0x20, 0x40, 0x60, 0xe0, 0x100] {
        for base in [0x50000, 0x50200] {
            let mut m = machine();
            m.ctx.fpr[0] = 19.0;
            m.ctx.fpr[1] = 61.0;
            m.ctx.fpr[2] = 1.0;
            m.ctx.fpscr = 1; // unsupported rounding control
            let bits = m.ctx.fpr.map(f64::to_bits);
            let origins = m.ctx.fpr_integer_mask;
            assert_eq!(
                compiled::dispatch(&mut m, base + offset),
                Err(Fault::UnsupportedFloatingPoint)
            );
            assert_eq!(m.ctx.fpr.map(f64::to_bits), bits);
            assert_eq!(m.ctx.fpr_integer_mask, origins);
            assert_eq!(m.ctx.fpscr, 1);
            assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
        }
    }
}

#[test]
fn sign_operations_preserve_payloads_status_and_integer_ancestry_with_aliases() {
    for bits in [
        0,
        1,
        0x8000_0000_0000_0000,
        0x8000_0000_0000_0001,
        0x3ff0_0000_0000_0000,
        0xbff0_0000_0000_0000,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff0_0000_1234_5678,
        0xfff8_0000_dead_beef,
    ] {
        for integer in [false, true] {
            for (base, destination) in [(0x50000, 0), (0x50200, 1)] {
                for (offset, expected) in [
                    (0xa0, bits & 0x7fff_ffff_ffff_ffff),
                    (0xc0, bits ^ 0x8000_0000_0000_0000),
                ] {
                    let mut m = machine();
                    m.ctx.fpr[1] = f64::from_bits(bits);
                    m.set_fpr_integer_origin(1, integer);
                    m.ctx.fpscr = 0xffff_ffff; // these raw moves do not consume controls
                    let before = m.ctx.fpr.map(f64::to_bits);
                    let origins = m.ctx.fpr_integer_mask;
                    compiled::dispatch(&mut m, base + offset).unwrap();
                    let mut expected_fprs = before;
                    expected_fprs[destination] = expected;
                    assert_eq!(m.ctx.fpr.map(f64::to_bits), expected_fprs);
                    assert_eq!(
                        m.ctx.fpr_integer_mask,
                        (origins & !(1 << destination)) | (u32::from(integer) << destination)
                    );
                    assert_eq!(m.ctx.fpscr, 0xffff_ffff);
                    assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
                    assert_eq!(m.ctx.cr, 0x1234_5678);
                }
            }
        }
    }
}

#[test]
fn select_copies_exact_chosen_payload_and_origin_for_all_aliases_and_selector_classes() {
    for (selector, nonnegative) in [
        (0, true),
        (0x8000_0000_0000_0000, true),
        (1, true),
        (0x8000_0000_0000_0001, false),
        (0x3ff0_0000_0000_0000, true),
        (0xbff0_0000_0000_0000, false),
        (0x7ff0_0000_0000_0000, true),
        (0xfff0_0000_0000_0000, false),
        (0x7ff0_0000_0000_0001, false),
        (0xfff8_0000_dead_beef, false),
    ] {
        for (entry, destination) in [(0x50120, 0), (0x50320, 1), (0x50340, 2), (0x50360, 3)] {
            for reverse in [false, true] {
                let mut m = machine();
                m.ctx.fpr[1] = f64::from_bits(selector);
                m.ctx.fpr[2] = f64::from_bits(0x7ff0_0000_1234_5678);
                m.ctx.fpr[3] = f64::from_bits(0xfff8_0000_dead_beef);
                m.set_fpr_integer_origin(2, !reverse);
                m.set_fpr_integer_origin(3, reverse);
                let before = m.ctx.fpr.map(f64::to_bits);
                let origins = m.ctx.fpr_integer_mask;
                let source = if nonnegative { 2 } else { 3 };
                let integer = m.fpr_has_integer_origin(source);
                compiled::dispatch(&mut m, entry).unwrap();
                let mut expected = before;
                expected[destination] = before[source];
                assert_eq!(m.ctx.fpr.map(f64::to_bits), expected);
                assert_eq!(
                    m.ctx.fpr_integer_mask,
                    (origins & !(1 << destination)) | (u32::from(integer) << destination)
                );
                assert_eq!(m.ctx.fpscr, 0x8202_4000);
                assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
                assert_eq!((m.ctx.cr, m.ctx.xer), (0x1234_5678, 0xa000_0000));
            }
        }
    }
}

#[test]
fn raw_integer_word_store_requires_conversion_origin_and_checks_addresses_transactionally() {
    for (entry, source, a, b) in [
        (0x50080, 0, 3, 4),
        (0x50400, 0, 0, 4),
        (0x50420, 0, 3, 0),
        (0x50440, 0, 0, 0),
        (0x50460, 31, 3, 4),
    ] {
        let mut m = machine();
        m.memory.map(GuestAddr(0x2000), vec![0xa5; 12]).unwrap();
        m.ctx.gpr[a] = 0;
        m.ctx.gpr[b] = 0x2004;
        m.ctx.fpr[source] = f64::from_bits(0xffff_ffff_89ab_cdef);
        m.set_fpr_integer_origin(source, true);
        for register in 0..32 {
            if register != b && (a == 0 || register != a) {
                m.invalidate_gpr(register, 0x1110);
            }
        }
        let origins = m.ctx.fpr_integer_mask;
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(
            m.memory.read::<12>(GuestAddr(0x2000), 1).unwrap(),
            [
                0xa5, 0xa5, 0xa5, 0xa5, 0x89, 0xab, 0xcd, 0xef, 0xa5, 0xa5, 0xa5, 0xa5
            ]
        );
        assert_eq!(m.ctx.fpr_integer_mask, origins);
        assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
        assert_eq!(m.ctx.fpscr, 0x8202_4000);
    }
    for case in 0..6 {
        let mut m = machine();
        m.ctx.gpr[3] = 0x2000;
        m.ctx.gpr[4] = 4;
        m.ctx.fpr[0] = f64::from_bits(0x1234_5678);
        m.set_fpr_integer_origin(0, true);
        m.memory.map(GuestAddr(0x2000), vec![0xa5; 8]).unwrap();
        match case {
            0 => m.set_fpr_integer_origin(0, false),
            1 => m.invalidate_gpr(3, 0x1110),
            2 => m.invalidate_gpr(4, 0x1114),
            3 => m.ctx.gpr[4] = 1,
            4 => m.ctx.gpr[4] = 8,
            5 => m.ctx.gpr[4] = 0x1000,
            _ => unreachable!(),
        }
        let before = m.ctx.fpr.map(f64::to_bits);
        let origins = m.ctx.fpr_integer_mask;
        assert!(compiled::dispatch(&mut m, 0x50080).is_err());
        assert_eq!(m.ctx.fpr.map(f64::to_bits), before);
        assert_eq!(m.ctx.fpr_integer_mask, origins);
        assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
        assert_eq!(m.memory.read::<8>(GuestAddr(0x2000), 1).unwrap(), [0xa5; 8]);
    }
}

#[test]
fn existing_load_and_single_arithmetic_writes_clear_integer_origin_only_on_success() {
    for entry in [0x50500, 0x50520, 0x50540, 0x50560] {
        let mut m = machine();
        m.ctx.gpr[3] = 0x2000;
        m.ctx.fpr[1] = 2.0;
        m.ctx.fpr[2] = 1.0;
        let data = if entry == 0x50500 {
            2.0_f32.to_bits().to_be_bytes().to_vec()
        } else {
            2.0_f64.to_bits().to_be_bytes().to_vec()
        };
        m.memory.map(GuestAddr(0x2000), data).unwrap();
        m.set_fpr_integer_origin(0, true);
        compiled::dispatch(&mut m, entry).unwrap();
        assert!(!m.fpr_has_integer_origin(0));
        assert_eq!(
            m.ctx.fpscr_unknown_mask,
            if entry < 0x50540 { CLASS } else { 0 }
        );
        if entry < 0x50540 {
            m.ctx.gpr[3] = 0x4000;
            m.set_fpr_integer_origin(0, true);
            let bits = m.ctx.fpr[0].to_bits();
            assert!(compiled::dispatch(&mut m, entry).is_err());
            assert!(m.fpr_has_integer_origin(0));
            assert_eq!(m.ctx.fpr[0].to_bits(), bits);
        }
    }
}

#[test]
fn complete_integer_float_integer_store_sequence_keeps_raw_bits_and_undefined_status_explicit() {
    for n in [-61_i64, 0, 61, 20_000] {
        let mut m = machine();
        m.ctx.gpr[3] = 0x2000;
        m.ctx.gpr[4] = 0x2010;
        m.ctx.fpr[0] = 1.0;
        let mut memory = vec![0xa5; 24];
        memory[..8].copy_from_slice(&n.to_be_bytes());
        m.memory.map(GuestAddr(0x2000), memory).unwrap();
        compiled::dispatch(&mut m, 0x50600).unwrap();
        assert_eq!(m.memory.load_u32(GuestAddr(0x2010)).unwrap(), n as u32);
        assert_eq!(m.ctx.fpr[5].to_bits(), n as u64);
        assert!(m.fpr_has_integer_origin(5));
        for register in 1..5 {
            assert!(!m.fpr_has_integer_origin(register));
        }
        assert_eq!(m.ctx.fpscr_unknown_mask, CLASS);
        assert_eq!(m.ctx.fpscr, 0x8200_0000);
    }
}

#[test]
fn numeric_decode_rejects_record_reserved_and_unimplemented_neighbor_forms() {
    let x = |xo: u32| (63 << 26) | (1 << 21) | (2 << 11) | (xo << 1);
    let a = |op: u32, xo: u32| (op << 26) | (1 << 21) | (2 << 16) | (3 << 11) | (xo << 1);
    let mut invalid = Vec::new();
    for xo in [12, 815, 846, 40, 264] {
        invalid.extend([x(xo) | 1, x(xo) | (1 << 16)]);
    }
    for xo in [20, 21] {
        invalid.extend([a(63, xo) | 1, a(63, xo) | (1 << 6)]);
    }
    let multiply = (59 << 26) | (1 << 21) | (2 << 16) | (3 << 6) | (25 << 1);
    invalid.extend([
        multiply | 1,
        multiply | (1 << 11),
        a(63, 23) | 1,
        (31 << 26) | (983 << 1) | 1,
        x(814),
        a(63, 18),
        a(63, 25),
    ]);
    for word in invalid {
        let bytes: Vec<_> = [word, 0x4e800020]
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

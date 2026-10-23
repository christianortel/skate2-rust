use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/doubleword_calibration.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = 0x123456789;
    m.ctx.cr = 0xa1234567;
    m.ctx.cr_unknown_mask = 0x105;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = u32::MAX;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.gpr = std::array::from_fn(|i| 0x1234567800000000 | i as u64);
    m.ctx.vr = [[0xa5; 16]; 128];
    m
}
fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}

#[test]
fn tdi_all_conditions_signed_immediates_and_full_register_width() {
    for &(pc, a, options, immediate, word) in compiled::TRAPS {
        for value in [
            0,
            1,
            255,
            0x7fffffff,
            0x80000000,
            0xffffffff,
            1 << 32,
            1 << 63,
            u64::MAX,
            immediate as i64 as u64,
        ] {
            let mut m = machine();
            m.ctx.gpr[a] = value;
            let before = format!("{:?}", m.ctx);
            let sign = i64::from(immediate);
            let unsigned = sign as u64;
            let predicates = [
                (16, (value as i64) < sign),
                (8, (value as i64) > sign),
                (4, value == unsigned),
                (2, value < unsigned),
                (1, value > unsigned),
            ];
            let trapped = predicates
                .into_iter()
                .any(|(mask, yes)| options & mask != 0 && yes);
            let result = compiled::dispatch(&mut m, pc);
            assert_eq!(
                result,
                if trapped {
                    Err(Fault::GuestTrap { pc, word })
                } else {
                    Ok(())
                }
            );
            assert_eq!(format!("{:?}", m.ctx), before);
            assert_eq!(origins(&m), [None; 32]);
            assert_eq!(m.last_pc, Some(if trapped { pc } else { pc + 4 }));
            assert_eq!(m.memory.regions().count(), 0);
            assert!(m.reconstructed_blocks.is_empty());
        }
        let mut m = machine();
        m.invalidate_gpr(a, 0x1000);
        let before = format!("{:?}", m.ctx);
        let known = origins(&m);
        assert_eq!(
            compiled::dispatch(&mut m, pc),
            if options == 0 {
                Ok(())
            } else {
                Err(Fault::UnknownGpr {
                    register: a,
                    provenance_pc: 0x1000,
                })
            }
        );
        assert_eq!(format!("{:?}", m.ctx), before);
        assert_eq!(origins(&m), known);
    }
}

#[test]
fn divdu_preserves_full_quotients_aliases_and_status() {
    let values = [
        0,
        1,
        2,
        49_875_000,
        3_192_000_000,
        0xffffffff,
        1 << 32,
        1 << 63,
        u64::MAX,
    ];
    for &(pc, d, a, b) in compiled::DIVIDES {
        for numerator in values {
            for denominator in values.into_iter().filter(|&v| v != 0) {
                let mut m = machine();
                m.invalidate_gpr(d, 0x1000);
                m.ctx.gpr[a] = numerator;
                m.ctx.gpr[b] = denominator;
                m.mark_gprs_known((1 << a) | (1 << b));
                let mut expected = m.ctx.clone();
                let numerator = u128::from(m.ctx.gpr[a]);
                let denominator = u128::from(m.ctx.gpr[b]);
                let known = origins(&m);
                compiled::dispatch(&mut m, pc).unwrap();
                let quotient = u128::from(m.ctx.gpr[d]);
                // Independent defining quotient/remainder bounds, including
                // results above u32::MAX and the unsigned high half.
                assert!(quotient * denominator <= numerator);
                assert!((quotient + 1) * denominator > numerator);
                expected.gpr[d] = quotient as u64;
                assert_eq!(format!("{:?}", m.ctx), format!("{expected:?}"));
                for (r, prior) in known.into_iter().enumerate() {
                    assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { prior });
                }
                assert_eq!(m.memory.regions().count(), 0);
                assert!(m.reconstructed_blocks.is_empty());
            }
        }
    }
}

#[test]
fn divdu_zero_or_unknown_source_does_not_publish_a_result() {
    for &(pc, d, a, b) in compiled::DIVIDES {
        for mode in 0..3 {
            let mut m = machine();
            m.ctx.gpr[a] = 3_192_000_000;
            m.ctx.gpr[b] = if mode == 0 { 0 } else { 49_875_000 };
            m.invalidate_gpr(d, 0x1000);
            m.mark_gprs_known((1 << a) | (1 << b));
            let unknown = if mode == 1 { a } else { b };
            if mode != 0 {
                m.invalidate_gpr(unknown, 0x1004);
            }
            let before = format!("{:?}", m.ctx);
            let known = origins(&m);
            assert_eq!(
                compiled::dispatch(&mut m, pc),
                Err(if mode == 0 {
                    Fault::UnsupportedIntegerState
                } else {
                    Fault::UnknownGpr {
                        register: unknown,
                        provenance_pc: 0x1004,
                    }
                })
            );
            assert_eq!(format!("{:?}", m.ctx), before);
            assert_eq!(origins(&m), known);
            assert_eq!(m.last_pc, Some(pc));
        }
    }
}

#[test]
fn divide_record_and_overflow_forms_remain_explicitly_unsupported() {
    let base = (31_u32 << 26) | (3 << 21) | (4 << 16) | (5 << 11) | (457 << 1);
    for extra in [1, 1 << 10, (1 << 10) | 1] {
        assert!(
            emit(
                &[(base | extra).to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat(),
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

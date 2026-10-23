use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/signed_word_division.rs"));
}

const OPERANDS: [(usize, usize, usize); 6] = [
    (5, 3, 4),
    (3, 3, 4),
    (4, 3, 4),
    (31, 0, 30),
    (0, 31, 0),
    (7, 7, 7),
];

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xe000_0000;
    m.ctx.ctr = 0x9876;
    m.ctx.fpscr = 0x8207_f000;
    for r in 0..32 {
        m.ctx.gpr[r] = 0x1234_0000_0000_0000 | r as u64;
    }
    m
}

fn address(index: usize, record: bool) -> u32 {
    0x70000 + index as u32 * 0x40 + u32::from(record) * 0x10
}

#[test]
fn signed_word_quotients_use_low_operands_and_explicit_native_result_policy() {
    let values = [
        i32::MIN,
        i32::MIN + 1,
        -65537,
        -480,
        -40,
        -7,
        -1,
        0,
        1,
        7,
        40,
        480,
        65537,
        i32::MAX,
    ];
    for (index, (d, a, b)) in OPERANDS.into_iter().enumerate() {
        for record in [false, true] {
            for left in values {
                for right in values {
                    if a == b && left != right {
                        continue;
                    }
                    if right == 0 || (left == i32::MIN && right == -1) {
                        continue;
                    }
                    // A wider signed oracle has neither low-word truncation
                    // nor the i32 MIN/-1 overflow behavior of the implementation.
                    let expected = i64::from(left) / i64::from(right);
                    let remainder = i64::from(left) - expected * i64::from(right);
                    assert!(remainder.unsigned_abs() < i64::from(right).unsigned_abs());
                    assert!(remainder == 0 || remainder.signum() == i64::from(left).signum());
                    for upper in [0, 0x0123_4567, 0xffff_ffff] {
                        let mut m = machine();
                        m.ctx.xer = if upper == 0 { 0x6000_0000 } else { 0xe000_0000 };
                        m.ctx.gpr[a] = (upper << 32) | u64::from(left as u32);
                        m.ctx.gpr[b] = ((!upper & 0xffff_ffff) << 32) | u64::from(right as u32);
                        let before = m.ctx.clone();
                        compiled::dispatch(&mut m, address(index, record)).unwrap();
                        for r in 0..32 {
                            assert_eq!(
                                m.ctx.gpr[r],
                                if r == d {
                                    expected as u64
                                } else {
                                    before.gpr[r]
                                }
                            );
                        }
                        let classification = if expected < 0 {
                            8
                        } else if expected > 0 {
                            4
                        } else {
                            2
                        };
                        let cr = if record {
                            (before.cr & 0x0fff_ffff)
                                | ((classification | (before.xer >> 31)) << 28)
                        } else {
                            before.cr
                        };
                        assert_eq!(m.ctx.cr, cr);
                        assert_eq!(
                            (m.ctx.xer, m.ctx.ctr, m.ctx.lr, m.ctx.fpscr),
                            (before.xer, before.ctr, before.lr, before.fpscr)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn undefined_signed_divisions_preserve_destinations_and_status() {
    for (index, (_, a, b)) in OPERANDS.into_iter().enumerate() {
        for record in [false, true] {
            for (left, right) in [(0, 0), (i32::MIN, -1), (42, 0), (i32::MIN, 0)] {
                if a == b && left != right {
                    continue;
                }
                let mut m = machine();
                m.ctx.gpr[a] = 0x1234_5678_0000_0000 | u64::from(left as u32);
                m.ctx.gpr[b] = 0xfedc_ba98_0000_0000 | u64::from(right as u32);
                let before = m.ctx.clone();
                assert_eq!(
                    compiled::dispatch(&mut m, address(index, record)),
                    Err(Fault::UnsupportedIntegerState)
                );
                assert_eq!(m.ctx.gpr, before.gpr);
                assert_eq!(
                    (m.ctx.cr, m.ctx.xer, m.ctx.ctr, m.ctx.lr),
                    (before.cr, before.xer, before.ctr, before.lr)
                );
                assert_eq!(m.last_pc, Some(address(index, record)));
            }
        }
    }
}

#[test]
fn signed_division_guards_both_sources_and_restores_only_written_knowledge() {
    for (index, (d, a, b)) in OPERANDS.into_iter().enumerate() {
        for record in [false, true] {
            for unknown in [a, b] {
                let mut m = machine();
                m.ctx.gpr[a] = 480;
                m.ctx.gpr[b] = 40;
                m.invalidate_gpr(unknown, 0x1234);
                let before = m.ctx.clone();
                assert_eq!(
                    compiled::dispatch(&mut m, address(index, record)),
                    Err(Fault::UnknownGpr {
                        register: unknown,
                        provenance_pc: 0x1234
                    })
                );
                assert_eq!(m.ctx.gpr, before.gpr);
                assert_eq!((m.ctx.cr, m.ctx.xer), (before.cr, before.xer));
                assert!(!m.gpr_known(unknown));
            }
            if d != a && d != b {
                let mut m = machine();
                m.ctx.gpr[a] = 480;
                m.ctx.gpr[b] = 40;
                m.invalidate_gpr(d, 0x1234);
                m.invalidate_gpr(6, 0x5678);
                compiled::dispatch(&mut m, address(index, record)).unwrap();
                assert_eq!(m.ctx.gpr[d], 12);
                assert!(m.gpr_known(d));
                assert!(!m.gpr_known(6));
            }
        }
    }
}

#[test]
fn signed_division_overflow_and_doubleword_record_boundaries_remain_explicit() {
    for xo in [491 | 512, 489, 489 | 512] {
        for record in [0, 1] {
            let word = (31 << 26) | (5 << 21) | (3 << 16) | (4 << 11) | (xo << 1) | record;
            let bytes: Vec<_> = [word, 0x4e80_0020_u32]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect();
            assert_eq!(
                emit(
                    &bytes,
                    0,
                    &[Function {
                        address: 0,
                        instructions: 2
                    }]
                )
                .is_ok(),
                xo == 489 && record == 0
            );
        }
    }
}

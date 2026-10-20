use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/compare_doubleword.rs"));
}

const VALUES: [u64; 16] = [
    0,
    1,
    0x7fff,
    0x8000,
    0xffff,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x1_0000_0000,
    0x1_0000_0001,
    0x7fff_ffff_ffff_ffff,
    0x8000_0000_0000_0000,
    0xffff_ffff_8000_0000,
    0xffff_ffff_ffff_8000,
    u64::MAX - 1,
    u64::MAX,
];

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0x6123_4567;
    m.ctx.fpscr = 0x1234_5678;
    m.ctx.fpscr_unknown_mask = 0xf000;
    m.ctx.ctr = 27;
    m
}

fn integer(value: u64, signed: bool) -> i128 {
    i128::from(value)
        - if signed && value & (1 << 63) != 0 {
            1_i128 << 64
        } else {
            0
        }
}

#[test]
fn compiled_doubleword_comparisons_use_full_operands_and_define_only_selected_cr_field() {
    for &(signed, field, a, b, immediate, address) in compiled::CASES {
        for left in VALUES {
            let rights: &[u64] = if b.is_some() { &VALUES } else { &[0] };
            for &right in rights {
                for overflow in [0_u32, 1] {
                    let mut m = machine();
                    m.ctx.xer |= overflow << 31;
                    m.ctx.gpr[a] = left;
                    if let Some(b) = b {
                        m.ctx.gpr[b] = right;
                    }
                    let before = m.ctx.clone();
                    let actual_left = before.gpr[a];
                    let operand = b.map_or_else(
                        || {
                            if signed {
                                i128::from(immediate)
                                    - if immediate & 0x8000 != 0 { 65536 } else { 0 }
                            } else {
                                i128::from(immediate)
                            }
                        },
                        |b| integer(before.gpr[b], signed),
                    );
                    let ordering = integer(actual_left, signed) - operand;
                    let code = if ordering < 0 {
                        8
                    } else if ordering > 0 {
                        4
                    } else {
                        2
                    } | overflow;
                    compiled::dispatch(&mut m, address).unwrap();
                    let shift = 28 - field * 4;
                    let mask = 15 << shift;
                    assert_eq!(m.ctx.cr, (before.cr & !mask) | (code << shift));
                    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask & !mask);
                    assert_eq!(m.ctx.gpr, before.gpr);
                    assert_eq!(m.ctx.fpr, before.fpr);
                    assert_eq!(m.ctx.vr, before.vr);
                    assert_eq!(m.ctx.xer, before.xer);
                    assert_eq!(m.ctx.fpscr, before.fpscr);
                    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
                    assert_eq!(m.ctx.lr, before.lr);
                    assert_eq!(m.ctx.ctr, before.ctr);
                }
            }
        }
    }
}

#[test]
fn compiled_doubleword_comparison_unknown_sources_fault_before_condition_changes() {
    for &(.., a, b, _, address) in compiled::CASES {
        for register in std::iter::once(a).chain(b) {
            let mut m = machine();
            m.invalidate_gpr(register, 0x1110);
            let before = m.ctx.clone();
            assert!(matches!(
                compiled::dispatch(&mut m, address),
                Err(Fault::UnknownGpr { .. })
            ));
            assert_eq!(m.ctx.cr, before.cr);
            assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!(m.ctx.xer, before.xer);
        }
    }
}

#[test]
fn doubleword_compare_reserved_bits_and_record_forms_remain_rejected() {
    for word in [0x2f2b0000_u32, 0x2b2bffff, 0x7f232000, 0x7f232040] {
        let invalid = if word >> 26 == 31 {
            vec![word | 0x00400000, word | 1]
        } else {
            vec![word | 0x00400000]
        };
        for word in invalid {
            let bytes = [word.to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat();
            assert!(
                emit(
                    &bytes,
                    0x1000,
                    &[Function {
                        address: 0x1000,
                        instructions: 2,
                    }]
                )
                .is_err()
            );
        }
    }
}

use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/multiply_high_word.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0x9a8797650041fe00 | (r as u64 * 7));
    m.ctx.fpr = std::array::from_fn(|r| r as f64 + 0.25);
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x200000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xa1234567;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0x98765432;
    m.memory.map(GuestAddr(0x4000), vec![0x9a; 8]).unwrap();
    m
}

fn state_eq(actual: &Context, expected: &Context) {
    assert_eq!(actual.gpr, expected.gpr);
    assert_eq!(actual.fpr.map(f64::to_bits), expected.fpr.map(f64::to_bits));
    assert_eq!(actual.vr, expected.vr);
    assert_eq!(
        (
            actual.lr,
            actual.ctr,
            actual.cr,
            actual.cr_unknown_mask,
            actual.xer
        ),
        (
            expected.lr,
            expected.ctr,
            expected.cr,
            expected.cr_unknown_mask,
            expected.xer
        )
    );
    assert_eq!(
        (
            actual.fpscr,
            actual.fpscr_unknown_mask,
            actual.fpr_integer_mask
        ),
        (
            expected.fpscr,
            expected.fpscr_unknown_mask,
            expected.fpr_integer_mask
        )
    );
}

// Independent base65536 long multiplication with carries; the emitter instead
// multiplies the complete32-bit operands and shifts a64-bit result.
fn oracle(a: u32, b: u32) -> u64 {
    let (a0, a1) = (u64::from(a & 0xffff), u64::from(a >> 16));
    let (b0, b1) = (u64::from(b & 0xffff), u64::from(b >> 16));
    let middle = a0 * b1 + a1 * b0 + (a0 * b0 / 65536);
    let high = a1 * b1 + middle / 65536;
    assert_eq!(
        u128::from(high),
        u128::from(a) * u128::from(b) / (1_u128 << 32)
    );
    high
}

#[test]
fn unsigned_high_word_matches_long_multiplication_with_aliases_and_ignored_upper_inputs() {
    assert_eq!(compiled::CASES.len(), 225);
    let values = [
        0, 1, 2, 0xffff, 0x10000, 0x7fffffff, 0x80000000, 0xffffffff, 0x55555556, 0xaaaaaaab,
    ];
    for &(entry, d, a, b) in compiled::CASES {
        for left in values {
            for right in values {
                if a == b && left != right {
                    continue;
                }
                for upper in [0, 0x12345678, 0x80000000, u32::MAX] {
                    let mut m = machine();
                    m.ctx.gpr[a] = (u64::from(upper) << 32) | u64::from(left);
                    m.ctx.gpr[b] = (u64::from(!upper) << 32) | u64::from(right);
                    for r in 0..32 {
                        if r != a && r != b {
                            m.invalidate_gpr(r, 0x1234);
                        }
                    }
                    let origins: [Option<u32>; 32] =
                        std::array::from_fn(|r| m.gpr_unknown_origin(r));
                    let mut expected = m.ctx.clone();
                    expected.gpr[d] = oracle(left, right);
                    compiled::dispatch(&mut m, entry).unwrap();
                    state_eq(&m.ctx, &expected);
                    assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 8]);
                    for (r, origin) in origins.into_iter().enumerate() {
                        assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { origin });
                    }
                }
            }
        }
    }
}

#[test]
fn both_inputs_including_r0_require_provenance_before_destination_changes() {
    for &(entry, _, a, b) in compiled::CASES {
        for r in [a, b] {
            let mut m = machine();
            m.invalidate_gpr(r, 0x1234);
            let before = m.ctx.clone();
            let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: r,
                    provenance_pc: 0x1234
                })
            );
            state_eq(&m.ctx, &before);
            assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 8]);
            for (r, origin) in origins.into_iter().enumerate() {
                assert_eq!(m.gpr_unknown_origin(r), origin);
            }
        }
    }
}

#[test]
fn reserved_bit_and_record_forms_are_not_admitted() {
    for (xo, low) in [(11, 1), (523, 0), (523, 1)] {
        let word: u32 = (31 << 26) | (6 << 21) | (8 << 16) | (7 << 11) | (xo << 1) | low;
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

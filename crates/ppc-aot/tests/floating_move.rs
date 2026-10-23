use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/floating_move.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0x9182_7364_0000_0000 | r as u64);
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0xfff0_0000_0000_0001 + r as u64));
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x8000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = 0xfedc_ba98;
    m.ctx.xer = 0xe123_4567;
    m.memory.map(GuestAddr(0x6000), vec![0xa5; 8]).unwrap();
    for r in 0..32 {
        m.invalidate_gpr(r, 0x4000 + r as u32 * 4);
    }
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

#[test]
fn every_register_pair_copies_raw_bits_and_integer_origin_without_fp_arithmetic() {
    assert_eq!(compiled::CASES.len(), 1024);
    let patterns = [
        0_u64,
        0x8000_0000_0000_0000,
        1,
        0x8000_0000_0000_0001,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0x7ff8_1234_5678_9abc,
        0xfff0_1234_5678_9abc,
        0xffff_ffff_ffff_ffff,
        0x0123_4567_89ab_cdef,
        0x8000_0000_0000_0005,
    ];
    for &(entry, destination, source) in compiled::CASES {
        for bits in patterns {
            for status in [0, 0x8202_4000, u32::MAX] {
                for origins in [0_u32, u32::MAX, 0xa5a5_5a5a, 0x5a5a_a5a5] {
                    let mut m = machine();
                    m.ctx.fpr[source] = f64::from_bits(bits);
                    m.ctx.fpscr = status;
                    m.ctx.fpscr_unknown_mask = !status;
                    m.ctx.fpr_integer_mask = origins;
                    let known: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
                    let mut expected = m.ctx.clone();
                    expected.fpr[destination] = f64::from_bits(bits);
                    let integer = (origins >> source) & 1;
                    expected.fpr_integer_mask =
                        (origins & !(1 << destination)) | (integer << destination);
                    compiled::dispatch(&mut m, entry).unwrap();
                    state_eq(&m.ctx, &expected);
                    assert_eq!(m.memory.regions().next().unwrap().1, [0xa5; 8]);
                    for (r, origin) in known.into_iter().enumerate() {
                        assert_eq!(m.gpr_unknown_origin(r), origin);
                    }
                    assert_eq!(m.instruction_budget, 1_000_000 - 2);
                    assert_eq!(m.native_block_budget, 100_000);
                    assert!(m.reconstructed_blocks.is_empty());
                }
            }
        }
    }
}

#[test]
fn exhausted_budget_precedes_copy_even_for_self_alias() {
    for &(entry, _, _) in compiled::CASES {
        let mut m = machine();
        m.instruction_budget = 0;
        let expected = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::ExecutionBudgetExhausted)
        );
        state_eq(&m.ctx, &expected);
        assert_eq!(m.memory.regions().next().unwrap().1, [0xa5; 8]);
        assert_eq!(m.last_pc, Some(entry));
    }
}

#[test]
fn record_and_reserved_field_forms_remain_explicitly_unsupported() {
    for destination in 0..32 {
        for source in 0..32 {
            for (reserved, record) in [(0, 1), (1, 0), (31, 0)] {
                let word: u32 = (63 << 26)
                    | (destination << 21)
                    | (reserved << 16)
                    | (source << 11)
                    | (72 << 1)
                    | record;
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
                    .unwrap_err()
                    .contains("unsupported instruction")
                );
            }
        }
    }
}

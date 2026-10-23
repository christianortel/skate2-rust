use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/add_record.rs"));
}

const VALUES: [u64; 16] = [
    0,
    1,
    2,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x1_0000_0000,
    0x1_0000_0001,
    0x7fff_ffff_ffff_ffff,
    0x8000_0000_0000_0000,
    0xffff_ffff_8000_0000,
    0xffff_ffff_7fff_ffff,
    u64::MAX - 1,
    u64::MAX,
    0x82d7_e720,
    569,
];

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0x9182_7364_0000_0000 | r as u64);
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0_0000_0000_0001 + r as u64));
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x300000;
    m.ctx.ctr = 17;
    m.ctx.cr = 0xa234_5678;
    m.ctx.cr_unknown_mask = 0x5f0f_0f0f;
    m.ctx.xer = 0x6123_4567;
    m.ctx.fpscr = 0x8100_0000;
    m.ctx.fpscr_unknown_mask = 0x1234;
    m.ctx.fpr_integer_mask = 0x1249;
    m.memory.map(GuestAddr(0x6000), vec![0xa5; 8]).unwrap();
    m
}

fn assert_context(actual: &Context, expected: &Context) {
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

fn classify(bits: u64, width: u32) -> u32 {
    let mask = (1_u128 << width) - 1;
    let unsigned = u128::from(bits) & mask;
    if unsigned == 0 {
        2
    } else if unsigned & (1_u128 << (width - 1)) != 0 {
        8
    } else {
        4
    }
}

#[test]
fn wrapping_sum_and_record_knowledge_cover_every_register_alias_and_both_so_values() {
    assert_eq!(compiled::CASES.len(), 450);
    for &(pc, d, a, b, record) in compiled::CASES {
        for so in [false, true] {
            for left in VALUES {
                for right in VALUES {
                    let mut m = machine();
                    m.ctx.xer |= u32::from(so) << 31;
                    m.ctx.gpr[a] = left;
                    m.ctx.gpr[b] = right;
                    if d != a && d != b {
                        m.invalidate_gpr(d, 0x1100);
                    }
                    let mut expected = m.ctx.clone();
                    let full = u128::from(expected.gpr[a]) + u128::from(expected.gpr[b]);
                    let value = (full & ((1_u128 << 64) - 1)) as u64;
                    expected.gpr[d] = value;
                    if record {
                        let word = classify(value, 32);
                        let double = classify(value, 64);
                        expected.cr =
                            (expected.cr & 0x0fff_ffff) | ((word & double | u32::from(so)) << 28);
                        expected.cr_unknown_mask =
                            (expected.cr_unknown_mask & 0x0fff_ffff) | ((word ^ double) << 28);
                    }
                    let budget = m.instruction_budget;
                    compiled::dispatch(&mut m, pc).unwrap();
                    assert_context(&m.ctx, &expected);
                    assert!(m.gpr_known(d));
                    assert_eq!(m.instruction_budget, budget - 2);
                    assert_eq!(m.last_pc, Some(pc + 4));
                    assert_eq!(m.memory.read::<8>(GuestAddr(0x6000), 1).unwrap(), [0xa5; 8]);
                }
            }
        }
    }
}

#[test]
fn unknown_operands_and_exhausted_budget_leave_instruction_state_unchanged() {
    for &(pc, d, a, b, _) in compiled::CASES {
        for unknown in [a, b] {
            let mut m = machine();
            m.invalidate_gpr(unknown, 0x1100);
            let before = m.ctx.clone();
            let origins: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
            assert_eq!(
                compiled::dispatch(&mut m, pc),
                Err(Fault::UnknownGpr {
                    register: unknown,
                    provenance_pc: 0x1100
                })
            );
            assert_context(&m.ctx, &before);
            assert_eq!(
                (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
                origins
            );
            assert_eq!(m.last_pc, Some(pc));
        }
        let mut m = machine();
        m.instruction_budget = 0;
        m.invalidate_gpr(d, 0x1200);
        let before = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, pc),
            Err(Fault::ExecutionBudgetExhausted)
        );
        assert_context(&m.ctx, &before);
        assert_eq!(m.gpr_unknown_origin(d), Some(0x1200));
    }
}

#[test]
fn known_equality_is_usable_but_unknown_sign_faults_before_branch_ctr_or_suffix_effects() {
    for (left, right, expected_marker) in [(0, 0, 7), (0x82d7_e720, 8, 99), (u64::MAX, 1, 7)] {
        let mut m = machine();
        m.ctx.gpr[10] = left;
        m.ctx.gpr[11] = right;
        m.ctx.gpr[5] = 7;
        compiled::dispatch(&mut m, 0x202000).unwrap();
        assert_eq!(m.ctx.gpr[5], expected_marker);
    }
    let mut m = machine();
    m.ctx.gpr[10] = 0x82d7_e720;
    m.ctx.gpr[11] = 8;
    m.ctx.gpr[5] = 7;
    let ctr = m.ctx.ctr;
    assert_eq!(
        compiled::dispatch(&mut m, 0x202020),
        Err(Fault::UnsupportedBranchState)
    );
    assert_eq!(m.last_pc, Some(0x202024));
    assert_eq!(
        (m.ctx.gpr[11], m.ctx.gpr[5], m.ctx.ctr),
        (0x82d7_e728, 7, ctr)
    );
    assert_eq!(m.ctx.cr_unknown_mask, 0xcf0f_0f0f);
}

#[test]
fn overflow_enabled_neighbors_remain_strict_fault_boundaries() {
    assert_eq!(
        compiled::UNTRANSLATED_INSTRUCTIONS,
        &[(0x202100, 0x7d6a5e14), (0x202110, 0x7d6a5e15)]
    );
    for (pc, word) in compiled::UNTRANSLATED_INSTRUCTIONS {
        let bytes: Vec<_> = [*word, 0x4e800020]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        assert!(
            ppc_aot::emit(
                &bytes,
                *pc,
                &[ppc_aot::Function {
                    address: *pc,
                    instructions: 2
                }]
            )
            .is_err()
        );
        let mut m = machine();
        m.invalidate_gpr(10, 0x1100);
        m.invalidate_gpr(11, 0x1200);
        let before = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, *pc),
            Err(Fault::UntranslatedCode(*pc))
        );
        assert_context(&m.ctx, &before);
        assert_eq!(m.gpr_unknown_origin(10), Some(0x1100));
        assert_eq!(m.gpr_unknown_origin(11), Some(0x1200));
        assert_eq!(m.last_pc, Some(*pc));
    }
}

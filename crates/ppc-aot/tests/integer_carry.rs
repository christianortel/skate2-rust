use ppc_runtime::{Fault, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/integer_carry.rs"));
}
const LAYOUTS: [(usize, usize, usize); 6] = [
    (5, 3, 4),
    (3, 3, 4),
    (4, 3, 4),
    (0, 3, 4),
    (5, 0, 4),
    (5, 3, 0),
];
const VALUES: [u64; 12] = [
    0,
    1,
    2,
    0x7fff_ffff,
    0x8000_0000,
    0x82e6_ddec,
    0xffff_ffff,
    0x1_0000_0000,
    0x1_0000_0001,
    0xffff_ffff_8000_0000,
    u64::MAX - 1,
    u64::MAX,
];
fn address(op: usize, layout: usize, record: bool) -> u32 {
    0xc0000 + (op * 12 + layout * 2 + usize::from(record)) as u32 * 8
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0xd0000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = 0x0f0f_0f0f;
    m.ctx.xer = 0xc123_4567;
    m.ctx.ctr = 19;
    m
}
fn classification(value: i128) -> u32 {
    if value < 0 {
        8
    } else if value == 0 {
        2
    } else {
        4
    }
}
fn record_bits(result: u64) -> (u32, u32) {
    let word = classification(
        i128::from(result as u32)
            - if result & (1 << 31) != 0 {
                1_i128 << 32
            } else {
                0
            },
    );
    let full = classification(
        i128::from(result)
            - if result & (1 << 63) != 0 {
                1_i128 << 64
            } else {
                0
            },
    );
    (((word & full) | 1) << 28, (word ^ full) << 28)
}

#[test]
fn compiled_carry_family_matches_wider_arithmetic_and_preserves_fault_transactions() {
    for op in 0..4 {
        for (layout, &(d, a, b)) in LAYOUTS.iter().enumerate() {
            for record in [false, true] {
                for incoming in [0_u32, 1] {
                    for left in VALUES {
                        for right in VALUES {
                            let mut m = machine();
                            m.ctx.xer |= incoming << 29;
                            m.ctx.gpr[a] = left;
                            m.ctx.gpr[b] = right;
                            if d != a && d != b {
                                m.invalidate_gpr(d, 0x1110);
                            }
                            let before = m.ctx.clone();
                            let extended = op >= 2;
                            let subtract = op % 2 == 0;
                            let input = if extended {
                                i128::from(incoming)
                            } else if subtract {
                                1
                            } else {
                                0
                            };
                            let (full, word, carry64, carry32) = if subtract {
                                let full = i128::from(right) - i128::from(left) - (1 - input);
                                let word = i128::from(right as u32)
                                    - i128::from(left as u32)
                                    - (1 - input);
                                (full, word, full >= 0, word >= 0)
                            } else {
                                let full = i128::from(left) + i128::from(right) + input;
                                let word =
                                    i128::from(left as u32) + i128::from(right as u32) + input;
                                (full, word, full >= 1_i128 << 64, word >= 1_i128 << 32)
                            };
                            assert_eq!(full as u32, word as u32);
                            let result = compiled::dispatch(&mut m, address(op, layout, record));
                            if carry64 != carry32 {
                                assert_eq!(result, Err(Fault::UnsupportedIntegerState));
                                assert_eq!(m.ctx.gpr, before.gpr);
                                assert_eq!(
                                    (m.ctx.cr, m.ctx.cr_unknown_mask, m.ctx.xer),
                                    (before.cr, before.cr_unknown_mask, before.xer)
                                );
                                if d != a && d != b {
                                    assert_eq!(m.gpr_unknown_origin(d), Some(0x1110));
                                }
                            } else {
                                result.unwrap();
                                let mut expected = before.gpr;
                                expected[d] = full as u64;
                                assert_eq!(m.ctx.gpr, expected);
                                assert!(m.gpr_known(d));
                                assert_eq!(
                                    m.ctx.xer,
                                    (before.xer & !(1 << 29)) | (u32::from(carry64) << 29)
                                );
                                let (cr, unknown) = if record {
                                    let (bits, mask) = record_bits(full as u64);
                                    (
                                        (before.cr & 0x0fff_ffff) | bits,
                                        (before.cr_unknown_mask & 0x0fff_ffff) | mask,
                                    )
                                } else {
                                    (before.cr, before.cr_unknown_mask)
                                };
                                assert_eq!((m.ctx.cr, m.ctx.cr_unknown_mask), (cr, unknown));
                            }
                            assert_eq!(
                                (m.ctx.lr, m.ctx.ctr, m.ctx.fpscr),
                                (before.lr, before.ctr, before.fpscr)
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn carry_family_checks_both_sources_before_effects_and_rejects_overflow_forms() {
    for (op, xo) in [8_u32, 10, 136, 138].into_iter().enumerate() {
        for record in [false, true] {
            for (layout, &(d, a, b)) in LAYOUTS.iter().enumerate() {
                for unknown in [a, b] {
                    let mut m = machine();
                    m.invalidate_gpr(unknown, 0x1110);
                    let before = m.ctx.clone();
                    assert_eq!(
                        compiled::dispatch(&mut m, address(op, layout, record)),
                        Err(Fault::UnknownGpr {
                            register: unknown,
                            provenance_pc: 0x1110
                        })
                    );
                    assert_eq!(m.ctx.gpr, before.gpr);
                    assert_eq!(
                        (m.ctx.cr, m.ctx.cr_unknown_mask, m.ctx.xer),
                        (before.cr, before.cr_unknown_mask, before.xer)
                    );
                    let word = (31 << 26)
                        | ((d as u32) << 21)
                        | ((a as u32) << 16)
                        | ((b as u32) << 11)
                        | ((xo | 512) << 1)
                        | u32::from(record);
                    let bytes: Vec<_> = [word, 0x4e800020]
                        .into_iter()
                        .flat_map(u32::to_be_bytes)
                        .collect();
                    assert!(
                        ppc_aot::emit(
                            &bytes,
                            0x1000,
                            &[ppc_aot::Function {
                                address: 0x1000,
                                instructions: 2
                            }]
                        )
                        .is_err()
                    );
                }
            }
        }
    }
}

#[test]
fn pointer_record_allows_known_equality_and_stops_unknown_sign_until_overwritten() {
    let mut m = machine();
    m.ctx.gpr[10] = 0x82e6_ddec;
    compiled::dispatch(&mut m, 0xc1000).unwrap();
    assert_eq!((m.ctx.gpr[11], m.ctx.gpr[5]), (0x82e6_ddf4, 1));
    assert_eq!(
        (m.ctx.cr, m.ctx.cr_unknown_mask),
        (0x1234_5678, 0xcf0f_0f0f)
    );
    let mut m = machine();
    m.ctx.gpr[10] = 0x82e6_ddec;
    assert_eq!(
        compiled::dispatch(&mut m, 0xc1040),
        Err(Fault::UnsupportedBranchState)
    );
    assert_eq!(m.last_pc, Some(0xc1044));
    assert_eq!(
        (m.ctx.gpr[11], m.ctx.gpr[5], m.ctx.ctr),
        (0x82e6_ddf4, 0, 19)
    );
    let mut m = machine();
    m.ctx.gpr[10] = 0x82e6_ddec;
    compiled::dispatch(&mut m, 0xc1080).unwrap();
    assert_eq!(m.ctx.cr_unknown_mask, 0x0f0f_0f0f);
    assert_eq!(m.ctx.cr >> 28, 9);
    assert_eq!(m.ctx.gpr[5], 0);
}

#[test]
fn branch_consumes_only_selected_known_bits_and_faults_before_ctr_update() {
    let mut m = machine();
    m.ctx.cr_unknown_mask = 0xc000_0000;
    assert!(m.branch_condition(4, 2).unwrap());
    assert!(!m.branch_condition(12, 2).unwrap());
    assert!(m.branch_condition(16, 0).unwrap());
    assert_eq!(m.ctx.ctr, 18);
    for bi in [0, 1] {
        for bo in [0, 8, 4, 12] {
            let before = m.ctx.clone();
            assert_eq!(
                m.branch_condition(bo, bi),
                Err(Fault::UnsupportedBranchState)
            );
            assert_eq!(
                (m.ctx.ctr, m.ctx.lr, m.ctx.cr, m.ctx.cr_unknown_mask),
                (before.ctr, before.lr, before.cr, before.cr_unknown_mask)
            );
        }
    }
    m.compare_word(6, 1, 0, false);
    assert_eq!(m.ctx.cr_unknown_mask, 0xc000_0000);
    m.compare_word(0, 0, 0, true);
    assert_eq!(m.ctx.cr_unknown_mask, 0);
}

#[test]
fn record_knowledge_covers_disagreement_in_zero_as_well_as_sign() {
    for value in VALUES {
        let mut m = machine();
        let (bits, mask) = record_bits(value);
        m.record_result(value).unwrap();
        assert_eq!(m.ctx.cr & 0xf000_0000, bits);
        assert_eq!(m.ctx.cr_unknown_mask & 0xf000_0000, mask);
        for bi in 0..4 {
            let selected = 1_u32 << (31 - bi);
            for bo in [4, 12] {
                let result = m.branch_condition(bo, bi);
                if mask & selected != 0 {
                    assert_eq!(result, Err(Fault::UnsupportedBranchState));
                } else {
                    assert_eq!(result, Ok((bits & selected != 0) == (bo == 12)));
                }
            }
        }
    }
}

#[test]
fn allocator_unsigned_comparison_chain_consumes_carry_and_retains_full_result() {
    for a in [0_u32, 0x7ff0, 0x8748, 0x8000_0000, u32::MAX] {
        for b in [0_u32, 0x7ff0, 0x8748, 0x8000_0000, u32::MAX] {
            let mut m = machine();
            m.ctx.gpr[11] = u64::from(a);
            m.ctx.gpr[9] = u64::from(b);
            compiled::dispatch(&mut m, 0xc10c0).unwrap();
            assert_eq!(m.ctx.gpr[8], u64::from(b).wrapping_sub(u64::from(a)));
            assert_eq!(m.ctx.gpr[11], if b >= a { 0 } else { u64::MAX });
            assert_eq!((m.ctx.xer >> 29) & 1, u32::from(b >= a));
        }
    }
}

use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/word_record.rs"));
}

fn add(d: u32, a: u32, b: u32, record: bool) -> u32 {
    (31 << 26) | (d << 21) | (a << 16) | (b << 11) | (266 << 1) | u32::from(record)
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|i| 0x1234_5678_0000_0000 | i as u64);
    m.ctx.lr = 0x400000;
    m.ctx.ctr = 17;
    m.ctx.cr = 0xa234_5678;
    m.ctx.cr_unknown_mask = 0xf0f0_f0f0;
    m.ctx.xer = 0x6123_4567;
    m.ctx.fpscr = 0x9876_5432;
    m.memory.map(GuestAddr(0x6000), vec![0xa5; 8]).unwrap();
    m
}

fn same_context(actual: &Context, expected: &Context) {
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
fn low_word_zero_classification_retains_the_full_carry_result_and_drives_the_original_branch() {
    let mut m = machine();
    m.ctx.gpr[3] = 0xffff_ffff;
    m.ctx.gpr[4] = 1;
    m.ctx.gpr[6] = 7;
    compiled::dispatch(&mut m, 0x301020).unwrap();
    assert_eq!(m.ctx.gpr[5], 0x1_0000_0000);
    assert_eq!(m.ctx.gpr[6], 7);
    assert_eq!(m.ctx.cr >> 28, 2);
    assert_eq!(m.ctx.cr_unknown_mask >> 28, 0);
}

#[test]
fn every_register_alias_preserves_full_results_so_and_other_condition_fields() {
    assert_eq!(compiled::CASES.len(), 225);
    for &(pc, d, a, b) in compiled::CASES {
        for so in [0, 1] {
            for (left, right) in [
                (0, 0),
                (0, 1),
                (0x7fff_ffff, 1),
                (0xffff_ffff, 1),
                (0xffff_ffff, 0),
                (0x1_0000_0000, 0),
                (u64::MAX, 1),
                (0xffff_ffff_8000_0000, 0),
                (0x1234_5678_0000_0001, 0x2_0000_0000),
            ] {
                let mut m = machine();
                m.ctx.xer |= so << 31;
                m.ctx.gpr[a] = left;
                m.ctx.gpr[b] = right;
                if d != a && d != b {
                    m.invalidate_gpr(d, 0x1100);
                }
                let mut expected = m.ctx.clone();
                // Compute the full result from the final operands: source
                // aliasing can intentionally replace the first assignment.
                let full = u128::from(expected.gpr[a]) + u128::from(expected.gpr[b]);
                let value = full as u64;
                let low_signed = i64::from(value as i32);
                let code = if low_signed < 0 {
                    8
                } else if low_signed == 0 {
                    2
                } else {
                    4
                };
                expected.gpr[d] = value;
                expected.cr = (expected.cr & 0x0fff_ffff) | ((code | so) << 28);
                expected.cr_unknown_mask &= 0x0fff_ffff;
                let budget = m.instruction_budget;
                compiled::dispatch(&mut m, pc).unwrap();
                same_context(&m.ctx, &expected);
                assert!(m.gpr_known(d));
                assert_eq!(m.instruction_budget, budget - 2);
                assert_eq!(m.memory.read::<8>(GuestAddr(0x6000), 1).unwrap(), [0xa5; 8]);
            }
        }
    }
}

#[test]
fn unknown_inputs_or_exhausted_budget_fail_before_register_or_condition_effects() {
    for &(pc, d, a, b) in compiled::CASES {
        for unknown in [a, b] {
            let mut m = machine();
            m.invalidate_gpr(unknown, 0x1100);
            let before = m.ctx.clone();
            let origins: [_; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
            assert_eq!(
                compiled::dispatch(&mut m, pc),
                Err(Fault::UnknownGpr {
                    register: unknown,
                    provenance_pc: 0x1100
                })
            );
            same_context(&m.ctx, &before);
            assert_eq!(origins, std::array::from_fn(|i| m.gpr_unknown_origin(i)));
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
        same_context(&m.ctx, &before);
        assert_eq!(m.gpr_unknown_origin(d), Some(0x1200));
    }
}

#[test]
fn an_unannotated_site_keeps_the_existing_ambiguous_record_semantics() {
    let mut m = machine();
    m.ctx.gpr[3] = 0xffff_ffff;
    m.ctx.gpr[4] = 1;
    compiled::dispatch(&mut m, 0x301000).unwrap();
    assert_eq!(m.ctx.gpr[5], 0x1_0000_0000);
    assert_eq!(m.ctx.cr >> 28, 0);
    assert_eq!(m.ctx.cr_unknown_mask >> 28, 6);
    let mut m = machine();
    m.ctx.gpr[3] = 0xffff_ffff;
    m.ctx.gpr[4] = 1;
    m.ctx.gpr[6] = 7;
    let ctr = m.ctx.ctr;
    assert_eq!(
        compiled::dispatch(&mut m, 0x301040),
        Err(Fault::UnsupportedBranchState)
    );
    assert_eq!(
        (m.ctx.gpr[5], m.ctx.gpr[6], m.ctx.ctr),
        (0x1_0000_0000, 7, ctr)
    );
    assert_eq!(m.last_pc, Some(0x301044));
}

fn emit(
    words: &[u32],
    functions: &[Function],
    options: &EmitOptions<'_>,
) -> Result<String, String> {
    let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    emit_with_options(&image, 0x1000, functions, options)
}

#[test]
fn annotation_rejects_wrong_record_overflow_opcode_or_stale_register_words() {
    let good = add(5, 3, 4, true);
    let functions = [Function {
        address: 0x1000,
        instructions: 2,
    }];
    for word in [
        add(5, 3, 4, false),
        good | 0x400,
        good ^ (1 << 21),
        0x60000000,
        0x7c000051,
    ] {
        let options = EmitOptions {
            word_record_adds: &[(0x1000, good)],
            ..Default::default()
        };
        assert!(
            emit(&[word, 0x4e800020], &functions, &options)
                .unwrap_err()
                .contains("word-record")
        );
    }
    // A matching expected word must also satisfy the opcode guard.
    for word in [add(5, 3, 4, false), good | 0x400, 0x60000000] {
        let options = EmitOptions {
            word_record_adds: &[(0x1000, word)],
            ..Default::default()
        };
        assert!(emit(&[word, 0x4e800020], &functions, &options).is_err());
    }
    let options = EmitOptions {
        word_record_adds: &[(0x1000, good)],
        ..Default::default()
    };
    let source = emit(&[good, 0x4e800020], &functions, &options).unwrap();
    assert!(source.contains("m.compare_word(0,value as u32,0,true);"));
    assert!(!source.contains("m.record_result(value)?;"));
}

#[test]
fn annotations_must_be_unique_aligned_selected_mapped_and_not_excluded_or_reconstructed() {
    let good = add(5, 3, 4, true);
    let functions = [Function {
        address: 0x1000,
        instructions: 2,
    }];
    for sites in [
        vec![(0x1000, good), (0x1000, good)],
        vec![(0x1002, good)],
        vec![(0x1008, good)],
        vec![(0x0ffc, good)],
    ] {
        let options = EmitOptions {
            word_record_adds: &sites,
            ..Default::default()
        };
        assert!(emit(&[good, 0x4e800020, good, 0x4e800020], &functions, &options).is_err());
    }
    let options = EmitOptions {
        allow_untranslated_edges: true,
        excluded_ranges: &[(0x1000, 0x1004)],
        word_record_adds: &[(0x1000, good)],
        ..Default::default()
    };
    assert!(emit(&[good, 0x4e800020], &functions, &options).is_err());
    let outside = [Function {
        address: 0x1000,
        instructions: 3,
    }];
    let options = EmitOptions {
        word_record_adds: &[(0x1008, good)],
        ..Default::default()
    };
    assert!(emit(&[good, 0x4e800020], &outside, &options).is_err());
    let atomic = [
        0x7d0000a6,
        0x7da10164,
        0x7cc02828,
        add(7, 4, 6, false),
        0x7ce0292d,
        0x7d010164,
        0x4082ffe8,
        0x4e800020,
    ];
    let options = EmitOptions {
        allow_untranslated_edges: true,
        native_add_blocks: &[0x1000],
        word_record_adds: &[(0x100c, atomic[3])],
        ..Default::default()
    };
    assert!(
        emit(
            &atomic,
            &[Function {
                address: 0x1000,
                instructions: atomic.len()
            }],
            &options
        )
        .unwrap_err()
        .contains("word-record ADD inventory")
    );
}

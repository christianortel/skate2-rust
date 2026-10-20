use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::{Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/instruction_faults.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x90000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xe000_0000;
    m.ctx.ctr = 17;
    m.ctx.fpscr = 0x8207_f000;
    for i in 0..32 {
        m.ctx.gpr[i] = 0x1234_0000_0000_0000 | i as u64;
        m.ctx.fpr[i] = f64::from_bits(0x1234_0000_0000_0000 | i as u64);
    }
    m
}

#[test]
fn reached_boundary_preserves_prior_effects_and_cannot_execute_the_suffix() {
    let mut m = machine();
    m.ctx.gpr[4] = 0x1000;
    m.memory.map(GuestAddr(0x1000), vec![0xaa; 8]).unwrap();
    let budget = m.instruction_budget;
    assert_eq!(
        compiled::dispatch(&mut m, 0x80000),
        Err(Fault::UntranslatedCode(0x80008))
    );
    assert_eq!(m.last_pc, Some(0x80008));
    assert_eq!(budget - m.instruction_budget, 3); // includes the faulting attempt
    assert_eq!(m.ctx.gpr[3], 7);
    assert_eq!(
        m.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(),
        [0, 0, 0, 7, 0xaa, 0xaa, 0xaa, 0xaa]
    );
    assert_eq!(m.ctx.cr, 0x1234_5678);
    assert_eq!(m.ctx.lr, 0x90000);
    assert_eq!(m.calls, vec![0x80000]);
}

#[test]
fn unsupported_operands_and_control_forms_have_no_inferred_effects() {
    for target in [0x80040, 0x80300, 0x80400] {
        let mut m = machine();
        m.invalidate_gpr(3, 0x1110);
        m.invalidate_gpr(4, 0x1114);
        m.invalidate_gpr(5, 0x1118);
        let gpr = m.ctx.gpr;
        let fpr = m.ctx.fpr.map(f64::to_bits);
        let vr = m.ctx.vr;
        let flags = (
            m.ctx.lr,
            m.ctx.ctr,
            m.ctx.cr,
            m.ctx.xer,
            m.ctx.fpscr,
            m.ctx.fpscr_unknown_mask,
            m.ctx.fpr_integer_mask,
        );
        assert_eq!(
            compiled::dispatch(&mut m, target),
            Err(Fault::UntranslatedCode(target))
        );
        assert_eq!(m.ctx.gpr, gpr);
        assert_eq!(m.ctx.fpr.map(f64::to_bits), fpr);
        assert_eq!(m.ctx.vr, vr);
        assert_eq!(
            (
                m.ctx.lr,
                m.ctx.ctr,
                m.ctx.cr,
                m.ctx.xer,
                m.ctx.fpscr,
                m.ctx.fpscr_unknown_mask,
                m.ctx.fpr_integer_mask
            ),
            flags
        );
        assert_eq!(m.gpr_unknown_origin(3), Some(0x1110));
        assert_eq!(m.gpr_unknown_origin(4), Some(0x1114));
        assert_eq!(m.gpr_unknown_origin(5), Some(0x1118));
        assert_eq!(m.last_pc, Some(target));
    }
}

#[test]
fn original_branches_can_bypass_faults_but_cannot_fall_through_them() {
    let mut m = machine();
    m.ctx.gpr[3] = 0;
    compiled::dispatch(&mut m, 0x80100).unwrap();
    assert_eq!(m.ctx.gpr[5], 7);
    assert_eq!(m.last_pc, Some(0x80114));
    let mut m = machine();
    m.ctx.gpr[3] = 1;
    let previous = m.ctx.gpr[5];
    assert_eq!(
        compiled::dispatch(&mut m, 0x80100),
        Err(Fault::UntranslatedCode(0x80108))
    );
    assert_eq!(m.ctx.gpr[5], previous);
    let mut m = machine();
    compiled::dispatch(&mut m, 0x80140).unwrap();
    assert_eq!(m.ctx.gpr[5], 3);
    assert_eq!(m.last_pc, Some(0x80158));
    for (target, expected) in [
        (0x80204, Err(Fault::UntranslatedCode(0x80204))),
        (0x80208, Ok(())),
        (0x8020c, Err(Fault::UntranslatedCode(0x8020c))),
    ] {
        let mut m = machine();
        m.ctx.ctr = target;
        assert_eq!(compiled::dispatch(&mut m, 0x80200), expected);
        if target == 0x80208 {
            assert_eq!(m.ctx.gpr[5], 9);
        }
    }
}

#[test]
fn fault_inventory_is_exact_and_budget_exhaustion_still_takes_precedence() {
    assert_eq!(
        compiled::UNTRANSLATED_INSTRUCTIONS,
        &[
            (0x80008, 0x7c6323d2),
            (0x80040, 0x7ca322d2),
            (0x80108, 0x7c6323d2),
            (0x80154, 0x7c6323d2),
            (0x80204, 0x7c6323d2),
            (0x80300, 0x42000005),
            (0x80400, 0x7ca102a6),
        ]
    );
    let mut m = machine();
    m.instruction_budget = 0;
    assert_eq!(
        compiled::dispatch(&mut m, 0x80040),
        Err(Fault::ExecutionBudgetExhausted)
    );
    assert_eq!(m.last_pc, Some(0x80040));
}

fn emit(words: &[u32], options: &EmitOptions<'_>) -> Result<String, String> {
    let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    emit_with_options(
        &image,
        0x1000,
        &[Function {
            address: 0x1000,
            instructions: words.len(),
        }],
        options,
    )
}

#[test]
fn strict_default_and_structural_guards_are_unchanged() {
    // DIVD remains unsupported; CMPDI is now part of the verified compare family.
    let words = [0x7c6323d2, 0x4e800020];
    assert!(
        emit(&words, &EmitOptions::default())
            .unwrap_err()
            .contains("unsupported instruction")
    );
    assert!(
        emit(
            &words,
            &EmitOptions {
                allow_untranslated_edges: true,
                ..EmitOptions::default()
            }
        )
        .unwrap_err()
        .contains("unsupported instruction")
    );
    assert!(
        emit(
            &words,
            &EmitOptions {
                fault_unsupported_instructions: true,
                ..EmitOptions::default()
            }
        )
        .unwrap_err()
        .contains("require bounded")
    );
    let enabled = EmitOptions {
        allow_untranslated_edges: true,
        fault_unsupported_instructions: true,
        ..EmitOptions::default()
    };
    assert!(emit(&words, &enabled).is_ok());
    assert!(
        emit(&[0x4e800020, 0x7c6323d2], &enabled)
            .unwrap_err()
            .contains("after terminator")
    );
    assert!(
        emit(
            &words,
            &EmitOptions {
                excluded_ranges: &[(0x1000, 0x1004)],
                ..enabled
            }
        )
        .unwrap_err()
        .contains("entry excluded")
    );
    assert!(
        emit(
            &words,
            &EmitOptions {
                native_exchange_blocks: &[0x1000],
                ..enabled
            }
        )
        .unwrap_err()
        .contains("native block inventory")
    );
    assert!(
        emit(
            &words,
            &EmitOptions {
                local_indirect_edges: &[(0x1000, 0x1004)],
                ..enabled
            }
        )
        .unwrap_err()
        .contains("BCTR site")
    );
}

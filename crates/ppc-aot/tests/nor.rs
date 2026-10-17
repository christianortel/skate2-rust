use ppc_runtime::{Fault, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/nor.rs"));
}
const LAYOUTS: [(usize, usize, usize); 8] = [
    (10, 5, 5),
    (5, 3, 4),
    (3, 3, 4),
    (4, 3, 4),
    (0, 3, 4),
    (5, 0, 4),
    (5, 3, 0),
    (0, 0, 0),
];
const VALUES: [u64; 10] = [
    0,
    1,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x1_0000_0000,
    0x8000_0000_0000_0000,
    0xffff_ffff_0000_0000,
    0xa55a_8000_0123_4567,
    u64::MAX,
];
fn address(layout: usize, record: bool) -> u32 {
    0xd0000 + (layout * 2 + usize::from(record)) as u32 * 8
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0xe0000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = 0x0f0f_0f0f;
    m.ctx.xer = 0x6123_4567;
    m.ctx.ctr = 35;
    m
}
fn class(value: i64) -> u32 {
    if value < 0 {
        8
    } else if value == 0 {
        2
    } else {
        4
    }
}
#[test]
fn nor_matches_independent_bit_oracle_for_full_width_aliases_and_record_forms() {
    for (index, &(destination, source, other)) in LAYOUTS.iter().enumerate() {
        for record in [false, true] {
            for so in [0_u32, 1] {
                for left in VALUES {
                    for right in VALUES {
                        let mut m = machine();
                        m.ctx.xer |= so << 31;
                        m.ctx.gpr[source] = left;
                        m.ctx.gpr[other] = right;
                        if destination != source && destination != other {
                            m.invalidate_gpr(destination, 0x1110);
                        }
                        let before = m.ctx.clone();
                        let mut result = 0_u64;
                        for bit in 0..64 {
                            if (before.gpr[source] >> bit) & 1 == 0
                                && (before.gpr[other] >> bit) & 1 == 0
                            {
                                result += 1_u64 << bit;
                            }
                        }
                        compiled::dispatch(&mut m, address(index, record)).unwrap();
                        let mut expected = before.gpr;
                        expected[destination] = result;
                        assert_eq!(m.ctx.gpr, expected);
                        assert!(m.gpr_known(destination));
                        let (cr, unknown) = if record {
                            let word = class(result as i32 as i64);
                            let full = class(result as i64);
                            (
                                (before.cr & 0x0fff_ffff) | (((word & full) | so) << 28),
                                (before.cr_unknown_mask & 0x0fff_ffff) | ((word ^ full) << 28),
                            )
                        } else {
                            (before.cr, before.cr_unknown_mask)
                        };
                        assert_eq!((m.ctx.cr, m.ctx.cr_unknown_mask), (cr, unknown));
                        assert_eq!(
                            (m.ctx.xer, m.ctx.ctr, m.ctx.lr, m.ctx.fpscr),
                            (before.xer, before.ctr, before.lr, before.fpscr)
                        );
                        assert_eq!(m.ctx.vr, before.vr);
                        assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
                    }
                }
            }
        }
    }
}
#[test]
fn nor_unknown_sources_and_budget_failure_preserve_destination_and_condition_knowledge() {
    for (index, &(destination, source, other)) in LAYOUTS.iter().enumerate() {
        for record in [false, true] {
            for unknown in [source, other] {
                let mut m = machine();
                m.invalidate_gpr(unknown, 0x1110);
                let before = m.ctx.clone();
                assert_eq!(
                    compiled::dispatch(&mut m, address(index, record)),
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
                let mut m = machine();
                m.instruction_budget = 0;
                m.invalidate_gpr(destination, 0x1114);
                let before = m.ctx.clone();
                assert_eq!(
                    compiled::dispatch(&mut m, address(index, record)),
                    Err(Fault::ExecutionBudgetExhausted)
                );
                assert_eq!(m.ctx.gpr, before.gpr);
                assert_eq!(m.gpr_unknown_origin(destination), Some(0x1114));
                assert_eq!(
                    (m.ctx.cr, m.ctx.cr_unknown_mask, m.ctx.xer),
                    (before.cr, before.cr_unknown_mask, before.xer)
                );
            }
        }
    }
}
#[test]
fn original_allocator_word_is_nor_not_truncated_or_misordered() {
    let word = 0x7caa28f8_u32;
    let bytes: Vec<_> = [word, 0x4e800020]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect();
    let source = ppc_aot::emit(
        &bytes,
        0x1000,
        &[ppc_aot::Function {
            address: 0x1000,
            instructions: 2,
        }],
    )
    .unwrap();
    assert!(source.contains("let value = !m.ctx.gpr[5]"));
    assert!(source.contains("m.ctx.gpr[10] = value"));
    assert!(source.contains("m.require_known_gprs(0x00000020)?"));
    assert!(source.contains("m.mark_gprs_known(0x00000400)"));
}

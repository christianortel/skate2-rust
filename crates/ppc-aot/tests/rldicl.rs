use ppc_runtime::{Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/rldicl.rs"));
}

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

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x110000;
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
fn rldicl_matches_msb_numbered_bit_oracle_for_split_fields_aliases_and_record() {
    assert_eq!(compiled::CASES.len(), 1056);
    for &(source, destination, shift, begin, record, address) in compiled::CASES {
        for value in VALUES {
            for so in [0_u32, 1] {
                let mut m = machine();
                m.ctx.gpr[source] = value;
                m.ctx.xer |= so << 31;
                if destination != source {
                    m.invalidate_gpr(destination, 0x1110);
                }
                let before = m.ctx.clone();
                // Independent per-bit oracle, using the specification's
                // MSB-first bit numbering instead of rotate/mask operations.
                let mut expected_value = 0_u64;
                for output_bit in begin..64 {
                    let input_bit = (output_bit + shift) % 64;
                    if (value >> (63 - input_bit)) & 1 != 0 {
                        expected_value += 1_u64 << (63 - output_bit);
                    }
                }
                compiled::dispatch(&mut m, address).unwrap();
                let mut expected_gprs = before.gpr;
                expected_gprs[destination] = expected_value;
                assert_eq!(m.ctx.gpr, expected_gprs);
                assert!(m.gpr_known(destination));
                let (cr, unknown) = if record {
                    let word = class(expected_value as i32 as i64);
                    let full = class(expected_value as i64);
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

#[test]
fn rldicl_unknown_sources_and_exhausted_budget_fault_before_result_effects() {
    for &(source, destination, _, _, _, address) in compiled::CASES {
        let mut m = machine();
        m.invalidate_gpr(source, 0x1110);
        let before = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, address),
            Err(Fault::UnknownGpr {
                register: source,
                provenance_pc: 0x1110,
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
            compiled::dispatch(&mut m, address),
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

#[test]
fn rldicl_does_not_accept_other_md_or_mds_subopcodes() {
    for word in [0x7864_0008_u32, 0x7864_0010, 0x7864_0012, 0x7864_0014] {
        let error = ppc_aot::emit_with_options(
            &word.to_be_bytes(),
            0x1000,
            &[ppc_aot::Function {
                address: 0x1000,
                instructions: 1,
            }],
            &ppc_aot::EmitOptions {
                allow_untranslated_edges: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("unsupported instruction"), "{error}");
    }
}

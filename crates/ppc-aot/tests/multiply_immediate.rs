use ppc_runtime::{Fault, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/multiply_immediate.rs"));
}
const PAIRS: [(usize, usize); 6] = [(5, 3), (3, 3), (5, 0), (0, 3), (0, 0), (31, 30)];
const IMMEDIATES: [i16; 11] = [-32768, -32767, -104, -3, -1, 0, 1, 3, 104, 32766, 32767];
fn target(pair: usize, imm: usize) -> u32 {
    0xa0000 + ((pair * IMMEDIATES.len() + imm) * 8) as u32
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0xb0000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xe000_0000;
    m.ctx.ctr = 0xabcdef;
    m.ctx.fpscr = 0x8207_f000;
    m.ctx.fpscr_unknown_mask = 0x1f000;
    m.ctx.fpr_integer_mask = 0x2000;
    for i in 0..32 {
        m.ctx.gpr[i] = 0xaabb_ccdd_0000_0000 | i as u64;
        m.ctx.fpr[i] = f64::from_bits(0x7ff8_1234_0000_0000 | i as u64);
    }
    m
}
#[test]
fn multiply_immediate_uses_full_source_and_signed_immediate_without_changing_status() {
    for (index, (d, a)) in PAIRS.into_iter().enumerate() {
        for (imm_index, imm) in IMMEDIATES.into_iter().enumerate() {
            for value in [
                0,
                1,
                7,
                u64::from(u32::MAX),
                1_u64 << 32,
                1_u64 << 63,
                i64::MAX as u64,
                u64::MAX,
                0xffff_ffff_8000_0000,
                0x1234_5678_9abc_def0,
            ] {
                let mut m = machine();
                m.ctx.gpr[a] = value;
                let before = m.ctx.gpr;
                let fpr = m.ctx.fpr.map(f64::to_bits);
                let vr = m.ctx.vr;
                let expected = (i128::from(value as i64) * i128::from(imm)) as u64;
                compiled::dispatch(&mut m, target(index, imm_index)).unwrap();
                assert_eq!(m.ctx.gpr[d], expected);
                for (i, v) in before.into_iter().enumerate() {
                    if i != d {
                        assert_eq!(m.ctx.gpr[i], v);
                    }
                }
                assert_eq!(
                    (
                        m.ctx.cr,
                        m.ctx.xer,
                        m.ctx.ctr,
                        m.ctx.lr,
                        m.ctx.fpscr,
                        m.ctx.fpscr_unknown_mask,
                        m.ctx.fpr_integer_mask
                    ),
                    (
                        0x1234_5678,
                        0xe000_0000,
                        0xabcdef,
                        0xb0000,
                        0x8207_f000,
                        0x1f000,
                        0x2000
                    )
                );
                assert_eq!(m.ctx.fpr.map(f64::to_bits), fpr);
                assert_eq!(m.ctx.vr, vr);
                assert!(m.gpr_known(d));
            }
        }
    }
}
#[test]
fn unknown_inputs_including_r0_and_zero_immediate_fault_before_destination_changes() {
    for (index, (d, a)) in PAIRS.into_iter().enumerate() {
        for (imm_index, _) in IMMEDIATES.into_iter().enumerate() {
            let mut m = machine();
            m.invalidate_gpr(a, 0x1000);
            let before = m.ctx.gpr;
            assert_eq!(
                compiled::dispatch(&mut m, target(index, imm_index)),
                Err(Fault::UnknownGpr {
                    register: a,
                    provenance_pc: 0x1000
                })
            );
            assert_eq!(m.ctx.gpr, before);
            assert_eq!(m.ctx.cr, 0x1234_5678);
            assert_eq!(m.ctx.xer, 0xe000_0000);
            assert_eq!(m.gpr_unknown_origin(a), Some(0x1000));
            if d != a {
                assert!(m.gpr_known(d));
            }
        }
    }
}
#[test]
fn known_multiply_restores_only_destination_knowledge_and_keeps_r0_a_real_operand() {
    for (index, (d, a)) in PAIRS.into_iter().enumerate() {
        if d == a {
            continue;
        }
        let mut m = machine();
        m.ctx.gpr[a] = 0x1234_0000_0000_0007;
        m.invalidate_gpr(d, 0x2000);
        m.invalidate_gpr(29, 0x2004);
        compiled::dispatch(&mut m, target(index, 8)).unwrap();
        assert_eq!(
            m.ctx.gpr[d],
            (i128::from(0x1234_0000_0000_0007_i64) * 104) as u64
        );
        assert!(m.gpr_known(d));
        assert_eq!(m.gpr_unknown_origin(29), Some(0x2004));
    }
}

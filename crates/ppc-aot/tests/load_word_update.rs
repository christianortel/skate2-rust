use ppc_runtime::{Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/load_word_update.rs"));
}
const PAIRS: [(usize, usize); 3] = [(0, 4), (7, 3), (31, 30)];
const IMMEDIATES: [i16; 6] = [-32768, -4, 0, 4, 16, 32767];

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0xc0000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xe000_0000;
    m.ctx.ctr = 0xabcdef;
    for r in 0..32 {
        m.ctx.gpr[r] = 0xaabb_ccdd_0000_0000 | r as u64;
        m.invalidate_gpr(r, 0x1110);
    }
    m
}

#[test]
fn load_word_update_zero_extends_data_and_updates_only_base_in_native_address_domain() {
    for (pair, (d, a)) in PAIRS.into_iter().enumerate() {
        for (index, displacement) in IMMEDIATES.into_iter().enumerate() {
            for address in [0_u32, 0x6000, 0xffff_fffc] {
                for word in [0_u32, 1, 0x8000_0000, u32::MAX, 0x1234_5678] {
                    let mut m = machine();
                    // High address bits are discarded by the established 32-bit EA policy.
                    m.ctx.gpr[a] = 0xaabb_ccdd_0000_0000
                        | u64::from(address.wrapping_sub(displacement as i32 as u32));
                    m.mark_gprs_known(1 << a);
                    let before = m.ctx.gpr;
                    let fpr = m.ctx.fpr.map(f64::to_bits);
                    let vr = m.ctx.vr;
                    m.memory
                        .map(GuestAddr(address), word.to_be_bytes().to_vec())
                        .unwrap();
                    compiled::dispatch(&mut m, 0xb0000 + (pair * 6 + index) as u32 * 8).unwrap();
                    assert_eq!(m.ctx.gpr[d], u64::from(word));
                    assert_eq!(m.ctx.gpr[a], u64::from(address));
                    for (r, value) in before.into_iter().enumerate() {
                        if r != a && r != d {
                            assert_eq!(m.ctx.gpr[r], value);
                            assert_eq!(m.gpr_unknown_origin(r), Some(0x1110));
                        } else {
                            assert!(m.gpr_known(r));
                        }
                    }
                    assert_eq!(m.memory.load_u32(GuestAddr(address)).unwrap(), word);
                    assert_eq!(m.ctx.fpr.map(f64::to_bits), fpr);
                    assert_eq!(m.ctx.vr, vr);
                    assert_eq!(
                        (m.ctx.cr, m.ctx.xer, m.ctx.ctr, m.ctx.lr, m.ctx.fpscr),
                        (0x1234_5678, 0xe000_0000, 0xabcdef, 0xc0000, 0)
                    );
                }
            }
        }
    }
}

#[test]
fn load_word_update_faults_preserve_both_outputs_and_their_knowledge() {
    for (pair, (d, a)) in PAIRS.into_iter().enumerate() {
        for variant in 0..4 {
            let mut m = machine();
            m.ctx.gpr[a] = if variant == 3 { 0x6001 } else { 0x6000 };
            if variant != 0 {
                m.mark_gprs_known(1 << a);
            }
            if variant != 1 {
                m.memory
                    .map(
                        GuestAddr(0x6000),
                        vec![0xa5; if variant == 2 { 3 } else { 8 }],
                    )
                    .unwrap();
            }
            let before = m.ctx.gpr;
            let knowledge: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
            let memory: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
            let error =
                compiled::dispatch(&mut m, 0xb0000 + (pair * 6 + 2) as u32 * 8).unwrap_err();
            match variant {
                0 => assert_eq!(
                    error,
                    Fault::UnknownGpr {
                        register: a,
                        provenance_pc: 0x1110
                    }
                ),
                1 | 2 => assert_eq!(
                    error,
                    Fault::Unmapped {
                        address: GuestAddr(0x6000),
                        length: 4
                    }
                ),
                3 => assert!(matches!(error, Fault::Misaligned { .. })),
                _ => unreachable!(),
            }
            assert_eq!(m.ctx.gpr, before);
            assert_eq!(
                (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
                knowledge
            );
            assert!(!m.gpr_known(d));
            assert_eq!(
                m.memory
                    .regions()
                    .map(|(a, b)| (a, b.to_vec()))
                    .collect::<Vec<_>>(),
                memory
            );
            assert_eq!(
                (m.ctx.cr, m.ctx.xer, m.ctx.ctr),
                (0x1234_5678, 0xe000_0000, 0xabcdef)
            );
        }
    }
}

#[test]
fn load_word_update_rejects_zero_or_destination_aliased_base_before_generation() {
    for d in 0_u32..32 {
        for a in [0, d] {
            let word = (33 << 26) | (d << 21) | (a << 16) | 4;
            let image: Vec<_> = [word, 0x4e800020]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect();
            assert!(
                ppc_aot::emit(
                    &image,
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

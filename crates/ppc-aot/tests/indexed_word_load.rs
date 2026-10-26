//! PowerPC 2.02 Book III 5.5.8 permits unaligned single-register loads in
//! ordinary big-endian RAM. LWZX retains exact bytes, indexed EA wrapping,
//! zero extension, source provenance, and the existing RAM boundary guards.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/indexed_word_load.rs"));
}

fn machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5_0000_0000_0000 | r as u64);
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
    if a == 0 {
        m.ctx.gpr[b] = 0x2468_0000_0000_0000 | u64::from(address);
    } else if a == b {
        assert_eq!(address & 1, 0);
        // Addition wraps the low address word even when both roles alias.
        m.ctx.gpr[a] = 0x1357_0000_8000_0000 | u64::from(address / 2);
    } else {
        m.ctx.gpr[a] = 0x1234_5678_ffff_fff0;
        m.ctx.gpr[b] = 0x8765_4321_0000_0000 | u64::from(address.wrapping_add(16));
    }
    m
}

fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}

fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

fn other_state(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
    assert_eq!(m.ctx.vr, before.vr);
    assert_eq!(
        (
            m.ctx.lr,
            m.ctx.ctr,
            m.ctx.cr,
            m.ctx.cr_unknown_mask,
            m.ctx.xer
        ),
        (
            before.lr,
            before.ctr,
            before.cr,
            before.cr_unknown_mask,
            before.xer
        )
    );
    assert_eq!(
        (
            m.ctx.fpscr,
            m.ctx.fpscr_unknown_mask,
            m.ctx.fpr_integer_mask
        ),
        (
            before.fpscr,
            before.fpscr_unknown_mask,
            before.fpr_integer_mask
        )
    );
}

#[test]
fn indexed_words_keep_exact_unaligned_bytes_for_register_aliases_ra0_and_wrapping_eas() {
    assert_eq!(compiled::CASES.len(), 225);
    for &(entry, d, a, b) in compiled::CASES {
        for address in [0, 0x407c, 0x407d, 0x407e, 0x407f, 0x4080, 0xffff_fffc] {
            if a != 0 && a == b && address & 1 != 0 {
                continue;
            }
            for word in [0_u32, 1, 0x0123_4567, 0x7fff_ffff, 0x8000_0001, u32::MAX] {
                let mut m = machine(a, b, address);
                for r in 0..32 {
                    if r != b && (a == 0 || r != a) {
                        m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
                    }
                }
                m.memory
                    .map(GuestAddr(address), word.to_be_bytes().to_vec())
                    .unwrap();
                let before = m.ctx.clone();
                let known = origins(&m);
                let old_memory = memory(&m);
                let mut expected = before.gpr;
                expected[d] = u64::from(word);
                compiled::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.gpr, expected);
                other_state(&m, &before);
                for (r, origin) in known.into_iter().enumerate() {
                    assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { origin });
                }
                assert_eq!(memory(&m), old_memory);
            }
        }
    }
}

#[test]
fn reached_packed_archive_word_uses_address_111a44be_without_rounding() {
    let &(entry, d, a, b) = compiled::CASES.last().unwrap();
    assert_eq!((d, a, b), (11, 27, 30));
    let word = (31_u32 << 26) | (11 << 21) | (27 << 16) | (30 << 11) | (23 << 1);
    assert_eq!(word, 0x7d7b_f02e);
    let mut m = machine(a, b, 0x111a_44be);
    m.ctx.gpr[27] = 4;
    m.ctx.gpr[30] = 0x111a_44ba;
    m.memory
        .map(
            GuestAddr(0x111a_44ba),
            vec![0, 0x25, 0x32, 0x80, 0, 0, 0, 8, 0x64, 0x61, 0x74, 0x61],
        )
        .unwrap();
    let before = m.ctx.clone();
    let old_memory = memory(&m);
    m.invalidate_gpr(11, 0x829e_a748);
    compiled::dispatch(&mut m, entry).unwrap();
    assert_eq!(m.ctx.gpr[11], 8);
    assert_eq!(m.ctx.gpr[27], 4);
    assert_eq!(m.ctx.gpr[30], 0x111a_44ba);
    assert!(m.gpr_known(11));
    other_state(&m, &before);
    assert_eq!(memory(&m), old_memory);
}

#[test]
fn unknown_consumed_sources_reject_before_destination_or_other_state_changes() {
    for &(entry, d, a, b) in compiled::CASES {
        for r in 0..32 {
            if r != b && (a == 0 || r != a) {
                continue;
            }
            let mut m = machine(a, b, 0x4000);
            m.memory.map(GuestAddr(0x4000), vec![0x80; 4]).unwrap();
            m.invalidate_gpr(r, 0x1234);
            if d != a && d != b {
                m.invalidate_gpr(d, 0x2340);
            }
            let before = m.ctx.clone();
            let known = origins(&m);
            let old_memory = memory(&m);
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: r,
                    provenance_pc: 0x1234
                })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!(origins(&m), known);
            other_state(&m, &before);
            assert_eq!(memory(&m), old_memory);
        }
    }
}

#[test]
fn gaps_truncation_segments_and_address_end_fault_without_publishing_a_destination() {
    for &(entry, d, a, b) in compiled::CASES {
        for address in [0x407d, 0x407e, 0x407f, 0x0fff_fffe, 0xffff_fffe] {
            if a != 0 && a == b && address & 1 != 0 {
                continue;
            }
            for mapping in 0..3 {
                let mut m = machine(a, b, address);
                if mapping != 0 {
                    m.memory.map(GuestAddr(address), vec![0x81; 2]).unwrap();
                    if mapping == 2 {
                        m.memory
                            .map(GuestAddr(address.wrapping_add(2)), vec![0x23; 2])
                            .unwrap();
                    }
                }
                if d != a && d != b {
                    m.invalidate_gpr(d, 0x2340);
                }
                let before = m.ctx.clone();
                let known = origins(&m);
                let old_memory = memory(&m);
                let expected = if address == 0x0fff_fffe {
                    Fault::Misaligned {
                        address: GuestAddr(address),
                        alignment: 4,
                    }
                } else {
                    Fault::Unmapped {
                        address: GuestAddr(address),
                        length: 4,
                    }
                };
                assert_eq!(compiled::dispatch(&mut m, entry), Err(expected));
                assert_eq!(m.ctx.gpr, before.gpr);
                assert_eq!(origins(&m), known);
                other_state(&m, &before);
                assert_eq!(memory(&m), old_memory);
            }
        }
    }
}

#[test]
fn reserved_record_bit_still_rejects() {
    let word = (31_u32 << 26) | (11 << 21) | (27 << 16) | (30 << 11) | (23 << 1) | 1;
    let image = [word.to_be_bytes(), 0x4e80_0020_u32.to_be_bytes()].concat();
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

//! PowerPC 2.02 Book I, printed page 38: DS-form LWA sign-extends a word,
//! treats RA0 as zero, permits RA=RT, and changes no special registers.
//! These compiled fixtures retain the runtime's explicit 32-bit RAM contract.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/ds_word_algebraic.rs"));
}

fn machine(a: usize, displacement: i16, address: u32) -> (Machine, GuestAddr) {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5000000000000 | r as u64);
    m.ctx.fpr = std::array::from_fn(|r| r as f64 + 0.25);
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x500000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xa1234567;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0x98765432;
    for r in 0..32 {
        if a == 0 || r != a {
            m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
        }
    }
    let actual_address = if a == 0 {
        displacement as i32 as u32
    } else {
        m.ctx.gpr[a] = 0x1357246800000000 | u64::from(address.wrapping_sub(displacement as u32));
        address
    };
    (m, GuestAddr(actual_address))
}

fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}

fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

fn unchanged_other_state(m: &Machine, before: &Context) {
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
fn compiled_loads_sign_extend_and_cover_ds_boundaries_aliases_and_register_zero() {
    assert_eq!(compiled::CASES.len(), 672);
    for &(entry, d, a, displacement) in compiled::CASES {
        for address in [0, 0x407e, 0x4081, 0xfffffffc] {
            for (word, expected) in [
                (0_u32, 0_u64),
                (1, 1),
                (0x01234567, 0x01234567),
                (0x7ffffffe, 0x7ffffffe),
                (0x7fffffff, 0x7fffffff),
                (0x80000000, 0xffffffff80000000),
                (0x80000001, 0xffffffff80000001),
                (0x89abcdef, 0xffffffff89abcdef),
                (0xfffffffe, 0xfffffffffffffffe),
                (0xffffffff, u64::MAX),
            ] {
                let (mut m, ea) = machine(a, displacement, address);
                let bytes = word.to_be_bytes().to_vec();
                m.memory.map(ea, bytes.clone()).unwrap();
                let before = m.ctx.clone();
                let known = origins(&m);
                let mut expected_gprs = before.gpr;
                expected_gprs[d] = expected;
                compiled::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.gpr, expected_gprs);
                unchanged_other_state(&m, &before);
                for (r, origin) in known.into_iter().enumerate() {
                    assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { origin });
                }
                assert_eq!(memory(&m), [(ea, bytes)]);
            }
        }
    }
}

#[test]
fn every_word_bit_has_independently_expected_signed_weight() {
    let &(entry, d, a, displacement) = compiled::CASES
        .iter()
        .find(|&&(_, d, a, displacement)| d == 11 && a == 11 && displacement == 4)
        .unwrap();
    for bit in 0..32 {
        let (mut m, ea) = machine(a, displacement, 0x4004);
        let word = 1_u32 << bit;
        m.memory.map(ea, word.to_be_bytes().to_vec()).unwrap();
        compiled::dispatch(&mut m, entry).unwrap();
        let expected = if bit == 31 {
            0xffffffff80000000
        } else {
            1_u64 << bit
        };
        assert_eq!(m.ctx.gpr[d], expected);
    }
}

#[test]
fn unknown_consumed_base_faults_without_publishing_numeric_or_known_destination() {
    for &(entry, _, a, displacement) in compiled::CASES {
        if a == 0 {
            continue;
        }
        let (mut m, ea) = machine(a, displacement, 0x4000);
        m.memory.map(ea, vec![0x80, 0, 0, 1]).unwrap();
        m.invalidate_gpr(a, 0x2340);
        let before = m.ctx.clone();
        let known = origins(&m);
        let old_memory = memory(&m);
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::UnknownGpr {
                register: a,
                provenance_pc: 0x2340
            })
        );
        assert_eq!(m.ctx.gpr, before.gpr);
        unchanged_other_state(&m, &before);
        assert_eq!(origins(&m), known);
        assert_eq!(memory(&m), old_memory);
    }
}

#[test]
fn mapping_segment_and_address_overflow_failures_preserve_all_state_and_memory() {
    for &(entry, _, a, displacement) in compiled::CASES {
        for (address, mode) in [
            (0x4000, 0),
            (0x4001, 0),
            (0x4000, 1),
            (0x4000, 2),
            (0x0ffffffe, 3),
            (0xfffffffd, 4),
        ] {
            if a == 0 && mode >= 3 {
                continue;
            }
            let (mut m, ea) = machine(a, displacement, address);
            if mode == 1 {
                m.memory.map(ea, vec![0x80, 0, 0]).unwrap();
            } else if mode == 2 {
                m.memory.map(ea, vec![0x80, 0]).unwrap();
                m.memory.map(GuestAddr(ea.0 + 2), vec![0, 1]).unwrap();
            } else if mode == 3 {
                m.memory.map(ea, vec![0x80, 0, 0, 1]).unwrap();
            } else if mode == 4 {
                m.memory.map(ea, vec![0x80, 0, 0]).unwrap();
                m.memory.map(GuestAddr(0), vec![1]).unwrap();
            }
            let before = m.ctx.clone();
            let known = origins(&m);
            let old_memory = memory(&m);
            let expected = if mode == 3 {
                Fault::Misaligned {
                    address: ea,
                    alignment: 4,
                }
            } else {
                Fault::Unmapped {
                    address: ea,
                    length: 4,
                }
            };
            assert_eq!(compiled::dispatch(&mut m, entry), Err(expected));
            assert_eq!(m.ctx.gpr, before.gpr);
            unchanged_other_state(&m, &before);
            assert_eq!(origins(&m), known);
            assert_eq!(memory(&m), old_memory);
        }
    }
}

#[test]
fn reserved_ds_selector_and_unverified_indexed_forms_remain_strict() {
    for d in 0..32 {
        for a in 0..32 {
            for displacement in [-32768_i16, -4, 0, 4, 32764] {
                let word = (58 << 26)
                    | (d as u32) << 21
                    | (a as u32) << 16
                    | u32::from(displacement as u16 & !3)
                    | 3;
                assert_rejected(word);
            }
        }
    }
    for xo in [341, 373] {
        for rc in [0, 1] {
            assert_rejected((31 << 26) | (11 << 21) | (11 << 16) | (xo << 1) | rc);
        }
    }
}

fn assert_rejected(word: u32) {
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
        .is_err()
    );
}

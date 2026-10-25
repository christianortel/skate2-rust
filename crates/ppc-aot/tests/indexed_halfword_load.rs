//! PowerPC2.02 BookI, printedp35: LHZx uses (RA|0)+RB, zero extends
//! sixteen bits and alters no special registers. Addressing retains this
//! runtime's explicit32-bit model and strict aligned, single-mapping RAM subset.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/indexed_halfword_load.rs"));
}

fn machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5000000000000 | r as u64);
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
        m.ctx.gpr[b] = 0x2468000000000000 | u64::from(address);
    } else if a == b {
        assert_eq!(address & 1, 0);
        m.ctx.gpr[a] = 0x1357000000000000 | u64::from(address / 2);
    } else {
        m.ctx.gpr[a] = 0x12345678fffffff0;
        m.ctx.gpr[b] = 0x8765432100000000 | u64::from(address.wrapping_add(16));
    }
    m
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
fn zero_extended_big_endian_loads_cover_register_roles_aliases_and_wrapping_addresses() {
    assert_eq!(compiled::CASES.len(), 225);
    for &(entry, d, a, b) in compiled::CASES {
        for address in [0, 0x407e, 0x4080, 0xfffffffe] {
            for (bytes, value) in [
                ([0, 0], 0),
                ([0, 1], 1),
                ([0x12, 0x34], 0x1234),
                ([0x7f, 0xff], 0x7fff),
                ([0x80, 1], 0x8001),
                ([0xff, 0xff], 0xffff),
            ] {
                let mut m = machine(a, b, address);
                for r in 0..32 {
                    if r != b && (a == 0 || r != a) {
                        m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
                    }
                }
                m.memory.map(GuestAddr(address), bytes.to_vec()).unwrap();
                let before = m.ctx.clone();
                let known = origins(&m);
                let mut expected = before.gpr;
                expected[d] = value;
                compiled::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.gpr, expected);
                unchanged_other_state(&m, &before);
                for (r, origin) in known.into_iter().enumerate() {
                    assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { origin });
                }
                assert_eq!(memory(&m), [(GuestAddr(address), bytes.to_vec())]);
            }
        }
    }
}

#[test]
fn reached_register_form_zero_extends_every_halfword_bit_pattern() {
    let &(entry, d, a, b) = compiled::CASES.last().unwrap();
    assert_eq!((d, a, b), (0, 12, 0));
    for value in 0..=u16::MAX {
        let mut m = machine(a, b, 0x4000);
        m.memory
            .map(GuestAddr(0x4000), value.to_be_bytes().to_vec())
            .unwrap();
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.gpr[0], u64::from(value));
    }
}

#[test]
fn only_consumed_address_sources_require_knowledge_and_faults_do_not_publish_destination() {
    for &(entry, d, a, b) in compiled::CASES {
        for r in 0..32 {
            if r != b && (a == 0 || r != a) {
                continue;
            }
            let mut m = machine(a, b, 0x4000);
            m.invalidate_gpr(r, 0x1234);
            if d != a && d != b {
                m.invalidate_gpr(d, 0x2340);
            }
            let before = m.ctx.clone();
            let known = origins(&m);
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: r,
                    provenance_pc: 0x1234
                })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            unchanged_other_state(&m, &before);
            assert_eq!(origins(&m), known);
            assert!(memory(&m).is_empty());
        }
    }
}

#[test]
fn alignment_bounds_and_mapping_failures_preserve_all_state_and_memory() {
    for &(entry, _, a, b) in compiled::CASES {
        for address in [0x407e, 0x407f, 0xfffffffe, u32::MAX] {
            if a != 0 && a == b && address & 1 != 0 {
                continue;
            }
            for mapped in [false, true] {
                let mut m = machine(a, b, address);
                if mapped {
                    m.memory.map(GuestAddr(address), vec![0x80]).unwrap();
                    m.memory
                        .map(GuestAddr(address.wrapping_add(1)), vec![1])
                        .unwrap();
                }
                let before = m.ctx.clone();
                let known = origins(&m);
                let old_memory = memory(&m);
                let expected = if address & 1 == 0 {
                    Fault::Unmapped {
                        address: GuestAddr(address),
                        length: 2,
                    }
                } else {
                    Fault::Misaligned {
                        address: GuestAddr(address),
                        alignment: 2,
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
}

#[test]
fn reserved_record_bit_and_unverified_update_and_algebraic_forms_stay_strict() {
    for (xo, rc) in [(279, 1), (311, 0), (311, 1), (343, 0), (343, 1)] {
        let word: u32 = (31 << 26) | (12 << 16) | (xo << 1) | rc;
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
}

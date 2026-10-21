use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/indexed_doubleword.rs"));
}

fn machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = u32::MAX;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5000000000000 | r as u64);
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    if a == 0 {
        m.ctx.gpr[b] = 0x2468000000000000 | u64::from(address);
    } else if a == b {
        assert_eq!(address & 1, 0);
        m.ctx.gpr[a] = 0x1357000000000000 | u64::from(address / 2);
    } else {
        // Address formation wraps in the admitted 32-bit guest address model.
        m.ctx.gpr[a] = 0x12345678fffffff0;
        m.ctx.gpr[b] = 0x8765432100000000 | u64::from(address.wrapping_add(16));
    }
    m
}

fn unchanged_except_gprs(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.vr, before.vr);
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
}

#[test]
fn exact_big_endian_doubleword_loads_preserve_all_other_state_and_aliases() {
    for &(entry, d, a, b) in compiled::LOADS {
        for address in [0, 0x4000, 0xfffffff8] {
            for value in [0, 1, 0x0123456789abcdef, 0x8000000000000000, u64::MAX] {
                let mut m = machine(a, b, address);
                let bytes = value.to_be_bytes();
                m.memory.map(GuestAddr(address), bytes.to_vec()).unwrap();
                // Only the two real address sources need known values. RA=0
                // never reads r0 unless RB names it as the index operand.
                for r in 0..32 {
                    if r != b && (a == 0 || r != a) {
                        m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
                    }
                }
                let before = m.ctx.clone();
                let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
                let mut expected = before.gpr;
                expected[d] = value;
                compiled::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.gpr, expected);
                unchanged_except_gprs(&m, &before);
                assert_eq!(m.memory.regions().next().unwrap().1, bytes);
                for (r, origin) in origins.into_iter().enumerate() {
                    assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { origin });
                }
            }
        }
    }
}

#[test]
fn address_provenance_is_checked_before_memory_and_no_fault_writes_destination() {
    for &(entry, d, a, b) in compiled::LOADS {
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
            let origins: [Option<u32>; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: r,
                    provenance_pc: 0x1234
                })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            unchanged_except_gprs(&m, &before);
            for (i, origin) in origins.into_iter().enumerate() {
                assert_eq!(m.gpr_unknown_origin(i), origin);
            }
        }
    }
}

#[test]
fn exact_mapping_and_alignment_fail_atomically() {
    for &(entry, d, a, b) in compiled::LOADS {
        for length in 0..8 {
            let mut m = machine(a, b, 0x4000);
            if length != 0 {
                m.memory.map(GuestAddr(0x4000), vec![0x9a; length]).unwrap();
            }
            if d != a && d != b {
                m.invalidate_gpr(d, 0x2000);
            }
            let origin = m.gpr_unknown_origin(d);
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::Unmapped {
                    address: GuestAddr(0x4000),
                    length: 8
                })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            unchanged_except_gprs(&m, &before);
            assert_eq!(m.gpr_unknown_origin(d), origin);
        }
        for offset in 1..8 {
            if a == b && a != 0 && offset & 1 != 0 {
                continue;
            }
            let address = 0x4000 + offset;
            let mut m = machine(a, b, address);
            m.memory.map(GuestAddr(0x4000), vec![0x9a; 16]).unwrap();
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::Misaligned {
                    address: GuestAddr(address),
                    alignment: 8
                })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            unchanged_except_gprs(&m, &before);
            assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 16]);
        }
    }
}

#[test]
fn reserved_record_bit_and_unverified_update_form_remain_unsupported() {
    for word in [0x7c00002b_u32, 0x7c00006a] {
        let bytes = [word.to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat();
        assert!(
            emit(
                &bytes,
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

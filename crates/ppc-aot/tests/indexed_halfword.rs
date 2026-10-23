use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/indexed_halfword.rs"));
}

fn machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0x9a8797650041fe00 | (r as u64 * 7));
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

fn context_eq(actual: &Context, expected: &Context) {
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

fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}

fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

#[test]
fn halfword_store_uses_only_low_sixteen_bits_and_preserves_registers() {
    assert_eq!(compiled::CASES.len(), 225);
    for &(entry, d, a, b) in compiled::CASES {
        for address in [0, 0x407e, 0x4080, 0xfffffffe] {
            for value in [0, 1, 0x7fff, 0xffff, 0x10000, 0x123456789abcdef0, u64::MAX] {
                let mut m = machine(a, b, address);
                if d != b && (a == 0 || d != a) {
                    m.ctx.gpr[d] = value;
                }
                for r in 0..32 {
                    if r != d && r != b && (a == 0 || r != a) {
                        m.invalidate_gpr(r, 0x1234);
                    }
                }
                let base = address.saturating_sub(4);
                let size = ((1_u64 << 32) - u64::from(base)).min(10) as usize;
                let mut expected = vec![0xa7; size];
                let offset = (address - base) as usize;
                expected[offset] = (m.ctx.gpr[d] >> 8) as u8;
                expected[offset + 1] = m.ctx.gpr[d] as u8;
                m.memory.map(GuestAddr(base), vec![0xa7; size]).unwrap();
                let before = m.ctx.clone();
                let known = origins(&m);
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &before);
                assert_eq!(origins(&m), known);
                assert_eq!(memory(&m), [(GuestAddr(base), expected)]);
            }
        }
    }
}

#[test]
fn unknown_consumed_address_or_value_is_rejected_before_memory_effects() {
    for &(entry, d, a, b) in compiled::CASES {
        for r in 0..32 {
            if r != d && r != b && (a == 0 || r != a) {
                continue;
            }
            let mut m = machine(a, b, 0x4000);
            m.memory.map(GuestAddr(0x4000), vec![0xa7; 2]).unwrap();
            m.invalidate_gpr(r, 0x1234);
            let before = m.ctx.clone();
            let known = origins(&m);
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: r,
                    provenance_pc: 0x1234
                })
            );
            context_eq(&m.ctx, &before);
            assert_eq!(origins(&m), known);
            assert_eq!(memory(&m), [(GuestAddr(0x4000), vec![0xa7; 2])]);
        }
    }
}

#[test]
fn misaligned_truncated_and_adjacent_mapping_faults_preserve_memory_and_state() {
    for &(entry, _, a, b) in compiled::CASES {
        for address in [0x407e, 0x407f, 0xfffffffe, u32::MAX] {
            if a != 0 && a == b && address & 1 != 0 {
                continue;
            }
            for available in 0..2 {
                let mut m = machine(a, b, address);
                if available != 0 {
                    m.memory.map(GuestAddr(address), vec![0xa7]).unwrap();
                    if address != u32::MAX {
                        m.memory.map(GuestAddr(address + 1), vec![0x5d]).unwrap();
                    } else {
                        m.memory.map(GuestAddr(0), vec![0x5d]).unwrap();
                    }
                }
                let before = m.ctx.clone();
                let known = origins(&m);
                let before_memory = memory(&m);
                let fault = if address & 1 == 0 {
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
                assert_eq!(compiled::dispatch(&mut m, entry), Err(fault));
                context_eq(&m.ctx, &before);
                assert_eq!(origins(&m), known);
                assert_eq!(memory(&m), before_memory);
            }
        }
    }
}

#[test]
fn reserved_record_bit_and_update_form_remain_unsupported() {
    for (xo, low) in [(407, 1), (439, 0), (439, 1)] {
        let word: u32 = (31 << 26) | (11 << 21) | (31 << 16) | (8 << 11) | (xo << 1) | low;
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

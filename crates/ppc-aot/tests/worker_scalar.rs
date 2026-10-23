use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/worker_scalar.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5000000000000 | r as u64);
    m.ctx.fpr = std::array::from_fn(|r| r as f64 + 0.125);
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x200000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xa1234567;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0x98765432;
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

fn store_machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = machine();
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

#[test]
fn stdx_stores_all_source_bits_with_exact_alias_and_address_rules() {
    for &(entry, store, d, a, b) in compiled::CASES {
        if !store {
            continue;
        }
        for address in [0, 0x4000, 0xfffffff8] {
            let mut m = store_machine(a, b, address);
            for r in 0..32 {
                if r != d && r != b && (a == 0 || r != a) {
                    m.invalidate_gpr(r, 0x1234);
                }
            }
            let base = address.saturating_sub(8);
            let length = if address == 0xfffffff8 { 16 } else { 24 };
            m.memory.map(GuestAddr(base), vec![0x9a; length]).unwrap();
            let mut bytes = vec![0x9a; length];
            let offset = (address - base) as usize;
            bytes[offset..offset + 8].copy_from_slice(&m.ctx.gpr[d].to_be_bytes());
            let before = m.ctx.clone();
            let known = origins(&m);
            compiled::dispatch(&mut m, entry).unwrap();
            context_eq(&m.ctx, &before);
            assert_eq!(origins(&m), known);
            assert_eq!(m.memory.regions().next().unwrap().1, bytes);
        }
    }
}

#[test]
fn stdx_checks_source_and_both_address_inputs_before_writing() {
    for &(entry, store, d, a, b) in compiled::CASES {
        if !store {
            continue;
        }
        for r in 0..32 {
            if r != d && r != b && (a == 0 || r != a) {
                continue;
            }
            let mut m = store_machine(a, b, 0x4000);
            m.memory.map(GuestAddr(0x4000), vec![0x9a; 8]).unwrap();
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
            assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 8]);
        }
    }
}

#[test]
fn stdx_misaligned_truncated_and_cross_mapping_stores_are_atomic() {
    for &(entry, store, _, a, b) in compiled::CASES {
        if !store {
            continue;
        }
        for offset in 0..8 {
            if a != 0 && a == b && offset % 2 != 0 {
                continue;
            }
            for length in 0..8 {
                let address = 0x4000 + offset;
                let mut m = store_machine(a, b, address);
                if length != 0 {
                    m.memory
                        .map(GuestAddr(address), vec![0x9a; length])
                        .unwrap();
                }
                // Adjacent mappings cannot turn a truncated store into success.
                m.memory
                    .map(GuestAddr(address + length as u32), vec![0xb6; 8])
                    .unwrap();
                if length == 0 {
                    m.memory.unmap_exact(GuestAddr(address), 8).unwrap();
                }
                let before = m.ctx.clone();
                let memory: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
                let fault = if offset == 0 {
                    Fault::Unmapped {
                        address: GuestAddr(address),
                        length: 8,
                    }
                } else {
                    Fault::Misaligned {
                        address: GuestAddr(address),
                        alignment: 8,
                    }
                };
                assert_eq!(compiled::dispatch(&mut m, entry), Err(fault));
                context_eq(&m.ctx, &before);
                assert_eq!(
                    m.memory
                        .regions()
                        .map(|(a, b)| (a, b.to_vec()))
                        .collect::<Vec<_>>(),
                    memory
                );
            }
        }
    }
}

#[test]
fn divd_signed_full_width_results_match_wider_integer_oracle_and_preserve_status() {
    let values = [
        i64::MIN,
        i64::MIN + 1,
        -0x100000001,
        -7,
        -3,
        -1,
        0,
        1,
        2,
        3,
        7,
        0x100000001,
        i64::MAX,
    ];
    for &(entry, store, d, a, b) in compiled::CASES {
        if store {
            continue;
        }
        for left in values {
            for right in values {
                if right == 0 || (left == i64::MIN && right == -1) || (a == b && left != right) {
                    continue;
                }
                let expected = i128::from(left) / i128::from(right);
                let remainder = i128::from(left) - expected * i128::from(right);
                assert!(remainder.abs() < i128::from(right).abs());
                assert!(remainder == 0 || remainder.signum() == i128::from(left).signum());
                let mut m = machine();
                m.ctx.gpr[a] = left as u64;
                m.ctx.gpr[b] = right as u64;
                m.memory.map(GuestAddr(0x4000), vec![0x9a; 8]).unwrap();
                for r in 0..32 {
                    if r != a && r != b {
                        m.invalidate_gpr(r, 0x1234);
                    }
                }
                let mut before = m.ctx.clone();
                let mut known = origins(&m);
                before.gpr[d] = expected as u64;
                known[d] = None;
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &before);
                assert_eq!(origins(&m), known);
                assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 8]);
            }
        }
    }
}

#[test]
fn divd_undefined_results_and_unknown_operands_never_publish_a_destination() {
    for &(entry, store, d, a, b) in compiled::CASES {
        if store {
            continue;
        }
        for (left, right) in [
            (0, 0),
            (7, 0),
            (-7, 0),
            (i64::MIN, 0),
            (i64::MAX, 0),
            (i64::MIN, -1),
            (7, 3),
        ] {
            if a == b && left != right {
                continue;
            }
            for unknown in [None, Some(a), Some(b)] {
                if unknown.is_none() && right != 0 && left != i64::MIN {
                    continue;
                }
                let mut m = machine();
                m.ctx.gpr[a] = left as u64;
                m.ctx.gpr[b] = right as u64;
                if d != a && d != b {
                    m.invalidate_gpr(d, 0x2340);
                }
                if let Some(r) = unknown {
                    m.invalidate_gpr(r, 0x1234);
                }
                let before = m.ctx.clone();
                let known = origins(&m);
                let fault = match unknown {
                    Some(register) => Fault::UnknownGpr {
                        register,
                        provenance_pc: 0x1234,
                    },
                    None => Fault::UnsupportedIntegerState,
                };
                assert_eq!(compiled::dispatch(&mut m, entry), Err(fault));
                context_eq(&m.ctx, &before);
                assert_eq!(origins(&m), known);
            }
        }
    }
}

#[test]
fn reserved_stdx_and_divd_record_overflow_variants_remain_rejected() {
    for xo in [149, 181, 489, 1001] {
        for low in [0, 1] {
            if low == 0 && [149, 489].contains(&xo) {
                continue;
            }
            let word: u32 = (31 << 26) | (3 << 21) | (4 << 16) | (5 << 11) | (xo << 1) | low;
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
}

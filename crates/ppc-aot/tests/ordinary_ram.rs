use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/ordinary_ram.rs"));
}

fn machine(base: usize, displacement: i16, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = 0x9a4c7823;
    m.ctx.cr = 0x713c248a;
    m.ctx.cr_unknown_mask = 0x12344321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = u32::MAX;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0x5a5a5a5a;
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a512346b6b0000 | (r as u64 * 257));
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    if base == 0 {
        assert_eq!(address, displacement as i32 as u32);
    } else {
        m.ctx.gpr[base] =
            0x1234567800000000 | u64::from(address.wrapping_sub(displacement as i32 as u32));
    }
    m
}

fn other_state(m: &Machine, before: &Context) {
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

fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

#[test]
fn loads_and_stores_cover_all_registers_aliases_offsets_and_preserved_state() {
    for &(entry, store, register, base, displacement) in compiled::CASES {
        for residue in 0..8 {
            let address = if base == 0 {
                displacement as i32 as u32
            } else {
                0x107c + residue
            };
            let width = if store { 8 } else { 4 };
            if u64::from(address) + width as u64 > 1_u64 << 32 {
                continue;
            }
            let mut m = machine(base, displacement, address);
            let mapped = address.saturating_sub(8);
            let length = (u64::from(u32::MAX) + 1 - u64::from(mapped)).min(32) as usize;
            let original: Vec<u8> = (0..length).map(|i| (i * 197 + 83) as u8).collect();
            m.memory.map(GuestAddr(mapped), original.clone()).unwrap();
            for r in 0..32 {
                if (base == 0 || r != base) && (!store || r != register) {
                    m.invalidate_gpr(r, 0x3000 + r as u32 * 4);
                }
            }
            let before = m.ctx.clone();
            let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
            let mut expected_memory = original;
            let offset = (address - mapped) as usize;
            let mut expected_gprs = before.gpr;
            if store {
                for i in 0..8 {
                    expected_memory[offset + i] = (before.gpr[register] >> (56 - i * 8)) as u8;
                }
            } else {
                expected_gprs[register] = expected_memory[offset..offset + 4]
                    .iter()
                    .fold(0_u64, |v, b| v * 256 + u64::from(*b));
            }
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.gpr, expected_gprs);
            other_state(&m, &before);
            assert_eq!(memory(&m), [(GuestAddr(mapped), expected_memory)]);
            for (r, origin) in origins.into_iter().enumerate() {
                assert_eq!(
                    m.gpr_unknown_origin(r),
                    if !store && r == register {
                        None
                    } else {
                        origin
                    }
                );
            }
        }
    }
}

#[test]
fn missing_bytes_adjacent_regions_and_wraparound_fail_without_mutation() {
    for &(entry, store, register, base, displacement) in compiled::CASES {
        let width = if store { 8 } else { 4 };
        for requested_address in [0x107f, 0xfffffffd] {
            let address = if base == 0 {
                displacement as i32 as u32
            } else {
                requested_address
            };
            for available in 0..width {
                let mut m = machine(base, displacement, address);
                let available = available.min(((1_u64 << 32) - u64::from(address)) as usize);
                if available != 0 {
                    m.memory
                        .map(GuestAddr(address), vec![0xa9; available])
                        .unwrap();
                }
                let end = u64::from(address) + available as u64;
                if available != 0 && end + width as u64 <= 1_u64 << 32 {
                    m.memory
                        .map(GuestAddr(end as u32), vec![0x36; width])
                        .unwrap();
                }
                if !store && register != base {
                    m.invalidate_gpr(register, 0x2784);
                }
                let before = m.ctx.clone();
                let before_memory = memory(&m);
                let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
                assert_eq!(
                    compiled::dispatch(&mut m, entry),
                    Err(Fault::Unmapped {
                        address: GuestAddr(address),
                        length: width
                    })
                );
                assert_eq!(m.ctx.gpr, before.gpr);
                other_state(&m, &before);
                assert_eq!(memory(&m), before_memory);
                for (r, origin) in origins.into_iter().enumerate() {
                    assert_eq!(m.gpr_unknown_origin(r), origin);
                }
            }
        }
    }
}

#[test]
fn consumed_address_and_store_value_provenance_precedes_memory_effects() {
    for &(entry, store, register, base, displacement) in compiled::CASES {
        let address = if base == 0 {
            displacement as i32 as u32
        } else {
            0x107f
        };
        for source in 0..32 {
            if (base == 0 || source != base) && (!store || source != register) {
                continue;
            }
            let mut m = machine(base, displacement, address);
            m.invalidate_gpr(source, 0x3450);
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: source,
                    provenance_pc: 0x3450
                })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            other_state(&m, &before);
            assert_eq!(m.gpr_unknown_origin(source), Some(0x3450));
            assert!(memory(&m).is_empty());
        }
    }
}

#[test]
fn segment_crossing_is_rejected_even_inside_one_owned_ram_region() {
    for &(entry, store, register, base, displacement) in compiled::CASES {
        if base == 0 {
            continue;
        }
        let address = 0x0fffffff;
        let mut m = machine(base, displacement, address);
        m.memory.map(GuestAddr(0x0ffffff0), vec![0x9a; 32]).unwrap();
        if !store && register != base {
            m.invalidate_gpr(register, 0x2784);
        }
        let before = m.ctx.clone();
        let before_memory = memory(&m);
        let origin = m.gpr_unknown_origin(register);
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::Misaligned {
                address: GuestAddr(address),
                alignment: if store { 8 } else { 4 }
            })
        );
        assert_eq!(m.ctx.gpr, before.gpr);
        other_state(&m, &before);
        assert_eq!(memory(&m), before_memory);
        assert_eq!(m.gpr_unknown_origin(register), origin);
    }
}

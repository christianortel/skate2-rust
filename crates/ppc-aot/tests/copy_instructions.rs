use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/copy_instructions.rs"));
}

fn machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x240000;
    m.ctx.ctr = 0x13ac96e7;
    m.ctx.cr = 0xabcdef01;
    m.ctx.cr_unknown_mask = 0x13572468;
    m.ctx.xer = 0xe3a56789;
    m.ctx.fpscr = 0x12345678;
    m.ctx.fpscr_unknown_mask = 0x96a65a69;
    m.ctx.fpr_integer_mask = 0x13572468;
    m.ctx.gpr = std::array::from_fn(|r| 0x1234567800000000 | r as u64);
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r * 73 + i * 197) as u8));
    if a == 0 {
        m.ctx.gpr[b] = 0x1234567800000000 | u64::from(address);
    } else {
        assert_ne!(a, b);
        m.ctx.gpr[a] = 0x98765432fffffff0;
        m.ctx.gpr[b] = 0x2345678900000000 | u64::from(address.wrapping_add(16));
    }
    m
}

fn scalar_state(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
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
fn byte_permutation_covers_register_banks_aliases_and_every_selector_bit_pattern() {
    for &(entry, d, a, b, c) in compiled::PERMUTES {
        for shift in 0..256 {
            let mut m = machine(0, 1, 0);
            m.ctx.vr[c] = std::array::from_fn(|i| (shift + i * 17) as u8);
            for r in 0..32 {
                m.invalidate_gpr(r, 0x4000 + r as u32 * 4);
            }
            let before = m.ctx.clone();
            let source: Vec<u8> = before.vr[a].into_iter().chain(before.vr[b]).collect();
            let mut expected = before.vr;
            for i in 0..16 {
                expected[d][i] = source[usize::from(before.vr[c][i]) % 32];
            }
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.vr, expected);
            scalar_state(&m, &before);
            for r in 0..32 {
                assert_eq!(m.gpr_unknown_origin(r), Some(0x4000 + r as u32 * 4));
            }
            assert!(memory(&m).is_empty());
        }
    }
}

// Kind 0/1: left/right vector store, 2/3: classic vector load/store,
// 4: reached 128-byte zero-block encoding. The oracle enumerates target bytes.
fn affected(kind: u8, address: u32) -> (u32, usize) {
    let low = (address % 16) as usize;
    match kind {
        0 => (address, 16 - low),
        1 => (address - low as u32, low),
        2 | 3 => (address - low as u32, 16),
        4 => (address - address % 128, 128),
        _ => unreachable!(),
    }
}

#[test]
fn exact_copy_memory_bytes_cover_all_offsets_registers_and_untouched_guards() {
    for &(entry, kind, v, a, b) in compiled::MEMORY {
        for offset in 0..128 {
            let address = 0x4080 + offset;
            let mut m = machine(a, b, address);
            let original: Vec<u8> = (0..384).map(|i| (i * 193 + 71) as u8).collect();
            m.memory.map(GuestAddr(0x4000), original.clone()).unwrap();
            for r in 0..32 {
                if r != b && (a == 0 || r != a) {
                    m.invalidate_gpr(r, 0x5000 + r as u32 * 4);
                }
            }
            let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
            let before = m.ctx.clone();
            let mut expected_memory = original;
            let mut expected_vectors = before.vr;
            let (start, length) = affected(kind, address);
            let offset = (start - 0x4000) as usize;
            for (i, byte) in expected_memory[offset..offset + length]
                .iter_mut()
                .enumerate()
            {
                match kind {
                    0 | 3 => *byte = before.vr[v][i],
                    1 => *byte = before.vr[v][16 - length + i],
                    2 => expected_vectors[v][i] = *byte,
                    4 => *byte = 0,
                    _ => unreachable!(),
                }
            }
            compiled::dispatch(&mut m, entry).unwrap();
            scalar_state(&m, &before);
            assert_eq!(m.ctx.vr, expected_vectors);
            assert_eq!(memory(&m), [(GuestAddr(0x4000), expected_memory)]);
            for (r, origin) in origins.into_iter().enumerate() {
                assert_eq!(m.gpr_unknown_origin(r), origin);
            }
        }
    }
}

#[test]
fn missing_partial_ranges_and_adjacent_regions_do_not_partially_mutate_state() {
    for &(entry, kind, _v, a, b) in compiled::MEMORY {
        for address in [0x4071, 0xffffffff] {
            let (start, length) = affected(kind, address);
            for available in [0, length - 1] {
                let mut m = machine(a, b, address);
                if available != 0 {
                    m.memory
                        .map(GuestAddr(start), vec![0x69; available])
                        .unwrap();
                    // The following byte exists, but in a different mapping.
                    m.memory
                        .map(GuestAddr(start + available as u32), vec![0x96])
                        .unwrap();
                }
                let before = m.ctx.clone();
                let before_memory = memory(&m);
                assert_eq!(
                    compiled::dispatch(&mut m, entry),
                    Err(Fault::Unmapped {
                        address: GuestAddr(start),
                        length
                    })
                );
                scalar_state(&m, &before);
                assert_eq!(m.ctx.vr, before.vr);
                assert_eq!(memory(&m), before_memory);
            }
        }
    }
}

#[test]
fn consumed_gpr_provenance_is_checked_even_for_zero_length_right_store() {
    for &(entry, kind, _v, a, b) in compiled::MEMORY {
        for source in [a, b] {
            if source == a && a == 0 && b != 0 {
                continue;
            }
            let mut m = machine(a, b, 0x4000);
            m.invalidate_gpr(source, 0x5678);
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: source,
                    provenance_pc: 0x5678
                })
            );
            scalar_state(&m, &before);
            assert_eq!(m.ctx.vr, before.vr);
            assert!(memory(&m).is_empty());
        }
        if kind == 1 {
            let mut m = machine(a, b, 0x4000);
            let before = m.ctx.clone();
            compiled::dispatch(&mut m, entry).unwrap();
            scalar_state(&m, &before);
            assert_eq!(m.ctx.vr, before.vr);
            assert!(memory(&m).is_empty());
        }
    }
}

#[test]
fn unrelated_cache_forms_and_reserved_bits_remain_rejected() {
    for word in [
        0x7c0007ec_u32,
        0x7c4007ec,
        0x7c2007ed,
        0x7c0000cf,
        0x7c0001cf,
    ] {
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

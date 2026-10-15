use ppc_runtime::{Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod vectors {
    include!(concat!(env!("OUT_DIR"), "/vector_left_splat.rs"));
}
#[allow(unused_imports, unused_variables)]
mod integers {
    include!(concat!(env!("OUT_DIR"), "/wide_integer.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xe000_0000;
    m.ctx.fpscr = 0x8202_4000;
    m.ctx.vr = std::array::from_fn(|v| std::array::from_fn(|byte| (v * 19 + byte * 37) as u8));
    m
}

fn assert_status(m: &Machine) {
    assert_eq!(
        (m.ctx.cr, m.ctx.xer, m.ctx.fpscr),
        (0x1234_5678, 0xe000_0000, 0x8202_4000)
    );
}

#[test]
fn left_load_reads_only_mapped_suffix_and_zeroes_tail_for_all_registers_offsets() {
    let bytes: Vec<u8> = (0..16).map(|byte| (byte * 37 + 5) as u8).collect();
    for register in 0..128 {
        for offset in 0..16 {
            let mut m = machine();
            m.ctx.gpr[5] = 0xabcd_0000_0000_6000;
            m.ctx.gpr[7] = offset as u64;
            // Deliberately do not map the unused prefix of the aligned block.
            m.memory
                .map(GuestAddr(0x6000 + offset as u32), bytes[offset..].to_vec())
                .unwrap();
            let registers = m.ctx.gpr;
            let mut expected = m.ctx.vr;
            expected[register] = [0; 16];
            expected[register][..16 - offset].copy_from_slice(&bytes[offset..]);
            vectors::dispatch(&mut m, 0x6000 + register as u32 * 16).unwrap();
            assert_eq!(m.ctx.vr, expected, "register{register} offset{offset}");
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(m.memory.regions().next().unwrap().1, &bytes[offset..]);
            assert_status(&m);
        }
    }
}

#[test]
fn left_load_zero_base_index_zero_and_32_bit_boundary_addresses_are_explicit() {
    for (entry, destination, ra, rb, address) in [
        (0x6800, 127, 0xfeed, 0x6005, 0x6005),
        (0x6810, 63, 0x6000, 5, 0x6005),
        (0x6820, 95, 0, 0x600f, 0x600f),
        (0x6000, 0, 0xffff_fff0, 0x1f, 0xf),
        (0x6000, 0, 0xffff_fff0, 0xf, 0xffff_ffff),
    ] {
        let mut m = machine();
        m.ctx.gpr[5] = ra;
        m.ctx.gpr[7] = rb;
        m.ctx.gpr[0] = rb;
        if entry == 0x6800 {
            m.ctx.gpr[0] = ra;
            m.invalidate_gpr(0, 0x1110);
        }
        let length = 16 - (address & 15) as usize;
        let bytes: Vec<u8> = (0..length).map(|i| 0x80 + i as u8).collect();
        m.memory.map(GuestAddr(address), bytes.clone()).unwrap();
        let mut expected = m.ctx.vr;
        expected[destination] = [0; 16];
        expected[destination][..length].copy_from_slice(&bytes);
        vectors::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.vr, expected);
        assert_status(&m);
    }
}

#[test]
fn failed_left_load_preserves_all_vector_bytes_for_unknown_and_incomplete_ranges() {
    for offset in 0..16 {
        let mut m = machine();
        m.ctx.gpr[5] = 0x6000;
        m.ctx.gpr[7] = offset;
        let length = 16 - offset as usize;
        if length > 1 {
            m.memory
                .map(GuestAddr(0x6000 + offset as u32), vec![0xa5; length - 1])
                .unwrap();
        }
        let before = m.ctx.vr;
        assert_eq!(
            vectors::dispatch(&mut m, 0x67f0),
            Err(Fault::Unmapped {
                address: GuestAddr(0x6000 + offset as u32),
                length
            })
        );
        assert_eq!(m.ctx.vr, before);
        assert_status(&m);
    }
    for (entry, unknown) in [(0x67f0, 5), (0x67f0, 7), (0x6810, 0), (0x6820, 0)] {
        let mut m = machine();
        m.ctx.gpr[5] = 0x6000;
        m.ctx.gpr[7] = 0;
        m.ctx.gpr[0] = 0x6000;
        m.memory.map(GuestAddr(0x6000), vec![0xaa; 16]).unwrap();
        m.invalidate_gpr(unknown, 0x1110);
        let before = m.ctx.vr;
        assert_eq!(
            vectors::dispatch(&mut m, entry),
            Err(Fault::UnknownGpr {
                register: unknown,
                provenance_pc: 0x1110
            })
        );
        assert_eq!(m.ctx.vr, before);
        assert!(!m.gpr_known(unknown));
        assert_status(&m);
    }
    let mut m = machine();
    m.ctx.gpr[5] = 0x6005;
    m.memory.map(GuestAddr(0x6005), vec![1; 5]).unwrap();
    m.memory.map(GuestAddr(0x600a), vec![2; 6]).unwrap();
    let before = m.ctx.vr;
    assert_eq!(
        vectors::dispatch(&mut m, 0x6000),
        Err(Fault::Unmapped {
            address: GuestAddr(0x6005),
            length: 11
        })
    );
    assert_eq!(m.ctx.vr, before); // checked-memory policy does not span regions
}

#[test]
fn splat_covers_all_source_destination_register_extensions_lanes_and_aliases() {
    for destination in 0..128 {
        for lane in 0..4 {
            for alias in [false, true] {
                let mut m = machine();
                let source = if alias {
                    destination
                } else {
                    (destination * 37 + 11) & 127
                };
                let original = m.ctx.vr;
                let mut expected = original;
                for output_word in expected[destination].as_chunks_mut::<4>().0 {
                    output_word.copy_from_slice(&original[source][lane * 4..lane * 4 + 4]);
                }
                // This vector-only operation consumes no GPR, even when all
                // integer values are unavailable and no guest memory exists.
                for register in 0..32 {
                    m.invalidate_gpr(register, 0x1110);
                }
                let entry =
                    if alias { 0x9000 } else { 0x7000 } + ((destination * 4 + lane) as u32) * 16;
                vectors::dispatch(&mut m, entry).unwrap();
                assert_eq!(
                    m.ctx.vr, expected,
                    "v{destination}, source{source}, lane{lane}"
                );
                for register in 0..32 {
                    assert!(!m.gpr_known(register));
                }
                assert_status(&m);
            }
        }
    }
}

#[test]
fn rotate_insert_matches_bitwise_mask_oracle_including_wrapped_masks_and_aliases() {
    for &(entry, shift, begin, alias) in integers::ROTATE_INSERT_CASES {
        for (source, target) in [
            (0x0123_4567_89ab_cdef_u64, 0xfedc_ba98_7654_3210),
            (0, u64::MAX),
            (u64::MAX, 0),
        ] {
            let mut m = machine();
            m.ctx.gpr[3] = source;
            m.ctx.gpr[4] = target;
            let destination = if alias { 3 } else { 4 };
            let old = m.ctx.gpr[destination];
            let end = 63 - shift;
            let mut expected = 0;
            for bit in 0..64 {
                let selected = if begin <= end {
                    (begin..=end).contains(&bit)
                } else {
                    bit >= begin || bit <= end
                };
                let value = if selected {
                    (source >> (63 - ((bit + shift) % 64))) & 1
                } else {
                    (old >> (63 - bit)) & 1
                };
                expected |= value << (63 - bit);
            }
            let mut registers = m.ctx.gpr;
            registers[destination] = expected;
            integers::dispatch(&mut m, entry).unwrap();
            assert_eq!(
                m.ctx.gpr, registers,
                "shift{shift}, begin{begin}, alias{alias}"
            );
            assert_status(&m);
        }
    }
}

#[test]
fn doubleword_multiply_and_word_sign_extension_preserve_full_width_and_status() {
    let operands = [
        0_u64,
        1,
        2,
        u64::MAX,
        0x8000_0000_0000_0000,
        0x7fff_ffff_ffff_ffff,
        0x0000_0001_0000_01b3,
        0xcbf2_9ce4_8422_2325,
        0x1234_5678_abcd_ef01,
    ];
    for a in operands {
        for b in operands {
            for (entry, destination) in [(0xd000, 5), (0xd010, 3)] {
                let mut m = machine();
                m.ctx.gpr[3] = a;
                m.ctx.gpr[4] = b;
                let mut registers = m.ctx.gpr;
                registers[destination] = (u128::from(a) * u128::from(b)) as u64;
                integers::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.gpr, registers);
                assert_status(&m);
            }
        }
    }
    for (source, expected) in [
        (0xffff_ffff_0000_0000, 0),
        (0x1234_5678_7fff_ffff, 0x7fff_ffff),
        (0x1234_5678_8000_0000, 0xffff_ffff_8000_0000),
        (0x0000_0000_ffff_ffff, u64::MAX),
    ] {
        for (entry, destination) in [(0xd020, 4), (0xd030, 3)] {
            let mut m = machine();
            m.ctx.gpr[3] = source;
            let mut registers = m.ctx.gpr;
            registers[destination] = expected;
            integers::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.gpr, registers);
            assert_status(&m);
        }
    }
}

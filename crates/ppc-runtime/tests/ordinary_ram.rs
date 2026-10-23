use ppc_runtime::{Fault, GuestAddr, GuestMemory};

fn bytes(memory: &GuestMemory) -> Vec<(GuestAddr, Vec<u8>)> {
    memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

#[test]
fn every_alignment_and_cacheline_crossing_has_exact_big_endian_bytes() {
    for offset in 0..256 {
        let mut memory = GuestMemory::default();
        let original: Vec<u8> = (0..272).map(|i| (i * 197 + 83) as u8).collect();
        memory.map(GuestAddr(0x1000), original.clone()).unwrap();
        let address = GuestAddr(0x1000 + offset as u32);
        let expected_word = original[offset..offset + 4]
            .iter()
            .fold(0_u32, |v, byte| (v << 8) + u32::from(*byte));
        assert_eq!(memory.load_u32_ram(address).unwrap(), expected_word);
        let expected_doubleword = original[offset..offset + 8]
            .iter()
            .fold(0_u64, |v, byte| (v << 8) + u64::from(*byte));
        assert_eq!(memory.load_u64_ram(address).unwrap(), expected_doubleword);
        assert_eq!(bytes(&memory)[0].1, original);
        if offset % 4 != 0 {
            assert_eq!(
                memory.load_u32(address),
                Err(Fault::Misaligned {
                    address,
                    alignment: 4
                })
            );
        }
        if offset % 8 != 0 {
            assert_eq!(
                memory.load_u64(address),
                Err(Fault::Misaligned {
                    address,
                    alignment: 8
                })
            );
            assert_eq!(
                memory.store_u64(address, 0),
                Err(Fault::Misaligned {
                    address,
                    alignment: 8
                })
            );
            assert_eq!(bytes(&memory)[0].1, original);
        }
        for value in [0, u64::MAX, 0x0123456789abcdef, 0x80000000ffff0000] {
            let mut expected = original.clone();
            for i in 0..8 {
                expected[offset + i] = (value >> (56 - i * 8)) as u8;
            }
            memory.store_u64_ram(address, value).unwrap();
            assert_eq!(bytes(&memory)[0].1, expected);
        }
    }
}

#[test]
fn whole_access_must_fit_one_mapping_and_guest_address_space() {
    for width in [4, 8] {
        for available in 0..width {
            for adjacent in [false, true] {
                let mut memory = GuestMemory::default();
                let address = GuestAddr(0x1003);
                if available != 0 {
                    memory.map(address, vec![0x8c; available]).unwrap();
                }
                if adjacent && available != 0 {
                    memory
                        .map(GuestAddr(address.0 + available as u32), vec![0x63; width])
                        .unwrap();
                }
                let before = bytes(&memory);
                if width == 8 {
                    assert_eq!(
                        memory.load_u64_ram(address),
                        Err(Fault::Unmapped { address, length: 8 })
                    );
                    assert_eq!(bytes(&memory), before);
                }
                let result = if width == 4 {
                    memory.load_u32_ram(address).map(|_| ())
                } else {
                    memory.store_u64_ram(address, u64::MAX)
                };
                assert_eq!(
                    result,
                    Err(Fault::Unmapped {
                        address,
                        length: width
                    })
                );
                assert_eq!(bytes(&memory), before);
            }
        }
        for remaining in 1..width {
            let mut memory = GuestMemory::default();
            let address = GuestAddr((1_u64 << 32).wrapping_sub(remaining as u64) as u32);
            memory.map(address, vec![0x71; remaining]).unwrap();
            memory.map(GuestAddr(0), vec![0x92; width]).unwrap();
            let before = bytes(&memory);
            if width == 8 {
                assert_eq!(
                    memory.load_u64_ram(address),
                    Err(Fault::Unmapped { address, length: 8 })
                );
                assert_eq!(bytes(&memory), before);
            }
            let result = if width == 4 {
                memory.load_u32_ram(address).map(|_| ())
            } else {
                memory.store_u64_ram(address, 0)
            };
            assert_eq!(
                result,
                Err(Fault::Unmapped {
                    address,
                    length: width
                })
            );
            assert_eq!(bytes(&memory), before);
        }
    }
}

#[test]
fn same_ram_mapping_does_not_hide_architectural_segment_boundary() {
    let mut memory = GuestMemory::default();
    memory.map(GuestAddr(0x0ffffff0), vec![0x9a; 32]).unwrap();
    let before = bytes(&memory);
    for width in [4, 8] {
        for remaining in 1..width {
            let address = GuestAddr(0x10000000 - remaining);
            if width == 8 {
                assert_eq!(
                    memory.load_u64_ram(address),
                    Err(Fault::Misaligned {
                        address,
                        alignment: 8
                    })
                );
                assert_eq!(bytes(&memory), before);
            }
            let result = if width == 4 {
                memory.load_u32_ram(address).map(|_| ())
            } else {
                memory.store_u64_ram(address, 0)
            };
            assert_eq!(
                result,
                Err(Fault::Misaligned {
                    address,
                    alignment: width
                })
            );
            assert_eq!(bytes(&memory), before);
        }
    }
}

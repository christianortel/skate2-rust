use ppc_runtime::{Fault, GuestAddr, GuestMemory};

#[test]
fn slice_copy_validates_complete_single_region_before_writing() {
    let mut m = GuestMemory::default();
    m.map(GuestAddr(0x1000), vec![0xa5; 8]).unwrap();
    m.map(GuestAddr(0x1008), vec![0x5a; 8]).unwrap();
    m.map(GuestAddr(0xffff_fffc), vec![0x55; 4]).unwrap();
    m.write_slice(GuestAddr(0x1002), &[1, 2, 3, 4], 2).unwrap();
    assert_eq!(
        m.read::<8>(GuestAddr(0x1000), 1).unwrap(),
        [0xa5, 0xa5, 1, 2, 3, 4, 0xa5, 0xa5]
    );
    m.write_slice(GuestAddr(0xffff_fffc), &[1, 2, 3, 4], 4)
        .unwrap();
    m.write_slice(GuestAddr(0x1000), &[], 1).unwrap();
    for (address, value, alignment, expected) in [
        (
            0x1001,
            vec![9; 2],
            2,
            Fault::Misaligned {
                address: GuestAddr(0x1001),
                alignment: 2,
            },
        ),
        (0x1000, vec![9; 2], 0, Fault::InvalidMapping),
        (0x1000, vec![9; 2], 3, Fault::InvalidMapping),
        (
            0x1004,
            vec![9; 8],
            4,
            Fault::Unmapped {
                address: GuestAddr(0x1004),
                length: 8,
            },
        ),
        (
            0xffff_fffc,
            vec![9; 8],
            4,
            Fault::Unmapped {
                address: GuestAddr(0xffff_fffc),
                length: 8,
            },
        ),
        (
            0x2000,
            vec![],
            1,
            Fault::Unmapped {
                address: GuestAddr(0x2000),
                length: 0,
            },
        ),
    ] {
        let before: Vec<_> = m.regions().map(|(a, b)| (a, b.to_vec())).collect();
        assert_eq!(
            m.write_slice(GuestAddr(address), &value, alignment),
            Err(expected)
        );
        let after: Vec<_> = m.regions().map(|(a, b)| (a, b.to_vec())).collect();
        assert_eq!(before, after);
    }
}

use ppc_runtime::{Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/packed_word_store.rs"));
}

fn machine(address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x300000;
    m.ctx.gpr[3] = u64::from(address.wrapping_sub(6));
    m.ctx.gpr[9] = 0xa5a5a5a589abcdef;
    m.ctx.gpr[10] = 0x5a5a5a5a01234567;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0x01234567;
    m.ctx.fpscr_unknown_mask = 0x76543210;
    for r in 0..32 {
        if ![3, 9, 10].contains(&r) {
            m.invalidate_gpr(r, 0x4000 + r as u32 * 4);
        }
    }
    m
}

fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

#[test]
fn packed_word_fields_preserve_guards_status_provenance_and_fault_atomically() {
    let mut m = machine(0x100e);
    m.memory.map(GuestAddr(0x1000), vec![0xa5; 32]).unwrap();
    let before = format!("{:?}", m.ctx);
    let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
    compiled::dispatch(&mut m, 0x290000).unwrap();
    let mut expected = vec![0xa5; 32];
    // The12-byte slot begins at+8: exponent+0 and tail+10/+11 remain intact.
    expected[10..14].copy_from_slice(&[0x01, 0x23, 0x45, 0x67]);
    expected[14..18].copy_from_slice(&[0x89, 0xab, 0xcd, 0xef]);
    assert_eq!(memory(&m), vec![(GuestAddr(0x1000), expected)]);
    assert_eq!(format!("{:?}", m.ctx), before);
    assert_eq!(
        std::array::from_fn::<_, 32, _>(|r| m.gpr_unknown_origin(r)),
        origins
    );

    for (address, mappings, expected_fault) in [
        (
            0x1006,
            vec![(0x1006, 3)],
            Fault::Unmapped {
                address: GuestAddr(0x1006),
                length: 4,
            },
        ),
        (
            0x1006,
            vec![(0x1006, 2), (0x1008, 2)],
            Fault::Unmapped {
                address: GuestAddr(0x1006),
                length: 4,
            },
        ),
        (
            0x7fc00006,
            vec![],
            Fault::Unmapped {
                address: GuestAddr(0x7fc00006),
                length: 4,
            },
        ),
        (
            0xfffffffe,
            vec![(0xfffffffc, 4)],
            Fault::Unmapped {
                address: GuestAddr(0xfffffffe),
                length: 4,
            },
        ),
        (
            0x0ffffffe,
            vec![(0x0ffffff8, 16)],
            Fault::Misaligned {
                address: GuestAddr(0x0ffffffe),
                alignment: 4,
            },
        ),
    ] {
        let mut m = machine(address);
        for (base, length) in mappings {
            m.memory.map(GuestAddr(base), vec![0x73; length]).unwrap();
        }
        let before_context = format!("{:?}", m.ctx);
        let before_memory = memory(&m);
        let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
        assert_eq!(compiled::dispatch(&mut m, 0x29000c), Err(expected_fault));
        assert_eq!(format!("{:?}", m.ctx), before_context);
        assert_eq!(memory(&m), before_memory);
        assert_eq!(
            std::array::from_fn::<_, 32, _>(|r| m.gpr_unknown_origin(r)),
            origins
        );
    }
    for register in [3, 9] {
        let mut m = machine(0x1006);
        m.memory.map(GuestAddr(0x1000), vec![0x73; 16]).unwrap();
        m.invalidate_gpr(register, 0x9870);
        let before_context = format!("{:?}", m.ctx);
        let before_memory = memory(&m);
        let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
        assert_eq!(
            compiled::dispatch(&mut m, 0x29000c),
            Err(Fault::UnknownGpr {
                register,
                provenance_pc: 0x9870
            })
        );
        assert_eq!(format!("{:?}", m.ctx), before_context);
        assert_eq!(memory(&m), before_memory);
        assert_eq!(
            std::array::from_fn::<_, 32, _>(|r| m.gpr_unknown_origin(r)),
            origins
        );
    }
}

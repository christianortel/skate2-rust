use ppc_runtime::{Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/vector_immediate_byte.rs"));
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
    assert_eq!(m.ctx.lr, 0x8000);
}

#[test]
fn immediate_word_splat_covers_every_vector_register_and_signed_immediate() {
    for destination in 0..128 {
        for immediate in 0..32 {
            let mut m = machine();
            for register in 0..32 {
                m.invalidate_gpr(register, 0x1110);
            }
            let before_gprs = m.ctx.gpr;
            let mut expected = m.ctx.vr;
            // Independent byte construction checks sign extension and guest
            // lane order without using the emitter's signed-shift conversion.
            let prefix = if immediate < 16 { 0 } else { 255 };
            let low_byte = if immediate < 16 {
                immediate as u8
            } else {
                (immediate + 224) as u8
            };
            for lane in expected[destination].as_chunks_mut::<4>().0 {
                lane.copy_from_slice(&[prefix, prefix, prefix, low_byte]);
            }
            let address = 0x10000 + (destination * 32 + immediate) as u32 * 16;
            compiled::dispatch(&mut m, address).unwrap();
            assert_eq!(m.ctx.vr, expected, "v{destination}, immediate{immediate}");
            assert_eq!(m.ctx.gpr, before_gprs);
            for register in 0..32 {
                assert_eq!(m.gpr_unknown_origin(register), Some(0x1110));
            }
            assert_eq!(m.memory.regions().count(), 0);
            assert_status(&m);
        }
    }
}

#[test]
fn indexed_byte_load_zero_extends_all_bytes_and_handles_destination_aliases() {
    for byte in 0..=255_u8 {
        for (entry, destination) in [(0x20000, 3), (0x20010, 5), (0x20020, 7)] {
            let mut m = machine();
            m.ctx.gpr[5] = 0xfeed_0000_0000_6000;
            m.ctx.gpr[7] = 3;
            m.ctx.gpr[3] = u64::MAX;
            m.memory.map(GuestAddr(0x6003), vec![byte]).unwrap();
            let mut expected = m.ctx.gpr;
            expected[destination] = u64::from(byte);
            let vectors = m.ctx.vr;
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.gpr, expected);
            assert_eq!(m.ctx.vr, vectors);
            assert_eq!(m.memory.read::<1>(GuestAddr(0x6003), 1).unwrap(), [byte]);
            assert_status(&m);
        }
    }
}

#[test]
fn indexed_byte_load_distinguishes_zero_base_from_register_zero_and_wraps_addresses() {
    for (entry, base, index, address, destination) in [
        (0x20030, 0xdead, 0x6003, 0x6003, 3),
        (0x20040, 0x6000, 3, 0x6003, 3),
        (0x20050, 0, 0xffff_ffff, 0xffff_ffff, 0),
        (0x20000, 0xffff_fff0, 0x1f, 0xf, 3),
    ] {
        let mut m = machine();
        m.ctx.gpr[5] = base;
        m.ctx.gpr[7] = index;
        m.ctx.gpr[0] = index;
        if entry == 0x20030 {
            m.ctx.gpr[0] = base;
            m.invalidate_gpr(0, 0x1110);
        }
        if destination == 3 {
            m.invalidate_gpr(3, 0x2220); // A successful load restores knowledge.
        }
        m.memory.map(GuestAddr(address), vec![0xd7]).unwrap();
        let mut expected = m.ctx.gpr;
        expected[destination] = 0xd7;
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.gpr, expected);
        assert!(m.gpr_known(destination));
        if entry == 0x20030 {
            assert_eq!(m.gpr_unknown_origin(0), Some(0x1110));
        }
        assert_status(&m);
    }
}

#[test]
fn indexed_byte_faults_preserve_destinations_and_gpr_knowledge() {
    for (entry, register) in [
        (0x20000, 5),
        (0x20000, 7),
        (0x20010, 5),
        (0x20020, 7),
        (0x20040, 0),
        (0x20050, 0),
    ] {
        let mut m = machine();
        m.ctx.gpr.fill(0x6000);
        m.memory.map(GuestAddr(0xc000), vec![0xa5]).unwrap();
        m.invalidate_gpr(register, 0x1110);
        let before = m.ctx.gpr;
        let knowledge: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::UnknownGpr {
                register,
                provenance_pc: 0x1110
            })
        );
        assert_eq!(m.ctx.gpr, before);
        assert_eq!(
            (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
            knowledge
        );
        assert_status(&m);
    }
    let mut m = machine();
    m.ctx.gpr[5] = 0x6000;
    m.ctx.gpr[7] = 3;
    m.ctx.gpr[3] = 0xabcd;
    m.invalidate_gpr(3, 0x2220);
    let before = m.ctx.gpr;
    assert_eq!(
        compiled::dispatch(&mut m, 0x20000),
        Err(Fault::Unmapped {
            address: GuestAddr(0x6003),
            length: 1
        })
    );
    assert_eq!(m.ctx.gpr, before);
    assert_eq!(m.gpr_unknown_origin(3), Some(0x2220));
    assert_status(&m);
}

#[test]
fn existing_byte_sign_extension_preserves_full_signed_result_and_unrelated_state() {
    for byte in 0..=255_u64 {
        for (entry, destination) in [(0x20060, 4), (0x20070, 3)] {
            let mut m = machine();
            m.ctx.gpr[3] = 0xdead_beef_8765_4300 | byte;
            let mut expected = m.ctx.gpr;
            expected[destination] = if byte < 128 {
                byte
            } else {
                u64::MAX - 255 + byte
            };
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.gpr, expected);
            assert_status(&m);
        }
    }
}

#[test]
fn indexed_byte_store_truncates_values_preserves_guards_and_supports_aliases() {
    for byte in 0..=255_u64 {
        let mut m = machine();
        m.ctx.gpr[3] = 0xfeed_face_1234_5600 | byte;
        m.ctx.gpr[5] = 0x6000;
        m.ctx.gpr[7] = 1;
        let gprs = m.ctx.gpr;
        m.memory.map(GuestAddr(0x6000), vec![0xa5; 3]).unwrap();
        compiled::dispatch(&mut m, 0x20080).unwrap();
        assert_eq!(
            m.memory.read::<3>(GuestAddr(0x6000), 1).unwrap(),
            [0xa5, byte as u8, 0xa5]
        );
        assert_eq!(m.ctx.gpr, gprs);
        assert_status(&m);
    }
    for (entry, base, index, source, address, byte) in [
        (0x20090, 0x6003, 1, 0, 0x6004, 3),
        (0x200a0, 0x6000, 7, 0, 0x6007, 7),
        (0x200b0, 0xdead, 0x6003, 0x1ab, 0x6003, 0xab),
        (0x200c0, 0x6000, 3, 0x1cd, 0x6003, 0xcd),
        (0x200d0, 0, 0xffff_ffff, 0, 0xffff_ffff, 0xff),
        (0x20080, 0xffff_fff0, 0x1f, 0x1ef, 0xf, 0xef),
    ] {
        let mut m = machine();
        m.ctx.gpr[3] = source;
        m.ctx.gpr[5] = base;
        m.ctx.gpr[7] = index;
        m.ctx.gpr[0] = index;
        if entry == 0x200b0 {
            m.invalidate_gpr(0, 0x1110);
        }
        let gprs = m.ctx.gpr;
        m.memory.map(GuestAddr(address), vec![0xa5]).unwrap();
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.memory.read::<1>(GuestAddr(address), 1).unwrap(), [byte]);
        assert_eq!(m.ctx.gpr, gprs);
        if entry == 0x200b0 {
            assert_eq!(m.gpr_unknown_origin(0), Some(0x1110));
        }
        assert_status(&m);
    }
}

#[test]
fn indexed_byte_store_rejects_unknown_value_or_address_without_writes() {
    for (entry, unknown) in [
        (0x20080, 3),
        (0x20080, 5),
        (0x20080, 7),
        (0x20090, 5),
        (0x200a0, 7),
        (0x200c0, 0),
        (0x200d0, 0),
    ] {
        let mut m = machine();
        m.ctx.gpr.fill(0x6000);
        m.memory.map(GuestAddr(0x6000), vec![0xa5; 0x6001]).unwrap();
        m.invalidate_gpr(unknown, 0x1110);
        let before = m.ctx.gpr;
        let knowledge: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::UnknownGpr {
                register: unknown,
                provenance_pc: 0x1110
            })
        );
        assert_eq!(m.ctx.gpr, before);
        assert!(
            m.memory
                .regions()
                .next()
                .unwrap()
                .1
                .iter()
                .all(|&b| b == 0xa5)
        );
        assert_eq!(
            (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
            knowledge
        );
        assert_status(&m);
    }
    let mut m = machine();
    m.ctx.gpr[5] = 0x6000;
    m.ctx.gpr[7] = 3;
    let before = m.ctx.gpr;
    assert_eq!(
        compiled::dispatch(&mut m, 0x20080),
        Err(Fault::Unmapped {
            address: GuestAddr(0x6003),
            length: 1
        })
    );
    assert_eq!(m.ctx.gpr, before);
    assert_status(&m);
}

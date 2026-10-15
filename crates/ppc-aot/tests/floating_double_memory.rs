use ppc_runtime::{Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/floating_double_memory.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xe000_0000;
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0_0000_0000_0001 + r as u64));
    for register in 0..32 {
        m.invalidate_gpr(register, 0x1110);
    }
    m
}

fn unchanged(m: &Machine, gprs: &[u64; 32], fpscr: u32) {
    assert_eq!(&m.ctx.gpr, gprs);
    assert_eq!(
        (m.ctx.cr, m.ctx.xer, m.ctx.fpscr),
        (0x1234_5678, 0xe000_0000, fpscr)
    );
    assert_eq!(m.ctx.lr, 0x8000);
}

#[test]
fn floating_double_load_store_preserve_all_bits_and_status_for_every_register() {
    let patterns = [
        0_u64,
        0x8000_0000_0000_0000,
        1,
        0x8000_0000_0000_0001,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0x7ff8_1234_5678_9abc,
        0xfff0_1234_5678_9abc,
    ];
    for register in 0..32 {
        for bits in patterns {
            for status in [0, 0x8202_4000, u32::MAX] {
                for store in [false, true] {
                    let mut m = machine();
                    m.ctx.gpr[3] = 0xffff_ffff_0000_6008;
                    m.mark_gprs_known(1 << 3);
                    m.ctx.fpscr = status;
                    let gprs = m.ctx.gpr;
                    let mut bytes = [0xa5; 24];
                    if store {
                        m.ctx.fpr[register] = f64::from_bits(bits);
                    } else {
                        bytes[8..16].copy_from_slice(&bits.to_be_bytes());
                    }
                    let mut expected_fprs = m.ctx.fpr.map(f64::to_bits);
                    expected_fprs[register] = bits;
                    m.memory.map(GuestAddr(0x6000), bytes.to_vec()).unwrap();
                    compiled::dispatch(
                        &mut m,
                        (if store { 0x30200 } else { 0x30000 }) + register as u32 * 16,
                    )
                    .unwrap();
                    bytes[8..16].copy_from_slice(&bits.to_be_bytes());
                    assert_eq!(m.ctx.fpr.map(f64::to_bits), expected_fprs);
                    assert_eq!(m.memory.read::<24>(GuestAddr(0x6000), 1).unwrap(), bytes);
                    for r in 0..32 {
                        assert_eq!(m.gpr_known(r), r == 3);
                    }
                    unchanged(&m, &gprs, status);
                }
            }
        }
    }
}

#[test]
fn floating_double_zero_base_signed_displacement_and_address_wrapping_are_explicit() {
    for (entry, register, base, address, store) in [
        (0x30400, 31, 0, 0xffff_fff8, false),
        (0x30410, 31, 0, 0xffff_fff8, true),
        (0x30420, 30, 0x6010, 0x6008, false),
        (0x30430, 30, 0x6010, 0x6008, true),
        (0x30420, 30, 0x1_0000_0008, 0, false),
        (0x30430, 30, 0x1_0000_0008, 0, true),
    ] {
        let mut m = machine();
        m.ctx.gpr[0] = u64::MAX; // Still unknown: RA zero ignores it.
        m.ctx.gpr[3] = base;
        m.mark_gprs_known(1 << 3);
        let bits = 0xfff0_1234_5678_9abc_u64;
        m.ctx.fpr[register] = f64::from_bits(if store { bits } else { 0 });
        m.memory
            .map(GuestAddr(address), bits.to_be_bytes().to_vec())
            .unwrap();
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.fpr[register].to_bits(), bits);
        assert_eq!(m.memory.load_u64(GuestAddr(address)).unwrap(), bits);
        assert_eq!(m.gpr_unknown_origin(0), Some(0x1110));
    }
}

#[test]
fn floating_double_unknown_unmapped_partial_and_misaligned_faults_are_transactional() {
    for entry in [0x30000, 0x30200] {
        for variant in 0..4 {
            let mut m = machine();
            m.ctx.gpr[3] = if variant == 3 { 0x6001 } else { 0x6000 };
            m.ctx.fpscr = u32::MAX;
            if variant != 0 {
                m.mark_gprs_known(1 << 3);
            }
            if variant != 1 {
                m.memory
                    .map(
                        GuestAddr(0x6000),
                        vec![0xa5; if variant == 2 { 7 } else { 16 }],
                    )
                    .unwrap();
            }
            let gprs = m.ctx.gpr;
            let fprs = m.ctx.fpr.map(f64::to_bits);
            let before: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
            let error = compiled::dispatch(&mut m, entry).unwrap_err();
            match variant {
                0 => assert_eq!(
                    error,
                    Fault::UnknownGpr {
                        register: 3,
                        provenance_pc: 0x1110
                    }
                ),
                1 | 2 => assert_eq!(
                    error,
                    Fault::Unmapped {
                        address: GuestAddr(0x6000),
                        length: 8
                    }
                ),
                3 => assert!(matches!(error, Fault::Misaligned { .. })),
                _ => unreachable!(),
            }
            assert_eq!(m.ctx.fpr.map(f64::to_bits), fprs);
            assert_eq!(
                m.memory
                    .regions()
                    .map(|(a, b)| (a, b.to_vec()))
                    .collect::<Vec<_>>(),
                before
            );
            assert_eq!(m.gpr_known(3), variant != 0);
            unchanged(&m, &gprs, u32::MAX);
        }
    }
}

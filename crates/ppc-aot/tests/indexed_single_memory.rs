//! Canonical LFSX/STFSX, PPC2.02 BookI printed104/107. Conversion coverage is
//! exactly the existing D-form finite normal/zero/exact-representable subset.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/indexed_single_memory.rs"));
}
const BASE: u32 = 0x900000;
fn wide(bits: u32) -> u64 {
    let sign = u64::from(bits >> 31) << 63;
    let exponent = (bits >> 23) & 255;
    let fraction = bits & 0x7fffff;
    if exponent == 0 {
        assert_eq!(fraction, 0);
        sign
    } else {
        assert_ne!(exponent, 255);
        sign | (u64::from(exponent + 896) << 52) | (u64::from(fraction) << 29)
    }
}
fn machine(a: usize, b: usize, address: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr_unknown_mask = 0x1f000;
    m.ctx.fpr_integer_mask = 0xa5a5a5a5;
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0000000000001 + r as u64));
    m.ctx.gpr = std::array::from_fn(|r| 0x9876000000000000 | r as u64);
    for r in 0..32 {
        m.invalidate_gpr(r, 0x1110);
    }
    if a == 0 {
        m.ctx.gpr[b] = u64::from(address);
        m.mark_gprs_known(1 << b);
    } else if a == b {
        m.ctx.gpr[a] = u64::from(address / 2);
        m.mark_gprs_known(1 << a);
    } else {
        m.ctx.gpr[a] = 0xffff_ffff_0000_0000 | u64::from(address.wrapping_add(16));
        m.ctx.gpr[b] = u64::MAX - 15;
        m.mark_gprs_known((1 << a) | (1 << b));
    }
    m
}
fn origins(m: &Machine) -> Vec<Option<u32>> {
    (0..32).map(|r| m.gpr_unknown_origin(r)).collect()
}
fn unchanged(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(
        (
            m.ctx.cr,
            m.ctx.cr_unknown_mask,
            m.ctx.xer,
            m.ctx.lr,
            m.ctx.ctr,
            m.ctx.fpscr,
            m.ctx.fpscr_unknown_mask
        ),
        (
            before.cr,
            before.cr_unknown_mask,
            before.xer,
            before.lr,
            before.ctr,
            before.fpscr,
            before.fpscr_unknown_mask
        )
    );
}
#[test]
fn indexed_single_all_register_roles_aliases_and_bits_match_independent_ieee_oracle() {
    let patterns = [
        0, 0x80000000, 0x00800000, 0x00800001, 0x3f000000, 0x3f800001, 0x41200000, 0x7f7fffff,
        0x80800000, 0xff7fffff,
    ];
    for d in 0..32 {
        for (case, (a, b)) in [((d + 1) % 32, (d + 7) % 32), (d, d), (0, d), (d, 0)]
            .into_iter()
            .enumerate()
        {
            for store in [false, true] {
                for bits in patterns {
                    for status in [0, 0x82024000] {
                        let mut m = machine(a, b, 0x6008);
                        m.ctx.fpscr = status;
                        let mut bytes = [0xa5; 24];
                        if store {
                            m.ctx.fpr[d] = f64::from_bits(wide(bits));
                        } else {
                            bytes[8..12].copy_from_slice(&bits.to_be_bytes());
                        }
                        m.memory.map(GuestAddr(0x6000), bytes.to_vec()).unwrap();
                        let before = m.ctx.clone();
                        let known = origins(&m);
                        let mut fprs = m.ctx.fpr.map(f64::to_bits);
                        if !store {
                            fprs[d] = wide(bits);
                        }
                        let entry =
                            BASE + ((d * 4 + case) * 32) as u32 + if store { 16 } else { 0 };
                        compiled::dispatch(&mut m, entry).unwrap();
                        bytes[8..12].copy_from_slice(&bits.to_be_bytes());
                        assert_eq!(m.memory.read::<24>(GuestAddr(0x6000), 1).unwrap(), bytes);
                        assert_eq!(m.ctx.fpr.map(f64::to_bits), fprs);
                        assert_eq!(origins(&m), known);
                        unchanged(&m, &before);
                        assert_eq!(
                            m.ctx.fpr_integer_mask,
                            if store {
                                before.fpr_integer_mask
                            } else {
                                before.fpr_integer_mask & !(1 << d)
                            }
                        );
                    }
                }
            }
        }
    }
}
#[test]
fn indexed_single_actual_renderer_words_and_wrapped_addresses_keep_register_files_separate() {
    for (entry, d, a, b, store) in [
        (BASE + 0x1000, 13, 30, 9, false),
        (BASE + 0x1010, 30, 30, 5, true),
    ] {
        for address in [0x6008_u32, 0, 0xffff_fffc] {
            let mut m = machine(a, b, 0x6008);
            m.ctx.gpr[a] = 0xffff_ffff_ffff_fff0;
            m.ctx.gpr[b] = u64::from(address.wrapping_add(16));
            m.ctx.fpr[d] = f64::from_bits(wide(0xc2c80000));
            m.memory
                .map(
                    GuestAddr(address),
                    if store {
                        vec![0xa5; 4]
                    } else {
                        0xc2c80000u32.to_be_bytes().to_vec()
                    },
                )
                .unwrap();
            let before = m.ctx.clone();
            let known = origins(&m);
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.fpr[d].to_bits(), wide(0xc2c80000));
            assert_eq!(m.memory.load_u32(GuestAddr(address)).unwrap(), 0xc2c80000);
            unchanged(&m, &before);
            assert_eq!(origins(&m), known);
        }
    }
}
#[test]
fn indexed_single_unknown_address_mapping_alignment_and_conversion_faults_are_atomic() {
    for store in [false, true] {
        for variant in 0..if store { 9 } else { 8 } {
            let (a, b, d, entry) = if store {
                (30, 5, 30, BASE + 0x1010)
            } else {
                (30, 9, 13, BASE + 0x1000)
            };
            let address = if variant == 2 { 0x6009 } else { 0x6008 };
            let mut m = machine(a, b, address);
            m.ctx.fpr[d] = 1.0;
            if variant == 0 {
                m.invalidate_gpr(a, 0xfeed);
            }
            if variant == 1 {
                m.invalidate_gpr(b, 0xfeed);
            }
            if variant != 3 {
                if variant == 4 {
                    m.memory.map(GuestAddr(0x6008), vec![0xa5; 2]).unwrap();
                    m.memory.map(GuestAddr(0x600a), vec![0xa5; 2]).unwrap();
                } else {
                    let mut bytes = vec![0xa5; 24];
                    bytes[8..12].copy_from_slice(&1.0f32.to_bits().to_be_bytes());
                    if variant == 5 {
                        bytes[8..12].copy_from_slice(&0x7f800001u32.to_be_bytes());
                        m.ctx.fpr[d] = f64::from_bits(0x7ff0000000000001);
                    }
                    if variant == 6 {
                        bytes[8..12].copy_from_slice(&1u32.to_be_bytes());
                        m.ctx.fpr[d] = f64::from_bits(wide(0x00800000)) / 2.0;
                    }
                    m.memory.map(GuestAddr(0x6000), bytes).unwrap();
                }
            }
            if variant == 7 {
                m.ctx.fpscr = 1;
            }
            if variant == 8 {
                m.ctx.fpr[d] = 0.1;
            }
            let before = m.ctx.clone();
            let known = origins(&m);
            let memory: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
            let fault = compiled::dispatch(&mut m, entry).unwrap_err();
            match variant {
                0 | 1 => assert_eq!(
                    fault,
                    Fault::UnknownGpr {
                        register: if variant == 0 { a } else { b },
                        provenance_pc: 0xfeed
                    }
                ),
                2 => assert_eq!(
                    fault,
                    Fault::Misaligned {
                        address: GuestAddr(address),
                        alignment: 4
                    }
                ),
                3 | 4 => assert_eq!(
                    fault,
                    Fault::Unmapped {
                        address: GuestAddr(address),
                        length: 4
                    }
                ),
                _ => assert_eq!(fault, Fault::UnsupportedFloatingPoint),
            }
            unchanged(&m, &before);
            assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
            assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
            assert_eq!(origins(&m), known);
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
#[test]
fn indexed_single_noncanonical_and_update_forms_stay_strict() {
    for word in [
        0x7dbe4c2fu32,
        0x7fde2d2f,
        (31 << 26) | (3 << 21) | (4 << 16) | (5 << 11) | (567 << 1),
        (31 << 26) | (3 << 21) | (4 << 16) | (5 << 11) | (695 << 1),
    ] {
        let mut bytes = word.to_be_bytes().to_vec();
        bytes.extend_from_slice(&0x4e800020u32.to_be_bytes());
        assert!(
            emit(
                &bytes,
                0x1000,
                &[Function {
                    address: 0x1000,
                    instructions: 2
                }]
            )
            .unwrap_err()
            .contains("unsupported instruction")
        );
    }
}

#[test]
fn indexed_single_rb_zero_is_a_real_known_input_even_with_zero_base() {
    for (d, a, case) in [(0, 0, 2), (3, 3, 3)] {
        for store in [false, true] {
            let mut m = machine(a, 0, 0x6008);
            m.ctx.fpr[d] = 1.0;
            m.invalidate_gpr(0, 0xfe00);
            m.memory
                .map(GuestAddr(0x6008), 1.0f32.to_bits().to_be_bytes().to_vec())
                .unwrap();
            let before = m.ctx.clone();
            let entry = BASE + ((d * 4 + case) * 32) as u32 + if store { 16 } else { 0 };
            assert_eq!(
                compiled::dispatch(&mut m, entry).unwrap_err(),
                Fault::UnknownGpr {
                    register: 0,
                    provenance_pc: 0xfe00
                }
            );
            unchanged(&m, &before);
            assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
            assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
            assert_eq!(m.gpr_unknown_origin(0), Some(0xfe00));
            assert_eq!(
                m.memory.load_u32(GuestAddr(0x6008)).unwrap(),
                1.0f32.to_bits()
            );
        }
    }
}

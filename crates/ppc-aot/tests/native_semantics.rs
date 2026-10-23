use ppc_runtime::{Fault, GuestAddr, Machine};
#[allow(unused_imports)]
mod fixture {
    include!(concat!(env!("OUT_DIR"), "/synthetic_aot.rs"));
}
#[allow(unused_imports, unused_variables)]
mod bounded {
    include!(concat!(env!("OUT_DIR"), "/bounded_aot.rs"));
}
#[allow(unused_imports, unused_variables)]
mod native_blocks {
    include!(concat!(env!("OUT_DIR"), "/native_blocks.rs"));
}
#[allow(unused_imports, unused_variables)]
mod guards {
    include!(concat!(env!("OUT_DIR"), "/guard_aot.rs"));
}
#[allow(unused_imports, unused_variables)]
mod vector_memory {
    include!(concat!(env!("OUT_DIR"), "/vector_memory.rs"));
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8003;
    m.ctx.gpr[3] = 0x2000;
    m.ctx.ctr = 0x1020;
    m.memory.map(GuestAddr(0x2000), vec![0; 16]).unwrap();
    m
}

#[test]
fn compiled_float_division_commits_value_and_flags_then_stores_with_sticky_status() {
    let mut m = machine();
    m.memory
        .store_u32(GuestAddr(0x2000), 1_f32.to_bits())
        .unwrap();
    m.memory
        .store_u32(GuestAddr(0x2004), 50_f32.to_bits())
        .unwrap();
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xa000_0000;
    fixture::dispatch(&mut m, 0x10a0).unwrap();
    assert_eq!(m.ctx.fpr[0].to_bits(), 0x3f94_7ae1_4000_0000);
    assert_eq!(m.ctx.fpscr, 0x8202_4000);
    assert_eq!(m.memory.load_u32(GuestAddr(0x2008)).unwrap(), 0x3ca3_d70a);
    assert_eq!((m.ctx.cr, m.ctx.xer), (0x1234_5678, 0xa000_0000));
    let status = m.ctx.fpscr;
    fixture::dispatch(&mut m, 0x1050).unwrap(); // another lfs after XX/FX were set
    assert_eq!(m.ctx.fpscr, status);
    assert_eq!(m.ctx.fpr[0], 1.0);
    m.ctx.fpr[1] = 1.5;
    m.ctx.fpr[2] = -0.5;
    fixture::dispatch(&mut m, 0x1090).unwrap();
    assert_eq!(m.ctx.fpr[0], 1.0);
    assert_eq!(m.ctx.fpscr, 0x8200_4000); // exact add clears FI; XX/FX stay set
    assert_eq!((m.ctx.cr, m.ctx.xer), (0x1234_5678, 0xa000_0000));
}

#[test]
fn compiled_float_failures_preserve_destination_and_status() {
    for (target, a, b, status) in [
        (0x1080, 1.0, 0.0, 0),
        (0x1080, 1.0, 3.0, 1),
        (0x1080, 1.0, f64::NAN, 0),
        (0x1080, f64::from(f32::MIN_POSITIVE), 2.0, 0x8207_f000),
        (0x1080, f64::from(f32::MAX), 0.5, 0),
        (0x1090, 1.0, 2_f64.powi(-30), 0x8207_f000),
        (0x1090, 1.0, 2.0, 0x80),
    ] {
        let mut m = machine();
        m.ctx.fpr[0] = f64::from_bits(0x7ff8_1234_5678_9abc);
        m.ctx.fpr[1] = a;
        m.ctx.fpr[2] = b;
        m.ctx.fpscr = status;
        m.ctx.cr = 0x1234_5678;
        m.ctx.xer = 0xa000_0000;
        let before = m.ctx.fpr.map(f64::to_bits);
        assert_eq!(
            fixture::dispatch(&mut m, target),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(m.ctx.fpr.map(f64::to_bits), before);
        assert_eq!(m.ctx.fpscr, status);
        assert_eq!((m.ctx.cr, m.ctx.xer), (0x1234_5678, 0xa000_0000));
        assert_eq!(m.memory.read::<16>(GuestAddr(0x2000), 1).unwrap(), [0; 16]);
    }
}

#[test]
fn vector_memory_preserves_guest_byte_order_and_all_extended_register_indices() {
    let bytes: Vec<u8> = (0..64).map(|i| (i * 37 + 11) as u8).collect();
    for register in 0..128 {
        for low_bits in 0..16 {
            let mut m = Machine::default();
            m.ctx.lr = 0x8000;
            m.ctx.cr = 0x87654321;
            m.ctx.xer = 0xfedcba98;
            m.ctx.gpr[5] = 0xfeed0000_00006000;
            m.ctx.gpr[7] = 16 + low_bits;
            m.ctx.vr = [[0xa5; 16]; 128];
            m.memory.map(GuestAddr(0x6000), bytes.clone()).unwrap();
            let gprs = m.ctx.gpr;
            vector_memory::dispatch(&mut m, 0x4000 + register as u32 * 16).unwrap();
            let mut expected = [[0xa5; 16]; 128];
            expected[register].copy_from_slice(&bytes[16..32]);
            assert_eq!(m.ctx.vr, expected, "register {register}, offset {low_bits}");
            assert_eq!(m.ctx.gpr, gprs);
            assert_eq!((m.ctx.cr, m.ctx.xer), (0x87654321, 0xfedcba98));
            assert_eq!(
                m.memory
                    .read::<64>(GuestAddr(0x6000), 1)
                    .unwrap()
                    .as_slice(),
                bytes
            );
            // Store in another aligned slot: all surrounding bytes must survive.
            m.ctx.gpr[7] = 32 + low_bits;
            vector_memory::dispatch(&mut m, 0x5000 + register as u32 * 16).unwrap();
            let mut expected_bytes = bytes.clone();
            expected_bytes[32..48].copy_from_slice(&bytes[16..32]);
            assert_eq!(
                m.memory
                    .read::<64>(GuestAddr(0x6000), 1)
                    .unwrap()
                    .as_slice(),
                expected_bytes
            );
            assert_eq!(m.ctx.vr, expected);
            assert_eq!((m.ctx.cr, m.ctx.xer), (0x87654321, 0xfedcba98));
        }
    }
}

#[test]
fn vector_load_zero_base_index_zero_and_address_wrapping_are_distinct() {
    for (entry, register, ra, rb) in [
        (0x4800, 127, 0xffff_ffff_0000_ffff, 0x600f),
        (0x4810, 63, 0x6000, 15),
        (0x4820, 95, 0, 0x6007),
        (0x4000, 0, 0xffff_fff0, 0x602f),
    ] {
        let mut m = Machine::default();
        m.ctx.lr = 0x8000;
        m.ctx.gpr[0] = rb;
        m.ctx.gpr[5] = ra;
        m.ctx.gpr[7] = rb;
        if entry == 0x4800 {
            m.ctx.gpr[0] = ra;
            m.invalidate_gpr(0, 0x9990); // RA=0 does not consume r0.
        }
        m.memory.map(GuestAddr(0x6000), (0..32).collect()).unwrap();
        vector_memory::dispatch(&mut m, entry).unwrap();
        let start = if entry == 0x4000 { 16 } else { 0 };
        assert_eq!(
            m.ctx.vr[register],
            std::array::from_fn(|i| (start + i) as u8)
        );
    }
}

#[test]
fn vector_load_unknown_or_unmapped_address_never_overwrites_destination() {
    for (entry, unknown) in [
        (0x4000, Some(5)),
        (0x4000, Some(7)),
        (0x4810, Some(0)),
        (0x4820, Some(0)),
        (0x4000, None),
    ] {
        let mut m = Machine::default();
        m.ctx.lr = 0x8000;
        m.ctx.gpr[5] = 0x6000;
        m.ctx.gpr[7] = 0;
        m.ctx.gpr[0] = 0x6000;
        m.ctx.vr = [[0x5a; 16]; 128];
        m.ctx.cr = 0x12345678;
        m.ctx.xer = 0x87654321;
        if let Some(register) = unknown {
            m.memory.map(GuestAddr(0x6000), vec![0xa5; 16]).unwrap();
            m.invalidate_gpr(register, 0x9990);
        } else {
            // A vector cannot straddle separate regions even if adjacent.
            m.memory.map(GuestAddr(0x6000), vec![0xa5; 8]).unwrap();
            m.memory.map(GuestAddr(0x6008), vec![0xa5; 8]).unwrap();
        }
        let gprs = m.ctx.gpr;
        let result = vector_memory::dispatch(&mut m, entry);
        if let Some(register) = unknown {
            assert_eq!(
                result,
                Err(Fault::UnknownGpr {
                    register,
                    provenance_pc: 0x9990
                })
            );
            assert!(!m.gpr_known(register));
        } else {
            assert_eq!(
                result,
                Err(Fault::Unmapped {
                    address: GuestAddr(0x6000),
                    length: 16
                })
            );
        }
        assert_eq!(m.ctx.vr, [[0x5a; 16]; 128]);
        assert_eq!(m.ctx.gpr, gprs);
        assert_eq!((m.ctx.cr, m.ctx.xer), (0x12345678, 0x87654321));
    }
}
#[test]
fn compiled_lr_transfers_reject_unsupported_returns_and_tail_calls() {
    for address in [0x1000, 0x1030, 0x1040] {
        let mut m = machine();
        assert_eq!(
            fixture::dispatch(&mut m, address),
            Err(Fault::UnsupportedReturn {
                expected: 0x8000,
                actual: 0x2000
            })
        );
        assert_eq!(m.calls, [address]); // no tail target executed before rejection
    }
    let mut m = machine();
    assert_eq!(
        fixture::dispatch(&mut m, 0x1010),
        Err(Fault::UnsupportedReturn {
            expected: 0x8000,
            actual: 0x1014
        })
    );
    assert_eq!(m.calls, [0x1010, 0x1020]);
}
#[test]
fn compiled_valid_restored_lr_and_low_bit_masking_return_normally() {
    let mut m = machine();
    fixture::dispatch(&mut m, 0x1070).unwrap();
    assert_eq!(m.ctx.lr, 0x8003);
    assert_eq!(m.calls, [0x1070, 0x1020]);
    for address in [0x1000, 0x1030, 0x1040] {
        let mut m = machine();
        m.ctx.gpr[3] = 0x8001;
        fixture::dispatch(&mut m, address).unwrap();
        assert_eq!(m.ctx.lr, 0x8001);
    }
}
#[test]
fn compiled_standalone_float_loads_reject_unsupported_data_without_register_write() {
    for (bits, fpscr) in [
        (0x7fc00000, 0),
        (1, 0),
        (0x7f800000, 0),
        (1.5_f32.to_bits(), 1),
    ] {
        let mut m = machine();
        m.ctx.fpr[0] = 123.0;
        m.ctx.fpscr = fpscr;
        m.memory.store_u32(GuestAddr(0x2000), bits).unwrap();
        assert_eq!(
            fixture::dispatch(&mut m, 0x1050),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(m.ctx.fpr[0], 123.0);
    }
    for value in [1.5_f32, -0.0_f32] {
        let mut m = machine();
        m.memory
            .store_u32(GuestAddr(0x2000), value.to_bits())
            .unwrap();
        fixture::dispatch(&mut m, 0x1050).unwrap();
        assert_eq!(m.ctx.fpr[0].to_bits(), f64::from(value).to_bits());
    }
}
#[test]
fn compiled_standalone_float_stores_reject_loss_and_modes_without_memory_write() {
    for (value, fpscr) in [
        (f64::NAN, 0),
        (f64::INFINITY, 0),
        (f64::from(f32::from_bits(1)), 0),
        (1.0 + 2_f64.powi(-30), 0),
        (1.5, 1),
    ] {
        let mut m = machine();
        m.ctx.fpr[0] = value;
        m.ctx.fpscr = fpscr;
        m.memory.store_u32(GuestAddr(0x2000), 0x12345678).unwrap();
        assert_eq!(
            fixture::dispatch(&mut m, 0x1060),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), 0x12345678);
    }
    for value in [1.5_f32, -0.0_f32] {
        let mut m = machine();
        m.ctx.fpr[0] = f64::from(value);
        fixture::dispatch(&mut m, 0x1060).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(0x2000)).unwrap(),
            value.to_bits()
        );
    }
}

#[test]
fn compiled_word_comparisons_preserve_cr_fields_and_copy_summary_overflow() {
    for (value, field, selected) in [(u64::MAX, 3, 2), (0xffff_fffe, 9, 1), (0, 5, 1)] {
        let mut m = machine();
        m.ctx.gpr[3] = value;
        m.ctx.cr = 0xa5a5a5a5;
        m.ctx.xer = 0x80000000;
        fixture::dispatch(&mut m, 0x1100).unwrap();
        assert_eq!(m.ctx.cr, (0xa5a5a5a5 & !0xf0) | (field << 4));
        assert_eq!(m.ctx.gpr[4], selected);
    }
    for (value, field) in [(0xffff, 2), (u64::MAX, 4), (0, 8)] {
        let mut m = machine();
        m.ctx.gpr[3] = value;
        m.ctx.cr = 0xabcdef00;
        fixture::dispatch(&mut m, 0x1120).unwrap();
        assert_eq!(m.ctx.cr, 0xabcdef00 | field);
    }
}

#[test]
fn compiled_native_ctr_loop_is_bounded_and_forward_exit_leaves_loop() {
    let mut m = machine();
    m.ctx.gpr[3] = 6;
    fixture::dispatch(&mut m, 0x1140).unwrap();
    assert_eq!((m.ctx.gpr[4], m.ctx.ctr), (6, 0));
    let mut m = machine();
    fixture::dispatch(&mut m, 0x11c0).unwrap();
    assert_eq!((m.ctx.gpr[4], m.ctx.ctr, m.ctx.gpr[6]), (3, 4, 0));
    let mut m = machine();
    m.ctx.gpr[3] = 100;
    m.instruction_budget = 10;
    assert_eq!(
        fixture::dispatch(&mut m, 0x1140),
        Err(Fault::ExecutionBudgetExhausted)
    );
    assert_eq!(m.last_pc, Some(0x1148));
    for ctr in [0, 1_u64 << 32] {
        let mut m = machine();
        m.ctx.gpr[3] = ctr;
        assert_eq!(
            fixture::dispatch(&mut m, 0x1140),
            Err(Fault::UnsupportedBranchState)
        );
        assert_eq!(m.ctx.ctr, ctr);
    }
}

#[test]
fn compiled_doubleword_byte_and_integer_operations_preserve_guest_endianness() {
    let mut m = machine();
    m.ctx.gpr[4] = 0x12345678_90abcdef;
    fixture::dispatch(&mut m, 0x1160).unwrap();
    assert_eq!(m.ctx.gpr[5], 0x12345678_90abcdef);
    assert_eq!(m.ctx.gpr[6], 0x12);
    assert_eq!(
        m.memory.read::<8>(GuestAddr(0x2000), 1).unwrap(),
        [0x12, 0x34, 0x56, 0x78, 0x90, 0xab, 0xcd, 0x12]
    );
    assert_eq!(m.ctx.gpr[7], 0x12345678_90abdfff);
    assert_eq!(m.ctx.gpr[8], 0x12345678_90ab2000);
    assert_eq!((m.ctx.gpr[9], m.ctx.gpr[10]), (0, 0));
    let mut m = machine();
    m.ctx.gpr[3] = 0x2004;
    m.ctx.gpr[4] = 0x0123456789abcdef;
    for register in 5..=10 {
        m.invalidate_gpr(register, 0x1234);
    }
    let flags = (m.ctx.cr, m.ctx.xer, m.ctx.fpscr, m.ctx.lr);
    // Both ordinary STD and LD admit this complete single-mapping access.
    // The later STB overwrites the last stored byte with the first source byte.
    fixture::dispatch(&mut m, 0x1160).unwrap();
    assert_eq!(m.last_pc, Some(0x1184));
    assert_eq!((m.ctx.gpr[3], m.ctx.gpr[4]), (0x2004, 0x0123456789abcdef));
    assert_eq!(m.ctx.gpr[5], 0x0123456789abcdef);
    assert_eq!(m.ctx.gpr[6], 1);
    assert_eq!(m.ctx.gpr[7], 0x0123456789abdfff);
    assert_eq!(m.ctx.gpr[8], 0x0123456789ab2000);
    assert_eq!((m.ctx.gpr[9], m.ctx.gpr[10]), (0, 0));
    assert_eq!((m.ctx.cr, m.ctx.xer, m.ctx.fpscr, m.ctx.lr), flags);
    for register in 5..=10 {
        assert_eq!(m.gpr_unknown_origin(register), None);
    }
    assert_eq!(
        m.memory.read::<16>(GuestAddr(0x2000), 1).unwrap(),
        [
            0, 0, 0, 0, 1, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 1, 0, 0, 0, 0
        ]
    );
}

#[test]
fn compiled_host_calls_require_an_explicit_service_and_preserve_return_contract() {
    let mut m = machine();
    assert_eq!(
        fixture::dispatch(&mut m, 0x11a0),
        Err(Fault::ServiceUnavailable { target: 0x1200 })
    );
    assert_eq!(m.last_pc, Some(0x11a4));
    struct Service;
    impl ppc_runtime::Services for Service {
        fn call(&mut self, m: &mut Machine, target: u32) -> Result<(), Fault> {
            assert_eq!(target, 0x1200);
            assert_eq!(m.ctx.lr, 0x11a8);
            m.ctx.gpr[3] = 42;
            Ok(())
        }
    }
    let mut m = machine();
    fixture::dispatch_with_services(&mut m, 0x11a0, &mut Service).unwrap();
    assert_eq!(m.ctx.gpr[3], 42);
    assert_eq!(m.ctx.lr, 0x8003);
}

#[test]
fn compiled_static_blocks_and_explicit_holes_never_skip_reached_unknown_bytes() {
    let mut m = machine();
    bounded::dispatch(&mut m, 0x1400).unwrap();
    assert_eq!((m.ctx.gpr[3], m.ctx.gpr[4]), (1, 0));
    let mut m = machine();
    bounded::dispatch(&mut m, 0x1500).unwrap();
    assert_eq!(m.ctx.gpr[3], 8);
    for (entry, fault) in [(0x1520, 0x1528), (0x1540, 0x1544)] {
        let mut m = machine();
        assert_eq!(
            bounded::dispatch(&mut m, entry),
            Err(Fault::UntranslatedCode(fault))
        );
        assert_eq!(m.last_pc, Some(entry));
    }
}

#[test]
fn compiled_carry_and_record_update_preserve_status_and_track_unknown_sign() {
    for (input, result, carry, cr) in [(0, 8, true, 5), (8, 0, true, 3), (9, u64::MAX, false, 1)] {
        let mut m = machine();
        m.ctx.gpr[3] = input;
        m.ctx.xer = 0xdfabcdef;
        m.ctx.cr = 0x01234567;
        bounded::dispatch(&mut m, 0x1580).unwrap();
        assert_eq!(m.ctx.cr, (cr << 28) | 0x01234567);
        assert_eq!(
            m.ctx.cr_unknown_mask,
            if input == 9 { 0xc000_0000 } else { 0 }
        );
        assert_eq!(m.ctx.gpr[4], result);
        assert_eq!(
            m.ctx.xer,
            (0xdfabcdef & !(1 << 29)) | ((carry as u32) << 29)
        );
    }
    let mut m = machine();
    m.ctx.gpr[3] = 1_u64 << 32;
    m.ctx.xer = 0x12345678;
    assert_eq!(
        bounded::dispatch(&mut m, 0x1580),
        Err(Fault::UnsupportedIntegerState)
    );
    assert_eq!(m.ctx.xer, 0x12345678);
    assert_eq!(m.ctx.gpr[4], 0);
}

#[test]
fn compiled_update_addressing_is_atomic_on_fault_and_conditional_lr_return_is_exact() {
    let mut m = machine();
    m.memory
        .store_u64(GuestAddr(0x2008), 0x0123456789abcdef)
        .unwrap();
    m.ctx.gpr[4] = 0x1ff8;
    bounded::dispatch(&mut m, 0x15a0).unwrap();
    assert_eq!((m.ctx.gpr[3], m.ctx.gpr[4]), (0x2008, 0x2000));
    assert_eq!(
        m.memory.load_u64(GuestAddr(0x2000)).unwrap(),
        0x0123456789abcdef
    );
    let mut m = machine();
    m.ctx.gpr[3] = 0x2008;
    assert!(matches!(
        bounded::dispatch(&mut m, 0x15a0),
        Err(Fault::Unmapped { .. })
    ));
    assert_eq!(m.ctx.gpr[3], 0x2008);
    assert_eq!(m.ctx.gpr[5], 0);
    for (value, result) in [(0x2000, 0), (0x2001, 42)] {
        let mut m = machine();
        m.ctx.gpr[3] = value;
        bounded::dispatch(&mut m, 0x15b0).unwrap();
        assert_eq!(m.ctx.gpr[4], result);
        assert_eq!(m.ctx.lr, 0x8003);
    }
}

#[test]
fn compiled_addic_record_carry_and_halfword_store_match_exact_results() {
    for (input, result, carry, cr, halfword) in [(0, u64::MAX, false, 8, 0), (3, 2, true, 4, 2)] {
        let mut m = machine();
        m.ctx.gpr[3] = input;
        m.ctx.gpr[6] = 0x2000;
        m.ctx.xer = 0x00123456;
        bounded::dispatch(&mut m, 0x15c0).unwrap();
        assert_eq!(m.ctx.gpr[4], result);
        assert_eq!(m.ctx.cr, cr << 28);
        assert_eq!(m.ctx.xer, 0x00123456 | ((carry as u32) << 29));
        assert_eq!(
            m.memory.read::<2>(GuestAddr(0x2000), 2).unwrap(),
            [0, halfword]
        );
    }
    let mut m = machine();
    m.ctx.gpr[3] = u64::from(u32::MAX);
    m.ctx.gpr[6] = 0x2000;
    m.ctx.xer = 0x12345678;
    m.ctx.cr = 0xabcdef12;
    bounded::dispatch(&mut m, 0x15c0).unwrap();
    assert_eq!(
        (m.ctx.gpr[4], m.ctx.cr, m.ctx.cr_unknown_mask, m.ctx.xer),
        (0xffff_fffe, 0x0bcdef12, 0xc000_0000, 0x32345678)
    );
    let mut m = machine();
    m.ctx.gpr[3] = 1_u64 << 32;
    m.ctx.xer = 0x12345678;
    m.ctx.cr = 0xabcdef12;
    assert_eq!(
        bounded::dispatch(&mut m, 0x15c0),
        Err(Fault::UnsupportedIntegerState)
    );
    assert_eq!((m.ctx.xer, m.ctx.cr), (0x12345678, 0xabcdef12));
    assert_eq!(m.ctx.gpr[4], 0);
}

#[test]
fn compiled_word_shift_and_addze_round_negative_division_toward_zero() {
    for input in [0_i32, 1, 17, -1, -16, -17, i32::MIN, i32::MAX] {
        let mut m = machine();
        m.ctx.gpr[3] = input as i64 as u64;
        m.ctx.gpr[7] = 0x2000;
        m.ctx.gpr[8] = 4;
        m.memory.write(GuestAddr(0x2000), [0x12, 0x34], 2).unwrap();
        bounded::dispatch(&mut m, 0x15d0).unwrap();
        assert_eq!(m.ctx.gpr[4], (input >> 4) as i64 as u64);
        assert_eq!(m.ctx.gpr[5], (input / 16) as i64 as u64);
        assert_eq!(m.ctx.gpr[6], 0x1234);
        assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), 0x1234);
        assert_eq!(
            m.ctx.cr >> 28,
            if input / 16 == 0 {
                2
            } else if input < 0 {
                8
            } else {
                4
            }
        );
    }
}

#[test]
fn compiled_proven_stack_restore_tail_carries_original_return_contract() {
    let mut m = machine();
    m.ctx.gpr[1] = 0x2010;
    bounded::dispatch(&mut m, 0x1600).unwrap();
    assert_eq!(m.ctx.lr, 0x8003);
    assert_eq!(m.calls, [0x1600, 0x1630, 0x1620]);
    let mut m = machine();
    m.ctx.gpr[1] = 0x2010;
    m.memory.store_u32(GuestAddr(0x2008), 0x7777).unwrap();
    assert_eq!(
        bounded::dispatch(&mut m, 0x1620),
        Err(Fault::UnsupportedReturn {
            expected: 0x8000,
            actual: 0x7774
        })
    );
}

#[test]
fn compiled_word_shift_uses_low_six_count_bits_and_indexed_load_is_big_endian() {
    for (shift, expected) in [
        (0, 0x80000001),
        (1, 2),
        (31, 0x80000000),
        (32, 0),
        (63, 0),
        (64, 0x80000001),
    ] {
        let mut m = machine();
        m.ctx.gpr[3] = 0xabcd000080000001;
        m.ctx.gpr[4] = shift;
        m.ctx.gpr[7] = 0x2000;
        m.ctx.gpr[8] = 4;
        m.memory.store_u32(GuestAddr(0x2004), 0x12345678).unwrap();
        bounded::dispatch(&mut m, 0x1660).unwrap();
        assert_eq!(m.ctx.gpr[5], expected);
        assert_eq!(m.ctx.gpr[6], 0x12345678);
    }
}

#[test]
fn compiled_sign_extension_classifies_the_low_byte_and_preserves_other_cr_fields() {
    for (input, result, cr) in [
        (0, 0, 3),
        (0x7f, 127, 5),
        (0x80, -128, 9),
        (0xff, -1, 9),
        (0xff000100, 0, 3),
    ] {
        let mut m = machine();
        m.ctx.gpr[3] = input;
        m.ctx.cr = 0x12345678;
        m.ctx.xer = 0x80000000;
        bounded::dispatch(&mut m, 0x1680).unwrap();
        assert_eq!(m.ctx.gpr[4], result as i64 as u64);
        assert_eq!(m.ctx.cr, (cr << 28) | 0x02345678);
        assert_eq!(m.ctx.xer, 0x80000000);
    }
}

#[test]
fn compiled_unsigned_division_ignores_upper_words_and_rejects_zero_divisor() {
    let mut m = machine();
    m.ctx.gpr[3] = 0x12345678_fffff000;
    m.ctx.gpr[4] = 0xabcdef00_00000003;
    m.ctx.xer = 0xa0000000;
    m.ctx.cr = 0x12345678;
    bounded::dispatch(&mut m, 0x16a0).unwrap();
    assert_eq!(m.ctx.gpr[5], 0x55555000);
    assert_eq!((m.ctx.xer, m.ctx.cr), (0xa0000000, 0x12345678));
    m.ctx.gpr[4] = 1_u64 << 32;
    assert_eq!(
        bounded::dispatch(&mut m, 0x16a0),
        Err(Fault::UnsupportedIntegerState)
    );
    assert_eq!(m.ctx.gpr[5], 0x55555000);
    assert_eq!(m.last_pc, Some(0x16a0));
}

#[test]
fn compiled_signed_multiply_records_only_agreed_condition_bits() {
    for (a, b, product, cr) in [(1, 196, 196, 5), (-7, 9, -63, 9), (0, -5, 0, 3)] {
        let mut m = machine();
        m.ctx.gpr[3] = a as i64 as u64;
        m.ctx.gpr[4] = b as i64 as u64;
        m.ctx.xer = 0x80000000;
        m.ctx.cr = 0x12345678;
        bounded::dispatch(&mut m, 0x16b0).unwrap();
        assert_eq!(m.ctx.gpr[5], product as i64 as u64);
        assert_eq!(m.ctx.cr, (cr << 28) | 0x02345678);
        assert_eq!(m.ctx.xer, 0x80000000);
    }
    let mut m = machine();
    m.ctx.gpr[3] = i32::MAX as u64;
    m.ctx.gpr[4] = 2;
    m.ctx.gpr[5] = 0xabcd;
    m.ctx.cr = 0x12345678;
    bounded::dispatch(&mut m, 0x16b0).unwrap();
    assert_eq!(
        (m.ctx.gpr[5], m.ctx.cr, m.ctx.cr_unknown_mask),
        (0xffff_fffe, 0x02345678, 0xc000_0000)
    );
    for (a, b, expected, cr) in [
        (0x4000_0001_u32, 8_u32, 0x0000_0002_0000_0008_u64, 5),
        (0xbfff_ffff, 8, 0xffff_fffd_ffff_fff8, 9),
    ] {
        let mut m = machine();
        m.ctx.gpr[3] = u64::from(a);
        m.ctx.gpr[4] = u64::from(b);
        m.ctx.cr = 0x1234_5678;
        m.ctx.xer = 0x8000_0000;
        bounded::dispatch(&mut m, 0x16b0).unwrap();
        assert_eq!(m.ctx.gpr[5], expected);
        assert_eq!(m.ctx.cr, (cr << 28) | 0x0234_5678);
        assert_eq!(m.ctx.xer, 0x8000_0000);
    }
    for (a, b, product, unknown) in [
        (
            0x8000_0000_u32,
            2_u32,
            0xffff_ffff_0000_0000_u64,
            0xa000_0000,
        ),
        (0x8000_0000, 0x8000_0000, 0x4000_0000_0000_0000, 0x6000_0000),
    ] {
        let mut m = machine();
        m.ctx.gpr[3] = u64::from(a);
        m.ctx.gpr[4] = u64::from(b);
        m.ctx.gpr[5] = 0xfeed_beef;
        m.ctx.cr = 0x1234_5678;
        m.ctx.xer = 0xa000_0000;
        m.invalidate_gpr(5, 0x9990);
        bounded::dispatch(&mut m, 0x16b0).unwrap();
        assert_eq!(
            (m.ctx.gpr[5], m.ctx.cr, m.ctx.xer),
            (product, 0x1234_5678, 0xa000_0000)
        );
        assert_eq!(m.ctx.cr_unknown_mask, unknown);
        assert!(m.gpr_known(5));
    }
}

#[test]
fn compiled_mullw_keeps_full_product_ignores_operand_upper_words_and_allows_aliases() {
    let operands = [
        0_u32,
        1,
        2,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_ffff,
        0x811c_9dc5,
        0x0100_0193,
        0x4000_0001,
    ];
    for a in operands {
        for b in operands {
            // Wider arithmetic supplies the independent mathematical expected value.
            let signed_a = i128::from(a)
                - if a & 0x8000_0000 != 0 {
                    1_i128 << 32
                } else {
                    0
                };
            let signed_b = i128::from(b)
                - if b & 0x8000_0000 != 0 {
                    1_i128 << 32
                } else {
                    0
                };
            let expected = (signed_a * signed_b) as u64;
            for (entry, destination) in [(0x1640, 5), (0x1650, 3)] {
                let mut m = machine();
                m.ctx.gpr[3] = 0x1234_5678_0000_0000 | u64::from(a);
                m.ctx.gpr[4] = 0xfedc_ba98_0000_0000 | u64::from(b);
                m.ctx.cr = 0x1234_5678;
                m.ctx.xer = 0xe000_0000;
                m.ctx.fpscr = 0x8202_4000;
                let mut registers = m.ctx.gpr;
                registers[destination] = expected;
                bounded::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.gpr, registers, "{a:08x} * {b:08x}");
                assert_eq!(
                    (m.ctx.cr, m.ctx.xer, m.ctx.fpscr),
                    (0x1234_5678, 0xe000_0000, 0x8202_4000)
                );
            }
        }
    }
    // First FNV seed multiply: neither zero-extension nor sign-extension of
    // the low product word preserves the architectural result.
    let mut m = machine();
    m.ctx.gpr[3] = 0x811c_9dc5;
    m.ctx.gpr[4] = 0x0100_0193;
    bounded::dispatch(&mut m, 0x1640).unwrap();
    assert_eq!(m.ctx.gpr[5], 0xff81_1bd6_050c_5d1f);
}

#[test]
fn compiled_trap_checks_word_condition_and_never_executes_the_successor_on_trap() {
    let mut m = machine();
    m.ctx.gpr[3] = 1;
    bounded::dispatch(&mut m, 0x16c0).unwrap();
    assert_eq!(m.ctx.gpr[4], 7);
    m.ctx.gpr[3] = 1_u64 << 32;
    m.ctx.gpr[4] = 0xabcd;
    m.ctx.cr = 0x12345678;
    assert_eq!(
        bounded::dispatch(&mut m, 0x16c0),
        Err(Fault::GuestTrap {
            pc: 0x16c0,
            word: 0x0cc30000
        })
    );
    assert_eq!((m.ctx.gpr[4], m.ctx.cr), (0xabcd, 0x12345678));
    assert_eq!(m.last_pc, Some(0x16c0));
}

#[test]
fn compiled_recorded_or_and_subtract_preserve_status_and_track_ambiguous_width() {
    let mut m = machine();
    m.ctx.gpr[3] = 7;
    m.ctx.gpr[4] = 12;
    m.ctx.cr = 0x02345678;
    m.ctx.xer = 0xa0000000;
    bounded::dispatch(&mut m, 0x16d0).unwrap();
    assert_eq!(
        (m.ctx.gpr[5], m.ctx.cr, m.ctx.xer),
        (15, 0x52345678, 0xa0000000)
    );
    bounded::dispatch(&mut m, 0x16e0).unwrap();
    assert_eq!((m.ctx.gpr[5], m.ctx.cr), (5, 0x52345678));
    m.ctx.gpr[4] = 2;
    bounded::dispatch(&mut m, 0x16e0).unwrap();
    assert_eq!((m.ctx.gpr[5], m.ctx.cr), ((-5_i64) as u64, 0x92345678));
    for address in [0x16d0, 0x16e0] {
        m.ctx.gpr[3] = 0;
        m.ctx.gpr[4] = 0x80000000;
        m.ctx.gpr[5] = 0xabcd;
        m.ctx.cr = 0x12345678;
        bounded::dispatch(&mut m, address).unwrap();
        assert_eq!(
            (m.ctx.gpr[5], m.ctx.cr, m.ctx.cr_unknown_mask),
            (0x8000_0000, 0x12345678, 0xc000_0000)
        );
    }
}

#[test]
fn compiled_bit_operations_preserve_masked_upper_words_and_replicate_wrapped_rotation() {
    let mut m = machine();
    m.ctx.gpr[3] = 0x12345678_abcdef01;
    m.ctx.gpr[4] = 0xf0f0f0f0_aaaaaaaa;
    m.ctx.cr = 0x12345678;
    bounded::dispatch(&mut m, 0x16f0).unwrap();
    assert_eq!(m.ctx.gpr[5], 0xe2c4a688_016745ab);
    assert_eq!(m.ctx.gpr[6], 0x02040608_01454501);
    assert_eq!(m.ctx.cr, 0x12345678);
    m.ctx.gpr[4] = 0xfeedface_12345678;
    bounded::dispatch(&mut m, 0x1710).unwrap();
    assert_eq!(m.ctx.gpr[4], 0xfeedface_12340178);
    m.ctx.gpr[4] = 0xfeedface_000000a5;
    bounded::dispatch(&mut m, 0x17c0).unwrap();
    assert_eq!(m.ctx.gpr[4], 0xfeedface_0000a5a5);
    m.ctx.gpr[3] = 1;
    m.ctx.gpr[4] = 0xfeedface_ffffffff;
    bounded::dispatch(&mut m, 0x1700).unwrap();
    assert_eq!(m.ctx.gpr[4], 0x00000001_00000011);
    bounded::dispatch(&mut m, 0x1720).unwrap();
    assert_eq!(m.ctx.gpr[4], 0x00000001_00000001);
    m.ctx.gpr[3] = 0xffff_ffff_ffff_ff80;
    m.ctx.xer = 0x80000000;
    bounded::dispatch(&mut m, 0x1730).unwrap();
    assert_eq!((m.ctx.gpr[4], m.ctx.cr), (0x80, 0x52345678));
}

#[test]
fn compiled_ctr_prediction_hints_and_combined_cr_conditions_preserve_branch_semantics() {
    for count in [1, 2, 5] {
        let mut m = machine();
        m.ctx.gpr[3] = count;
        bounded::dispatch(&mut m, 0x1740).unwrap();
        assert_eq!((m.ctx.gpr[4], m.ctx.ctr), (count, 0));
        bounded::dispatch(&mut m, 0x1760).unwrap();
        assert_eq!(m.ctx.gpr[4], if count == 1 { 1 } else { 2 });
        assert_eq!(m.ctx.ctr, count - 1);
        m.ctx.gpr[4] = 0xabcd;
        bounded::dispatch(&mut m, 0x1780).unwrap();
        assert_eq!(m.ctx.gpr[4], if count == 1 { 0xabcd } else { 7 });
        assert_eq!(m.ctx.ctr, count - 1);
        bounded::dispatch(&mut m, 0x17a0).unwrap();
        assert_eq!(
            (m.ctx.gpr[4], m.ctx.ctr),
            (count.min(2), count - count.min(2))
        );
    }
    let mut m = machine();
    m.ctx.gpr[3] = 0;
    assert_eq!(
        bounded::dispatch(&mut m, 0x1780),
        Err(Fault::UnsupportedBranchState)
    );
}

#[test]
fn compiled_doubleword_rotate_decodes_split_shift_and_mask_fields_without_word_truncation() {
    let mut m = machine();
    m.ctx.gpr[3] = 0x01234567_89abcdef;
    m.ctx.cr = 0x12345678;
    m.ctx.xer = 0xa0000000;
    bounded::dispatch(&mut m, 0x17d0).unwrap();
    assert_eq!(m.ctx.gpr[3], 0x89abcdef_01234567);
    assert_eq!((m.ctx.cr, m.ctx.xer), (0x12345678, 0xa0000000));
    bounded::dispatch(&mut m, 0x17e0).unwrap();
    assert_eq!(m.ctx.gpr[4], 0x80000000_00000000);
    m.ctx.gpr[3] = 0x01234567_89abcdef;
    bounded::dispatch(&mut m, 0x17f0).unwrap();
    assert_eq!(m.ctx.gpr[4], 0x8091a2b3_00000000);
}

#[test]
fn every_supported_gpr_operand_family_rejects_unknown_inputs_before_mutation() {
    for &(entry, expected_reads) in guards::GUARDS {
        for register in 0..32 {
            let mut m = machine();
            m.ctx.gpr.fill(0x2000);
            m.invalidate_gpr(register, 0xdead0000);
            let before = m.ctx.gpr;
            let memory = m.memory.read::<16>(GuestAddr(0x2000), 1).unwrap();
            let result = guards::dispatch(&mut m, entry);
            let unknown = Fault::UnknownGpr {
                register,
                provenance_pc: 0xdead0000,
            };
            if expected_reads & (1 << register) != 0 {
                assert_eq!(result, Err(unknown), "entry {entry:x}, r{register}");
                assert_eq!(m.ctx.gpr, before);
                assert_eq!(m.memory.read::<16>(GuestAddr(0x2000), 1).unwrap(), memory);
                assert_eq!((m.ctx.cr, m.ctx.xer), (0, 0));
                assert!(!m.gpr_known(register));
            } else {
                assert_ne!(
                    result,
                    Err(unknown),
                    "unexpected read: entry {entry:x}, r{register}"
                );
            }
        }
    }
}

fn atomic_machine(value: u32) -> Machine {
    let mut m = machine();
    m.exclusive_single_thread = true;
    m.ctx.gpr[5] = 0x2004;
    m.ctx.gpr[7] = 0xfeedface; // Deliberately not an assumed MSR.
    m.ctx.gpr[13] = 0x70090000;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0xf0f0_f0f0;
    m.ctx.xer = 0xa0000000;
    m.memory.store_u32(GuestAddr(0x2004), value).unwrap();
    m
}

#[test]
fn native_atomic_block_is_opt_in_indivisible_and_accounts_separately() {
    for previous in [0, 1, 0x7fffffff, u32::MAX] {
        let mut m = atomic_machine(previous);
        native_blocks::dispatch(&mut m, 0x2000).unwrap();
        let result = u64::from(previous) + 1;
        assert_eq!((m.ctx.gpr[6], m.ctx.gpr[8]), (result, result));
        assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), result as u32);
        assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), 0);
        assert_eq!(m.memory.load_u64(GuestAddr(0x2008)).unwrap(), 0);
        assert_eq!((m.ctx.cr, m.ctx.xer), (0x32345678, 0xa0000000));
        assert_eq!(m.ctx.cr_unknown_mask, 0x00f0_f0f0);
        assert_eq!(m.gpr_unknown_origin(7), Some(0x2000));
        assert_eq!(
            m.ctx.gpr[7], 0xfeedface,
            "unknown storage must not invent an MSR value"
        );
        assert_eq!(
            m.instruction_budget,
            1_000_000 - 2,
            "only MR and BLR are instruction steps"
        );
        assert_eq!(m.native_block_budget, 100_000 - 1);
        assert_eq!(m.reconstructed_blocks.len(), 1);
        let record = &m.reconstructed_blocks[0];
        assert_eq!(
            (record.pc, record.address, record.previous, record.result),
            (0x2000, GuestAddr(0x2004), previous, result)
        );
    }
}

#[test]
fn unknown_saved_state_faults_when_used_and_known_overwrite_recovers_it() {
    let mut m = atomic_machine(u32::MAX);
    assert_eq!(
        native_blocks::dispatch(&mut m, 0x2040),
        Err(Fault::UnknownGpr {
            register: 7,
            provenance_pc: 0x2040
        })
    );
    assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), 0);
    assert_eq!(m.ctx.gpr[8], 0);
    assert_eq!(m.last_pc, Some(0x205c));
    let mut m = atomic_machine(u32::MAX);
    native_blocks::dispatch(&mut m, 0x2080).unwrap();
    assert_eq!((m.ctx.gpr[7], m.ctx.gpr[8]), (42, 43));
    assert!(m.gpr_known(7));
    assert_eq!(m.gpr_unknown_origin(7), None);
}

#[test]
fn native_block_rejections_leave_memory_registers_and_knowledge_unchanged() {
    for variant in 0..6 {
        let mut m = atomic_machine(0x12345678);
        match variant {
            0 => m.exclusive_single_thread = false,
            1 => m.native_block_budget = 0,
            2 => m.invalidate_gpr(5, 0x1110),
            3 => m.invalidate_gpr(13, 0x1114),
            4 => m.ctx.gpr[5] = 0x2001,
            5 => m.ctx.gpr[5] = 0x3000,
            _ => unreachable!(),
        }
        let registers = m.ctx.gpr;
        let knowledge: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
        assert!(native_blocks::dispatch(&mut m, 0x2000).is_err());
        assert_eq!(m.ctx.gpr, registers);
        assert_eq!(
            (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
            knowledge
        );
        assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), 0x12345678);
        assert_eq!((m.ctx.cr, m.ctx.xer), (0x12345678, 0xa0000000));
        assert_eq!(m.ctx.cr_unknown_mask, 0xf0f0_f0f0);
        assert_eq!(m.instruction_budget, 1_000_000);
        assert!(m.reconstructed_blocks.is_empty());
    }
}

#[test]
fn failed_output_instructions_do_not_turn_unknown_registers_known() {
    // LDU r4,8(r3) requires a full eight-byte range before updating either register.
    let mut m = machine();
    m.ctx.gpr[3] = 0x2008;
    m.invalidate_gpr(4, 0x9000);
    assert_eq!(
        native_blocks::dispatch(&mut m, 0x20c0),
        Err(Fault::Unmapped {
            address: GuestAddr(0x2010),
            length: 8
        })
    );
    assert_eq!(m.gpr_unknown_origin(4), Some(0x9000));
    assert_eq!(m.ctx.gpr[3], 0x2008);
    m.ctx.gpr[3] = 0x2000;
    native_blocks::dispatch(&mut m, 0x20c0).unwrap();
    assert!(m.gpr_known(4));
    assert_eq!(m.ctx.gpr[3], 0x2008);
}

#[test]
fn native_block_fallthrough_preserves_surrounding_translated_loop() {
    let mut m = atomic_machine(u32::MAX);
    native_blocks::dispatch(&mut m, 0x2200).unwrap();
    assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), 1);
    assert_eq!(m.ctx.gpr[6], 1);
    assert_eq!(m.reconstructed_blocks.len(), 2);
    assert_eq!(m.ctx.ctr, 0);
    assert_eq!(m.instruction_budget, 1_000_000 - 5); // li,mtctr,bdnz twice,blr
    assert_eq!(m.gpr_unknown_origin(7), Some(0x2208));
}

#[test]
fn compiled_negation_preserves_full_width_and_tracks_ambiguous_record_result() {
    for (input, expected) in [
        (0, 0),
        (1, u64::MAX),
        (u64::MAX, 1),
        (0x12345678_00000000, 0xedcba988_00000000),
        (1_u64 << 63, 1_u64 << 63),
    ] {
        let mut m = machine();
        m.ctx.gpr[3] = input;
        m.ctx.cr = 0x12345678;
        native_blocks::dispatch(&mut m, 0x20d0).unwrap();
        assert_eq!(m.ctx.gpr[4], expected);
        assert_eq!(m.ctx.cr, 0x12345678);
    }
    let mut m = machine();
    m.ctx.gpr[3] = 1;
    m.ctx.cr = 0x12345678;
    m.ctx.xer = 0x80000000;
    native_blocks::dispatch(&mut m, 0x20e0).unwrap();
    assert_eq!((m.ctx.gpr[4], m.ctx.cr), (u64::MAX, 0x92345678));
    m.ctx.gpr[3] = 1_u64 << 63;
    m.invalidate_gpr(4, 0x9000);
    native_blocks::dispatch(&mut m, 0x20e0).unwrap();
    assert_eq!(
        (m.ctx.gpr[4], m.ctx.cr_unknown_mask),
        (1_u64 << 63, 0xa000_0000)
    );
    assert!(m.gpr_known(4));
}

#[test]
fn exchange_returns_zero_extended_previous_and_stores_source_lowword_without_increment() {
    for (previous, source) in [
        (0, 0),
        (0x80000001, 0xfeedbeef_01234567),
        (u32::MAX, 0x12345678_deadbeef),
        (7, 1),
    ] {
        for (entry, register) in [(0x2240, 6), (0x2280, 0)] {
            let mut m = atomic_machine(previous);
            m.ctx.gpr[4] = source;
            m.invalidate_gpr(register, 0x9000);
            let mut expected = m.ctx.gpr;
            expected[register] = u64::from(previous);
            native_blocks::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.gpr, expected);
            assert!(m.gpr_known(register));
            assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), source as u32);
            assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), 0);
            assert_eq!(m.memory.load_u64(GuestAddr(0x2008)).unwrap(), 0);
            assert_eq!((m.ctx.cr, m.ctx.xer), (0x32345678, 0xa0000000));
            assert_eq!(m.ctx.cr_unknown_mask, 0x00f0_f0f0);
            assert_eq!(m.gpr_unknown_origin(7), Some(entry));
            assert_eq!(m.instruction_budget, 1_000_000 - 1);
            assert_eq!(m.native_block_budget, 100_000 - 1);
            let record = &m.reconstructed_blocks[0];
            assert_eq!(
                (record.kind, record.previous, record.result, record.stored),
                (
                    "exclusive_word_exchange",
                    previous,
                    u64::from(previous),
                    source as u32
                )
            );
        }
    }
}

#[test]
fn exchange_unknown_sources_and_failed_preconditions_cannot_mutate_machine_data() {
    for variant in 0..7 {
        let mut m = atomic_machine(0x87654321);
        m.ctx.gpr[4] = 0xabcdef;
        m.invalidate_gpr(6, 0x9000);
        match variant {
            0 => m.exclusive_single_thread = false,
            1 => m.native_block_budget = 0,
            2 => m.invalidate_gpr(5, 0x9010),
            3 => m.invalidate_gpr(4, 0x9014),
            4 => m.invalidate_gpr(13, 0x9018),
            5 => m.ctx.gpr[5] = 0x2001,
            6 => m.ctx.gpr[5] = 0x3000,
            _ => unreachable!(),
        }
        let registers = m.ctx.gpr;
        let knowledge: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
        assert!(native_blocks::dispatch(&mut m, 0x2240).is_err());
        assert_eq!(m.ctx.gpr, registers);
        assert_eq!(
            (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
            knowledge
        );
        assert_eq!((m.ctx.cr, m.ctx.xer), (0x12345678, 0xa0000000));
        assert_eq!(m.ctx.cr_unknown_mask, 0xf0f0_f0f0);
        assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), 0x87654321);
        assert!(m.reconstructed_blocks.is_empty());
        assert_eq!(m.instruction_budget, 1_000_000);
    }
    for a in 0..5 {
        for b in a + 1..5 {
            let mut m = atomic_machine(9);
            let mut registers = [5, 6, 4, 7, 13];
            registers[a] = registers[b];
            assert_eq!(
                m.reconstruct_atomic_exchange(
                    0x9990,
                    registers[0],
                    registers[1],
                    registers[2],
                    registers[3],
                    registers[4]
                ),
                Err(Fault::NativeReconstructionUnavailable { pc: 0x9990 })
            );
            assert_eq!(m.memory.load_u32(GuestAddr(0x2004)).unwrap(), 9);
        }
    }
}

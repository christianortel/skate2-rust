use ppc_runtime::{Context, Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/xoris.rs"));
}
fn machine(source: usize, value: u64) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5_0000_0000_0000 | r as u64);
    m.ctx.gpr[source] = value;
    m.ctx.lr = 0x500000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0xa5a55a5a;
    m.ctx.cr_unknown_mask = 0x12345678;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xfedcba98;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0xa5a5a5a5;
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0000000000001 + r as u64));
    m.ctx.vr[127] = [0xa5; 16];
    m.memory.map(GuestAddr(0x1000), vec![0x5a; 64]).unwrap();
    for r in 0..32 {
        if r != source {
            m.invalidate_gpr(r, 0x10000 + r as u32 * 4);
        }
    }
    m
}
fn context(a: &Context, b: &Context) {
    assert_eq!(a.gpr, b.gpr);
    assert_eq!(a.fpr.map(f64::to_bits), b.fpr.map(f64::to_bits));
    assert_eq!(a.vr, b.vr);
    assert_eq!(
        (
            a.lr,
            a.ctr,
            a.cr,
            a.cr_unknown_mask,
            a.xer,
            a.fpscr,
            a.fpscr_unknown_mask,
            a.fpr_integer_mask
        ),
        (
            b.lr,
            b.ctr,
            b.cr,
            b.cr_unknown_mask,
            b.xer,
            b.fpscr,
            b.fpscr_unknown_mask,
            b.fpr_integer_mask
        )
    );
}
fn oracle(source: u64, immediate: u32) -> u64 {
    let mut result = 0;
    for bit in 0..64 {
        let old = source & (1_u64 << bit) != 0;
        let toggle = (16..32).contains(&bit) && immediate & (1_u32 << (bit - 16)) != 0;
        if old != toggle {
            result |= 1_u64 << bit;
        }
    }
    result
}
#[test]
fn compiled_shifted_immediate_bits_aliases_zero_registers_and_all_other_state() {
    assert_eq!(compiled::CASES.len(), 768);
    for &(entry, source, destination, immediate) in compiled::CASES {
        for value in [
            0,
            1,
            0xffff_ffff,
            0x8000_0000,
            0x8000_0000_0000_0000,
            u64::MAX,
            0xa5a5_5a5a_1234_5678,
            0xffff_ffff_abcd_ef00,
        ] {
            let mut m = machine(source, value);
            let mut expected = m.ctx.clone();
            expected.gpr[destination] = oracle(value, immediate);
            let old: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
            compiled::dispatch(&mut m, entry).unwrap();
            context(&m.ctx, &expected);
            for (r, origin) in old.iter().enumerate() {
                assert_eq!(
                    m.gpr_unknown_origin(r),
                    if r == destination { None } else { *origin }
                );
            }
            assert_eq!(
                m.memory.read::<64>(GuestAddr(0x1000), 1).unwrap(),
                [0x5a; 64]
            );
        }
    }
}
#[test]
fn unknown_source_has_no_register_status_provenance_or_memory_publication() {
    for &(entry, source, _, _) in compiled::CASES {
        let mut m = machine(source, 0x123456789abcdef0);
        m.invalidate_gpr(source, 0x1234);
        let expected = m.ctx.clone();
        let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
        assert!(
            matches!(compiled::dispatch(&mut m,entry),Err(Fault::UnknownGpr{register,..})if register==source)
        );
        context(&m.ctx, &expected);
        assert_eq!(
            std::array::from_fn::<_, 32, _>(|r| m.gpr_unknown_origin(r)),
            origins
        );
        assert_eq!(
            m.memory.read::<64>(GuestAddr(0x1000), 1).unwrap(),
            [0x5a; 64]
        );
    }
}

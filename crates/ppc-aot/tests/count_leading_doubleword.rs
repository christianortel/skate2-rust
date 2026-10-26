use ppc_aot::{Function, emit};
use ppc_runtime::{Fault, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/count_leading_doubleword.rs"));
}

fn machine(source: usize, value: u64) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xdead000000000000 | r as u64);
    m.ctx.gpr[source] = value;
    m.ctx.lr = 0x500000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xfedcba98;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0xa5a5a5a5;
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0000000000001 + r as u64));
    m.ctx.vr[127] = [0x5a; 16];
    for r in 0..32 {
        if r != source {
            m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
        }
    }
    m
}
fn bit_count(value: u64) -> u64 {
    let mut count = 0;
    for i in (0..64).rev() {
        if value & (1_u64 << i) != 0 {
            break;
        }
        count += 1;
    }
    count
}
#[test]
fn all_64_leading_bit_edges_register_pairs_aliases_and_non_gpr_state() {
    assert_eq!(compiled::CASES.len(), 1024);
    let mut values = vec![
        0,
        1,
        u64::MAX,
        0xffffffff,
        0x8000000000000000,
        0x1234567800000000,
    ];
    for bit in 0..64 {
        values.push(1_u64 << bit);
        values.push((1_u64 << bit) - 1);
    }
    for &(entry, source, destination) in compiled::CASES {
        for &value in &values {
            let mut m = machine(source, value);
            let mut expected = m.ctx.clone();
            expected.gpr[destination] = bit_count(value);
            let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.gpr, expected.gpr);
            assert_eq!(m.ctx.fpr.map(f64::to_bits), expected.fpr.map(f64::to_bits));
            assert_eq!(m.ctx.vr, expected.vr);
            assert_eq!(
                (
                    m.ctx.lr,
                    m.ctx.ctr,
                    m.ctx.cr,
                    m.ctx.cr_unknown_mask,
                    m.ctx.xer,
                    m.ctx.fpscr,
                    m.ctx.fpscr_unknown_mask,
                    m.ctx.fpr_integer_mask
                ),
                (
                    expected.lr,
                    expected.ctr,
                    expected.cr,
                    expected.cr_unknown_mask,
                    expected.xer,
                    expected.fpscr,
                    expected.fpscr_unknown_mask,
                    expected.fpr_integer_mask
                )
            );
            assert_eq!(
                std::array::from_fn::<_, 32, _>(|r| m.gpr_unknown_origin(r)),
                std::array::from_fn(|r| if r == destination { None } else { origins[r] })
            );
            assert!(m.memory.regions().next().is_none());
        }
    }
}
#[test]
fn unknown_source_fault_is_atomic_and_record_or_reserved_encodings_stay_strict() {
    for &(entry, source, _) in compiled::CASES {
        let mut m = machine(source, 0x8000000000000000);
        m.invalidate_gpr(source, 0x76543210);
        let before = format!("{:?}", m.ctx);
        let origins: [Option<u32>; 32] = std::array::from_fn(|r| m.gpr_unknown_origin(r));
        assert!(
            matches!(compiled::dispatch(&mut m,entry),Err(Fault::UnknownGpr{register,..}) if register==source)
        );
        assert_eq!(format!("{:?}", m.ctx), before);
        assert_eq!(
            std::array::from_fn::<_, 32, _>(|r| m.gpr_unknown_origin(r)),
            origins
        );
    }
    for reserved in 0..32 {
        for record in [0, 1] {
            if reserved == 0 && record == 0 {
                continue;
            }
            let word =
                (31_u32 << 26) | (3 << 21) | (5 << 16) | (reserved << 11) | (58 << 1) | record;
            let bytes = [word.to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat();
            assert!(
                emit(
                    &bytes,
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
    // Actual original 7C650074 is among the compiled all-register fixtures.
    let &(entry, _, _) = compiled::CASES
        .iter()
        .find(|c| c.1 == 3 && c.2 == 5)
        .unwrap();
    let mut m = machine(3, 0x0000000100000000);
    compiled::dispatch(&mut m, entry).unwrap();
    assert_eq!(m.ctx.gpr[5], 31);
}

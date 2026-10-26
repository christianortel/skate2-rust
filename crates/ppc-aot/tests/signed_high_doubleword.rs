//! IBM PowerPC2.02 BookI p57: MULHD returns the high64 bits of the signed128
//! product. This target admits only XO73/Rc0 and uses a separate limb oracle.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/signed_high_doubleword.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0x9a87_9765_0041_fe00 | (r as u64 * 7));
    m.ctx.fpr = std::array::from_fn(|r| r as f64 + 0.25);
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x200000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xa1234567;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0x98765432;
    m.memory.map(GuestAddr(0x4000), vec![0x9a; 8]).unwrap();
    m
}

fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}

fn state_eq(actual: &Context, expected: &Context) {
    assert_eq!(actual.gpr, expected.gpr);
    assert_eq!(actual.fpr.map(f64::to_bits), expected.fpr.map(f64::to_bits));
    assert_eq!(actual.vr, expected.vr);
    assert_eq!(
        (
            actual.lr,
            actual.ctr,
            actual.cr,
            actual.cr_unknown_mask,
            actual.xer
        ),
        (
            expected.lr,
            expected.ctr,
            expected.cr,
            expected.cr_unknown_mask,
            expected.xer
        )
    );
    assert_eq!(
        (
            actual.fpscr,
            actual.fpscr_unknown_mask,
            actual.fpr_integer_mask
        ),
        (
            expected.fpscr,
            expected.fpscr_unknown_mask,
            expected.fpr_integer_mask
        )
    );
}

// Independent base2^32 long multiplication. Each 32x32 product and carry fits
// u64. Convert its unsigned upper half to signed multiplication by subtracting
// the other operand for each sign bit, modulo2^64. No i128/u128 arithmetic.
fn oracle(a: u64, b: u64) -> u64 {
    let (a0, a1) = (u64::from(a as u32), a >> 32);
    let (b0, b1) = (u64::from(b as u32), b >> 32);
    let low = a0 * b0;
    let middle = a1 * b0 + (low >> 32);
    let cross = a0 * b1 + u64::from(middle as u32);
    let high = a1 * b1 + (middle >> 32) + (cross >> 32);
    high.wrapping_sub(if a >> 63 != 0 { b } else { 0 })
        .wrapping_sub(if b >> 63 != 0 { a } else { 0 })
}

fn check(entry: u32, d: usize, a: usize, b: usize, left: u64, right: u64) {
    assert!(a != b || left == right);
    let mut m = machine();
    m.ctx.gpr[a] = left;
    m.ctx.gpr[b] = right;
    for r in 0..32 {
        if r != a && r != b {
            m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
        }
    }
    let known = origins(&m);
    let mut expected = m.ctx.clone();
    expected.gpr[d] = oracle(left, right);
    compiled::dispatch(&mut m, entry).unwrap();
    state_eq(&m.ctx, &expected);
    assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 8]);
    for (r, origin) in known.into_iter().enumerate() {
        assert_eq!(m.gpr_unknown_origin(r), if r == d { None } else { origin });
    }
}

#[test]
fn signed_high_product_matches_independent_limbs_at_edges_for_all_register_aliases() {
    assert_eq!(compiled::CASES.len(), 225);
    assert_eq!(
        oracle(0x8000_0000_0000_0000, 0x8000_0000_0000_0000),
        0x4000_0000_0000_0000
    );
    assert_eq!(oracle(u64::MAX, u64::MAX), 0);
    assert_eq!(oracle(u64::MAX, 1), u64::MAX);
    let values = [
        0,
        1,
        2,
        9,
        10,
        344976,
        0xffff_ffff,
        0x1_0000_0000,
        0x0123_4567_89ab_cdef,
        0x6666_6666_6666_6667,
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_0000,
        0xffff_ffff_ffff_fffe,
        u64::MAX,
    ];
    for &(entry, d, a, b) in compiled::CASES {
        for left in values {
            for right in values {
                if a != b || left == right {
                    check(entry, d, a, b, left, right);
                }
            }
        }
    }
}

#[test]
fn full_width_signed_patterns_match_limb_carries_without_truncating_inputs() {
    let &(entry, d, a, b) = compiled::CASES.last().unwrap();
    let mut value = 0x734a_93d2_15fb_c608_u64;
    for _ in 0..4096 {
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        let left = value;
        value = value.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        check(entry, d, a, b, left, value);
    }
}

#[test]
fn observed_formatter_magic_constant_produces_the_decimal_digits_of_344976() {
    let &(entry, d, a, b) = compiled::CASES.last().unwrap();
    assert_eq!((d, a, b), (6, 31, 8));
    assert_eq!(
        (31_u32 << 26) | (6 << 21) | (31 << 16) | (8 << 11) | (73 << 1),
        0x7cdf_4092
    );
    let mut value = 344976_u64;
    let mut reversed = Vec::new();
    while value != 0 {
        let mut m = machine();
        m.ctx.gpr[a] = value;
        m.ctx.gpr[b] = 0x6666_6666_6666_6667;
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.gpr[d], oracle(value, 0x6666_6666_6666_6667));
        let quotient = (m.ctx.gpr[d] as i64 >> 2) as u64;
        let remainder = value - quotient * 10;
        assert_eq!(quotient, value / 10);
        assert_eq!(remainder, value % 10);
        reversed.push(b'0' + remainder as u8);
        value = quotient;
    }
    reversed.reverse();
    assert_eq!(reversed, b"344976");
}

#[test]
fn unknown_sources_including_r0_fail_before_any_destination_or_status_change() {
    for &(entry, d, a, b) in compiled::CASES {
        for source in [a, b] {
            let mut m = machine();
            if d != a && d != b {
                m.invalidate_gpr(d, 0x2340);
            }
            m.invalidate_gpr(source, 0x1234);
            let before = m.ctx.clone();
            let known = origins(&m);
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: source,
                    provenance_pc: 0x1234
                })
            );
            state_eq(&m.ctx, &before);
            assert_eq!(origins(&m), known);
            assert_eq!(m.memory.regions().next().unwrap().1, [0x9a; 8]);
        }
    }
}

#[test]
fn recording_and_reserved_oe_forms_remain_unadmitted() {
    for (xo, rc) in [(73, 1), (585, 0), (585, 1)] {
        let word = (31_u32 << 26) | (6 << 21) | (31 << 16) | (8 << 11) | (xo << 1) | rc;
        let image = [word.to_be_bytes(), 0x4e80_0020_u32.to_be_bytes()].concat();
        assert!(
            emit(
                &image,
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

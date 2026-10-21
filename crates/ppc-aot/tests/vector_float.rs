use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/vector_float.rs"));
}

fn vector(words: [u32; 4]) -> [u8; 16] {
    std::array::from_fn(|i| words[i / 4].to_be_bytes()[i % 4])
}
fn words(value: [u8; 16]) -> [u32; 4] {
    std::array::from_fn(|i| u32::from_be_bytes(value[i * 4..i * 4 + 4].try_into().unwrap()))
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = 31;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe123_4567;
    m.ctx.fpscr = 0xffff_ffff; // Vector arithmetic does not read scalar modes.
    m.ctx.fpscr_unknown_mask = u32::MAX;
    for register in 0..32 {
        m.ctx.gpr[register] = 0xabc0 + register as u64;
        m.invalidate_gpr(register, 0x1110);
    }
    m
}
fn scalar_unchanged(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
    for register in 0..32 {
        assert_eq!(m.gpr_unknown_origin(register), Some(0x1110));
    }
    assert_eq!(m.memory.regions().count(), 0);
}

#[test]
fn compiled_vector_families_cover_every_register_bank_and_alias() {
    for &(address, kind, destination, a, b, c, immediate) in compiled::CASES {
        for seed in 0..8_u32 {
            let mut m = machine();
            m.ctx.vr = std::array::from_fn(|r| {
                let r = r as u32;
                match kind {
                    0 => vector([
                        r.wrapping_mul(0x1020304),
                        seed.wrapping_mul(0x76543210),
                        !r,
                        !seed,
                    ]),
                    3 => vector([
                        r.wrapping_mul(0x1234567),
                        0x80000000 | r,
                        seed * 16777219,
                        0,
                    ]),
                    2 => {
                        let mut v = [0; 4];
                        v[seed as usize % 4] = ((127 + r % 8) << 23) | ((r & 1) << 31);
                        vector(v)
                    }
                    4 => vector([0x3f800000, 0x40800000, 0x3e800000, 0x41800000]),
                    _ => vector([
                        ((123 + r % 8) << 23) | (seed * 17),
                        0xbf800000 | (seed * 31),
                        0,
                        0x80000000,
                    ]),
                }
            });
            let before = m.ctx.clone();
            let av = words(before.vr[a]);
            let bv = words(before.vr[b]);
            let cv = words(before.vr[c]);
            let expected = if kind == 0 {
                std::array::from_fn(|i| before.vr[a][i] | before.vr[b][i])
            } else {
                let output = std::array::from_fn(|i| {
                    let af = f32::from_bits(av[i]);
                    let bf = f32::from_bits(bv[i]);
                    let cf = f32::from_bits(cv[i]);
                    match kind {
                        1 => (af * bf).to_bits(),
                        2 => {
                            let lane = seed as usize % 4;
                            (f32::from_bits(av[lane]) * f32::from_bits(bv[lane])).to_bits()
                        }
                        3 => ((bv[i] as i32 as f32) * 2_f32.powi(-i32::from(immediate))).to_bits(),
                        4 => (1.0 / bf.sqrt()).to_bits(), // These exact powers have exact estimates.
                        5 => af.mul_add(cf, bf).to_bits(),
                        6 => (-af.mul_add(cf, -bf)).to_bits(),
                        _ => unreachable!(),
                    }
                });
                vector(output)
            };
            compiled::dispatch(&mut m, address).unwrap();
            let mut expected_vectors = before.vr;
            expected_vectors[destination] = expected;
            assert_eq!(
                m.ctx.vr, expected_vectors,
                "kind={kind}, address={address:08x}"
            );
            scalar_unchanged(&m, &before);
        }
    }
}

#[test]
fn unsupported_vector_inputs_leave_every_register_untouched() {
    for &(address, kind, _, a, b, c, _) in compiled::CASES {
        if !matches!(kind, 1 | 2 | 4 | 5 | 6) {
            continue;
        }
        for lane in 0..4 {
            let mut m = machine();
            m.ctx.vr.fill(vector([0x3f800000, 0, 0, 0]));
            let source = if kind == 4 {
                b
            } else if kind == 5 {
                c
            } else {
                a
            };
            let mut invalid = words(m.ctx.vr[source]);
            invalid[lane] = 0x7fc00123;
            m.ctx.vr[source] = vector(invalid);
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, address),
                Err(Fault::UnsupportedFloatingPoint)
            );
            assert_eq!(m.ctx.vr, before.vr);
            scalar_unchanged(&m, &before);
        }
    }
}

#[test]
fn neighboring_unimplemented_forms_and_reserved_unary_field_reject() {
    for word in [
        0x14000010_u32,
        0x14000190,
        0x14000290,
        0x18010670,
        0x180002f0,
        0x18000630,
    ] {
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
            .is_err(),
            "{word:08x}"
        );
    }
}

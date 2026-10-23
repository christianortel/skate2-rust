use ppc_runtime::{Context, Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/vector_minmax.rs"));
}

fn vector(words: [u32; 4]) -> [u8; 16] {
    std::array::from_fn(|i| words[i / 4].to_be_bytes()[i % 4])
}
fn words(v: [u8; 16]) -> [u32; 4] {
    std::array::from_fn(|i| u32::from_be_bytes(v[i * 4..i * 4 + 4].try_into().unwrap()))
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe123_4567;
    m.ctx.fpscr = u32::MAX;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    for r in 0..32 {
        m.invalidate_gpr(r, 0x1110);
    }
    m
}
fn unchanged(m: &Machine, before: &Context) {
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
    for r in 0..32 {
        assert_eq!(m.gpr_unknown_origin(r), Some(0x1110));
    }
    assert_eq!(m.memory.regions().count(), 0);
}

#[test]
fn compiled_extrema_all_vector_banks_and_aliases_preserve_scalar_provenance() {
    for &(entry, maximum, d, a, b) in compiled::CASES {
        for seed in 0..4_u32 {
            let mut m = machine();
            m.ctx.vr = std::array::from_fn(|r| {
                let r = r as u32;
                vector([
                    ((1 + r) << 23) | (seed * 123),
                    0x8000_0000 | ((254 - r) << 23) | (seed * 37),
                    ((r + seed) & 1) << 31,
                    0x3f80_0000,
                ])
            });
            let before = m.ctx.clone();
            let av = words(before.vr[a]);
            let bv = words(before.vr[b]);
            let mut expected = before.vr;
            expected[d] = vector(std::array::from_fn(|i| {
                let x = f32::from_bits(av[i]);
                let y = f32::from_bits(bv[i]);
                if x == 0.0 && y == 0.0 {
                    if maximum {
                        av[i] & bv[i]
                    } else {
                        av[i] | bv[i]
                    }
                } else if if maximum { x >= y } else { x <= y } {
                    av[i]
                } else {
                    bv[i]
                }
            }));
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.vr, expected);
            unchanged(&m, &before);
        }
    }
}

#[test]
fn fourth_lane_exception_preserves_every_register_even_with_destination_alias() {
    for &(entry, _, _, a, b) in compiled::CASES {
        for bad in [1, 0x8000_0001, 0x7f80_0000, 0xff80_0000, 0x7fc0_0123] {
            for source in [a, b] {
                let mut m = machine();
                m.ctx.vr = [vector([0x3f80_0000; 4]); 128];
                m.ctx.vr[source] = vector([0x3f80_0000, 0x4000_0000, 0, bad]);
                let before = m.ctx.clone();
                assert_eq!(
                    compiled::dispatch(&mut m, entry),
                    Err(Fault::UnsupportedFloatingPoint)
                );
                assert_eq!(m.ctx.vr, before.vr);
                unchanged(&m, &before);
            }
        }
    }
}

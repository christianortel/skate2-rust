use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Machine, unpack_normalized_shorts};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/vector_permute_unpack.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = 31;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe123_4567;
    m.ctx.fpscr = 0x8202_4000;
    m.ctx.fpscr_unknown_mask = 0x1234;
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|b| (r * 19 + b * 37) as u8));
    for register in 0..32 {
        m.ctx.gpr[register] = 0xabc0 + register as u64;
        m.invalidate_gpr(register, 0x1110);
    }
    m
}

fn assert_scalar_state(m: &Machine, before: &Context) {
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
fn every_permutation_and_register_bank_preserves_lane_bytes_and_aliases() {
    for &(address, destination, source, immediate) in compiled::PERMUTATIONS {
        for seed in 0..16_u8 {
            let mut m = machine();
            m.ctx.vr[source] = std::array::from_fn(|i| seed.wrapping_mul(41).wrapping_add(i as u8));
            let before = m.ctx.clone();
            let words = before.vr[source].as_chunks::<4>().0;
            let indices = [
                immediate / 64,
                (immediate / 16) % 4,
                (immediate / 4) % 4,
                immediate % 4,
            ];
            let mut expected = before.vr;
            let output = expected[destination].as_chunks_mut::<4>().0;
            for (word, index) in output.iter_mut().zip(indices) {
                *word = words[usize::from(index)];
            }
            compiled::dispatch(&mut m, address).unwrap();
            assert_eq!(m.ctx.vr, expected);
            assert_scalar_state(&m, &before);
        }
    }
}

// Wider signed arithmetic keeps the expected bit bias independent from the
// helper's i16 conversion. The reserved minimum maps to canonical quiet NaN.
fn biased_word(raw: u16) -> [u8; 4] {
    let signed = i64::from(raw) - if raw >= 32768 { 65536 } else { 0 };
    let bits = if signed == -32768 {
        0x7fc0_0000
    } else {
        (1_077_936_128_i64 + signed) as u32
    };
    bits.to_be_bytes()
}

fn expected_unpack(source: [u8; 16], four: bool) -> [u8; 16] {
    let mut words = [[0; 4]; 4];
    let halves = source.as_chunks::<2>().0;
    if four {
        for (word, half) in words.iter_mut().zip(&halves[4..]) {
            *word = biased_word(u16::from_be_bytes(*half));
        }
    } else {
        words[0] = biased_word(u16::from_be_bytes(halves[6]));
        words[1] = biased_word(u16::from_be_bytes(halves[7]));
        words[3] = 0x3f80_0000_u32.to_be_bytes();
    }
    std::array::from_fn(|i| words[i / 4][i % 4])
}

#[test]
fn packed_short_conversion_exhausts_each_halfword_in_every_output_lane() {
    for raw in 0..=u16::MAX {
        for four in [false, true] {
            let mut source = [0xa5; 16];
            for (lane, half) in source.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                *half = raw
                    .wrapping_add((lane as u16).wrapping_mul(8191))
                    .to_be_bytes();
            }
            assert_eq!(
                unpack_normalized_shorts(source, four),
                expected_unpack(source, four)
            );
        }
    }
}

#[test]
fn compiled_unpack_covers_all_register_banks_aliases_signs_and_nan_sentinel() {
    for &(address, destination, source, four) in compiled::UNPACKS {
        for raw in [0, 1, 0x7fff, 0x8000, 0x8001, 0xffff] {
            let mut m = machine();
            for (lane, half) in m.ctx.vr[source]
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .enumerate()
            {
                *half = (raw as u16).rotate_left(lane as u32 * 3).to_be_bytes();
            }
            let before = m.ctx.clone();
            let mut expected = before.vr;
            expected[destination] = expected_unpack(before.vr[source], four);
            compiled::dispatch(&mut m, address).unwrap();
            assert_eq!(m.ctx.vr, expected);
            assert_scalar_state(&m, &before);
        }
    }
}

#[test]
fn packed_short_reference_vectors_include_the_reserved_minimum() {
    // Published instruction fixtures, not a runtime dependency or a claim of
    // original-console parity: xenia-project/xenia@95a5c3ee250f80c3b9d139658649d9ffb6db3eec,
    // src/xenia/cpu/ppc/testing/instr_vupkd3d128.s (SHORT2 cases 0 through 3).
    for (packed, output) in [
        (
            0x7fff_8001_u32,
            [0x4040_7fff_u32, 0x403f_8001, 0, 0x3f80_0000],
        ),
        (0x4000_c000, [0x4040_4000, 0x403f_c000, 0, 0x3f80_0000]),
        (0x7fff_f333, [0x4040_7fff, 0x403f_f333, 0, 0x3f80_0000]),
        (0x0000_8000, [0x4040_0000, 0x7fc0_0000, 0, 0x3f80_0000]),
    ] {
        let mut input = [0xcd; 16];
        input[12..].copy_from_slice(&packed.to_be_bytes());
        let expected: [u8; 16] = std::array::from_fn(|i| output[i / 4].to_be_bytes()[i % 4]);
        assert_eq!(unpack_normalized_shorts(input, false), expected);
    }
}

#[test]
fn unrelated_vector_forms_and_unverified_unpack_modes_remain_rejected() {
    let functions = [Function {
        address: 0x1000,
        instructions: 2,
    }];
    let permute = 0x1800_0210_u32;
    let mut rejected = vec![
        permute ^ 0x400,
        permute ^ 0x200,
        permute ^ 0x20,
        permute ^ 0x10,
    ];
    for immediate in 0..32_u32 {
        if ![4, 16].contains(&immediate) {
            rejected.push(0x1800_07f0 | (immediate << 16));
        }
    }
    for word in rejected {
        let mut bytes = word.to_be_bytes().to_vec();
        bytes.extend_from_slice(&0x4e80_0020_u32.to_be_bytes());
        assert!(emit(&bytes, 0x1000, &functions).is_err(), "{word:08x}");
    }
}
